//! 从现有表和字段选项生成分类候选。每个多级候选来自同一条记录。
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono_tz::Tz;
use mt_core::{
    AppError, ErrorCode,
    field::{FieldDef, FieldType},
    import_plan::{CategorySource, Cells, Operation, UnmatchedCategory},
    query::RecordQuery,
    record::TableSchema,
    scope::Scope,
    settings::ModelPolicy,
    webhook::display_text,
};
use mt_db::{Pools, links, records, tables};
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_SOURCE_ROWS: usize = 20_000;
const MAX_CANDIDATES: usize = 200;
const NONE: &str = "__no_match__";

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
}

fn supported(field: &FieldDef) -> bool {
    matches!(
        field.ty,
        FieldType::SingleLineText
            | FieldType::LongText
            | FieldType::Number
            | FieldType::AutoNumber
            | FieldType::SingleSelect
            | FieldType::MultiSelect
            | FieldType::Link
    ) && !field.invalidated
}

fn fields<'a>(
    schema: &'a TableSchema,
    source: &CategorySource,
) -> Result<Vec<&'a FieldDef>, AppError> {
    let ids = match source {
        CategorySource::FieldValues { field_id, .. }
        | CategorySource::SelectOptions { field_id, .. } => vec![*field_id],
        CategorySource::LinkedRecords { field_ids, .. } => field_ids.clone(),
    };
    if ids.is_empty() || ids.len() > 5 || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid("请选择有效且不重复的分类字段"));
    }
    ids.iter()
        .map(|id| {
            let field = schema
                .get(*id)
                .filter(|f| supported(f))
                .ok_or_else(|| invalid("分类字段不存在或类型不支持"))?;
            if matches!(source, CategorySource::SelectOptions { .. }) && !field.ty.is_select() {
                return Err(invalid("分类来源需要单选或多选字段"));
            }
            Ok(field)
        })
        .collect()
}

/// 返回分类所读取的全部表，供调用方校验 Base 和访问权限。
pub async fn source_tables(pools: &Pools, source: &CategorySource) -> Result<Vec<Uuid>, AppError> {
    let schema = tables::load_schema(&pools.meta, source.table_id()).await?;
    let fields = fields(&schema, source)?;
    let mut ids = BTreeSet::from([schema.table_id]);
    for field in fields {
        if let Some((id, _, _)) = field.link_options() {
            let linked = tables::load_schema(&pools.meta, id).await?;
            if linked.primary().is_none() {
                return Err(invalid("关联分类表缺少主字段"));
            }
            ids.insert(id);
        }
    }
    Ok(ids.into_iter().collect())
}

#[derive(Debug, Clone)]
pub struct Candidates {
    paths: Vec<Vec<String>>,
    /// 给模型看的名称：只取末级，同名时带上级前缀，见 `leaf_labels`。
    labels: Vec<String>,
}

impl Candidates {
    pub fn paths(&self) -> &[Vec<String>] {
        &self.paths
    }

    pub fn labels(&self) -> &[String] {
        &self.labels
    }
}

/// 模型只判断末级：名称默认就是末级；不同路径的末级同名时，只给同名的那些往上
/// 多带一层（「交通/其他」和「餐饮/其他」），上级也同名就继续往上，直到能区分。
fn leaf_labels(paths: &[Vec<String>]) -> Vec<String> {
    fn tail(path: &[String], depth: usize, sep: &str) -> String {
        path[path.len().saturating_sub(depth)..].join(sep)
    }
    let mut depth = vec![1usize; paths.len()];
    loop {
        let labels: Vec<String> = (0..paths.len())
            .map(|i| tail(&paths[i], depth[i], "/"))
            .collect();
        let mut counts: HashMap<&String, usize> = HashMap::new();
        for label in &labels {
            *counts.entry(label).or_default() += 1;
        }
        let mut extended = false;
        for (i, label) in labels.iter().enumerate() {
            if counts[label] > 1 && depth[i] < paths[i].len() {
                depth[i] += 1;
                extended = true;
            }
        }
        if !extended {
            if counts.values().all(|c| *c == 1) {
                return labels;
            }
            break;
        }
    }
    // 名称里本身带「/」时仍可能重名，用带空格的分隔符再试一次，最后补编号。
    let spaced: Vec<String> = (0..paths.len()).map(|i| paths[i].join(" / ")).collect();
    let mut counts: HashMap<&String, usize> = HashMap::new();
    for label in &spaced {
        *counts.entry(label).or_default() += 1;
    }
    if counts.values().all(|c| *c == 1) {
        return spaced;
    }
    paths
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{}（{}）", p.join(" / "), i + 1))
        .collect()
}

fn values(
    field: &FieldDef,
    value: &Value,
    links: &HashMap<Uuid, HashMap<Uuid, String>>,
) -> Result<Vec<String>, AppError> {
    if let Some((table, _, _)) = field.link_options() {
        let names = links
            .get(&table)
            .ok_or_else(|| invalid("关联分类表不可用"))?;
        return value
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| {
                let id = v
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| invalid("关联分类记录格式错误"))?;
                names
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| invalid("关联分类记录已删除"))
            })
            .collect();
    }
    let items: Vec<&Value> = if field.ty == FieldType::MultiSelect {
        value.as_array().into_iter().flatten().collect()
    } else {
        vec![value]
    };
    Ok(items
        .into_iter()
        .map(|v| display_text(Some(field), v).trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect())
}

/// 每次运行读取最新候选，超出上限时明确报错，避免遗漏候选后误分类。
pub async fn prepare(pools: &Pools, source: &CategorySource) -> Result<Candidates, AppError> {
    let schema = tables::load_schema(&pools.meta, source.table_id()).await?;
    let fields = fields(&schema, source)?;
    if matches!(source, CategorySource::SelectOptions { .. }) {
        let paths: Vec<_> = fields[0]
            .choices()
            .iter()
            .map(|c| vec![c.name.clone()])
            .collect();
        return finish(paths);
    }
    let mut records_data = Vec::new();
    let mut cursor = None;
    loop {
        let query = RecordQuery {
            limit: Some(1000),
            cursor,
            ..Default::default()
        };
        let page = records::search(&pools.data, &schema, &query, None, vec![], Tz::UTC).await?;
        records_data.extend(page.records.into_iter().map(|r| r.data));
        if records_data.len() > MAX_SOURCE_ROWS {
            return Err(invalid("分类来源超过 20000 条记录，请使用分类表或字段选项"));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let mut link_ids: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for field in &fields {
        if let Some((table, _, _)) = field.link_options() {
            let ids = link_ids.entry(table).or_default();
            for row in &records_data {
                for v in row
                    .get(field.id.to_string())
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = v.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                        ids.insert(id);
                    }
                }
            }
        }
    }
    let mut links = HashMap::new();
    for (table, ids) in link_ids {
        let linked = tables::load_schema(&pools.meta, table).await?;
        if linked.primary().is_none() {
            return Err(invalid("关联分类表缺少主字段"));
        }
        let ids: Vec<_> = ids.into_iter().collect();
        // 调用方已校验分类来源表的完整访问权限。
        let labels =
            links::record_labels(&pools.data, &linked, &Scope::all(), &ids, Tz::UTC).await?;
        let names = labels
            .into_iter()
            .filter_map(|(id, name)| {
                (!name.trim().is_empty()).then_some((id, name.trim().to_owned()))
            })
            .collect();
        links.insert(table, names);
    }
    let mut paths = BTreeSet::new();
    for row in records_data {
        let mut parts = Vec::new();
        for field in &fields {
            let vals = values(
                field,
                row.get(field.id.to_string()).unwrap_or(&Value::Null),
                &links,
            )?;
            if matches!(source, CategorySource::LinkedRecords { .. }) {
                if vals.len() > 1 {
                    return Err(invalid("多级分类的每层须对应一个值，请选择单值字段"));
                }
                if let Some(v) = vals.into_iter().next() {
                    parts.push(v);
                } else {
                    break;
                }
            } else {
                for v in vals {
                    paths.insert(vec![v]);
                }
            }
        }
        if parts.len() == fields.len() && !parts.is_empty() {
            paths.insert(parts);
        }
    }
    finish(paths.into_iter().collect())
}

fn finish(paths: Vec<Vec<String>>) -> Result<Candidates, AppError> {
    let paths: Vec<_> = paths
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if paths.is_empty() {
        return Err(invalid("分类来源没有可用类别"));
    }
    if paths.len() > MAX_CANDIDATES
        || paths.iter().flatten().any(|s| s.len() > 200)
        || serde_json::to_vec(&paths).map_or(true, |v| v.len() > 64_000)
    {
        return Err(invalid(
            "分类候选超过上限，请将类别控制在 200 项以内，每层不超过 200 字节",
        ));
    }
    let labels = leaf_labels(&paths);
    Ok(Candidates { paths, labels })
}

/// 模型只看末级名称并返回候选编号，服务端按编号找到完整路径，回填每一层的输出字段。
pub async fn classify(
    pools: &Pools,
    operation: &Operation,
    cells: &mut Cells,
    candidates: Option<&Candidates>,
    ctx: &crate::models::CallContext,
    policy: ModelPolicy,
) -> Result<(), AppError> {
    let Operation::Llm {
        input,
        output,
        connection_id,
        instructions,
        categories,
        source,
        ..
    } = operation
    else {
        return Err(invalid("不是 LLM 分类步骤"));
    };
    let id = connection_id.ok_or_else(|| invalid("请选择模型连接"))?;
    let selected: BTreeMap<_, _> = input
        .iter()
        .map(|k| (k.clone(), cells.get(k).cloned().unwrap_or_default()))
        .collect();
    if source.is_none() {
        let value = crate::models::classify(
            pools,
            id,
            json!(selected),
            instructions,
            categories,
            ctx,
            policy,
        )
        .await
        .map_err(|e| invalid(format!("调用模型失败：{}", e.message)))?;
        cells.insert(output.clone(), value);
        return Ok(());
    }
    let candidates = candidates.ok_or_else(|| invalid("分类候选未加载"))?;
    let choices: Vec<_> = candidates
        .labels
        .iter()
        .enumerate()
        .map(|(i, name)| json!({"id":(i+1).to_string(),"name":name}))
        .collect();
    let mut ids: Vec<String> = (1..=choices.len()).map(|i| i.to_string()).collect();
    ids.push(NONE.into());
    let prompt = format!(
        "{instructions}。类别候选为编号和末级名称，请只按末级名称判断并返回编号。无法匹配时返回 {NONE}。候选 {}",
        json!(choices)
    );
    // 记录里的候选集带完整路径，模型看到的是末级名 + 编号
    let mut call = ctx.clone();
    call.candidates = Some(json!(
        candidates
            .paths
            .iter()
            .zip(&candidates.labels)
            .enumerate()
            .map(|(i, (path, name))| json!({"id":(i + 1).to_string(),"name":name,"path":path}))
            .collect::<Vec<_>>()
    ));
    call.prompt_variant = Some("numbered");
    let result = crate::models::classify(pools, id, json!(selected), &prompt, &ids, &call, policy)
        .await
        .map_err(|e| invalid(format!("调用模型失败：{}", e.message)))?;
    apply_choice(operation, candidates, &result, cells)
}

fn apply_choice(
    operation: &Operation,
    candidates: &Candidates,
    result: &str,
    cells: &mut Cells,
) -> Result<(), AppError> {
    let Operation::Llm {
        output,
        source,
        on_unmatched,
        default_path,
        ..
    } = operation
    else {
        return Err(invalid("不是 LLM 分类步骤"));
    };
    let path = if result == NONE {
        match on_unmatched.unwrap_or(UnmatchedCategory::Review) {
            UnmatchedCategory::Review => {
                return Err(invalid(
                    "模型没有匹配到已有分类（返回 NONE），节点策略是「进入核对」。可调整分类说明或候选类别，或把「未匹配时」改为「留空」/「默认分类」",
                ));
            }
            UnmatchedCategory::Empty => None,
            UnmatchedCategory::Default => Some(
                candidates
                    .paths
                    .iter()
                    .find(|p| *p == default_path)
                    .ok_or_else(|| {
                        invalid(format!(
                            "默认分类「{}」不在当前候选中，请核对节点的分类来源或默认分类",
                            default_path.join("/")
                        ))
                    })?,
            ),
        }
    } else {
        Some(
            result
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| candidates.paths.get(i))
                .ok_or_else(|| invalid(format!("模型返回了无效的分类编号「{result}」")))?,
        )
    };
    let parents = match source {
        Some(CategorySource::LinkedRecords { parent_outputs, .. }) => parent_outputs.as_slice(),
        _ => &[],
    };
    for (i, key) in parents.iter().chain(std::iter::once(output)).enumerate() {
        cells.insert(
            key.clone(),
            path.and_then(|p| p.get(i)).cloned().unwrap_or_default(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operation(policy: &str) -> Operation {
        serde_json::from_value(json!({
            "type":"llm","input":["摘要"],"output":"二级","connectionId":Uuid::nil(),
            "instructions":"","categories":[],"source":{"type":"linked_records",
              "tableId":Uuid::nil(),"fieldIds":[Uuid::nil(),Uuid::now_v7()],"parentOutputs":["一级"]},
            "onUnmatched":policy,"defaultPath":["交通","打车"]
        })).unwrap()
    }

    #[test]
    fn selects_only_existing_paths_and_applies_unmatched_policy() {
        let candidates = finish(vec![
            vec!["交通".into(), "打车".into()],
            vec!["餐饮".into(), "外卖".into()],
            vec!["交通".into(), "打车".into()],
        ])
        .unwrap();
        assert_eq!(candidates.paths().len(), 2);
        let mut cells = Cells::new();
        apply_choice(&operation("review"), &candidates, "1", &mut cells).unwrap();
        assert_eq!(cells["一级"], "交通");
        assert_eq!(cells["二级"], "打车");
        assert!(apply_choice(&operation("review"), &candidates, NONE, &mut cells).is_err());
        assert!(apply_choice(&operation("review"), &candidates, "3", &mut cells).is_err());
        apply_choice(&operation("empty"), &candidates, NONE, &mut cells).unwrap();
        assert_eq!(cells["一级"], "");
        assert_eq!(cells["二级"], "");
        apply_choice(&operation("default"), &candidates, NONE, &mut cells).unwrap();
        assert_eq!(cells["一级"], "交通");
        assert_eq!(cells["二级"], "打车");
        assert!(finish(vec![]).is_err());
    }

    #[test]
    fn model_only_sees_leaf_names_with_parents_as_tie_breaker() {
        let candidates = finish(vec![
            vec!["交通".into(), "打车".into()],
            vec!["餐饮".into(), "外卖".into()],
            vec!["交通".into(), "其他".into()],
            vec!["餐饮".into(), "其他".into()],
        ])
        .unwrap();
        // 候选按完整路径排序，同上级的挨在一起
        assert_eq!(
            candidates.labels(),
            ["交通/其他", "打车", "餐饮/其他", "外卖"].as_slice()
        );
        // 上级也同名时继续往上取，直到能区分为止
        let deep = finish(vec![
            vec!["A".into(), "其他".into(), "子项".into()],
            vec!["B".into(), "其他".into(), "子项".into()],
            vec!["A".into(), "其他".into(), "别的".into()],
        ])
        .unwrap();
        assert_eq!(
            deep.labels(),
            ["别的", "A/其他/子项", "B/其他/子项"].as_slice()
        );
        // 选中末级后按路径回填各层：模型返回「餐饮/外卖」的编号 4
        let mut cells = Cells::new();
        apply_choice(&operation("review"), &candidates, "4", &mut cells).unwrap();
        assert_eq!(cells["一级"], "餐饮");
        assert_eq!(cells["二级"], "外卖");
    }
}
