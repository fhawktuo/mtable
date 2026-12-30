//! Base / 表 / 视图：对外的资源形状与入参（接口合同 §1、§2.1–§2.4）。
//!
//! 校验规则：
//! - 名称 1–255 字、裁掉首尾空白；同一空间内 Base 不重名、同一 Base 内表不重名（重名由库上唯一索引兜底成 409）。
//! - icon 是 emoji 或空串；color 是调色板键或空串。PATCH 里传 null = 清空。
//! - 视图配置里引用的字段 id 必须属于这张表；主字段不可隐藏；列顺序只列可见字段。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use serde_json::{Map, Value};

use crate::error::AppError;
use crate::field::{FieldDef, FieldInput, FieldType, clean_name, invalid, is_palette_key};
use crate::query::{FilterGroup, FilterNode, Maybe, SortItem};
use crate::record::TableSchema;
use crate::role::Role;
use crate::stats::{AggFn, GroupBy, is_date_like};

fn apply(m: Maybe<String>) -> Option<String> {
    match m {
        // 没传 = 保持原值，由调用方填回
        Maybe::Skip => None,
        Maybe::Set(v) => Some(v.unwrap_or_default()).filter(|s| !s.is_empty()),
    }
}

fn clean_icon(raw: Option<String>) -> Result<String, AppError> {
    match raw {
        None => Ok(String::new()),
        Some(s) if s.trim().is_empty() => Ok(String::new()),
        Some(s) => {
            let s = s.trim().to_string();
            if s.chars().count() > 16 {
                return Err(invalid("icon", "最多 16 个字符"));
            }
            Ok(s)
        }
    }
}

fn clean_color(raw: Option<String>) -> Result<String, AppError> {
    match raw {
        None => Ok(String::new()),
        Some(s) if s.trim().is_empty() => Ok(String::new()),
        Some(s) => {
            let s = s.trim().to_string();
            if !is_palette_key(&s) {
                return Err(invalid("color", format!("不在调色板里：{s}")));
            }
            Ok(s)
        }
    }
}

// ───────────── Base ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Base {
    pub id: Uuid,
    pub name: String,
    pub icon: String,
    pub color: String,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateBase {
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

impl CreateBase {
    pub fn validate(self) -> Result<Self, AppError> {
        Ok(Self {
            name: clean_name(&self.name, "name")?,
            icon: Some(clean_icon(self.icon)?).filter(|s| !s.is_empty()),
            color: Some(clean_color(self.color)?).filter(|s| !s.is_empty()),
        })
    }
}

/// 没传 = 不改；传 null = 清空。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchBase {
    #[serde(default)]
    pub name: Maybe<String>,
    #[serde(default)]
    pub icon: Maybe<String>,
    #[serde(default)]
    pub color: Maybe<String>,
}

impl PatchBase {
    /// 返回 (name, icon, color) 的新值。跳过的键原样带回。
    pub fn apply(self, current: &Base) -> Result<(String, String, String), AppError> {
        let name = match self.name {
            Maybe::Skip => current.name.clone(),
            Maybe::Set(v) => clean_name(v.as_deref().unwrap_or_default(), "name")?,
        };
        let icon = match self.icon {
            Maybe::Skip => current.icon.clone(),
            Maybe::Set(_) => clean_icon(apply(self.icon))?,
        };
        let color = match self.color {
            Maybe::Skip => current.color.clone(),
            Maybe::Set(_) => clean_color(apply(self.color))?,
        };
        Ok((name, icon, color))
    }
}

// ───────────── Table ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub primary_field_id: Uuid,
    pub position: i64,
    pub fields: Vec<FieldDef>,
    pub views: Vec<View>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

impl Table {
    pub fn schema(&self) -> TableSchema {
        TableSchema::new(self.id, self.fields.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTable {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// 主字段名，默认「标题」。
    #[serde(default)]
    pub primary_field_name: Option<String>,
    /// 主字段类型，默认单行文本；当前也支持自动编号。
    #[serde(default = "default_primary_field_type")]
    pub primary_field_type: FieldType,
    #[serde(default)]
    pub fields: Vec<FieldInput>,
}

fn default_primary_field_type() -> FieldType {
    FieldType::SingleLineText
}

impl CreateTable {
    pub fn validate(self) -> Result<Self, AppError> {
        let name = clean_name(&self.name, "name")?;
        let description = crate::field::clean_description(self.description)?;
        let primary_field_name = match self.primary_field_name {
            Some(s) => Some(clean_name(&s, "primaryFieldName")?),
            None => None,
        };
        if !self.primary_field_type.can_be_primary() {
            return Err(invalid(
                "primaryFieldType",
                "主字段只能是单行文本或自动编号",
            ));
        }
        if self.fields.len() > 200 {
            return Err(invalid("fields", "一张表最多 200 个字段"));
        }
        let mut auto_number_count = if self.primary_field_type == FieldType::AutoNumber {
            1
        } else {
            0
        };
        for (i, field) in self.fields.iter().enumerate() {
            match field.ty {
                Some(FieldType::AutoNumber) => auto_number_count += 1,
                Some(
                    FieldType::Button
                    | FieldType::Link
                    | FieldType::Rollup
                    | FieldType::ConditionalRollup,
                ) => {
                    return Err(invalid(
                        &format!("fields[{i}].type"),
                        "按钮、关联和汇总字段需要先建表，再在字段设置里完成配置",
                    ));
                }
                _ => {}
            }
        }
        if auto_number_count > 1 {
            return Err(invalid("fields", "每张表最多一个自动编号字段（含主字段）"));
        }
        Ok(Self {
            name,
            description,
            primary_field_name,
            primary_field_type: self.primary_field_type,
            fields: self.fields,
        })
    }

    pub fn primary_field_name_or_default(&self) -> String {
        self.primary_field_name
            .clone()
            .unwrap_or_else(|| "标题".to_string())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchTable {
    #[serde(default)]
    pub name: Maybe<String>,
    #[serde(default)]
    pub description: Maybe<String>,
}

impl PatchTable {
    /// 返回 (name, description) 的新值。
    pub fn apply(
        self,
        name: &str,
        description: Option<&str>,
    ) -> Result<(String, Option<String>), AppError> {
        let new_name = match self.name {
            Maybe::Skip => name.to_string(),
            Maybe::Set(v) => clean_name(v.as_deref().unwrap_or_default(), "name")?,
        };
        let new_description = match self.description {
            Maybe::Skip => description.map(str::to_string),
            Maybe::Set(v) => crate::field::clean_description(v)?,
        };
        Ok((new_name, new_description))
    }
}

// ───────────── View ─────────────

/// 视图种类（合同 §2.1）。建视图时定下，之后不能改；存库、传输都是小写。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    Grid,
    Kanban,
    Gallery,
    Calendar,
    Gantt,
    Form,
}

impl ViewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewKind::Grid => "grid",
            ViewKind::Kanban => "kanban",
            ViewKind::Gallery => "gallery",
            ViewKind::Calendar => "calendar",
            ViewKind::Gantt => "gantt",
            ViewKind::Form => "form",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            ViewKind::Grid,
            ViewKind::Kanban,
            ViewKind::Gallery,
            ViewKind::Calendar,
            ViewKind::Gantt,
            ViewKind::Form,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }

    /// 这种视图的 config 认哪些键（合同 §1.1）。别的键 → 400。
    pub fn config_keys(self) -> &'static [&'static str] {
        match self {
            ViewKind::Grid => &[
                "filter",
                "sort",
                "fieldOrder",
                "hiddenFieldIds",
                "columnWidth",
                "rowHeight",
                "groupOrder",
                "groupFieldId",
                "summaries",
            ],
            ViewKind::Kanban => &[
                "filter",
                "sort",
                "groupFieldId",
                "cardFieldIds",
                "stackFieldId",
                "stackFn",
                "hideEmptyStacks",
            ],
            ViewKind::Gallery => &["filter", "sort", "coverFieldId", "cardFieldIds"],
            ViewKind::Calendar => &[
                "filter",
                "sort",
                "startFieldId",
                "endFieldId",
                "displayFieldId",
                "titleFieldIds",
                "titleSeparator",
                "dailySummaries",
            ],
            ViewKind::Gantt => &[
                "filter",
                "sort",
                "startFieldId",
                "endFieldId",
                "displayFieldId",
                "titleFieldIds",
                "titleSeparator",
                "includeWeekends",
                "predecessorFieldId",
            ],
            ViewKind::Form => &["filter", "sort", "form"],
        }
    }
}

/// 网格行高的三档（px）。
pub const ROW_HEIGHTS: [i64; 3] = [36, 56, 88];
/// 看板卡片上最多显示几个字段（主字段不算）。
pub const MAX_CARD_FIELDS: usize = 10;
pub const MAX_EVENT_TITLE_FIELDS: usize = 10;
pub const MAX_DAILY_SUMMARIES: usize = 5;
pub const MAX_VIEW_NAME: usize = 100;

/// 日历每天的统计。count 统计记录数，其余函数统计字段的非空数值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DailySummaryFn {
    Count,
    Sum,
    Avg,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DailySummary {
    #[serde(default)]
    pub field_id: Option<Uuid>,
    #[serde(rename = "fn")]
    pub func: DailySummaryFn,
}

/// 包括结果为数字的公式、汇总和条件汇总。
pub fn is_numeric_summary_field(f: &FieldDef) -> bool {
    AggFn::Sum.applies_to_field(f)
        || matches!(
            f.options,
            crate::field::FieldOptions::Formula {
                result_type: crate::formula::FormulaType::Number,
                ..
            }
        )
}

/// 表单里的一个字段（合同 §1.3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormField {
    pub field_id: Uuid,
    /// 为 null 时用字段自己的名字。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 为 null 时用字段自己的描述。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// 对字段必填性的覆盖：只能收紧，不能放宽。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

pub const MAX_FORM_TITLE: usize = 200;
pub const MAX_FORM_DESCRIPTION: usize = 2000;
pub const MAX_FORM_MESSAGE: usize = 500;
pub const MAX_FORM_LABEL: usize = 100;
pub const MAX_FORM_HELP: usize = 500;
/// 跳转地址最长字符数（X2）。
pub const MAX_FORM_REDIRECT_URL: usize = 2048;
/// 提交时额外通知的成员上限（X2）。
pub const MAX_FORM_NOTIFY_MEMBERS: usize = 20;

/// 表单视图的配置（合同 §1.3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormConfig {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 顺序就是填写顺序。
    #[serde(default)]
    pub fields: Vec<FormField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_message: Option<String>,
    #[serde(default)]
    pub submit_another: bool,
    #[serde(default)]
    pub closed: bool,
    /// 截止时间（RFC3339）；过期后停止提交，但不改动手动 closed 状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// 品牌图（X2）：表单专属资源，只认本表上传的图片，公开读取经表单 token 校验归属。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_asset_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_asset_id: Option<Uuid>,
    /// 提交成功后的跳转地址：站内路径（以 / 开头）或管理员允许名单内的 HTTPS 域名（X2）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_url: Option<String>,
    /// 回执邮箱字段：必须是表单里的邮箱格式单行文本字段（X2）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_email_field_id: Option<Uuid>,
    /// 提交时额外通知的成员（站内通知，与发给访客的回执分开，X2）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notify_member_ids: Vec<Uuid>,
}

impl FormConfig {
    /// 现在还收不收提交。
    pub fn is_open(&self, now: DateTime<Utc>) -> bool {
        if self.closed {
            return false;
        }
        match &self.expires_at {
            None => true,
            Some(s) => crate::time::parse(s).is_some_and(|t| t > now),
        }
    }

    pub fn field(&self, id: Uuid) -> Option<&FormField> {
        self.fields.iter().find(|x| x.field_id == id)
    }

    /// 这个字段在表单里是不是必填：字段本身的必填约束与表单约束取并集。
    pub fn required_for(&self, f: &FieldDef) -> bool {
        f.is_required || self.field(f.id).and_then(|x| x.required).unwrap_or(false)
    }

    pub fn label_for<'a>(&'a self, f: &'a FieldDef) -> &'a str {
        self.field(f.id)
            .and_then(|x| x.label.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(f.name.as_str())
    }

    pub fn help_for<'a>(&'a self, f: &'a FieldDef) -> Option<&'a str> {
        match self.field(f.id).and_then(|x| x.help.as_deref()) {
            Some(s) if !s.trim().is_empty() => Some(s),
            _ => f.description.as_deref(),
        }
    }

    /// 整理跳转地址（X2）：去首尾空白后校验形状——站内路径（以 / 开头，不能是 // 或 /\ 这种
    /// 协议相对写法）或 https:// 开头的完整地址（不带用户信息）。不看允许名单，那是
    /// [FormConfig::redirect_allowed] 的事。通过则返回整理后的地址。
    pub fn normalize_redirect_url(raw: &str) -> Result<String, &'static str> {
        let url = raw.trim();
        if url.is_empty() {
            return Err("跳转地址不能为空；不跳转请留空");
        }
        if url.chars().count() > MAX_FORM_REDIRECT_URL {
            return Err("跳转地址最多 2048 个字符");
        }
        if url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return Err("跳转地址不能包含空白、控制字符或反斜杠");
        }
        if url.starts_with('/') {
            if url.starts_with("//") {
                return Err("不能用 //host 这种协议相对地址，请写完整 https:// 地址或站内路径");
            }
            return Ok(url.to_string());
        }
        // 按字节比前缀：`https:` 后面紧跟多字节字符时 `&url[..8]` 会切在字符中间 panic
        if url
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            let rest = &url[8..];
            if rest.is_empty() {
                return Err("跳转地址缺少域名");
            }
            let parsed = url::Url::parse(url).map_err(|_| "跳转地址不是合法的 URL")?;
            if parsed.host_str().is_none_or(str::is_empty) {
                return Err("跳转地址缺少域名");
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err("跳转地址不能带用户名或密码");
            }
            return Ok(url.to_string());
        }
        Err("跳转地址只能是站内路径（以 / 开头）或 https:// 开头的完整地址")
    }

    /// 跳转地址的目标主机（小写、不带端口）；站内路径没有主机，返回 None。
    /// 只对 `https://` 开头的完整地址取主机——不给 WHATWG 解析器容忍的「https:host」写法留口子。
    pub fn redirect_host(url: &str) -> Option<String> {
        if !url
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            return None;
        }
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
    }

    /// 站内路径总是允许；绝对地址的主机必须精确命中管理员允许名单（子域名不算）。
    /// 形状先过 [normalize_redirect_url]（去首尾空白、前缀、字符），与写入时的 validate 用同一套规则。
    pub fn redirect_allowed(url: &str, allowed_hosts: &[String]) -> bool {
        let Ok(url) = Self::normalize_redirect_url(url) else {
            return false;
        };
        match Self::redirect_host(&url) {
            None => url.starts_with('/') && !url.starts_with("//"),
            Some(host) => allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)),
        }
    }
}

/// 视图配置（合同 §1 View）。是五种视图的键的超集，每种视图只用自己那几个键。
/// 字段引用在写入前经 normalize 按表校验。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewConfig {
    /// 列的显示顺序，只列可见字段；不在列表里的字段排在最后。
    #[serde(default)]
    pub field_order: Vec<Uuid>,
    #[serde(default)]
    pub hidden_field_ids: Vec<Uuid>,
    /// 列宽（px），没有的用前端默认值。
    #[serde(default)]
    pub column_width: BTreeMap<Uuid, i64>,
    #[serde(default)]
    pub filter: Option<FilterGroup>,
    #[serde(default)]
    pub sort: Vec<SortItem>,
    // ── M2：没设置的键不出现在 JSON 里，前端按合同里的默认值处理 ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_order: Option<crate::stats::GroupOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summaries: Option<BTreeMap<Uuid, AggFn>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_field_ids: Option<Vec<Uuid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_fn: Option<AggFn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_empty_stacks: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_field_ids: Option<Vec<Uuid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_separator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_summaries: Option<Vec<DailySummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_weekends: Option<bool>,
    /// 甘特依赖（合同 API-M7 §1.7）：本表多值单向 link 字段，值里存前置记录；画「前置 → 当前」连线。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor_field_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<FormConfig>,
}

pub const MIN_COLUMN_WIDTH: i64 = 60;
pub const MAX_COLUMN_WIDTH: i64 = 1000;

fn clean_view_name(raw: &str) -> Result<String, AppError> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > MAX_VIEW_NAME {
        return Err(invalid("name", format!("名称 1–{MAX_VIEW_NAME} 字")));
    }
    Ok(s.to_string())
}

fn check_len(s: &str, max: usize, field: &str, what: &str) -> Result<(), AppError> {
    if s.chars().count() > max {
        return Err(invalid(field, format!("{what}最多 {max} 字")));
    }
    Ok(())
}

fn check_fn(
    schema: &TableSchema,
    field_id: Uuid,
    func: AggFn,
    key: &'static str,
) -> Result<(), AppError> {
    let Some(f) = schema.get(field_id) else {
        return Ok(());
    };
    if !func.applies_to_field(f) {
        return Err(invalid(
            key,
            format!("{} 不能用于 {} 类型的字段", func.as_str(), f.name),
        ));
    }
    Ok(())
}

/// 从筛选树里摘掉引用某个字段的规则；空掉的组也摘掉，根组空了返回 None。
fn strip_rule(node: FilterNode, id: Uuid) -> Option<FilterNode> {
    strip_rule_if(node, |f| f == id.to_string())
}

/// 同 [strip_rule]，但按谓词判断留不留：复制视图时用它摘掉引用了已不在表里的字段的规则。
fn strip_rule_if(node: FilterNode, dropped: impl Fn(&str) -> bool + Copy) -> Option<FilterNode> {
    match node {
        FilterNode::Rule(r) if dropped(&r.field_id) => None,
        FilterNode::Group(g) => {
            let children: Vec<FilterNode> = g
                .children
                .into_iter()
                .filter_map(|n| strip_rule_if(n, dropped))
                .collect();
            (!children.is_empty()).then_some(FilterNode::Group(FilterGroup {
                conj: g.conj,
                children,
            }))
        }
        other => Some(other),
    }
}

impl ViewConfig {
    /// 建视图时的默认配置（合同 §1.2）。看板 / 日历 / 甘特在表里找不到合适的字段 → 400。
    pub fn default_for(kind: ViewKind, schema: &TableSchema, name: &str) -> Result<Self, AppError> {
        let mut cfg = ViewConfig::default();
        let no_such = |what: &str| -> AppError {
            invalid("type", format!("这张表没有{what}字段，建不了这种视图"))
        };
        match kind {
            ViewKind::Grid => {
                // 全部字段可见、按字段顺序
                cfg.field_order = schema.fields.iter().map(|f| f.id).collect();
                cfg.row_height = Some(ROW_HEIGHTS[0]);
            }
            ViewKind::Kanban => {
                let f = schema
                    .fields
                    .iter()
                    .find(|f| f.ty == FieldType::SingleSelect)
                    .or_else(|| {
                        schema
                            .fields
                            .iter()
                            .find(|f| f.ty == FieldType::MultiSelect)
                    })
                    .or_else(|| schema.fields.iter().find(|f| f.ty == FieldType::Checkbox))
                    .ok_or_else(|| no_such("单选、多选或复选框"))?;
                cfg.group_field_id = Some(f.id);
            }
            ViewKind::Gallery => {
                cfg.cover_field_id = schema
                    .fields
                    .iter()
                    .find(|f| f.ty == FieldType::Attachment)
                    .map(|f| f.id);
                cfg.card_field_ids = Some(Vec::new());
            }
            ViewKind::Calendar | ViewKind::Gantt => {
                let f = schema
                    .fields
                    .iter()
                    .find(|f| matches!(f.ty, FieldType::Date | FieldType::DateTime))
                    .or_else(|| {
                        schema
                            .fields
                            .iter()
                            .find(|f| matches!(f.ty, FieldType::CreatedAt | FieldType::UpdatedAt))
                    })
                    .ok_or_else(|| no_such("日期"))?;
                cfg.start_field_id = Some(f.id);
                if kind == ViewKind::Gantt {
                    cfg.include_weekends = Some(true);
                }
            }
            ViewKind::Form => {
                cfg.form = Some(FormConfig {
                    title: name.to_string(),
                    description: None,
                    fields: schema
                        .fields
                        .iter()
                        .filter(|f| f.form_writable())
                        .map(|f| FormField {
                            field_id: f.id,
                            label: None,
                            help: None,
                            required: Some(f.is_required),
                        })
                        .collect(),
                    success_message: None,
                    submit_another: false,
                    closed: false,
                    expires_at: None,
                    logo_asset_id: None,
                    banner_asset_id: None,
                    redirect_url: None,
                    receipt_email_field_id: None,
                    notify_member_ids: Vec::new(),
                });
            }
        }
        Ok(cfg)
    }

    /// 行高（px）。没设置用 36。
    pub fn row_height(&self) -> i64 {
        self.row_height.unwrap_or(ROW_HEIGHTS[0])
    }

    /// 甘特要不要画周末列。没设置画。
    pub fn include_weekends(&self) -> bool {
        self.include_weekends.unwrap_or(true)
    }

    /// 看板要不要收起空列。没设置不收起。
    pub fn hide_empty_stacks(&self) -> bool {
        self.hide_empty_stacks.unwrap_or(false)
    }

    /// 看板卡片上显示的字段。没设置 = 只有主字段。
    pub fn card_field_ids(&self) -> &[Uuid] {
        self.card_field_ids.as_deref().unwrap_or(&[])
    }

    /// 网格 / 看板的分组字段 → stats / 查询用的 GroupBy。
    pub fn group_by(&self) -> Option<GroupBy> {
        self.group_field_id.map(|field_id| GroupBy {
            order: self.group_order,
            field_id,
            granularity: None,
        })
    }

    /// 用到了不属于这种视图的键？返回那个键。
    fn foreign_key(&self, kind: ViewKind) -> Option<&'static str> {
        let used = [
            ("fieldOrder", !self.field_order.is_empty()),
            ("hiddenFieldIds", !self.hidden_field_ids.is_empty()),
            ("columnWidth", !self.column_width.is_empty()),
            ("rowHeight", self.row_height.is_some()),
            ("groupFieldId", self.group_field_id.is_some()),
            ("groupOrder", self.group_order.is_some()),
            (
                "summaries",
                self.summaries.as_ref().is_some_and(|m| !m.is_empty()),
            ),
            ("cardFieldIds", self.card_field_ids.is_some()),
            ("coverFieldId", self.cover_field_id.is_some()),
            ("stackFieldId", self.stack_field_id.is_some()),
            ("stackFn", self.stack_fn.is_some()),
            ("hideEmptyStacks", self.hide_empty_stacks.is_some()),
            ("startFieldId", self.start_field_id.is_some()),
            ("endFieldId", self.end_field_id.is_some()),
            ("displayFieldId", self.display_field_id.is_some()),
            ("titleFieldIds", self.title_field_ids.is_some()),
            ("titleSeparator", self.title_separator.is_some()),
            ("dailySummaries", self.daily_summaries.is_some()),
            ("includeWeekends", self.include_weekends.is_some()),
            ("predecessorFieldId", self.predecessor_field_id.is_some()),
            ("form", self.form.is_some()),
        ];
        used.into_iter()
            .find(|(k, used)| *used && !kind.config_keys().contains(k))
            .map(|(k, _)| k)
    }

    /// 按表校验：引用的字段必须存在且类型合适、行高只能三档、表单字段可写且只能收紧必填。
    /// 筛选与排序能不能对这张表编译：引用的字段必须存在、算子必须适用于该字段类型。
    /// 保存前就校验——别等别人打开视图时才报错。调用前先 normalize。
    pub fn validate(&self, kind: ViewKind, schema: &TableSchema) -> Result<(), AppError> {
        if let Some(k) = self.foreign_key(kind) {
            return Err(invalid(
                &format!("config.{k}"),
                format!("{} 视图不支持配置键 {k}", kind.as_str()),
            ));
        }
        let query_schema = schema.query_schema();
        let mut q = crate::query::SelectSql::default();
        if let Some(f) = &self.filter {
            if kind == ViewKind::Form {
                let mut check = f.clone();
                crate::query::resolve_user(schema, &mut check, None)?;
            }
            let ctx = crate::query::QueryCtx {
                now: crate::time::now_ms(),
                tz: chrono_tz::UTC,
            };
            let mut sql = String::new();
            let mut check = f.clone();
            crate::query::resolve_user(schema, &mut check, Some(Uuid::nil()))?;
            crate::query::compile_filter(&query_schema, &check, &ctx, &mut q, &mut sql)?;
        }
        crate::query::compile_sort(&query_schema, &self.sort, &mut q)?;

        let need = |key: &'static str, id: Option<Uuid>| -> Result<&FieldDef, AppError> {
            id.and_then(|id| schema.get(id))
                .ok_or_else(|| invalid(&format!("config.{key}"), "这个视图必须指定该字段"))
        };
        match kind {
            ViewKind::Grid => {
                if !self.row_height.is_none_or(|h| ROW_HEIGHTS.contains(&h)) {
                    return Err(invalid(
                        "config.rowHeight",
                        format!("只能是 {}", ROW_HEIGHTS.map(|h| h.to_string()).join(" / ")),
                    ));
                }
                if let Some(m) = &self.summaries {
                    for (id, func) in m {
                        check_fn(schema, *id, *func, "config.summaries")?;
                    }
                }
            }
            ViewKind::Kanban => {
                let g = need("groupFieldId", self.group_field_id)?;
                if !matches!(
                    g.ty,
                    FieldType::SingleSelect | FieldType::MultiSelect | FieldType::Checkbox
                ) {
                    return Err(invalid(
                        "config.groupFieldId",
                        "看板只能按单选 / 多选 / 复选框分列",
                    ));
                }
                if self
                    .card_field_ids
                    .as_ref()
                    .is_some_and(|ids| ids.len() > MAX_CARD_FIELDS)
                {
                    return Err(invalid(
                        "config.cardFieldIds",
                        format!("卡片最多显示 {MAX_CARD_FIELDS} 个字段"),
                    ));
                }
                // 列底汇总：字段和函数要成对（normalize 保证），函数要适用于字段
                if let (Some(id), Some(func)) = (self.stack_field_id, self.stack_fn) {
                    check_fn(schema, id, func, "config.stackFn")?;
                }
            }
            ViewKind::Gallery => {
                if let Some(id) = self.cover_field_id {
                    let f = need("coverFieldId", Some(id))?;
                    if f.ty != FieldType::Attachment {
                        return Err(invalid("config.coverFieldId", "画册封面字段必须是附件字段"));
                    }
                }
                if self
                    .card_field_ids
                    .as_ref()
                    .is_some_and(|ids| ids.len() > MAX_CARD_FIELDS)
                {
                    return Err(invalid(
                        "config.cardFieldIds",
                        format!("卡片最多显示 {MAX_CARD_FIELDS} 个字段"),
                    ));
                }
            }
            ViewKind::Calendar | ViewKind::Gantt => {
                let s = need("startFieldId", self.start_field_id)?;
                if !is_date_like(s.ty) {
                    return Err(invalid("config.startFieldId", "开始字段必须是日期类字段"));
                }
                if let Some(id) = self.end_field_id {
                    let e = need("endFieldId", Some(id))?;
                    if !is_date_like(e.ty) {
                        return Err(invalid("config.endFieldId", "结束字段必须是日期类字段"));
                    }
                }
                if let Some(id) = self.display_field_id {
                    need("displayFieldId", Some(id))?;
                }
                // V2 甘特依赖：只有甘特能配，且必须是本表的多条单向关联（自环 / 间接环在落库的事务里扫）
                if let Some(id) = self.predecessor_field_id {
                    let f = need("predecessorFieldId", Some(id))?;
                    if kind != ViewKind::Gantt
                        || !crate::dependency::usable_as_predecessor(f, schema.table_id)
                    {
                        return Err(invalid(
                            "config.predecessorFieldId",
                            "前置字段必须是本表的多条单向关联",
                        ));
                    }
                }
                if let Some(ids) = &self.title_field_ids {
                    if ids.len() > MAX_EVENT_TITLE_FIELDS {
                        return Err(invalid(
                            "config.titleFieldIds",
                            format!("标题最多使用 {MAX_EVENT_TITLE_FIELDS} 个字段"),
                        ));
                    }
                    let mut seen = std::collections::HashSet::new();
                    for id in ids {
                        need("titleFieldIds", Some(*id))?;
                        if !seen.insert(*id) {
                            return Err(invalid("config.titleFieldIds", "标题字段不能重复"));
                        }
                    }
                }
                if let Some(separator) = &self.title_separator {
                    check_len(separator, 20, "config.titleSeparator", "分隔符")?;
                }
                if let Some(summaries) = &self.daily_summaries {
                    if summaries.len() > MAX_DAILY_SUMMARIES {
                        return Err(invalid(
                            "config.dailySummaries",
                            format!("每天最多显示 {MAX_DAILY_SUMMARIES} 项统计"),
                        ));
                    }
                    for summary in summaries {
                        if summary.func == DailySummaryFn::Count {
                            if summary.field_id.is_some() {
                                return Err(invalid("config.dailySummaries", "记录数无需指定字段"));
                            }
                        } else {
                            let f = need("dailySummaries", summary.field_id)?;
                            if !is_numeric_summary_field(f) {
                                return Err(invalid(
                                    "config.dailySummaries",
                                    format!("{} 不是数值字段", f.name),
                                ));
                            }
                        }
                    }
                }
            }
            ViewKind::Form => {
                let Some(form) = &self.form else {
                    return Err(invalid("config.form", "表单视图必须有 form 配置"));
                };
                if form.title.trim().is_empty() {
                    return Err(invalid("config.form.title", "标题不能为空"));
                }
                check_len(&form.title, MAX_FORM_TITLE, "config.form.title", "标题")?;
                if let Some(s) = &form.description {
                    check_len(s, MAX_FORM_DESCRIPTION, "config.form.description", "说明")?;
                }
                if let Some(s) = &form.success_message {
                    check_len(
                        s,
                        MAX_FORM_MESSAGE,
                        "config.form.successMessage",
                        "提交成功提示",
                    )?;
                }
                if let Some(s) = &form.expires_at
                    && crate::time::parse(s).is_none()
                {
                    return Err(invalid("config.form.expiresAt", "不是合法的 RFC3339 时刻"));
                }
                let mut seen = std::collections::HashSet::new();
                for ff in &form.fields {
                    if !seen.insert(ff.field_id) {
                        return Err(invalid("config.form.fields", "字段重复出现"));
                    }
                    let Some(fd) = schema.get(ff.field_id) else {
                        return Err(invalid("config.form.fields", "字段不属于这张表"));
                    };
                    if !fd.form_writable() {
                        let reason = if fd.ty.is_file() {
                            "不能放进对外表单（不支持上传附件）"
                        } else {
                            "只读字段，不能放进表单"
                        };
                        return Err(invalid(
                            "config.form.fields",
                            format!("{}：{reason}", fd.name),
                        ));
                    }
                    if let Some(l) = &ff.label {
                        check_len(l, MAX_FORM_LABEL, "config.form.fields", "字段标签")?;
                    }
                    if let Some(h) = &ff.help {
                        check_len(h, MAX_FORM_HELP, "config.form.fields", "字段帮助")?;
                    }
                    if fd.is_required && ff.required == Some(false) {
                        return Err(invalid(
                            "config.form.fields",
                            format!("{} 本身必填，表单里不能放宽", fd.name),
                        ));
                    }
                }
                // X2：回执字段必须已经放进表单，而且是邮箱格式的单行文本
                if let Some(rid) = form.receipt_email_field_id {
                    let Some(ff) = form.field(rid) else {
                        return Err(invalid(
                            "config.form.receiptEmailFieldId",
                            "回执邮箱字段必须先放进表单",
                        ));
                    };
                    let fd = schema
                        .get(ff.field_id)
                        .expect("fields 已逐个校验过属于这张表");
                    if crate::text_format::text_format_of(fd.ty, &fd.options)
                        != crate::text_format::TextFormat::Email
                    {
                        return Err(invalid(
                            "config.form.receiptEmailFieldId",
                            "回执邮箱字段必须是邮箱格式的单行文本字段",
                        ));
                    }
                }
                if let Some(raw) = &form.redirect_url
                    && let Err(msg) = FormConfig::normalize_redirect_url(raw)
                {
                    return Err(invalid("config.form.redirectUrl", msg));
                }
                if form.notify_member_ids.len() > MAX_FORM_NOTIFY_MEMBERS {
                    return Err(invalid(
                        "config.form.notifyMemberIds",
                        format!("最多通知 {MAX_FORM_NOTIFY_MEMBERS} 位成员"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// 按表整理：去掉不认识的字段 id、去重、把隐藏的字段从列顺序里摘掉、主字段不可隐藏、列宽限幅；
    /// 这种视图不认的键整键丢掉。不做类型校验（那是 validate 的事）。
    pub fn normalize(mut self, kind: ViewKind, schema: &TableSchema) -> Self {
        let known = |id: &Uuid| schema.get(*id).is_some();
        let primary = schema.primary().map(|f| f.id);
        self.hidden_field_ids
            .retain(|id| known(id) && Some(*id) != primary);
        dedupe(&mut self.hidden_field_ids);
        let hidden: Vec<Uuid> = self.hidden_field_ids.clone();
        self.field_order
            .retain(|id| known(id) && !hidden.contains(id));
        dedupe(&mut self.field_order);
        self.column_width.retain(|id, _| known(id));
        for w in self.column_width.values_mut() {
            *w = (*w).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        }
        if self.sort.len() > crate::query::MAX_SORT_KEYS {
            self.sort.truncate(crate::query::MAX_SORT_KEYS);
        }

        let single = |id: &mut Option<Uuid>| {
            if id.is_some_and(|i| !known(&i)) {
                *id = None;
            }
        };
        single(&mut self.group_field_id);
        if self.group_field_id.is_none() || kind != ViewKind::Grid {
            self.group_order = None;
        }
        single(&mut self.cover_field_id);
        single(&mut self.stack_field_id);
        single(&mut self.start_field_id);
        single(&mut self.end_field_id);
        single(&mut self.display_field_id);
        // V2：前置字段被删 / 失权 → 整个依赖配置作废（连线一张都不出）。字段还在只是不合规的
        // 情况留给 validate 报 400：用户明确指了一个单值 link，不能悄悄丢掉。
        // 字段事后被改成单值时由 patch_field 的 demote_predecessor_tx 摘配置，不靠这里。
        single(&mut self.predecessor_field_id);
        if let Some(ids) = &mut self.title_field_ids {
            ids.retain(known);
            dedupe(ids);
        }
        if let Some(summaries) = &mut self.daily_summaries {
            summaries.retain(|s| s.field_id.is_none_or(|id| known(&id)));
        }
        if let Some(ids) = &mut self.card_field_ids {
            ids.retain(known);
            dedupe(ids);
            ids.truncate(MAX_CARD_FIELDS);
        }
        if let Some(m) = &mut self.summaries {
            m.retain(|id, _| known(id));
        }
        // 列底汇总：字段和函数要成对才生效
        if self.stack_field_id.is_none() || self.stack_fn.is_none() {
            self.stack_field_id = None;
            self.stack_fn = None;
        }
        if let Some(form) = &mut self.form {
            form.fields
                .retain(|ff| schema.get(ff.field_id).is_some_and(|f| f.form_writable()));
            let mut seen = std::collections::HashSet::new();
            form.fields.retain(|ff| seen.insert(ff.field_id));
            // X2：整理可选配置——地址去首尾空白后写回（空的 = 不跳转；形状对不对归 validate 管，
            // 所以这里不做形状判断、不悄悄丢弃），成员去重；回执字段在表里已不可写（类型改了 / 删了）
            // 就解除。只是从表单里拿掉但表里还在的不在这里解除——那是 validate 要拒的「隐藏回执字段」。
            form.redirect_url = form
                .redirect_url
                .take()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let mut members = std::collections::HashSet::new();
            form.notify_member_ids.retain(|id| members.insert(*id));
            if form
                .receipt_email_field_id
                .is_some_and(|id| !known(&id) || !schema.get(id).is_some_and(|f| f.form_writable()))
            {
                form.receipt_email_field_id = None;
            }
        }

        // 这种视图不认的键整键丢掉（比如把网格的配置存到了看板上）
        let keys = kind.config_keys();
        if !keys.contains(&"fieldOrder") {
            self.field_order.clear();
            self.hidden_field_ids.clear();
            self.column_width.clear();
        }
        if !keys.contains(&"form") {
            self.form = None;
        }
        if !keys.contains(&"groupFieldId") {
            self.group_field_id = None;
            self.group_order = None;
        }
        if !keys.contains(&"cardFieldIds") {
            self.card_field_ids = None;
        }
        if !keys.contains(&"coverFieldId") {
            self.cover_field_id = None;
        }
        if !keys.contains(&"stackFieldId") {
            self.stack_field_id = None;
            self.stack_fn = None;
        }
        if !keys.contains(&"hideEmptyStacks") {
            self.hide_empty_stacks = None;
        }
        if !keys.contains(&"startFieldId") {
            self.start_field_id = None;
            self.end_field_id = None;
            self.display_field_id = None;
            self.title_field_ids = None;
            self.title_separator = None;
            self.include_weekends = None;
        }
        if !keys.contains(&"predecessorFieldId") {
            self.predecessor_field_id = None;
        }
        if !keys.contains(&"dailySummaries") {
            self.daily_summaries = None;
        }
        if !keys.contains(&"rowHeight") {
            self.row_height = None;
        }
        if !keys.contains(&"summaries") {
            self.summaries = None;
        }
        self
    }

    /// 删字段时清理这张表所有视图里的引用（合同 §1.4）。
    pub fn remove_field(mut self, field_id: Uuid) -> Self {
        self.field_order.retain(|id| *id != field_id);
        self.hidden_field_ids.retain(|id| *id != field_id);
        self.column_width.remove(&field_id);
        if let Some(m) = &mut self.summaries {
            m.remove(&field_id);
        }
        if let Some(ids) = &mut self.card_field_ids {
            ids.retain(|id| *id != field_id);
        }
        if self.cover_field_id == Some(field_id) {
            self.cover_field_id = None;
        }
        if self.group_field_id == Some(field_id) {
            self.group_field_id = None;
            self.group_order = None;
        }
        if self.stack_field_id == Some(field_id) {
            self.stack_field_id = None;
            self.stack_fn = None;
        }
        if self.start_field_id == Some(field_id) {
            self.start_field_id = None;
        }
        if self.end_field_id == Some(field_id) {
            self.end_field_id = None;
        }
        if self.display_field_id == Some(field_id) {
            self.display_field_id = None;
        }
        if self.predecessor_field_id == Some(field_id) {
            self.predecessor_field_id = None;
        }
        if let Some(ids) = &mut self.title_field_ids {
            ids.retain(|id| *id != field_id);
        }
        if let Some(summaries) = &mut self.daily_summaries {
            summaries.retain(|s| s.field_id != Some(field_id));
        }
        if let Some(form) = &mut self.form {
            form.fields.retain(|ff| ff.field_id != field_id);
            // X2：字段删了，回执跟着解除（不阻止删字段，写进合同）
            if form.receipt_email_field_id == Some(field_id) {
                form.receipt_email_field_id = None;
            }
        }
        if let Some(g) = self.filter.take() {
            self.filter = strip_rule(FilterNode::Group(g), field_id).and_then(|n| match n {
                FilterNode::Group(g) => Some(g),
                FilterNode::Rule(_) => None,
            });
        }
        self.sort.retain(|s| s.field_id != field_id.to_string());
        self
    }
}

/// 在一份配置上做 JSON 顶层键合并，再按视图类型校验。合同 §1.1：只替换请求里出现的键。
fn merge_config(
    kind: ViewKind,
    current: ViewConfig,
    patch: &Map<String, Value>,
    schema: &TableSchema,
) -> Result<ViewConfig, AppError> {
    for key in patch.keys() {
        if !kind.config_keys().contains(&key.as_str()) {
            return Err(invalid(
                &format!("config.{key}"),
                format!("{} 视图不支持配置键 {key}", kind.as_str()),
            ));
        }
    }
    // Unlike stale references cleaned during field deletion / duplication, an explicit cover
    // choice in a request must fail when it is not an attachment on this table.
    if kind == ViewKind::Gallery
        && let Some(value) = patch.get("coverFieldId")
        && !value.is_null()
    {
        let id = value
            .as_str()
            .and_then(|raw| Uuid::parse_str(raw).ok())
            .ok_or_else(|| {
                invalid(
                    "config.coverFieldId",
                    "画册封面字段必须是本表附件字段或 null",
                )
            })?;
        if !schema
            .get(id)
            .is_some_and(|field| field.ty == FieldType::Attachment)
        {
            return Err(invalid(
                "config.coverFieldId",
                "画册封面字段必须是本表附件字段",
            ));
        }
    }
    let mut obj = match serde_json::to_value(&current) {
        Ok(Value::Object(o)) => o,
        _ => Map::new(),
    };
    for (k, v) in patch {
        obj.insert(k.clone(), v.clone());
    }
    let cfg: ViewConfig =
        serde_json::from_value(Value::Object(obj)).map_err(|e| invalid("config", e.to_string()))?;
    let cfg = cfg.normalize(kind, schema);
    cfg.validate(kind, schema)?;
    Ok(cfg)
}

fn dedupe(ids: &mut Vec<Uuid>) {
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: Uuid,
    pub table_id: Uuid,
    #[serde(rename = "type")]
    pub kind: ViewKind,
    pub name: String,
    pub position: i64,
    pub config: ViewConfig,
    /// A3：为空表示沿用旧行为（所有有表权限的角色均可见）；Some([]) 仅 owner 会话可见。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_roles: Option<Vec<Role>>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
    /// V4：锁定状态（合同 API-M2 §2.1.2）。协作中 `mode = collaborative`，有编辑权限的人都能保存配置；
    /// `locked` 时谁都改不了，管理员先解锁。
    #[serde(default)]
    pub lock: ViewLock,
    /// V4：配置版本。保存配置、改名、锁定 / 解锁、系统清理都 +1；PATCH 带上页面加载时的版本，不一致 → 412。
    #[serde(default = "default_config_version")]
    pub config_version: i64,
    /// 表单的公开分享 token（合同 §2.5）；没分享过或是别的视图类型时没有这个键。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_token: Option<String>,
}

/// PUT /views/:id/visibility（A3，管理员会话）。`visibleRoles: null` 清除限制。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetViewVisibility {
    pub visible_roles: Maybe<Vec<Role>>,
    #[serde(default)]
    pub revoke_public: bool,
}

fn default_config_version() -> i64 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateView {
    #[serde(rename = "type")]
    pub kind: ViewKind,
    pub name: String,
    #[serde(default)]
    pub config: Option<Map<String, Value>>,
}

impl CreateView {
    /// 名称 + 补全默认值后的配置。
    pub fn build(self, schema: &TableSchema) -> Result<(ViewKind, String, ViewConfig), AppError> {
        let name = clean_view_name(&self.name)?;
        let base = ViewConfig::default_for(self.kind, schema, &name)?;
        let cfg = match &self.config {
            None => base,
            Some(patch) => merge_config(self.kind, base, patch, schema)?,
        };
        Ok((self.kind, name, cfg))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchView {
    #[serde(default)]
    pub name: Maybe<String>,
    #[serde(default)]
    pub config: Option<Map<String, Value>>,
    /// V4：页面加载视图时拿到的配置版本；带了就比对，和库里的不一致 → 412 VERSION_CONFLICT。
    #[serde(default)]
    pub config_version: Option<i64>,
}

impl PatchView {
    pub fn apply_name(&self, current: &str) -> Result<String, AppError> {
        match &self.name {
            Maybe::Skip => Ok(current.to_string()),
            Maybe::Set(v) => clean_view_name(v.as_deref().unwrap_or_default()),
        }
    }

    /// 没传 config = Ok(None)（不改）。传了就在现有配置上做顶层键合并并校验。
    pub fn apply_config(
        &self,
        kind: ViewKind,
        current: &ViewConfig,
        schema: &TableSchema,
    ) -> Result<Option<ViewConfig>, AppError> {
        match &self.config {
            None => Ok(None),
            Some(patch) => merge_config(kind, current.clone(), patch, schema).map(Some),
        }
    }
}

/// PUT /tables/:id/views/order 的请求体：必须恰好是这张表全部未删视图。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewOrder {
    pub view_ids: Vec<Uuid>,
}

// ───────────── V4 视图锁定（合同 API-M2 §2.1.2）─────────────

/// 视图的锁定模式。协作中：有编辑权限的人都能保存配置；锁定：谁都改不了配置 / 改名 / 删除 / 移动 / 改分享，
/// 管理员先解锁。记录的增删改不受影响（锁的是视图，不是数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LockMode {
    #[default]
    Collaborative,
    Locked,
}

impl LockMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LockMode::Collaborative => "collaborative",
            LockMode::Locked => "locked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "collaborative" => Some(LockMode::Collaborative),
            "locked" => Some(LockMode::Locked),
            _ => None,
        }
    }
}

/// 视图上的锁：模式 + 谁在什么时候锁的（协作中没有后两个键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewLock {
    pub mode: LockMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_by: Option<Uuid>,
    #[serde(
        default,
        with = "crate::time::ts_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub locked_at: Option<DateTime<Utc>>,
}

impl ViewLock {
    pub fn is_locked(&self) -> bool {
        self.mode == LockMode::Locked
    }
}

/// PUT /views/:id/lock 的请求体（管理员接口）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetViewLock {
    pub mode: LockMode,
}

/// PUT /views/:id/lock 的响应：现在的锁 + 调用方现在能不能改配置。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewLockResponse {
    pub lock: ViewLock,
    pub can_configure: bool,
}

impl ViewLockResponse {
    pub fn new(lock: ViewLock) -> Self {
        Self {
            can_configure: !lock.is_locked(),
            lock,
        }
    }
}

/// 复制视图时可勾选的配置维度（合同 API-M2 §2.1.1）。按维度而不是按键：一个维度可能牵涉
/// 多个键（看板分列 = 分组字段 + 列底汇总 + 收起空列），相依的键要么一起复制，要么都不复制。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewCopyPart {
    /// 网格：隐藏哪些字段（hiddenFieldIds）。
    FieldVisibility,
    /// 网格：列顺序（fieldOrder）。
    FieldOrder,
    /// 网格：列宽（columnWidth）。
    ColumnWidth,
    /// 网格：行高（rowHeight）。
    RowHeight,
    /// 所有类型：筛选（filter）。
    Filter,
    /// 网格的分组字段；看板的分列（分组字段、列底汇总字段与函数、收起空列）。
    Grouping,
    /// 所有类型：排序（sort）。
    Sort,
    /// 网格的列底汇总（summaries）；日历的每日统计（dailySummaries）。
    Summaries,
    /// 各类型专属：看板卡片字段；日历 / 甘特的起止、显示与标题字段、分隔符、周末列与前置字段；
    /// 表单的标题、说明、字段布局、成功提示、连续提交、截止与关闭状态。
    TypeSpecific,
}

impl ViewCopyPart {
    pub const ALL: [ViewCopyPart; 9] = [
        ViewCopyPart::FieldVisibility,
        ViewCopyPart::FieldOrder,
        ViewCopyPart::ColumnWidth,
        ViewCopyPart::RowHeight,
        ViewCopyPart::Filter,
        ViewCopyPart::Grouping,
        ViewCopyPart::Sort,
        ViewCopyPart::Summaries,
        ViewCopyPart::TypeSpecific,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ViewCopyPart::FieldVisibility => "fieldVisibility",
            ViewCopyPart::FieldOrder => "fieldOrder",
            ViewCopyPart::ColumnWidth => "columnWidth",
            ViewCopyPart::RowHeight => "rowHeight",
            ViewCopyPart::Filter => "filter",
            ViewCopyPart::Grouping => "grouping",
            ViewCopyPart::Sort => "sort",
            ViewCopyPart::Summaries => "summaries",
            ViewCopyPart::TypeSpecific => "typeSpecific",
        }
    }

    /// 报错与界面用的中文名。
    pub fn label(self) -> &'static str {
        match self {
            ViewCopyPart::FieldVisibility => "字段显隐",
            ViewCopyPart::FieldOrder => "字段顺序",
            ViewCopyPart::ColumnWidth => "列宽",
            ViewCopyPart::RowHeight => "行高",
            ViewCopyPart::Filter => "筛选",
            ViewCopyPart::Grouping => "分组",
            ViewCopyPart::Sort => "排序",
            ViewCopyPart::Summaries => "汇总",
            ViewCopyPart::TypeSpecific => "类型专属设置",
        }
    }

    /// 这种视图有没有这个维度可复制。客户端只给出适用的；传了不适用的 → 400。
    pub fn applies_to(self, kind: ViewKind) -> bool {
        match self {
            ViewCopyPart::Filter | ViewCopyPart::Sort => true,
            ViewCopyPart::FieldVisibility
            | ViewCopyPart::FieldOrder
            | ViewCopyPart::ColumnWidth
            | ViewCopyPart::RowHeight => kind == ViewKind::Grid,
            ViewCopyPart::Grouping => matches!(kind, ViewKind::Grid | ViewKind::Kanban),
            ViewCopyPart::Summaries => matches!(kind, ViewKind::Grid | ViewKind::Calendar),
            ViewCopyPart::TypeSpecific => kind != ViewKind::Grid,
        }
    }

    /// 这种视图能勾的全部维度，顺序就是界面上的顺序。
    pub fn for_kind(kind: ViewKind) -> Vec<ViewCopyPart> {
        Self::ALL
            .into_iter()
            .filter(|p| p.applies_to(kind))
            .collect()
    }
}

/// POST /views/:id/duplicate 的请求体（合同 API-M2 §2.1.1）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateView {
    pub name: String,
    /// 要带走的配置维度；没勾的回默认值。
    #[serde(default)]
    pub parts: Vec<ViewCopyPart>,
}

impl DuplicateView {
    /// 名称 + 去重后的维度。勾了这种视图没有的维度 → 400 details.field = parts。
    pub fn build(&self, kind: ViewKind) -> Result<(String, Vec<ViewCopyPart>), AppError> {
        let name = clean_view_name(&self.name)?;
        let mut parts: Vec<ViewCopyPart> = Vec::new();
        for p in &self.parts {
            if !p.applies_to(kind) {
                return Err(invalid(
                    "parts",
                    format!("{} 视图没有「{}」可复制", kind.as_str(), p.label()),
                ));
            }
            if !parts.contains(p) {
                parts.push(*p);
            }
        }
        Ok((name, parts))
    }
}

impl ViewConfig {
    /// 同表复制（设计 07 #v3）：从 [ViewConfig::default_for] 起步，只把勾选的维度从 source
    /// 搬过来，再 normalize + validate 清掉失效字段。不继承的东西在这里就丢掉：表单的品牌图
    /// （绑定在源视图上）、外部跳转、回执收件人、投递目标（X2）；公开链接在 view_share 表，不在配置里。
    pub fn duplicate_from(
        kind: ViewKind,
        source: &ViewConfig,
        schema: &TableSchema,
        name: &str,
        parts: &[ViewCopyPart],
    ) -> Result<Self, AppError> {
        let mut cfg = ViewConfig::default_for(kind, schema, name)?;
        let (default_group, default_start) = (cfg.group_field_id, cfg.start_field_id);
        let want = |p: ViewCopyPart| parts.contains(&p);
        if want(ViewCopyPart::Filter) {
            cfg.filter = source.filter.clone();
        }
        if want(ViewCopyPart::Sort) {
            cfg.sort = source.sort.clone();
        }
        if want(ViewCopyPart::FieldVisibility) {
            cfg.hidden_field_ids = source.hidden_field_ids.clone();
        }
        if want(ViewCopyPart::FieldOrder) {
            cfg.field_order = source.field_order.clone();
        }
        if want(ViewCopyPart::ColumnWidth) {
            cfg.column_width = source.column_width.clone();
        }
        if want(ViewCopyPart::RowHeight) {
            cfg.row_height = source.row_height;
        }
        if want(ViewCopyPart::Grouping) {
            cfg.group_field_id = source.group_field_id;
            cfg.group_order = source.group_order;
            cfg.stack_field_id = source.stack_field_id;
            cfg.stack_fn = source.stack_fn;
            cfg.hide_empty_stacks = source.hide_empty_stacks;
        }
        if want(ViewCopyPart::Summaries) {
            cfg.summaries = source.summaries.clone();
            cfg.daily_summaries = source.daily_summaries.clone();
        }
        if want(ViewCopyPart::TypeSpecific) {
            match kind {
                ViewKind::Kanban => cfg.card_field_ids = source.card_field_ids.clone(),
                ViewKind::Gallery => {
                    cfg.cover_field_id = source.cover_field_id;
                    cfg.card_field_ids = source.card_field_ids.clone();
                }
                ViewKind::Calendar | ViewKind::Gantt => {
                    cfg.start_field_id = source.start_field_id;
                    cfg.end_field_id = source.end_field_id;
                    cfg.display_field_id = source.display_field_id;
                    cfg.title_field_ids = source.title_field_ids.clone();
                    cfg.title_separator = source.title_separator.clone();
                    cfg.include_weekends = source.include_weekends;
                    cfg.predecessor_field_id = source.predecessor_field_id;
                }
                ViewKind::Form => {
                    if let Some(form) = &source.form {
                        cfg.form = Some(FormConfig {
                            title: form.title.clone(),
                            description: form.description.clone(),
                            fields: form.fields.clone(),
                            success_message: form.success_message.clone(),
                            submit_another: form.submit_another,
                            closed: form.closed,
                            expires_at: form.expires_at.clone(),
                            logo_asset_id: None,
                            banner_asset_id: None,
                            redirect_url: None,
                            receipt_email_field_id: None,
                            notify_member_ids: Vec::new(),
                        });
                    }
                }
                ViewKind::Grid => {}
            }
        }
        // 源配置里引用了已删字段（历史遗留）：normalize 不看筛选与排序，这里补上，别把孤立引用带进副本。
        let known = |fid: &str| fid.parse::<Uuid>().is_ok_and(|id| schema.get(id).is_some());
        if let Some(g) = cfg.filter.take() {
            cfg.filter = strip_rule_if(FilterNode::Group(g), |f| !known(f)).and_then(|n| match n {
                FilterNode::Group(g) => Some(g),
                FilterNode::Rule(_) => None,
            });
        }
        cfg.sort.retain(|s| known(&s.field_id));
        let mut cfg = cfg.normalize(kind, schema);
        // 源的分组 / 开始字段已经不在表里（历史遗留）：normalize 置空后会校验不过，
        // 这时退回建视图时的默认字段，别复制出一个没法用的看板 / 日历。
        if kind == ViewKind::Kanban && cfg.group_field_id.is_none() {
            cfg.group_field_id = default_group;
            cfg.stack_field_id = None;
            cfg.stack_fn = None;
        }
        if kind == ViewKind::Gallery
            && cfg
                .cover_field_id
                .is_some_and(|id| schema.get(id).is_none_or(|f| f.ty != FieldType::Attachment))
        {
            cfg.cover_field_id = schema
                .fields
                .iter()
                .find(|f| f.ty == FieldType::Attachment)
                .map(|f| f.id);
        }
        if matches!(kind, ViewKind::Calendar | ViewKind::Gantt) && cfg.start_field_id.is_none() {
            cfg.start_field_id = default_start;
        }
        cfg.validate(kind, schema)?;
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{FieldType, NewField};
    use serde_json::json;

    fn f(n: u8, key: &str, primary: bool) -> FieldDef {
        let mut f = FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: format!("f{n}"),
            ty: FieldType::SingleLineText,
            options: None,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap();
        f.key = key.to_string();
        f.is_primary = primary;
        f
    }

    #[test]
    fn base_shapes() {
        let b: CreateBase = serde_json::from_value(
            json!({"name": "  家庭经营 ", "icon": "🏠", "color": "blueLight"}),
        )
        .unwrap();
        assert_eq!(
            b.validate().unwrap(),
            CreateBase {
                name: "家庭经营".into(),
                icon: Some("🏠".into()),
                color: Some("blueLight".into())
            }
        );
        let bad: CreateBase =
            serde_json::from_value(json!({"name": "x", "color": "#fff"})).unwrap();
        assert_eq!(
            bad.validate().unwrap_err().details.unwrap()["field"],
            "color"
        );
        assert!(
            serde_json::from_value::<CreateBase>(json!({"title": "x"})).is_err(),
            "name 必填"
        );

        let cur = Base {
            id: Uuid::nil(),
            name: "旧".into(),
            icon: "🏠".into(),
            color: "blue".into(),
            created_at: crate::time::now_ms(),
            updated_at: crate::time::now_ms(),
        };
        let p: PatchBase = serde_json::from_value(json!({"icon": null})).unwrap();
        assert_eq!(
            p.apply(&cur).unwrap(),
            ("旧".into(), "".into(), "blue".into()),
            "null = 清空，没传 = 不动"
        );
        let p: PatchBase = serde_json::from_value(json!({"name": "  ", "color": "red"})).unwrap();
        assert_eq!(p.apply(&cur).unwrap_err().details.unwrap()["field"], "name");
        let out = serde_json::to_value(&cur).unwrap();
        assert!(out.get("createdAt").is_some() && out.get("color").is_some());
    }

    #[test]
    fn table_input() {
        let t: CreateTable = serde_json::from_value(json!({"name": "收支流水", "primaryFieldName": "摘要", "fields": [{"name": "金额", "type": "number", "options": {"precision": 1}}]})).unwrap();
        let t = t.validate().unwrap();
        assert_eq!(t.primary_field_name_or_default(), "摘要");
        assert_eq!(t.fields.len(), 1);
        let t: CreateTable = serde_json::from_value(json!({"name": "x"})).unwrap();
        assert_eq!(
            t.validate().unwrap().primary_field_name_or_default(),
            "标题"
        );
        let p: PatchTable = serde_json::from_value(json!({"description": null})).unwrap();
        assert_eq!(p.apply("旧", Some("说明")).unwrap(), ("旧".into(), None));
        let p: PatchTable = serde_json::from_value(json!({})).unwrap();
        assert_eq!(
            p.apply("旧", Some("说明")).unwrap(),
            ("旧".into(), Some("说明".into()))
        );
    }

    #[test]
    fn view_config_normalize_and_patch() {
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![f(1, "aaa", true), f(2, "bbb", false), f(3, "ccc", false)],
        );
        let cfg: ViewConfig = serde_json::from_value(json!({
            "fieldOrder": [id(2), id(3), id(99), id(2)],
            "hiddenFieldIds": [id(1), id(3), id(3), id(99)],
            "columnWidth": {id(2): 4000, id(3): 10, id(99): 100},
            "filter": {"children": [{"fieldId": id(2), "op": "is_empty"}]},
            "sort": [{"fieldId": id(2), "direction": "desc"}],
            "rowHeight": 56,
            "groupFieldId": id(99),
            "summaries": {id(99): "count"}
        }))
        .unwrap();
        let cfg = cfg.normalize(ViewKind::Grid, &schema);
        assert_eq!(cfg.field_order, vec![id(2)], "去重、去未知、隐藏的摘掉");
        assert_eq!(
            cfg.hidden_field_ids,
            vec![id(3)],
            "主字段不可隐藏、去重去未知"
        );
        assert_eq!(
            cfg.column_width,
            BTreeMap::from([(id(2), 1000), (id(3), 60)])
        );
        assert_eq!(cfg.row_height, Some(56));
        assert_eq!(cfg.group_field_id, None, "不认识的分组字段置空");
        let out = serde_json::to_value(&cfg).unwrap();
        assert_eq!(
            out["sort"],
            json!([{"fieldId": id(2), "direction": "desc"}])
        );
        assert_eq!(out["summaries"], json!({}), "M2 没设置的键不出现在 JSON 里");
        assert!(out.get("cardFieldIds").is_none());

        // 部分合并：没出现的键保持；filter 传 null 清空
        let pv: PatchView = serde_json::from_value(
            json!({"config": {"filter": null, "hiddenFieldIds": [], "rowHeight": 88}}),
        )
        .unwrap();
        let merged = pv
            .apply_config(ViewKind::Grid, &cfg, &schema)
            .unwrap()
            .unwrap();
        assert_eq!(merged.filter, None);
        assert!(merged.hidden_field_ids.is_empty());
        assert_eq!(merged.sort, cfg.sort, "没传 sort 保持原值");
        assert_eq!(merged.field_order, vec![id(2)]);
        assert_eq!(merged.row_height, Some(88));
        let pv: PatchView = serde_json::from_value(json!({})).unwrap();
        assert!(
            pv.apply_config(ViewKind::Grid, &cfg, &schema)
                .unwrap()
                .is_none()
        );

        // 这种视图不认的键 → 400，details.field 指到那个键
        let pv: PatchView =
            serde_json::from_value(json!({"config": {"form": {"title": "x"}}})).unwrap();
        let err = pv.apply_config(ViewKind::Grid, &cfg, &schema).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "config.form");
        let pv: PatchView = serde_json::from_value(json!({"config": {"rowHeight": 40}})).unwrap();
        let err = pv.apply_config(ViewKind::Grid, &cfg, &schema).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "config.rowHeight");

        assert!(
            serde_json::from_value::<ViewConfig>(json!({"fieldOrder": ["not-a-uuid"]})).is_err()
        );
        assert!(
            serde_json::from_value::<ViewConfig>(json!({"foo": 1})).is_err(),
            "未知键拒绝"
        );
        assert_eq!(
            serde_json::to_value(ViewConfig::default()).unwrap(),
            json!({"fieldOrder": [], "hiddenFieldIds": [], "columnWidth": {}, "filter": null, "sort": []})
        );

        let pv: PatchView = serde_json::from_value(
            json!({"name": " 看板 ", "config": {"columnWidth": {id(3): 200}}}),
        )
        .unwrap();
        assert_eq!(pv.apply_name("旧").unwrap(), "看板");
        assert_eq!(
            pv.apply_config(ViewKind::Grid, &cfg, &schema)
                .unwrap()
                .unwrap()
                .column_width
                .get(&id(3)),
            Some(&200)
        );
        let long: PatchView = serde_json::from_value(json!({"name": "长".repeat(101)})).unwrap();
        assert!(long.apply_name("旧").is_err(), "视图名最多 100 字");
    }

    #[test]
    fn gallery_config_uses_only_attachment_covers_and_cleans_deleted_fields() {
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![
                ft(1, "title", FieldType::SingleLineText, true),
                ft(2, "photos", FieldType::Attachment, false),
                ft(3, "note", FieldType::LongText, false),
            ],
        );
        assert_eq!(ViewKind::parse("gallery"), Some(ViewKind::Gallery));
        let default = ViewConfig::default_for(ViewKind::Gallery, &schema, "画册").unwrap();
        assert_eq!(default.cover_field_id, Some(id(2)));
        assert_eq!(default.card_field_ids.as_deref(), Some(&[][..]));
        default.validate(ViewKind::Gallery, &schema).unwrap();

        let mut invalid = default.clone();
        invalid.cover_field_id = Some(id(3));
        let err = invalid.validate(ViewKind::Gallery, &schema).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.coverFieldId"
        );
        let explicit = PatchView {
            name: Maybe::Skip,
            config: Some(
                serde_json::json!({ "coverFieldId": id(99) })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
            config_version: None,
        };
        let err = explicit
            .apply_config(ViewKind::Gallery, &default, &schema)
            .unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.coverFieldId"
        );

        let mut source = default.clone();
        source.card_field_ids = Some(vec![id(3)]);
        let copied = ViewConfig::duplicate_from(
            ViewKind::Gallery,
            &source,
            &schema,
            "画册副本",
            &[ViewCopyPart::TypeSpecific],
        )
        .unwrap();
        assert_eq!(copied.cover_field_id, Some(id(2)));
        assert_eq!(copied.card_field_ids, Some(vec![id(3)]));

        let cleaned = source.clone().remove_field(id(2));
        assert_eq!(cleaned.cover_field_id, None);
        cleaned.validate(ViewKind::Gallery, &schema).unwrap();

        let no_attachment = TableSchema::new(
            Uuid::nil(),
            vec![ft(1, "title", FieldType::SingleLineText, true)],
        );
        let no_cover = ViewConfig::default_for(ViewKind::Gallery, &no_attachment, "画册").unwrap();
        assert_eq!(no_cover.cover_field_id, None);
        no_cover
            .validate(ViewKind::Gallery, &no_attachment)
            .unwrap();
    }

    /// 任意类型的字段（测试用）。选项类的字段拿到空选项列表。
    fn ft(n: u8, key: &str, ty: FieldType, required: bool) -> FieldDef {
        let mut fd = FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: format!("f{n}"),
            ty,
            options: None,
            is_required: required,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap();
        fd.key = key.to_string();
        fd
    }

    #[test]
    fn view_defaults() {
        let text_only = TableSchema::new(
            Uuid::nil(),
            vec![ft(1, "a", FieldType::SingleLineText, false)],
        );
        let err = ViewConfig::default_for(ViewKind::Kanban, &text_only, "x").unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "type");
        assert!(ViewConfig::default_for(ViewKind::Calendar, &text_only, "x").is_err());

        let t = TableSchema::new(
            Uuid::nil(),
            vec![
                ft(1, "a", FieldType::SingleLineText, true),
                ft(2, "s", FieldType::SingleSelect, false),
                ft(3, "d", FieldType::Date, false),
                ft(4, "n", FieldType::AutoNumber, false),
            ],
        );
        let k = ViewConfig::default_for(ViewKind::Kanban, &t, "按状态").unwrap();
        assert_eq!(k.group_field_id, Some(id(2)));
        k.validate(ViewKind::Kanban, &t).unwrap();

        let c = ViewConfig::default_for(ViewKind::Calendar, &t, "日历").unwrap();
        assert_eq!(c.start_field_id, Some(id(3)));
        c.validate(ViewKind::Calendar, &t).unwrap();
        let g = ViewConfig::default_for(ViewKind::Gantt, &t, "甘特").unwrap();
        assert_eq!(g.include_weekends, Some(true));
        assert!(g.include_weekends());

        let fm = ViewConfig::default_for(ViewKind::Form, &t, "报名").unwrap();
        let form = fm.form.as_ref().unwrap();
        assert_eq!(form.title, "报名");
        assert_eq!(
            form.fields.iter().map(|x| x.field_id).collect::<Vec<_>>(),
            vec![id(1), id(2), id(3)],
            "自动编号是只读字段，不进表单"
        );
        assert_eq!(form.fields[0].required, Some(true), "字段必填 → 表单必填");
        assert!(!form.required_for(t.get(id(2)).unwrap()));
        assert_eq!(
            form.label_for(t.get(id(1)).unwrap()),
            "f1",
            "没覆盖标签用字段名"
        );
        fm.validate(ViewKind::Form, &t).unwrap();

        // 表单不能把必填放宽
        let mut loose = fm.clone();
        loose.form.as_mut().unwrap().fields[0].required = Some(false);
        let err = loose.validate(ViewKind::Form, &t).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "config.form.fields");
        // 过去的截止时间 = 不开放
        let mut expired = fm.clone();
        expired.form.as_mut().unwrap().expires_at = Some("2020-01-01T00:00:00Z".into());
        assert!(
            !expired
                .form
                .as_ref()
                .unwrap()
                .is_open(crate::time::now_ms())
        );
        let mut bad = fm.clone();
        bad.form.as_mut().unwrap().expires_at = Some("明天".into());
        assert!(bad.validate(ViewKind::Form, &t).is_err());
        // 表单不能没有 form
        assert!(ViewConfig::default().validate(ViewKind::Form, &t).is_err());

        // 看板带了网格的键：validate 直接拒；normalize 先跑就把键丢掉
        let stray = ViewConfig {
            group_field_id: Some(id(2)),
            row_height: Some(36),
            ..Default::default()
        };
        let err = stray.validate(ViewKind::Kanban, &t).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "config.rowHeight");
        let cleaned = stray.clone().normalize(ViewKind::Kanban, &t);
        assert_eq!(cleaned.row_height, None);
        cleaned.validate(ViewKind::Kanban, &t).unwrap();

        // 看板只能按单选 / 多选 / 复选框分列
        let bad = ViewConfig {
            group_field_id: Some(id(1)),
            ..Default::default()
        };
        assert!(bad.validate(ViewKind::Kanban, &t).is_err());
        // 日历的开始字段必须是日期类
        let bad = ViewConfig {
            start_field_id: Some(id(2)),
            ..Default::default()
        };
        assert!(bad.validate(ViewKind::Calendar, &t).is_err());
        // 网格行高只有三档；汇总函数要适用于字段
        let bad = ViewConfig {
            row_height: Some(40),
            ..Default::default()
        };
        assert!(bad.validate(ViewKind::Grid, &t).is_err());
        let bad = ViewConfig {
            summaries: Some(BTreeMap::from([(id(3), AggFn::Sum)])),
            ..Default::default()
        };
        assert!(
            bad.validate(ViewKind::Grid, &t).is_err(),
            "日期字段不能 sum"
        );

        // 传输名
        assert_eq!(ViewKind::parse("gantt"), Some(ViewKind::Gantt));
        assert_eq!(serde_json::to_value(ViewKind::Form).unwrap(), "form");
        assert_eq!(ViewKind::Grid.config_keys().len(), 9);
        assert!(ViewKind::Grid.config_keys().contains(&"groupOrder"));

        // 建视图：没传配置用默认值；传了在默认值上合并
        let cv: CreateView =
            serde_json::from_value(json!({"type": "kanban", "name": " 看板 "})).unwrap();
        let (kind, name, cfg) = cv.build(&t).unwrap();
        assert_eq!((kind, name.as_str()), (ViewKind::Kanban, "看板"));
        assert_eq!(cfg.group_field_id, Some(id(2)));
        let cv: CreateView = serde_json::from_value(
            json!({"type": "grid", "name": "网格", "config": {"rowHeight": 88, "groupFieldId": id(2)}}),
        )
        .unwrap();
        let (_, _, cfg) = cv.build(&t).unwrap();
        assert_eq!(
            (cfg.row_height, cfg.group_field_id),
            (Some(88), Some(id(2)))
        );
        let cv: CreateView = serde_json::from_value(
            json!({"type": "form", "name": "表单", "config": {"groupFieldId": id(2)}}),
        )
        .unwrap();
        assert!(cv.build(&t).is_err(), "表单视图不认 groupFieldId");
    }

    #[test]
    fn p4_view_summaries_accept_numeric_derived_fields() {
        let mut formula = ft(4, "derived", FieldType::Number, false);
        formula.ty = FieldType::Formula;
        formula.options = crate::field::FieldOptions::Formula {
            source: None,
            sources: Default::default(),
            expression: "1".into(),
            result_type: crate::formula::FormulaType::Number,
            display: None,
        };
        let mut rollup = ft(5, "rollup", FieldType::Number, false);
        rollup.ty = FieldType::Rollup;
        rollup.options = crate::field::FieldOptions::Rollup {
            link_field_id: id(6),
            target_field_id: id(7),
            agg: crate::field::RollupAgg::Sum,
            filter: None,
            display: None,
        };
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![
                ft(1, "title", FieldType::SingleLineText, true),
                ft(2, "status", FieldType::SingleSelect, false),
                ft(3, "amount", FieldType::Number, false),
                formula,
                rollup,
            ],
        );
        let grid = ViewConfig {
            summaries: Some(BTreeMap::from([
                (id(4), AggFn::Median),
                (id(5), AggFn::StdDev),
            ])),
            ..Default::default()
        };
        grid.validate(ViewKind::Grid, &schema).unwrap();
        let kanban = ViewConfig {
            group_field_id: Some(id(2)),
            stack_field_id: Some(id(4)),
            stack_fn: Some(AggFn::Range),
            ..Default::default()
        };
        kanban.validate(ViewKind::Kanban, &schema).unwrap();

        let mut text_formula = schema.get(id(4)).unwrap().clone();
        text_formula.options = crate::field::FieldOptions::Formula {
            source: None,
            sources: Default::default(),
            expression: "x".into(),
            result_type: crate::formula::FormulaType::Text,
            display: None,
        };
        let text_schema = TableSchema::new(
            Uuid::nil(),
            schema
                .fields
                .iter()
                .map(|f| {
                    if f.id == id(4) {
                        text_formula.clone()
                    } else {
                        f.clone()
                    }
                })
                .collect(),
        );
        assert!(grid.validate(ViewKind::Grid, &text_schema).is_err());
    }

    #[test]
    fn predecessor_field_must_be_a_self_table_multi_link() {
        use crate::field::FieldOptions;
        let link = |n: u8, table_id: Uuid, multiple: bool, bidirectional: bool| -> FieldDef {
            let mut fd = FieldDef::validate_new(NewField {
                table_id: Uuid::nil(),
                id: Uuid::from_u128(u128::from(n)),
                name: format!("l{n}"),
                ty: FieldType::Link,
                options: Some(FieldOptions::Link {
                    table_id,
                    multiple,
                    bidirectional,
                    reverse_field_id: None,
                    filter: None,
                }),
                is_required: false,
                default_value: None,
                description: None,
                position: i64::from(n),
            })
            .unwrap();
            fd.key = format!("k{n}");
            fd
        };
        let t = TableSchema::new(
            Uuid::nil(),
            vec![
                ft(1, "a", FieldType::SingleLineText, true),
                ft(3, "d", FieldType::Date, false),
                link(5, Uuid::nil(), true, false),
                link(6, Uuid::nil(), true, true),
                link(7, Uuid::nil(), false, false),
                link(8, Uuid::from_u128(9), true, false),
            ],
        );
        let with = |pid: Uuid| ViewConfig {
            start_field_id: Some(id(3)),
            predecessor_field_id: Some(pid),
            ..Default::default()
        };
        with(id(5)).validate(ViewKind::Gantt, &t).unwrap();
        // 文本 / 日期 / 双向 / 单条 / 跨表 都不行
        for bad in [id(1), id(3), id(6), id(7), id(8)] {
            let err = with(bad).validate(ViewKind::Gantt, &t).unwrap_err();
            assert_eq!(
                err.details.as_ref().unwrap()["field"],
                "config.predecessorFieldId",
                "{bad}"
            );
        }
        // 只有甘特认这个键
        let err = with(id(5)).validate(ViewKind::Calendar, &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.predecessorFieldId"
        );
        let stray = ViewConfig {
            predecessor_field_id: Some(id(5)),
            ..Default::default()
        };
        let err = stray.validate(ViewKind::Grid, &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.predecessorFieldId"
        );
        assert_eq!(
            with(id(5))
                .normalize(ViewKind::Calendar, &t)
                .predecessor_field_id,
            None
        );
        assert_eq!(
            with(id(99))
                .normalize(ViewKind::Gantt, &t)
                .predecessor_field_id,
            None
        );
        assert_eq!(
            with(id(7))
                .normalize(ViewKind::Gantt, &t)
                .predecessor_field_id,
            Some(id(7)),
            "字段还在只是不合规：normalize 不悄悄丢，留给 validate 报 400"
        );
        assert!(
            with(id(7))
                .normalize(ViewKind::Gantt, &t)
                .validate(ViewKind::Gantt, &t)
                .is_err(),
            "明确指了单值关联 → 400"
        );
        assert_eq!(with(id(5)).remove_field(id(5)).predecessor_field_id, None);
        // 失权（visible_schema 去掉前置字段）后连线一张都不出
        let mut sc = crate::scope::Scope::default();
        sc.hidden.insert(id(5));
        let visible = sc.visible_schema(&t);
        assert_eq!(
            with(id(5))
                .normalize(ViewKind::Gantt, &visible)
                .predecessor_field_id,
            None
        );
    }

    #[test]
    fn removing_a_field_cleans_every_reference() {
        let t = TableSchema::new(
            Uuid::nil(),
            vec![
                ft(1, "a", FieldType::SingleLineText, false),
                ft(2, "s", FieldType::SingleSelect, false),
                ft(3, "amt", FieldType::Number, false),
            ],
        );
        let cfg: ViewConfig = serde_json::from_value(json!({
            "fieldOrder": [id(3), id(2)],
            "columnWidth": {id(2): 200},
            "cardFieldIds": [id(2), id(3)],
            "groupFieldId": id(2),
            "stackFieldId": id(3),
            "stackFn": "sum",
            "filter": {"conj": "and", "children": [
                {"fieldId": id(2), "op": "eq", "value": "x"},
                {"fieldId": id(3), "op": "gt", "value": 1},
                {"conj": "or", "children": [{"fieldId": id(3), "op": "lt", "value": 9}]}
            ]},
            "sort": [{"fieldId": id(2), "direction": "asc"}, {"fieldId": id(1), "direction": "asc"}]
        }))
        .unwrap();
        let out = cfg.clone().remove_field(id(2));
        assert_eq!(out.group_field_id, None);
        assert_eq!(
            (out.stack_field_id, out.stack_fn),
            (Some(id(3)), Some(AggFn::Sum)),
            "列底汇总没引用被删的字段，不动"
        );
        assert_eq!(out.card_field_ids, Some(vec![id(3)]));
        assert_eq!(out.column_width.get(&id(2)), None);
        assert_eq!(out.field_order, vec![id(3)]);
        let rule = serde_json::to_value(&out.filter).unwrap();
        assert_eq!(
            rule["children"].as_array().unwrap().len(),
            2,
            "只摘掉引用它的那条规则，别的组和规则留着"
        );
        assert_eq!(out.sort.len(), 1);
        // 剩下的规则也引用被删字段 → 整棵树空 → filter 变 null
        let out = out.remove_field(id(3));
        assert_eq!(out.filter, None);
        assert_eq!(out.card_field_ids, Some(vec![]));
        assert!(
            out.stack_field_id.is_none() && out.stack_fn.is_none(),
            "汇总字段没了，函数一起摘掉"
        );
        // 表单字段也被摘掉
        let fm = ViewConfig::default_for(ViewKind::Form, &t, "x").unwrap();
        assert_eq!(fm.form.as_ref().unwrap().fields.len(), 3);
        assert_eq!(
            fm.remove_field(id(2)).form.as_ref().unwrap().fields.len(),
            2
        );
    }

    /// 邮箱格式的单行文本字段（X2 回执字段用）。
    fn f_email(n: u8, key: &str) -> FieldDef {
        let mut fd = ft(n, key, FieldType::SingleLineText, false);
        fd.options = crate::field::FieldOptions::Text {
            format: crate::text_format::TextFormat::Email,
        };
        fd
    }

    fn form_schema() -> TableSchema {
        TableSchema::new(
            Uuid::nil(),
            vec![
                f(1, "a", true),
                f_email(2, "e"),
                ft(3, "s", FieldType::SingleSelect, false),
            ],
        )
    }

    /// X2-1：没配新字段的旧表单，JSON 往返一个字节都不变。
    #[test]
    fn x2_old_form_json_unchanged() {
        let raw = json!({"title": "报名", "fields": [{"fieldId": id(1)}], "submitAnother": true, "closed": false});
        let form: FormConfig = serde_json::from_value(raw.clone()).unwrap();
        assert!(form.logo_asset_id.is_none() && form.notify_member_ids.is_empty());
        assert_eq!(
            serde_json::to_value(&form).unwrap(),
            raw,
            "缺省字段不写进 JSON"
        );
        let fm = ViewConfig::default_for(ViewKind::Form, &form_schema(), "报名").unwrap();
        assert!(!serde_json::to_string(&fm).unwrap().contains("logoAssetId"));
    }

    /// X2-1：跳转地址——站内路径放行；协议相对、http、javascript、data、名单外域名拒绝。
    #[test]
    fn x2_redirect_url_rules() {
        for good in [
            "/thanks",
            "/f/abc?x=1#top",
            " /thanks ",
            "https://partner.example.com/thanks",
            "HTTPS://Partner.Example.com/thanks",
        ] {
            assert!(
                FormConfig::normalize_redirect_url(good).is_ok(),
                "{good} 应放行"
            );
        }
        assert_eq!(
            FormConfig::normalize_redirect_url(" /thanks ").unwrap(),
            "/thanks"
        );
        for bad in [
            "//evil.example/x",
            "/\\evil.example",
            "http://partner.example.com",
            "javascript:alert(1)",
            "data:text/html,x",
            "evil.example/x",
            "https://user:pw@partner.example.com",
            "https://",
            "/a b",
            "https://partner.example.com/ a",
            // https: 后面紧跟多字节字符：前缀按字节比，不能 panic；WHATWG 解析容忍这种写法，我们不容忍
            "https:xé@example.com",
            "https:例え.jp",
            "",
        ] {
            assert!(
                FormConfig::normalize_redirect_url(bad).is_err(),
                "{bad:?} 应拒绝"
            );
        }
        // 两层共用同一套形状规则：WHATWG 解析器放行的 "https:host" 在名单判定这里也不算数
        let hosts = vec!["example.com".to_string()];
        assert!(
            !FormConfig::redirect_allowed("https:xé@example.com", &hosts),
            "https: 后接多字节字符不能借解析器的容忍混过名单"
        );
        let hosts = vec!["xn--r8jz45g.jp".to_string()];
        assert!(!FormConfig::redirect_allowed("https:例え.jp", &hosts));
        assert!(FormConfig::redirect_allowed("HTTPS://例え.jp/x", &hosts));
        let hosts = vec!["partner.example.com".to_string()];
        assert!(
            FormConfig::redirect_allowed("/thanks", &hosts),
            "站内路径总是允许"
        );
        assert!(
            FormConfig::redirect_allowed("https://Partner.Example.com:8443/x", &hosts),
            "忽略大小写和端口"
        );
        assert!(
            !FormConfig::redirect_allowed("https://sub.partner.example.com/x", &hosts),
            "子域名不算"
        );
        assert!(!FormConfig::redirect_allowed(
            "https://evil.example/x",
            &hosts
        ));
        assert!(
            !FormConfig::redirect_allowed("https://partner.example.com/x", &[]),
            "名单为空 = 只允许站内"
        );
        assert_eq!(
            FormConfig::redirect_host("https://partner.example.com/x").as_deref(),
            Some("partner.example.com")
        );
        assert_eq!(FormConfig::redirect_host("/x"), None);
    }

    /// X2（复审项）：跳转地址保存时去首尾空白后写回——入库的就是整理后的值，匿名页按它跳转；
    /// 中间的空白 / 反斜杠仍由 validate 拒，不悄悄改写。
    #[test]
    fn x2_normalize_trims_redirect_url() {
        let t = form_schema();
        let fm = ViewConfig::default_for(ViewKind::Form, &t, "报名").unwrap();
        let patch =
            json!({"form": {"title": "报名", "redirectUrl": "\thttps://partner.example.com/x "}});
        let merged =
            merge_config(ViewKind::Form, fm.clone(), patch.as_object().unwrap(), &t).unwrap();
        assert_eq!(
            merged.form.as_ref().unwrap().redirect_url.as_deref(),
            Some("https://partner.example.com/x")
        );
        let patch =
            json!({"form": {"title": "报名", "redirectUrl": "https://partner.example.com/a b"}});
        let err =
            merge_config(ViewKind::Form, fm.clone(), patch.as_object().unwrap(), &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.form.redirectUrl",
            "中间的空白不能被改写成合法地址，要拒"
        );
    }

    /// X2-1：回执字段必须放进表单且是邮箱格式；删字段时解除回执而不是阻止。
    #[test]
    fn x2_receipt_field_rules() {
        let t = form_schema();
        let fm = ViewConfig::default_for(ViewKind::Form, &t, "报名").unwrap();
        let mut cfg = fm.clone();
        cfg.form.as_mut().unwrap().receipt_email_field_id = Some(id(2));
        cfg.validate(ViewKind::Form, &t).unwrap();

        let mut hidden = fm.clone();
        hidden
            .form
            .as_mut()
            .unwrap()
            .fields
            .retain(|ff| ff.field_id != id(2));
        hidden.form.as_mut().unwrap().receipt_email_field_id = Some(id(2));
        let err = hidden.validate(ViewKind::Form, &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.form.receiptEmailFieldId",
            "隐藏的回执字段被拒"
        );

        let mut plain = fm.clone();
        plain.form.as_mut().unwrap().receipt_email_field_id = Some(id(1));
        let err = plain.validate(ViewKind::Form, &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.form.receiptEmailFieldId",
            "普通文本字段不行"
        );

        // PATCH 合并（form 整个对象替换）：空白地址 = 不跳转，成员去重
        let patch = json!({
            "form": {
                "title": "报名",
                "fields": [{"fieldId": id(1)}, {"fieldId": id(2)}, {"fieldId": id(3)}],
                "receiptEmailFieldId": id(2),
                "redirectUrl": "  ",
                "notifyMemberIds": [id(7), id(7)]
            }
        });
        let merged =
            merge_config(ViewKind::Form, fm.clone(), patch.as_object().unwrap(), &t).unwrap();
        let form = merged.form.as_ref().unwrap();
        assert_eq!(form.receipt_email_field_id, Some(id(2)));
        assert!(form.redirect_url.is_none(), "空白地址 = 不跳转");
        assert_eq!(form.notify_member_ids, vec![id(7)], "成员去重");
        let bad = json!({"form": {"title": "报名", "redirectUrl": "//evil.example"}});
        let err =
            merge_config(ViewKind::Form, fm.clone(), bad.as_object().unwrap(), &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.form.redirectUrl"
        );

        // 删掉回执字段 → 解除回执；删别的字段不受影响
        assert_eq!(
            merged
                .clone()
                .remove_field(id(2))
                .form
                .unwrap()
                .receipt_email_field_id,
            None
        );
        assert_eq!(
            merged
                .remove_field(id(3))
                .form
                .unwrap()
                .receipt_email_field_id,
            Some(id(2))
        );

        let mut cfg = fm;
        cfg.form.as_mut().unwrap().notify_member_ids = (0..=MAX_FORM_NOTIFY_MEMBERS as u16)
            .map(|i| Uuid::from_u128(u128::from(i)))
            .collect();
        let err = cfg.validate(ViewKind::Form, &t).unwrap_err();
        assert_eq!(
            err.details.as_ref().unwrap()["field"],
            "config.form.notifyMemberIds"
        );
    }

    // ── V3 视图复制（设计 07 #v3，验收 V3-1）──

    fn v3_schema() -> TableSchema {
        TableSchema::new(
            Uuid::nil(),
            vec![
                f(1, "aaa", true),
                f(2, "bbb", false),
                f(3, "ccc", false),
                ft(4, "amt", FieldType::Number, false),
                ft(5, "st", FieldType::SingleSelect, false),
                ft(6, "d", FieldType::Date, false),
            ],
        )
    }

    /// V3-1：只勾筛选与列宽 → 字段顺序、行高回默认；勾了的维度原样带走。
    #[test]
    fn v3_1_duplicate_only_checked_parts() {
        let t = v3_schema();
        let src: ViewConfig = serde_json::from_value(json!({
            "fieldOrder": [id(3), id(2), id(1), id(4), id(5), id(6)],
            "hiddenFieldIds": [id(2)],
            "columnWidth": {id(2): 300, id(3): 220},
            "rowHeight": 88,
            "filter": {"conj": "and", "children": [{"fieldId": id(3), "op": "eq", "value": "x"}]},
            "sort": [{"fieldId": id(4), "direction": "desc"}],
            "groupFieldId": id(5),
            "summaries": {id(4): "sum"}
        }))
        .unwrap();
        let out = ViewConfig::duplicate_from(
            ViewKind::Grid,
            &src,
            &t,
            "副本",
            &[ViewCopyPart::Filter, ViewCopyPart::ColumnWidth],
        )
        .unwrap();
        assert_eq!(out.filter, src.filter, "勾了筛选就带走");
        assert_eq!(out.column_width, src.column_width, "勾了列宽就带走");
        assert_eq!(
            out.field_order,
            vec![id(1), id(2), id(3), id(4), id(5), id(6)],
            "没勾顺序 → 建视图时的默认顺序"
        );
        assert_eq!(out.row_height, Some(ROW_HEIGHTS[0]), "没勾行高 → 回默认");
        assert!(out.sort.is_empty() && out.group_field_id.is_none());
        assert!(out.hidden_field_ids.is_empty() && out.summaries.is_none());
        assert!(out.validate(ViewKind::Grid, &t).is_ok());

        let all = ViewCopyPart::for_kind(ViewKind::Grid);
        assert_eq!(all.len(), 8, "网格没有「类型专属设置」");
        let out = ViewConfig::duplicate_from(ViewKind::Grid, &src, &t, "副本", &all).unwrap();
        assert_eq!(
            out.field_order,
            vec![id(3), id(1), id(4), id(5), id(6)],
            "全勾 = 隐藏的从顺序里摘掉"
        );
        assert_eq!(out.hidden_field_ids, vec![id(2)]);
        assert_eq!(out.row_height, Some(88));
        assert_eq!(out.sort, src.sort);
        assert_eq!(out.group_field_id, Some(id(5)));
        assert_eq!(out.summaries, src.summaries);
    }

    /// V3-1：非法维度报错——不认识的字符串反序列化失败；这种视图没有的维度 → 400 details.field=parts。
    #[test]
    fn v3_1_duplicate_rejects_foreign_part() {
        assert!(
            serde_json::from_value::<DuplicateView>(json!({"name": "x", "parts": ["bogus"]}))
                .is_err()
        );
        let req: DuplicateView =
            serde_json::from_value(json!({"name": " x ", "parts": ["rowHeight"]})).unwrap();
        let err = req.build(ViewKind::Kanban).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "parts");
        let req: DuplicateView =
            serde_json::from_value(json!({"name": "x", "parts": ["filter", "filter", "grouping"]}))
                .unwrap();
        assert_eq!(
            req.build(ViewKind::Kanban).unwrap(),
            (
                "x".to_string(),
                vec![ViewCopyPart::Filter, ViewCopyPart::Grouping]
            ),
            "维度去重"
        );
        let req: DuplicateView = serde_json::from_value(json!({"name": "  "})).unwrap();
        assert_eq!(
            req.build(ViewKind::Grid).unwrap_err().details.unwrap()["field"],
            "name"
        );
        for (kind, n) in [
            (ViewKind::Kanban, 4),
            (ViewKind::Calendar, 4),
            (ViewKind::Gantt, 3),
            (ViewKind::Form, 3),
        ] {
            assert_eq!(ViewCopyPart::for_kind(kind).len(), n, "{kind:?}");
        }
    }

    /// V3-1：删列后不带孤立引用——源里指向已删字段的顺序 / 列宽 / 筛选 / 排序 / 标题全部清掉。
    #[test]
    fn v3_1_duplicate_drops_orphans() {
        let t = v3_schema();
        let src: ViewConfig = serde_json::from_value(json!({
            "fieldOrder": [id(99), id(3)],
            "hiddenFieldIds": [id(99)],
            "columnWidth": {id(99): 300, id(3): 220},
            "filter": {"conj": "and", "children": [
                {"fieldId": id(99), "op": "eq", "value": "gone"},
                {"conj": "or", "children": [{"fieldId": id(99), "op": "is_empty"}]},
                {"fieldId": id(3), "op": "eq", "value": "keep"}
            ]},
            "sort": [{"fieldId": id(99), "direction": "asc"}, {"fieldId": id(3), "direction": "desc"}],
            "summaries": {id(99): "sum"}
        }))
        .unwrap();
        let out = ViewConfig::duplicate_from(
            ViewKind::Grid,
            &src,
            &t,
            "副本",
            &ViewCopyPart::for_kind(ViewKind::Grid),
        )
        .unwrap();
        assert!(
            !serde_json::to_string(&out)
                .unwrap()
                .contains(&id(99).to_string())
        );
        let filter = serde_json::to_value(&out.filter).unwrap();
        assert_eq!(
            filter["children"].as_array().unwrap().len(),
            1,
            "空掉的组也摘掉"
        );
        assert_eq!(out.sort.len(), 1);
        assert_eq!(out.field_order, vec![id(3)]);

        // 看板 / 日历的分组、开始字段已不在表里 → 退回默认字段，不出无效副本
        let mut kanban = ViewConfig::default_for(ViewKind::Kanban, &t, "k").unwrap();
        kanban.group_field_id = Some(id(99));
        kanban.stack_field_id = Some(id(4));
        kanban.stack_fn = Some(AggFn::Sum);
        let out = ViewConfig::duplicate_from(
            ViewKind::Kanban,
            &kanban,
            &t,
            "k 副本",
            &[ViewCopyPart::Grouping],
        )
        .unwrap();
        assert_eq!(out.group_field_id, Some(id(5)), "退回默认分组字段");
        assert!(
            out.stack_field_id.is_none() && out.stack_fn.is_none(),
            "分组换了，列底汇总跟着清"
        );
        let mut cal = ViewConfig::default_for(ViewKind::Calendar, &t, "c").unwrap();
        cal.start_field_id = Some(id(99));
        let out = ViewConfig::duplicate_from(
            ViewKind::Calendar,
            &cal,
            &t,
            "c 副本",
            &[ViewCopyPart::TypeSpecific],
        )
        .unwrap();
        assert_eq!(out.start_field_id, Some(id(6)));

        // 源的筛选只引用已删字段 → 副本没有筛选
        let only_gone = ViewConfig {
            filter: Some(
                serde_json::from_value(
                    json!({"children": [{"fieldId": id(99), "op": "is_empty"}]}),
                )
                .unwrap(),
            ),
            ..Default::default()
        };
        let out = ViewConfig::duplicate_from(
            ViewKind::Grid,
            &only_gone,
            &t,
            "x",
            &[ViewCopyPart::Filter],
        )
        .unwrap();
        assert!(out.filter.is_none());
    }

    /// V3-1：看板分列（分组字段 + 列底汇总 + 收起空列）成套复制；卡片字段属于类型专属。
    #[test]
    fn v3_1_duplicate_kanban_grouping_is_a_set() {
        let t = v3_schema();
        let src: ViewConfig = serde_json::from_value(json!({
            "groupFieldId": id(5), "stackFieldId": id(4), "stackFn": "sum", "hideEmptyStacks": true,
            "cardFieldIds": [id(1), id(3)],
            "filter": {"children": [{"fieldId": id(3), "op": "is_empty"}]},
            "sort": [{"fieldId": id(4), "direction": "asc"}]
        }))
        .unwrap();
        let out = ViewConfig::duplicate_from(
            ViewKind::Kanban,
            &src,
            &t,
            "k 副本",
            &[ViewCopyPart::Grouping],
        )
        .unwrap();
        assert_eq!(out.group_field_id, Some(id(5)));
        assert_eq!(
            (out.stack_field_id, out.stack_fn),
            (Some(id(4)), Some(AggFn::Sum))
        );
        assert_eq!(out.hide_empty_stacks, Some(true));
        assert!(out.card_field_ids().is_empty() && out.filter.is_none() && out.sort.is_empty());
        let out = ViewConfig::duplicate_from(
            ViewKind::Kanban,
            &src,
            &t,
            "k 副本",
            &[ViewCopyPart::TypeSpecific],
        )
        .unwrap();
        assert_eq!(out.card_field_ids, Some(vec![id(1), id(3)]));
        assert!(out.stack_field_id.is_none() && out.hide_empty_stacks.is_none());

        // 日历：起止 / 显示 / 标题 / 分隔符成套；每日统计归「汇总」
        let src: ViewConfig = serde_json::from_value(json!({
            "startFieldId": id(6), "endFieldId": id(6), "displayFieldId": id(1),
            "titleFieldIds": [id(1), id(3)], "titleSeparator": " · ",
            "dailySummaries": [{"fn": "count"}]
        }))
        .unwrap();
        let out = ViewConfig::duplicate_from(
            ViewKind::Calendar,
            &src,
            &t,
            "c 副本",
            &[ViewCopyPart::Summaries],
        )
        .unwrap();
        assert_eq!(out.daily_summaries, src.daily_summaries);
        assert!(out.end_field_id.is_none() && out.title_field_ids.is_none());
        let out = ViewConfig::duplicate_from(
            ViewKind::Calendar,
            &src,
            &t,
            "c 副本",
            &[ViewCopyPart::TypeSpecific],
        )
        .unwrap();
        assert_eq!(
            (out.start_field_id, out.end_field_id, out.display_field_id),
            (Some(id(6)), Some(id(6)), Some(id(1)))
        );
        assert_eq!(out.title_field_ids, Some(vec![id(1), id(3)]));
        assert_eq!(out.title_separator.as_deref(), Some(" · "));
        assert!(out.daily_summaries.is_none());
    }

    /// V3-1 / X2：复制表单带走布局与文案，不带品牌图、外部跳转、回执收件人、投递目标。
    #[test]
    fn v3_1_duplicate_form_without_delivery() {
        let t = form_schema();
        let owner = Uuid::from_u128(42);
        let mut src = ViewConfig::default_for(ViewKind::Form, &t, "报名").unwrap();
        let form = src.form.as_mut().unwrap();
        form.description = Some("请如实填写".into());
        form.success_message = Some("已收到".into());
        form.submit_another = true;
        form.closed = true;
        form.expires_at = Some("2030-01-01T00:00:00Z".into());
        form.logo_asset_id = Some(Uuid::from_u128(7));
        form.banner_asset_id = Some(Uuid::from_u128(8));
        form.redirect_url = Some("/thanks".into());
        form.receipt_email_field_id = Some(id(2));
        form.notify_member_ids = vec![owner];
        src.validate(ViewKind::Form, &t).unwrap();
        let out = ViewConfig::duplicate_from(
            ViewKind::Form,
            &src,
            &t,
            "报名 副本",
            &[ViewCopyPart::Filter, ViewCopyPart::TypeSpecific],
        )
        .unwrap();
        let form = out.form.unwrap();
        assert_eq!(form.title, "报名");
        assert_eq!(form.description.as_deref(), Some("请如实填写"));
        assert_eq!(form.fields.len(), 3, "字段布局原样带走");
        assert_eq!(form.success_message.as_deref(), Some("已收到"));
        assert!(form.submit_another && form.closed);
        assert_eq!(form.expires_at.as_deref(), Some("2030-01-01T00:00:00Z"));
        assert!(form.logo_asset_id.is_none() && form.banner_asset_id.is_none());
        assert!(form.redirect_url.is_none() && form.receipt_email_field_id.is_none());
        assert!(form.notify_member_ids.is_empty());

        // 没勾类型专属 → 默认表单：标题 = 新名字，全部可写字段，不关闭
        let out = ViewConfig::duplicate_from(ViewKind::Form, &src, &t, "报名 副本", &[]).unwrap();
        let form = out.form.unwrap();
        assert_eq!(form.title, "报名 副本");
        assert_eq!(form.fields.len(), 3);
        assert!(!form.closed && !form.submit_another && form.expires_at.is_none());
    }

    // ───────────── V4 视图锁定 ─────────────

    #[test]
    fn v4_lock_serializes_compactly_and_round_trips() {
        // 协作中：只有 mode 一个键，页面不用区分「没有键」
        assert_eq!(
            serde_json::to_value(ViewLock::default()).unwrap(),
            serde_json::json!({ "mode": "collaborative" })
        );
        let at = crate::time::parse("2026-12-25T03:00:00.000Z").unwrap();
        let locked = ViewLock {
            mode: LockMode::Locked,
            locked_by: Some(id(9)),
            locked_at: Some(at),
        };
        let json = serde_json::to_value(locked).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "mode": "locked", "lockedBy": id(9), "lockedAt": "2026-12-25T03:00:00.000Z" })
        );
        let back: ViewLock = serde_json::from_value(json).unwrap();
        assert_eq!(back, locked);
        assert!(back.is_locked());
        assert_eq!(LockMode::parse("locked"), Some(LockMode::Locked));
        assert_eq!(
            LockMode::parse("collaborative"),
            Some(LockMode::Collaborative)
        );
        assert_eq!(LockMode::parse("frozen"), None);
    }

    #[test]
    fn v4_view_defaults_lock_and_reads_version_from_patch() {
        // 老数据 / 老客户端不带 lock 与 configVersion：按协作中、版本 1 读
        let mut view = View {
            id: id(1),
            table_id: id(2),
            kind: ViewKind::Grid,
            name: "表格".into(),
            position: 1024,
            config: ViewConfig::default(),
            visible_roles: None,
            created_at: crate::time::now_ms(),
            updated_at: crate::time::now_ms(),
            lock: ViewLock::default(),
            config_version: 7,
            share_token: None,
        };
        let mut json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["configVersion"], 7);
        assert_eq!(json["lock"], serde_json::json!({ "mode": "collaborative" }));
        json.as_object_mut().unwrap().remove("lock");
        json.as_object_mut().unwrap().remove("configVersion");
        let back: View = serde_json::from_value(json).unwrap();
        assert_eq!(back.lock, ViewLock::default());
        assert_eq!(back.config_version, 1);

        view.lock = ViewLock {
            mode: LockMode::Locked,
            locked_by: None,
            locked_at: None,
        };
        let lock: SetViewLock =
            serde_json::from_value(serde_json::json!({ "mode": "locked" })).unwrap();
        assert_eq!(lock.mode, view.lock.mode);
        assert!(
            serde_json::from_value::<SetViewLock>(serde_json::json!({ "mode": "frozen" })).is_err()
        );
        assert!(
            serde_json::from_value::<SetViewLock>(serde_json::json!({ "mode": "locked", "by": 1 }))
                .is_err()
        );
        let res = ViewLockResponse::new(view.lock);
        assert!(!res.can_configure);
        assert_eq!(serde_json::to_value(res).unwrap()["canConfigure"], false);

        let patch: PatchView =
            serde_json::from_value(serde_json::json!({ "configVersion": 7 })).unwrap();
        assert_eq!(patch.config_version, Some(7));
        assert!(matches!(patch.name, Maybe::Skip) && patch.config.is_none());
        let patch: PatchView = serde_json::from_value(serde_json::json!({ "name": "x" })).unwrap();
        assert_eq!(patch.config_version, None);
    }
    fn id(n: u8) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }
}
