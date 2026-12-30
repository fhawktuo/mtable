//! 可组合的数据处理节点与导入节点。
use chrono_tz::Tz;
use mt_core::{
    AppError, ErrorCode,
    import::{self, ConvertCtx},
    import_plan::{
        Cells, Conditions, MatchAction, MissingAction, Operation, PlanConfig, ProcessingStep,
    },
    record::{TableSchema, normalize_write},
    scope::Scope,
    settings::ModelPolicy,
};
use mt_db::{
    Pools,
    capture::WriteCtx,
    import_plans::{self as db, ExpectedMatch},
    imports::PlannedLink,
    tables,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

const MAX_ROWS: usize = 20_000;

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
}

/// 某一行在哪个节点、哪一步出了什么错。是 errors 映射的值；旧检查点里是纯字符串（不知道节点）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowIssue {
    /// 出错节点的 key 与名称
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub step_name: Option<String>,
    /// 出错那一步要写的列
    #[serde(default)]
    pub column: String,
    pub message: String,
}

impl RowIssue {
    /// 给人看的全文：节点「收入账户」(p6)：规则未命中……
    pub fn text(&self) -> String {
        let mut out = String::new();
        if !self.step.is_empty() {
            match self.step_name.as_deref() {
                // 没起名（或名字就是 key）就不重复写一遍
                Some(name) if name != self.step => {
                    out.push_str(&format!("节点「{name}」({})：", self.step))
                }
                _ => out.push_str(&format!("节点「{}」：", self.step)),
            }
        }
        out.push_str(&self.message);
        out
    }

    pub fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::String(s) => Some(Self {
                step: String::new(),
                step_name: None,
                column: String::new(),
                message: s.clone(),
            }),
            Value::Object(_) => serde_json::from_value(v.clone()).ok(),
            _ => None,
        }
    }
}

/// 把上游节点传来的 errors（对象）读成行号 → 问题；不是对象就当没有。
fn parse_errors(v: &Value) -> BTreeMap<String, RowIssue> {
    v.as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| RowIssue::from_value(v).map(|i| (k.clone(), i)))
                .collect()
        })
        .unwrap_or_default()
}

/// 规则分类要求每行都有结果：没命中规则、兜底又为空，就是一次要人来看的失败。
fn rules_missed(operation: &Operation) -> Option<AppError> {
    let Operation::Rules { rules, .. } = operation else {
        return None;
    };
    let hint = "可在节点里填写「未命中时的分类」，或打开「仅在条件满足时执行」让不需要的行留空";
    let message = match rules.len() {
        0 => format!("没有任何分类规则，「未命中时的分类」也为空。{hint}"),
        1 => format!(
            "规则未命中：「{}」不成立，「未命中时的分类」也为空。{hint}",
            rules[0].conditions.describe(3)
        ),
        n => format!(
            "规则未命中：{n} 条规则都不满足（{}），「未命中时的分类」也为空。{hint}",
            rules
                .iter()
                .take(3)
                .map(|r| r.conditions.describe(2))
                .collect::<Vec<_>>()
                .join("；")
        ),
    };
    Some(invalid(message))
}

pub fn rows(input: Value) -> Result<Vec<Cells>, AppError> {
    let array = input
        .as_array()
        .ok_or_else(|| invalid("节点输入须为行数据"))?;
    if array.len() > MAX_ROWS {
        return Err(invalid("单次处理最多 20000 行"));
    }
    array
        .iter()
        .map(|row| {
            let obj = row.as_object().ok_or_else(|| invalid("行数据须为对象"))?;
            Ok(obj
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        match v {
                            Value::Null => String::new(),
                            Value::String(s) => s.clone(),
                            _ => v.to_string(),
                        },
                    )
                })
                .collect())
        })
        .collect()
}

/// 保留待核对行，并在过滤后按新行号传递上游错误。
pub fn filter_rows(
    input: Value,
    errors: Option<Value>,
    conditions: &Conditions,
) -> Result<Value, AppError> {
    let rows = rows(input)?;
    let errors = errors
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut result = Vec::new();
    let mut next_errors = serde_json::Map::new();
    for (i, row) in rows.into_iter().enumerate() {
        let error = errors.get(&(i + 1).to_string());
        if error.is_some() || conditions.matches(&row) {
            result.push(row);
            if let Some(error) = error {
                next_errors.insert(result.len().to_string(), error.clone());
            }
        }
    }
    Ok(json!({"count":result.len(),"rows":result,"errors":next_errors}))
}

/// 批内关联以操作前的行快照建索引。重复来源键标记为歧义，不任取第一行。
pub fn match_rows(
    input: Value,
    previous: Option<Value>,
    source: Option<Value>,
    cfg: &mt_core::automation::RowMatch,
    step: &str,
) -> Result<Value, AppError> {
    let input = rows(input)?;
    let external = source.map(rows).transpose()?;
    let errors = previous.as_ref().map(parse_errors).unwrap_or_default();
    let key = |r: &Cells, cols: &[String]| -> Option<Vec<String>> {
        cols.iter()
            .map(|c| {
                let v = r.get(c)?.trim();
                (!v.is_empty()).then(|| v.to_owned())
            })
            .collect()
    };
    let join = !cfg.mappings.is_empty();
    let mut index = std::collections::HashMap::new();
    if join || external.is_some() {
        for (i, r) in external.as_ref().unwrap_or(&input).iter().enumerate() {
            if external.is_none() && errors.contains_key(&(i + 1).to_string())
                || cfg.candidates.as_ref().is_some_and(|c| !c.matches(r))
            {
                continue;
            }
            if let Some(k) = key(r, &cfg.source_keys) {
                index.entry(k).and_modify(|v| *v = None).or_insert(Some(i));
            }
        }
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let mut issues = BTreeMap::new();
    let mut skipped = 0;
    let mut matched = 0;
    let mut bytes = 0usize;
    for (i, row) in input.iter().enumerate() {
        let mut r = row.clone();
        let mut issue = errors.get(&(i + 1).to_string()).cloned();
        let error = |msg: &str| {
            Some(RowIssue {
                step: step.into(),
                step_name: None,
                column: cfg.keys.join("、"),
                message: msg.into(),
            })
        };
        if issue.is_none() && cfg.when.as_ref().is_none_or(|c| c.matches(row)) {
            match key(row, &cfg.keys) {
                None => issue = error("匹配列为空，请核对"),
                Some(k) if !join => {
                    if index.contains_key(&k) || !seen.insert(k) {
                        skipped += 1;
                        continue;
                    }
                }
                Some(k) => match index.get(&k) {
                    Some(Some(j)) => {
                        let src = &external.as_ref().unwrap_or(&input)[*j];
                        for m in &cfg.mappings {
                            let v = src.get(&m.source).map(String::as_str).unwrap_or_default();
                            bytes += v.len() + m.output.len();
                            if bytes > 32 * 1024 * 1024 {
                                return Err(invalid("关联输出超过 32 MB，请分批处理"));
                            }
                            r.insert(m.output.clone(), v.to_owned());
                        }
                        matched += 1;
                    }
                    Some(None) => issue = error("关联到多行，请核对"),
                    None if cfg.review_missing => issue = error("未找到关联行，请核对"),
                    None => {}
                },
            }
        }
        result.push(r);
        if let Some(e) = issue {
            issues.insert(result.len().to_string(), e);
        }
    }
    Ok(
        json!({"count":result.len(),"rows":result,"errors":issues,"skipped":skipped,"matched":matched}),
    )
}

/// 仅从流中的行移除列，保留行号和上游错误。
pub fn drop_columns(
    input: Value,
    errors: Option<Value>,
    columns: &[String],
) -> Result<Value, AppError> {
    let mut rows = rows(input)?;
    for row in &mut rows {
        for column in columns {
            row.remove(column);
        }
    }
    Ok(json!({"count":rows.len(),"rows":rows,"errors":errors.unwrap_or_else(|| json!({}))}))
}

/// 一个节点里的多个操作按顺序执行；后一个操作可以直接用前一个的输出列。
/// 某一步出错的行记下是哪个节点、哪一步、为什么，后面的操作照常执行（出错的那列留空），
/// 同一行只保留第一个错误。node_key / node_name 是承载这些操作的节点。
#[allow(clippy::too_many_arguments)]
pub async fn process_many(
    pools: &Pools,
    input: Value,
    previous_errors: Option<Value>,
    steps: &[ProcessingStep],
    node_key: &str,
    node_name: &str,
    call: &crate::models::CallContext,
    policy: ModelPolicy,
) -> Result<Value, AppError> {
    let mut rows = rows(input)?;
    let mut errors: BTreeMap<String, RowIssue> = previous_errors
        .as_ref()
        .map(parse_errors)
        .unwrap_or_default();
    let mut calls = 0usize;
    for step in steps {
        let candidates = match &step.operation {
            Operation::Llm {
                source: Some(source),
                ..
            } => Some(crate::categories::prepare(pools, source).await?),
            _ => None,
        };
        for (i, cells) in rows.iter_mut().enumerate() {
            let number = (i + 1).to_string();
            if step.when.as_ref().is_some_and(|c| !c.matches(cells)) {
                continue;
            }
            let output = step.operation.output().to_owned();
            let result = match &step.operation {
                Operation::Llm { .. } => {
                    async {
                        calls += 1;
                        if calls > 2000 {
                            return Err(invalid("已达到模型调用上限"));
                        }
                        crate::categories::classify(
                            pools,
                            &step.operation,
                            cells,
                            candidates.as_ref(),
                            &call.for_row(i, &output),
                            policy,
                        )
                        .await
                    }
                    .await
                }
                Operation::Rules { .. } => {
                    import_plan_apply(&step.operation, cells).and_then(|()| {
                        // 规则命中或兜底有值才算有结果
                        if cells.get(&output).is_some_and(|s| !s.trim().is_empty()) {
                            return Ok(());
                        }
                        rules_missed(&step.operation).map_or(Ok(()), Err)
                    })
                }
                op => import_plan_apply(op, cells),
            };
            if let Err(e) = result {
                cells.entry(output.clone()).or_default();
                errors.entry(number).or_insert(RowIssue {
                    step: node_key.into(),
                    step_name: (node_name != node_key).then(|| node_name.to_owned()),
                    column: output,
                    message: e.message,
                });
            }
        }
    }
    Ok(json!({"count":rows.len(),"rows":rows,"errors":errors}))
}

pub async fn process(
    pools: &Pools,
    input: Value,
    previous_errors: Option<Value>,
    step: &ProcessingStep,
    node_key: &str,
    node_name: &str,
    policy: ModelPolicy,
) -> Result<Value, AppError> {
    process_many(
        pools,
        input,
        previous_errors,
        std::slice::from_ref(step),
        node_key,
        node_name,
        &crate::models::CallContext::default(),
        policy,
    )
    .await
}

fn import_plan_apply(op: &Operation, cells: &mut Cells) -> Result<(), AppError> {
    mt_core::import_plan::apply_local(op, cells).map_err(invalid)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowRow {
    pub number: usize,
    pub cells: Cells,
    pub data: Value,
    pub match_data: Value,
    pub expected: Option<ExpectedMatch>,
    pub before: Option<Value>,
    pub action: String,
    pub status: String,
    pub reason: Option<String>,
    /// 手动跳过前的状态。其他行写入冲突导致重新核对时，检查点仍需支持撤销跳过。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Value>,
    /// 上游处理节点记下的问题（哪个节点、哪一步、为什么）；导入阶段产生的问题只写 reason
    #[serde(default)]
    pub issue: Option<RowIssue>,
    pub planned_links: Vec<PlannedLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_signature: Option<String>,
}

fn signatures(plan: &PlanConfig, data: &Value) -> Vec<String> {
    plan.match_groups
        .iter()
        .enumerate()
        .filter_map(|(i, group)| {
            let values: Option<Vec<Value>> = group
                .iter()
                .map(|id| {
                    let v = data.get(id.to_string())?;
                    if v.is_null() {
                        None
                    } else if let Some(s) = v.as_str() {
                        (!s.trim().is_empty()).then(|| json!(s.trim().to_lowercase()))
                    } else {
                        Some(v.clone())
                    }
                })
                .collect();
            values.map(|v| format!("{i}:{}", json!(v)))
        })
        .collect()
}

pub fn conflicts(plan: &PlanConfig, row: &FlowRow, others: &[FlowRow]) -> bool {
    let keys: HashSet<_> = signatures(plan, &row.match_data).into_iter().collect();
    others
        .iter()
        .filter(|other| other.number != row.number && other.status != "skip")
        .any(|other| {
            signatures(plan, &other.match_data)
                .iter()
                .any(|key| keys.contains(key))
        })
}

fn scopes(schema: &TableSchema) -> BTreeMap<Uuid, Scope> {
    schema
        .fields
        .iter()
        .filter_map(|f| f.link_options().map(|(id, _, _)| (id, Scope::all())))
        .collect()
}

async fn prepare_row(
    pools: &Pools,
    schema: &TableSchema,
    plan: &PlanConfig,
    cells: Cells,
    number: usize,
    tz: Tz,
) -> Result<FlowRow, AppError> {
    let mut patch = serde_json::Map::new();
    let ctx = ConvertCtx {
        time_zone: tz,
        excel_dates: true,
        new_choices: false,
    };
    for m in &plan.mappings {
        let f = schema
            .get(m.field_id)
            .ok_or_else(|| invalid("映射字段已删除"))?;
        let raw = cells.get(&m.source).map(String::as_str);
        if f.ty.is_link() {
            if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                patch.insert(m.field_id.to_string(), json!(s));
            }
        } else if let Some(v) = import::convert(f, raw, &ctx)
            .map_err(|e| invalid(format!("{}：{e}", f.name)))?
            .value
        {
            patch.insert(m.field_id.to_string(), v);
        }
    }
    let mut data = Value::Object(patch);
    let matches = db::matches(pools, schema, &plan.match_groups, &data, &Scope::all(), tz).await?;
    let (action, status, reason) = match matches.len() {
        0 => match plan.on_missing {
            MissingAction::Create => ("create", "ready", None),
            MissingAction::Skip => ("skip", "skip", Some("未匹配，按策略跳过".into())),
            MissingAction::Review => ("review", "review", Some("未匹配，请核对".into())),
        },
        1 => match plan.on_match {
            MatchAction::Update => ("update", "ready", None),
            MatchAction::Skip => ("skip", "skip", Some("已匹配，按策略跳过".into())),
            MatchAction::Review => ("review", "review", Some("已匹配，请核对".into())),
        },
        _ => ("review", "review", Some("匹配到多条记录".into())),
    };
    let (planned_links, link_signature) = mt_db::imports::preview_plan_links(
        pools,
        schema,
        plan,
        &mut data,
        if action == "update" {
            Some(&matches[0].data)
        } else {
            None
        },
        &scopes(schema),
        tz,
    )
    .await?;
    if action == "create" {
        normalize_write(schema, &data, None)?;
    }
    let match_data = data.clone();
    if action == "update"
        && let Some(obj) = data.as_object_mut()
    {
        obj.retain(|k, _| Uuid::parse_str(k).is_ok_and(|id| plan.update_fields.contains(&id)));
    }
    let expected = if matches.len() == 1 {
        Some(ExpectedMatch {
            id: matches[0].id,
            version: matches[0].version,
        })
    } else {
        None
    };
    let before = if matches.len() == 1 {
        Some(matches[0].data.clone())
    } else {
        None
    };
    Ok(FlowRow {
        number,
        cells,
        data,
        match_data,
        expected,
        before,
        action: action.into(),
        status: status.into(),
        reason,
        restore: None,
        issue: None,
        planned_links,
        link_signature,
    })
}

pub async fn preview(
    pools: &Pools,
    input: Value,
    plan: &PlanConfig,
    tz: Tz,
) -> Result<Vec<FlowRow>, AppError> {
    let schema = tables::load_schema(&pools.meta, plan.table_id).await?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (i, cells) in rows(input)?.into_iter().enumerate() {
        let number = i + 1;
        let mut row = match prepare_row(pools, &schema, plan, cells.clone(), number, tz).await {
            Ok(r) => r,
            Err(e) => FlowRow {
                number,
                cells,
                data: json!({}),
                match_data: json!({}),
                expected: None,
                before: None,
                action: "review".into(),
                status: "review".into(),
                reason: Some(e.message),
                restore: None,
                issue: None,
                planned_links: vec![],
                link_signature: None,
            },
        };
        let keys = signatures(plan, &row.match_data);
        if keys.iter().any(|k| seen.contains(k)) {
            row.status = "review".into();
            row.action = "review".into();
            row.reason = Some("文件内匹配键重复".into());
        }
        seen.extend(keys);
        out.push(row);
    }
    Ok(out)
}

pub async fn write(
    pools: &Pools,
    plan: &PlanConfig,
    rows: &mut [FlowRow],
    run: Uuid,
    step_index: usize,
    ctx: WriteCtx,
    tz: Tz,
) -> Result<(), AppError> {
    if rows.iter().any(|r| r.status == "review") {
        return Err(invalid("请先处理所有待核对行"));
    }
    let schema = tables::load_schema(&pools.meta, plan.table_id).await?;
    let scope = Scope::all();
    let scopes = scopes(&schema);
    for row in rows.iter_mut().filter(|r| r.status == "ready") {
        let links = Some(mt_db::imports::PlanLinkApply {
            plan,
            cells: &row.cells,
            planned: &row.planned_links,
            scopes: &scopes,
            signature: row.link_signature.as_deref(),
        });
        let expected = if row.action == "update" {
            row.expected.as_ref()
        } else {
            None
        };
        let line = (step_index as i64) * 1_000_000 + row.number as i64;
        match db::apply(
            pools,
            db::Apply {
                run_id: run,
                line,
                schema: &schema,
                groups: &plan.match_groups,
                data: &row.data,
                match_data: &row.match_data,
                expected,
                scope: &scope,
                ctx: ctx.clone(),
                link_apply: links,
            },
            tz,
        )
        .await
        {
            Ok(id) => {
                row.status = if row.action == "update" {
                    "updated"
                } else {
                    "created"
                }
                .into();
                row.reason = Some(id.to_string());
            }
            Err(e) => {
                row.status = "review".into();
                row.reason = Some(e.message);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod row_tests {
    use super::*;

    #[test]
    fn composite_keys_and_review_rows_survive_dedup() {
        let cfg =
            serde_json::from_value(json!({"input":"{{trigger.rows}}","keys":["a","b"]})).unwrap();
        let result = match_rows(json!([{"a":"1","b":"23"},{"a":"1 ","b":"23"},{"a":"12","b":"3"},{"a":"1","b":"23"},{"a":" ","b":"0"}]),Some(json!({"4":"上游错误"})),None,&cfg,"unique").unwrap();
        assert_eq!(result["skipped"], 1);
        assert_eq!(result["count"], 4);
        assert_eq!(result["errors"]["3"]["message"], "上游错误");
        assert_eq!(result["errors"]["4"]["message"], "匹配列为空，请核对");
    }

    #[test]
    fn refunds_only_read_unique_originals_in_any_order() {
        let cfg = serde_json::from_value(
            json!({"input":"{{trigger.rows}}","keys":["id"],"sourceKeys":["id"],
            "when":{"rules":[{"field":"kind","op":"equals","value":"refund"}]},
            "candidates":{"rules":[{"field":"kind","op":"equals","value":"sale"}]},
            "mappings":[{"source":"name","output":"original"}],"reviewMissing":true}),
        )
        .unwrap();
        let result = match_rows(json!([{"id":"a","kind":"refund"},{"id":"a","kind":"sale","name":"A"},
            {"id":"b","kind":"sale"},{"id":"b","kind":"sale"},{"id":"b","kind":"refund"},{"id":"c","kind":"refund"}]),None,None,&cfg,"join").unwrap();
        assert_eq!(result["rows"][0]["original"], "A");
        assert_eq!(result["matched"], 1);
        assert_eq!(result["errors"]["5"]["message"], "关联到多行，请核对");
        assert_eq!(result["errors"]["6"]["message"], "未找到关联行，请核对");
    }

    #[test]
    fn filters_rows_and_reindexes_errors_before_dropping_columns() {
        let conditions: Conditions = serde_json::from_value(json!({
            "any":false,"rules":[{"field":"金额","op":"greater","value":"100"}]
        }))
        .unwrap();
        let filtered = filter_rows(
            json!([{"金额":"20","备注":"甲"},{"金额":"150","备注":"乙"},{"金额":"10","备注":"丙"}]),
            Some(json!({"3":"需要核对"})),
            &conditions,
        )
        .unwrap();
        assert_eq!(filtered["count"], 2);
        assert_eq!(filtered["errors"], json!({"2":"需要核对"}));
        let dropped = drop_columns(
            filtered["rows"].clone(),
            Some(filtered["errors"].clone()),
            &["备注".into()],
        )
        .unwrap();
        assert_eq!(dropped["rows"], json!([{"金额":"150"},{"金额":"10"}]));
        assert_eq!(dropped["errors"], json!({"2":"需要核对"}));
    }

    #[test]
    fn rules_without_fallback_explain_which_rule_missed() {
        let missed = rules_missed(&serde_json::from_value(json!({
            "type":"rules","output":"收入账户","rules":[
                {"conditions":{"any":false,"rules":[{"field":"交易对方","op":"contains","value":"支付宝小荷包"}]},"value":"支付宝荷包"}
            ]
        })).unwrap()).unwrap();
        assert!(
            missed
                .message
                .contains("规则未命中：「交易对方 包含 支付宝小荷包」不成立"),
            "{}",
            missed.message
        );
        assert!(missed.message.contains("未命中时的分类"));
        let with_fallback = serde_json::from_value(json!({
            "type":"rules","output":"收入账户","fallback":"","rules":[]
        }))
        .unwrap();
        assert!(
            rules_missed(&with_fallback)
                .unwrap()
                .message
                .starts_with("没有任何分类规则")
        );
    }

    #[test]
    fn row_issue_text_names_the_node_and_accepts_legacy_strings() {
        let issue = RowIssue::from_value(
            &json!({"step":"p6","stepName":"收入账户","column":"收入账户","message":"规则未命中"}),
        )
        .unwrap();
        assert_eq!(issue.text(), "节点「收入账户」(p6)：规则未命中");
        let nameless = RowIssue::from_value(&json!({"step":"p6","message":"x"})).unwrap();
        assert_eq!(nameless.text(), "节点「p6」：x");
        let legacy = RowIssue::from_value(&json!("需要核对")).unwrap();
        assert_eq!(legacy.text(), "需要核对");
        assert_eq!(legacy.step, "");
        assert!(RowIssue::from_value(&Value::Null).is_none());
    }
}
