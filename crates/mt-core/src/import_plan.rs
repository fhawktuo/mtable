//! 可复用导入方案的配置与纯数据处理。模型调用和数据库写入由上层负责。
use std::collections::{BTreeMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Cells = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanConfig {
    pub table_id: Uuid,
    pub mappings: Vec<Mapping>,
    #[serde(default)]
    pub steps: Vec<ProcessingStep>,
    /// 每组字段为 AND，组之间为 OR。空数组表示每行新增。
    #[serde(default)]
    pub match_groups: Vec<Vec<Uuid>>,
    #[serde(default)]
    pub on_match: MatchAction,
    #[serde(default)]
    pub on_missing: MissingAction,
    #[serde(default)]
    pub update_fields: Vec<Uuid>,
    #[serde(default)]
    pub execution_mode: ExecutionMode,
    /// 关联目标不存在时，允许在写入事务中新增关联记录。
    #[serde(default)]
    pub create_linked_records: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mapping {
    pub source: String,
    pub field_id: Uuid,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatchAction {
    #[default]
    Skip,
    Update,
    Review,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissingAction {
    #[default]
    Create,
    Skip,
    Review,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Confirm,
    Automatic,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Conditions {
    /// false = 全部满足，true = 任一满足。对本组的 rules 和 groups 一起生效。
    #[serde(default)]
    pub any: bool,
    pub rules: Vec<Condition>,
    /// 嵌套的子分组，每组有自己的「全部 / 任一」。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Conditions>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Condition {
    pub field: String,
    pub op: ConditionOp,
    #[serde(default)]
    pub value: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConditionOp {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    Regex,
    Empty,
    NotEmpty,
    Greater,
    Less,
}

impl Condition {
    pub fn matches(&self, cells: &Cells) -> bool {
        let actual = cells.get(&self.field).map(String::as_str).unwrap_or("");
        match self.op {
            ConditionOp::Equals => actual == self.value,
            ConditionOp::NotEquals => actual != self.value,
            ConditionOp::Contains => actual.contains(&self.value),
            ConditionOp::NotContains => !actual.contains(&self.value),
            ConditionOp::StartsWith => actual.starts_with(&self.value),
            ConditionOp::Regex => Regex::new(&self.value).is_ok_and(|r| r.is_match(actual)),
            ConditionOp::Empty => actual.trim().is_empty(),
            ConditionOp::NotEmpty => !actual.trim().is_empty(),
            ConditionOp::Greater => actual
                .parse::<f64>()
                .ok()
                .zip(self.value.parse::<f64>().ok())
                .is_some_and(|(a, b)| a > b),
            ConditionOp::Less => actual
                .parse::<f64>()
                .ok()
                .zip(self.value.parse::<f64>().ok())
                .is_some_and(|(a, b)| a < b),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.field.trim().is_empty() || self.field.len() > 200 || self.value.len() > 2000 {
            return Err("条件字段或比较值不合法".into());
        }
        if self.op == ConditionOp::Regex {
            Regex::new(&self.value).map_err(|e| format!("正则表达式不合法：{e}"))?;
        }
        Ok(())
    }
}

impl ConditionOp {
    /// 条件的人话写法，用在错误提示里。
    pub fn label(self) -> &'static str {
        match self {
            ConditionOp::Equals => "等于",
            ConditionOp::NotEquals => "不等于",
            ConditionOp::Contains => "包含",
            ConditionOp::NotContains => "不包含",
            ConditionOp::StartsWith => "开头是",
            ConditionOp::Regex => "匹配正则",
            ConditionOp::Empty => "为空",
            ConditionOp::NotEmpty => "不为空",
            ConditionOp::Greater => "大于",
            ConditionOp::Less => "小于",
        }
    }
}

impl Condition {
    /// 「交易对方 包含 支付宝小荷包」；为空 / 不为空不带比较值。
    pub fn describe(&self) -> String {
        let value = self.value.trim();
        if matches!(self.op, ConditionOp::Empty | ConditionOp::NotEmpty) || value.is_empty() {
            format!("{} {}", self.field.trim(), self.op.label())
        } else {
            format!("{} {} {}", self.field.trim(), self.op.label(), value)
        }
    }
}

impl Conditions {
    /// 一条条件都没有（子分组也全空）。
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.groups.iter().all(Conditions::is_empty)
    }

    pub fn matches(&self, cells: &Cells) -> bool {
        if self.is_empty() {
            return true;
        }
        if self.any {
            self.rules.iter().any(|r| r.matches(cells))
                || self.groups.iter().any(|g| g.matches(cells))
        } else {
            self.rules.iter().all(|r| r.matches(cells))
                && self.groups.iter().all(|g| g.matches(cells))
        }
    }

    /// 这棵条件树里引用的全部字段，按出现顺序、不去重。
    pub fn fields(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_fields(&mut out);
        out
    }

    fn collect_fields(&self, out: &mut Vec<String>) {
        out.extend(self.rules.iter().map(|r| r.field.clone()));
        for g in &self.groups {
            g.collect_fields(out);
        }
    }

    /// 整棵树压成一句话：子分组加括号；顶层规则只列前 limit 条，其余用「等 N 条」带过。
    pub fn describe(&self, limit: usize) -> String {
        let mut parts: Vec<String> = self
            .rules
            .iter()
            .take(limit)
            .map(Condition::describe)
            .collect();
        for g in &self.groups {
            parts.push(format!("（{}）", g.describe(limit)));
        }
        let mut text = parts.join(if self.any { " 或 " } else { " 且 " });
        if self.rules.len() > limit {
            text.push_str(&format!(" 等 {} 条", self.rules.len()));
        }
        text
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_at(1, &mut 0)
    }

    fn validate_at(&self, depth: usize, total: &mut usize) -> Result<(), String> {
        if depth > MAX_CONDITION_DEPTH {
            return Err(format!("条件嵌套最多 {MAX_CONDITION_DEPTH} 层"));
        }
        if self.rules.len() > 50 {
            return Err("每组条件最多 50 条".into());
        }
        if self.groups.len() > 10 {
            return Err("每组最多 10 个子分组".into());
        }
        *total += self.rules.len();
        if *total > 200 {
            return Err("一组条件（含子分组）最多 200 条".into());
        }
        self.rules.iter().try_for_each(Condition::validate)?;
        for g in &self.groups {
            if g.is_empty() {
                return Err("子分组里至少加一个条件".into());
            }
            g.validate_at(depth + 1, total)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClassRule {
    pub conditions: Conditions,
    pub value: String,
}

/// 条件树的嵌套层数上限：顶层是第 1 层。
const MAX_CONDITION_DEPTH: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProcessingStep {
    pub id: String,
    #[serde(default)]
    pub when: Option<Conditions>,
    #[serde(flatten)]
    pub operation: Operation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Operation {
    Transform {
        input: Vec<String>,
        output: String,
        action: TransformAction,
        #[serde(default)]
        argument: String,
        #[serde(default)]
        replacement: String,
    },
    Rules {
        output: String,
        rules: Vec<ClassRule>,
        #[serde(default)]
        fallback: Option<String>,
    },
    Llm {
        input: Vec<String>,
        output: String,
        connection_id: Option<Uuid>,
        instructions: String,
        #[serde(default)]
        categories: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<CategorySource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_unmatched: Option<UnmatchedCategory>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        default_path: Vec<String>,
    },
}

/// 分类候选从运行时的表数据或字段选项读取。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum CategorySource {
    FieldValues {
        table_id: Uuid,
        field_id: Uuid,
    },
    SelectOptions {
        table_id: Uuid,
        field_id: Uuid,
    },
    LinkedRecords {
        table_id: Uuid,
        field_ids: Vec<Uuid>,
        parent_outputs: Vec<String>,
    },
}

impl CategorySource {
    pub fn table_id(&self) -> Uuid {
        match self {
            Self::FieldValues { table_id, .. }
            | Self::SelectOptions { table_id, .. }
            | Self::LinkedRecords { table_id, .. } => *table_id,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnmatchedCategory {
    Review,
    Empty,
    Default,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransformAction {
    Constant,
    Trim,
    Replace,
    Extract,
    Number,
    Date,
    Join,
}

impl Operation {
    pub fn output(&self) -> &str {
        match self {
            Self::Transform { output, .. }
            | Self::Rules { output, .. }
            | Self::Llm { output, .. } => output,
        }
    }
}

impl PlanConfig {
    /// 步骤执行前需要从文件取得的列。步骤输出可供后续步骤和映射使用。
    pub fn source_fields(&self) -> Vec<String> {
        let mut produced = HashSet::new();
        let mut sources = Vec::new();
        let mut add = |name: &str, produced: &HashSet<String>| {
            if !name.is_empty() && !produced.contains(name) && !sources.iter().any(|s| s == name) {
                sources.push(name.to_string());
            }
        };
        for step in &self.steps {
            if let Some(c) = &step.when {
                for field in c.fields() {
                    add(&field, &produced);
                }
            }
            match &step.operation {
                Operation::Transform { input, .. } | Operation::Llm { input, .. } => {
                    for field in input {
                        add(field, &produced);
                    }
                }
                Operation::Rules { rules, .. } => {
                    for rule in rules {
                        for field in rule.conditions.fields() {
                            add(&field, &produced);
                        }
                    }
                }
            }
            produced.insert(step.operation.output().to_string());
            if let Operation::Llm {
                source: Some(CategorySource::LinkedRecords { parent_outputs, .. }),
                ..
            } = &step.operation
            {
                produced.extend(parent_outputs.iter().cloned());
            }
        }
        for mapping in &self.mappings {
            add(&mapping.source, &produced);
        }
        sources
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.mappings.is_empty() || self.mappings.len() > 200 {
            return Err("请配置 1 至 200 个字段映射".into());
        }
        let mut fields = HashSet::new();
        for m in &self.mappings {
            if m.source.trim().is_empty() || m.source.len() > 200 || !fields.insert(m.field_id) {
                return Err("映射来源不能为空，目标字段不能重复".into());
            }
        }
        if self.steps.len() > 30 || self.match_groups.len() > 10 {
            return Err("处理步骤或匹配条件过多".into());
        }
        let mut ids = HashSet::new();
        for step in &self.steps {
            if step.id.trim().is_empty()
                || !ids.insert(&step.id)
                || step.operation.output().trim().is_empty()
                || step.operation.output().len() > 200
            {
                return Err("步骤标识和输出名称必须有效，步骤标识不能重复".into());
            }
            if let Some(c) = &step.when {
                c.validate()?;
            }
            match &step.operation {
                Operation::Transform {
                    input,
                    action,
                    argument,
                    ..
                } => {
                    if (*action == TransformAction::Constant && !input.is_empty())
                        || (*action != TransformAction::Constant
                            && (input.is_empty()
                                || (*action != TransformAction::Join && input.len() != 1)))
                        || input.iter().any(|s| s.trim().is_empty() || s.len() > 200)
                    {
                        return Err("转换步骤需要有效的输入字段".into());
                    }
                    if *action == TransformAction::Extract {
                        Regex::new(argument).map_err(|e| format!("正则表达式不合法：{e}"))?;
                    }
                    if *action == TransformAction::Replace && argument.is_empty() {
                        return Err("替换内容不能为空".into());
                    }
                }
                Operation::Rules { rules, .. } => {
                    if rules.is_empty() || rules.len() > 100 {
                        return Err("规则分类需要 1 至 100 条规则".into());
                    }
                    for r in rules {
                        if r.conditions.is_empty() || r.value.trim().is_empty() {
                            return Err("分类规则需要至少一个条件和有效的分类".into());
                        }
                        r.conditions.validate()?;
                    }
                }
                Operation::Llm {
                    input,
                    output,
                    connection_id,
                    instructions,
                    categories,
                    source,
                    on_unmatched,
                    default_path,
                    ..
                } => {
                    if connection_id.is_none() || input.is_empty() || instructions.len() > 8000 {
                        return Err("LLM 分类需要模型连接、输入字段和有效说明".into());
                    }
                    if source.is_none()
                        && (categories.is_empty()
                            || categories.len() > 100
                            || categories
                                .iter()
                                .any(|c| c.trim().is_empty() || c.len() > 200)
                            || categories.iter().collect::<HashSet<_>>().len() != categories.len())
                    {
                        return Err("LLM 分类需要不重复的有效类别".into());
                    }
                    let mut levels = 1;
                    if let Some(CategorySource::LinkedRecords {
                        field_ids,
                        parent_outputs,
                        ..
                    }) = source
                    {
                        levels = field_ids.len();
                        let outputs: HashSet<_> = parent_outputs
                            .iter()
                            .map(String::as_str)
                            .chain(std::iter::once(output.as_str()))
                            .collect();
                        if levels == 0
                            || levels > 5
                            || parent_outputs.len() + 1 != levels
                            || field_ids.iter().collect::<HashSet<_>>().len() != levels
                            || outputs.len() != levels
                            || parent_outputs
                                .iter()
                                .any(|s| s.trim().is_empty() || s.len() > 200)
                        {
                            return Err(
                                "请选择 1 至 5 个不同的分类层级，并填写不同的输出字段名".into()
                            );
                        }
                    }
                    if *on_unmatched == Some(UnmatchedCategory::Default)
                        && (default_path.len() != levels
                            || default_path
                                .iter()
                                .any(|s| s.trim().is_empty() || s.len() > 200))
                    {
                        return Err("请填写完整的默认分类路径".into());
                    }
                }
            }
        }
        for group in &self.match_groups {
            if group.is_empty() || group.len() > 10 || group.iter().any(|f| !fields.contains(f)) {
                return Err("匹配条件必须引用已映射字段".into());
            }
        }
        if self.on_match == MatchAction::Update
            && (self.match_groups.is_empty() || self.update_fields.is_empty())
        {
            return Err("更新已有记录前请选择匹配字段和允许更新的字段".into());
        }
        if self.update_fields.iter().any(|f| !fields.contains(f)) {
            return Err("更新字段必须在字段映射中".into());
        }
        Ok(())
    }
}

/// 执行本地步骤。LLM 步骤由调用方执行并将结果写回 cells。
pub fn apply_local(operation: &Operation, cells: &mut Cells) -> Result<(), String> {
    match operation {
        Operation::Transform {
            input,
            output,
            action,
            argument,
            replacement,
        } => {
            let values: Vec<&str> = input
                .iter()
                .map(|k| cells.get(k).map(String::as_str).unwrap_or(""))
                .collect();
            let first = values.first().copied().unwrap_or("");
            let result = match action {
                TransformAction::Constant => argument.clone(),
                TransformAction::Trim => first.trim().to_string(),
                TransformAction::Replace => first.replace(argument, replacement),
                TransformAction::Extract => {
                    let re = Regex::new(argument).map_err(|e| e.to_string())?;
                    re.captures(first)
                        .and_then(|c| c.get(1).or_else(|| c.get(0)))
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default()
                }
                TransformAction::Number => crate::import::parse_number(first)
                    .map(|(n, _)| n.to_string())
                    .ok_or_else(|| "无法解析数字".to_string())?,
                TransformAction::Date => crate::import::parse_date(first)
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .ok_or_else(|| "无法解析日期".to_string())?,
                TransformAction::Join => values.join(argument),
            };
            cells.insert(output.clone(), result);
        }
        Operation::Rules {
            output,
            rules,
            fallback,
        } => {
            let value = rules
                .iter()
                .find(|r| r.conditions.matches(cells))
                .map(|r| r.value.clone())
                .or_else(|| fallback.clone());
            if let Some(value) = value {
                cells.insert(output.clone(), value);
            }
        }
        Operation::Llm { .. } => return Err("LLM 步骤需要模型服务".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_all_step_types() {
        let raw = serde_json::json!({
            "tableId": Uuid::new_v4(),
            "mappings": [{"source":"分类","fieldId":Uuid::new_v4()}],
            "steps": [
                {"id":"trim","type":"transform","input":["摘要"],"output":"摘要","action":"trim"},
                {"id":"rules","type":"rules","output":"分类","rules":[{"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"}]},
                {"id":"ai","type":"llm","input":["摘要"],"output":"分类","connectionId":Uuid::new_v4(),"instructions":"分类","categories":["交通","餐饮"]}
            ]
        });
        let cfg: PlanConfig = serde_json::from_value(raw).unwrap();
        cfg.validate().unwrap();
        let again: PlanConfig =
            serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        assert_eq!(cfg, again);
    }

    #[test]
    fn rules_are_ordered_and_conditions_combine() {
        let mut cells = Cells::from([("摘要".into(), "滴滴出行".into())]);
        let conditions = Conditions {
            any: false,
            rules: vec![Condition {
                field: "摘要".into(),
                op: ConditionOp::Contains,
                value: "滴滴".into(),
            }],
            groups: vec![],
        };
        let op = Operation::Rules {
            output: "分类".into(),
            rules: vec![
                ClassRule {
                    conditions: conditions.clone(),
                    value: "交通".into(),
                },
                ClassRule {
                    conditions,
                    value: "其他".into(),
                },
            ],
            fallback: None,
        };
        apply_local(&op, &mut cells).unwrap();
        assert_eq!(cells["分类"], "交通");
    }

    #[test]
    fn nested_groups_combine_like_a_boolean_tree() {
        let rule = |field: &str, op: ConditionOp, value: &str| Condition {
            field: field.into(),
            op,
            value: value.into(),
        };
        // (金额 > 100 且 摘要 包含 滴滴) 或 摘要 包含 地铁
        let tree = Conditions {
            any: true,
            rules: vec![rule("摘要", ConditionOp::Contains, "地铁")],
            groups: vec![Conditions {
                any: false,
                rules: vec![
                    rule("金额", ConditionOp::Greater, "100"),
                    rule("摘要", ConditionOp::Contains, "滴滴"),
                ],
                groups: vec![],
            }],
        };
        tree.validate().unwrap();
        let cells = |amount: &str, summary: &str| {
            Cells::from([
                ("金额".into(), amount.into()),
                ("摘要".into(), summary.into()),
            ])
        };
        assert!(tree.matches(&cells("120", "滴滴出行")));
        assert!(!tree.matches(&cells("80", "滴滴出行")));
        assert!(tree.matches(&cells("80", "地铁")));
        assert!(!tree.matches(&cells("80", "公交")));
        assert_eq!(tree.fields(), ["摘要", "金额", "摘要"]);
    }

    #[test]
    fn nested_groups_validate_depth_and_empty_groups() {
        let rule = || Condition {
            field: "摘要".into(),
            op: ConditionOp::NotEmpty,
            value: String::new(),
        };
        let leaf = Conditions {
            any: false,
            rules: vec![rule()],
            groups: vec![],
        };
        let mut deep = leaf.clone();
        for _ in 0..4 {
            deep = Conditions {
                any: false,
                rules: vec![],
                groups: vec![deep],
            };
        }
        deep.validate().unwrap();
        let too_deep = Conditions {
            any: false,
            rules: vec![],
            groups: vec![deep],
        };
        assert_eq!(too_deep.validate(), Err("条件嵌套最多 5 层".into()));
        // 旧配置没有 groups 字段也要能读回来
        let legacy: Conditions = serde_json::from_value(
            serde_json::json!({"any": false, "rules": [{"field": "摘要", "op": "not_empty"}]}),
        )
        .unwrap();
        assert!(legacy.groups.is_empty());
        assert!(legacy.fields() == ["摘要"]);
        let empty_group = Conditions {
            any: true,
            rules: vec![rule()],
            groups: vec![Conditions {
                any: false,
                rules: vec![],
                groups: vec![],
            }],
        };
        assert_eq!(empty_group.validate(), Err("子分组里至少加一个条件".into()));
    }

    #[test]
    fn transform_extract_and_join() {
        let mut cells = Cells::from([("a".into(), "订单123".into()), ("b".into(), "完成".into())]);
        apply_local(
            &Operation::Transform {
                input: vec!["a".into()],
                output: "n".into(),
                action: TransformAction::Extract,
                argument: "(\\d+)".into(),
                replacement: String::new(),
            },
            &mut cells,
        )
        .unwrap();
        apply_local(
            &Operation::Transform {
                input: vec!["n".into(), "b".into()],
                output: "c".into(),
                action: TransformAction::Join,
                argument: "-".into(),
                replacement: String::new(),
            },
            &mut cells,
        )
        .unwrap();
        assert_eq!(cells["c"], "123-完成");
    }
}
