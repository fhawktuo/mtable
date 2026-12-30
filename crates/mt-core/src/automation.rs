//! 自动化：1 个触发器 + 有序步骤（业务说明书 §2.11；接口合同 docs/API-M3.md §4）。
//!
//! 这里只放领域：形状、解析与校验、模板取值、定时节拍。存储在 mt-db::automations，执行在 mt-worker。
//!
//! 定死的几条语义（合同 §4.4）：
//! - 自动化写入的记录不再触发自动化：靠 actor_kind = automation，扇出时过滤，这里不管；
//! - 运行日志存状态 / 耗时 / 错误；数据节点的预览与恢复信息另存为检查点；
//! - 同一条自动化串行；失败不自动重跑，「重新运行」是新排一次。
//!
//! 入参一律按 JSON 手工解析（不走 derive 反序列化）：details.field 要精确到 trigger.config.daysBefore 这种路径。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::de::DeserializeOwned;
use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::AppError;
use crate::field::{FieldDef, FieldType};
use crate::hook::HookField;
use crate::query::{FilterGroup, SortItem};
use crate::record::{Record, TableSchema};
use crate::time;
use crate::webhook::{
    MAX_HEADER_VALUE_LEN, MAX_HEADERS, MAX_URL_LEN, check_url, display_text_with_links,
};

pub const MAX_STEPS: usize = 32;
pub const MAX_NAME_CHARS: usize = 100;
pub const MAX_DESC_CHARS: usize = 500;
pub const MAX_STEP_NAME_CHARS: usize = 100;
pub const MAX_FIND_LIMIT: u32 = 100;
pub const DEFAULT_FIND_LIMIT: u32 = 10;
pub const MAX_DAYS_BEFORE: u16 = 365;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_BODY_CHARS: usize = 2000;
pub const MAX_HTTP_BODY_CHARS: usize = 64 * 1024;
/// 普通自动化的执行时限。
pub const RUN_TIMEOUT_SECS: u64 = 120;
pub const HTTP_TIMEOUT_SECS: u64 = 10;
/// HTTP 步骤的响应进输出前的截断
pub const MAX_HTTP_RESPONSE_CHARS: usize = 8 * 1024;
/// 按钮字段没有值：类型名字符串（字段类型本身见 field::FieldType）
pub const BUTTON_FIELD_TYPE: &str = "button";

/// 「参数不合法」，details.field 精确到路径（接受 String，省得到处 &）。
fn inv(field: impl AsRef<str>, reason: impl std::fmt::Display) -> AppError {
    crate::field::invalid(field.as_ref(), reason)
}

// ══ 触发器 ══

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerType {
    Manual,
    FileUploaded,
    RecordCreated,
    RecordDeleted,
    RecordUpdated,
    RecordEntersCondition,
    Schedule,
    FormSubmitted,
    ButtonClicked,
    RelativeDate,
    WebhookReceived,
}

impl TriggerType {
    pub const ALL: &'static [TriggerType] = &[
        TriggerType::Manual,
        TriggerType::FileUploaded,
        TriggerType::RecordCreated,
        TriggerType::RecordDeleted,
        TriggerType::RecordUpdated,
        TriggerType::RecordEntersCondition,
        TriggerType::Schedule,
        TriggerType::FormSubmitted,
        TriggerType::ButtonClicked,
        TriggerType::RelativeDate,
        TriggerType::WebhookReceived,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TriggerType::Manual => "manual",
            TriggerType::FileUploaded => "file_uploaded",
            TriggerType::RecordCreated => "record_created",
            TriggerType::RecordDeleted => "record_deleted",
            TriggerType::RecordUpdated => "record_updated",
            TriggerType::RecordEntersCondition => "record_enters_condition",
            TriggerType::Schedule => "schedule",
            TriggerType::FormSubmitted => "form_submitted",
            TriggerType::ButtonClicked => "button_clicked",
            TriggerType::RelativeDate => "relative_date",
            TriggerType::WebhookReceived => "webhook_received",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.as_str() == s)
    }

    /// 以表里的某条记录为上下文（手动跑要带 recordId）。
    pub fn needs_record(self) -> bool {
        matches!(
            self,
            TriggerType::RecordCreated
                | TriggerType::RecordDeleted
                | TriggerType::RecordUpdated
                | TriggerType::RecordEntersCondition
                | TriggerType::FormSubmitted
                | TriggerType::ButtonClicked
        )
    }

    /// 由记录事件扇出触发。
    pub fn from_events(self) -> bool {
        matches!(
            self,
            TriggerType::RecordCreated
                | TriggerType::RecordDeleted
                | TriggerType::RecordUpdated
                | TriggerType::RecordEntersCondition
                | TriggerType::FormSubmitted
        )
    }

    /// 由节拍触发。
    pub fn scheduled(self) -> bool {
        matches!(self, TriggerType::Schedule | TriggerType::RelativeDate)
    }

    /// 由入站 Webhook 触发（T3）：收件时入队，正文放进运行输入 `body`。
    pub fn from_webhook(self) -> bool {
        matches!(self, TriggerType::WebhookReceived)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Every {
    Day,
    Week,
    Month,
}

impl Every {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "day" => Some(Every::Day),
            "week" => Some(Every::Week),
            "month" => Some(Every::Month),
            _ => None,
        }
    }
}

/// 触发器配置。序列化形状就是合同的 trigger：{ type, config: { … } }。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "config",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum TriggerConfig {
    Manual {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        variables: Vec<Variable>,
    },
    FileUploaded {
        /// 样例文件的列名，仅用于编辑时提示，不参与运行时数据读取。
        #[serde(skip_serializing_if = "Vec::is_empty")]
        sample_columns: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        variables: Vec<Variable>,
    },
    RecordCreated {
        #[serde(skip_serializing_if = "Option::is_none")]
        condition: Option<FilterGroup>,
    },
    RecordDeleted {
        #[serde(skip_serializing_if = "Option::is_none")]
        condition: Option<FilterGroup>,
    },
    RecordUpdated {
        #[serde(skip_serializing_if = "Option::is_none")]
        watch_field_ids: Option<Vec<Uuid>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        condition: Option<FilterGroup>,
    },
    RecordEntersCondition {
        condition: FilterGroup,
    },
    Schedule {
        every: Every,
        time: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        weekday: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        month_day: Option<u8>,
    },
    FormSubmitted {
        view_id: Uuid,
    },
    ButtonClicked {
        field_id: Uuid,
    },
    RelativeDate {
        field_id: Uuid,
        days_before: u16,
        time: String,
    },
    /// 入站 Webhook（T3）：声明的输入字段、去重记录保留天数、编辑时的样例。
    WebhookReceived {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        fields: Vec<HookField>,
        retention_days: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sample: Option<Value>,
    },
}

/// 运行时要填的变量：步骤配置里用 {{vars.key}} 取值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Variable {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
}

pub const MAX_VARIABLES: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub config: TriggerConfig,
}

impl Trigger {
    pub fn kind(&self) -> TriggerType {
        match &self.config {
            TriggerConfig::Manual { .. } => TriggerType::Manual,
            TriggerConfig::FileUploaded { .. } => TriggerType::FileUploaded,
            TriggerConfig::RecordCreated { .. } => TriggerType::RecordCreated,
            TriggerConfig::RecordDeleted { .. } => TriggerType::RecordDeleted,
            TriggerConfig::RecordUpdated { .. } => TriggerType::RecordUpdated,
            TriggerConfig::RecordEntersCondition { .. } => TriggerType::RecordEntersCondition,
            TriggerConfig::Schedule { .. } => TriggerType::Schedule,
            TriggerConfig::FormSubmitted { .. } => TriggerType::FormSubmitted,
            TriggerConfig::ButtonClicked { .. } => TriggerType::ButtonClicked,
            TriggerConfig::RelativeDate { .. } => TriggerType::RelativeDate,
            TriggerConfig::WebhookReceived { .. } => TriggerType::WebhookReceived,
        }
    }

    /// 按 after 求值的条件（record_updated 的监听字段不在这里）。
    pub fn condition(&self) -> Option<&FilterGroup> {
        match &self.config {
            TriggerConfig::RecordCreated { condition }
            | TriggerConfig::RecordDeleted { condition }
            | TriggerConfig::RecordUpdated { condition, .. } => condition.as_ref(),
            TriggerConfig::RecordEntersCondition { condition } => Some(condition),
            _ => None,
        }
    }

    /// 「从不满足变成满足」：before 也要参与求值。
    pub fn uses_before(&self) -> bool {
        matches!(self.config, TriggerConfig::RecordEntersCondition { .. })
    }

    /// 运行时要填的变量（只有手动 / 文件上传触发器有）。
    pub fn variables(&self) -> &[Variable] {
        match &self.config {
            TriggerConfig::Manual { variables } | TriggerConfig::FileUploaded { variables, .. } => {
                variables
            }
            _ => &[],
        }
    }

    /// 监听字段；空 = 任意字段。
    pub fn watch_field_ids(&self) -> &[Uuid] {
        match &self.config {
            TriggerConfig::RecordUpdated {
                watch_field_ids, ..
            } => watch_field_ids.as_deref().unwrap_or(&[]),
            _ => &[],
        }
    }

    /// 入站 Webhook 声明的输入字段；别的触发器为空。
    pub fn hook_fields(&self) -> &[HookField] {
        match &self.config {
            TriggerConfig::WebhookReceived { fields, .. } => fields,
            _ => &[],
        }
    }

    /// 收件去重记录保留几天（入站 Webhook）；别的触发器 None。
    pub fn hook_retention_days(&self) -> Option<u16> {
        match &self.config {
            TriggerConfig::WebhookReceived { retention_days, .. } => Some(*retention_days),
            _ => None,
        }
    }

    /// 结构校验（不看表、字段是否存在：那在 validate_refs 里）。出错时 details.field 精确到 trigger.config.*。
    pub fn parse(v: &Value) -> Result<Trigger, AppError> {
        let obj = as_obj(v, "trigger")?;
        deny_unknown(obj, &["type", "config"], "trigger")?;
        let ty = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| inv("trigger.type", "必填"))?;
        let kind = TriggerType::parse(ty)
            .ok_or_else(|| inv("trigger.type", format!("不认识的触发器类型 {ty}")))?;
        let cfg_v = obj
            .get("config")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let cfg = as_obj(&cfg_v, "trigger.config")?;
        let p = "trigger.config";
        let config = match kind {
            TriggerType::Manual => {
                deny_unknown(cfg, &["variables"], p)?;
                let variables = parse_variables(cfg, p)?;
                TriggerConfig::Manual { variables }
            }
            TriggerType::FileUploaded => {
                deny_unknown(cfg, &["sampleColumns", "variables"], p)?;
                let sample_columns: Vec<String> = match cfg.get("sampleColumns") {
                    None => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .map_err(|_| inv(format!("{p}.sampleColumns"), "样例列名格式不正确"))?,
                };
                if sample_columns.len() > 500
                    || sample_columns
                        .iter()
                        .any(|s| s.trim().is_empty() || s.len() > 200)
                    || sample_columns.iter().collect::<HashSet<_>>().len() != sample_columns.len()
                {
                    return Err(inv(
                        format!("{p}.sampleColumns"),
                        "样例列名须唯一，每列不超过 200 字节，最多 500 列",
                    ));
                }
                let variables = parse_variables(cfg, p)?;
                TriggerConfig::FileUploaded {
                    sample_columns,
                    variables,
                }
            }
            TriggerType::RecordCreated => {
                deny_unknown(cfg, &["condition"], p)?;
                TriggerConfig::RecordCreated {
                    condition: opt_filter(cfg, "condition", p)?,
                }
            }
            TriggerType::RecordDeleted => {
                deny_unknown(cfg, &["condition"], p)?;
                TriggerConfig::RecordDeleted {
                    condition: opt_filter(cfg, "condition", p)?,
                }
            }
            TriggerType::RecordUpdated => {
                deny_unknown(cfg, &["watchFieldIds", "condition"], p)?;
                TriggerConfig::RecordUpdated {
                    watch_field_ids: opt_uuid_vec(cfg, "watchFieldIds", p)?,
                    condition: opt_filter(cfg, "condition", p)?,
                }
            }
            TriggerType::RecordEntersCondition => {
                deny_unknown(cfg, &["condition"], p)?;
                TriggerConfig::RecordEntersCondition {
                    condition: req_filter(cfg, "condition", p)?,
                }
            }
            TriggerType::Schedule => {
                deny_unknown(cfg, &["every", "time", "weekday", "monthDay"], p)?;
                let every = Every::parse(&req_str(cfg, "every", p)?)
                    .ok_or_else(|| inv(format!("{p}.every"), "只能是 day / week / month"))?;
                let time = parse_hhmm(&req_str(cfg, "time", p)?, &format!("{p}.time"))?;
                let weekday = opt_ranged(cfg, "weekday", p, 1, 7)?;
                let month_day = opt_ranged(cfg, "monthDay", p, 1, 28)?;
                match every {
                    Every::Day if weekday.is_some() || month_day.is_some() => {
                        return Err(inv(p, "按天触发不要带 weekday / monthDay"));
                    }
                    Every::Week if weekday.is_none() || month_day.is_some() => {
                        return Err(inv(
                            format!("{p}.weekday"),
                            "按周触发必须带 weekday（1 = 周一 … 7 = 周日），且不要 monthDay",
                        ));
                    }
                    Every::Month if month_day.is_none() || weekday.is_some() => {
                        return Err(inv(
                            format!("{p}.monthDay"),
                            "按月触发必须带 monthDay（1–28），且不要 weekday",
                        ));
                    }
                    _ => {}
                }
                TriggerConfig::Schedule {
                    every,
                    time,
                    weekday: weekday.map(|n| n as u8),
                    month_day: month_day.map(|n| n as u8),
                }
            }
            TriggerType::FormSubmitted => {
                deny_unknown(cfg, &["viewId"], p)?;
                TriggerConfig::FormSubmitted {
                    view_id: req_uuid(cfg, "viewId", p)?,
                }
            }
            TriggerType::ButtonClicked => {
                deny_unknown(cfg, &["fieldId"], p)?;
                TriggerConfig::ButtonClicked {
                    field_id: req_uuid(cfg, "fieldId", p)?,
                }
            }
            TriggerType::RelativeDate => {
                deny_unknown(cfg, &["fieldId", "daysBefore", "time"], p)?;
                TriggerConfig::RelativeDate {
                    field_id: req_uuid(cfg, "fieldId", p)?,
                    days_before: opt_ranged(cfg, "daysBefore", p, 0, MAX_DAYS_BEFORE as u32)?
                        .unwrap_or(0) as u16,
                    time: parse_hhmm(&req_str(cfg, "time", p)?, &format!("{p}.time"))?,
                }
            }
            TriggerType::WebhookReceived => {
                deny_unknown(cfg, &["fields", "retentionDays", "sample"], p)?;
                let fields = crate::hook::parse_fields(cfg.get("fields"), &format!("{p}.fields"))?;
                let retention_days = opt_ranged(
                    cfg,
                    "retentionDays",
                    p,
                    1,
                    crate::hook::MAX_HOOK_RETENTION_DAYS as u32,
                )?
                .unwrap_or(crate::hook::DEFAULT_HOOK_RETENTION_DAYS as u32)
                    as u16;
                let sample = match cfg.get("sample") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        crate::hook::validate_sample(&fields, v, &format!("{p}.sample"))?;
                        Some(v.clone())
                    }
                };
                TriggerConfig::WebhookReceived {
                    fields,
                    retention_days,
                    sample,
                }
            }
        };
        Ok(Trigger { config })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(&self.config).unwrap_or(Value::Null)
    }

    /// 下一次节拍（定时 / 相对日期）；别的触发器返回 None。
    /// after 之后（不含）的第一个时刻，按服务端时区算日界。
    pub fn next_run(&self, after: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
        let (every, time, weekday, month_day) = match &self.config {
            TriggerConfig::Schedule {
                every,
                time,
                weekday,
                month_day,
            } => (Some(*every), time, *weekday, *month_day),
            TriggerConfig::RelativeDate { time, .. } => (None, time, None, None),
            _ => return None,
        };
        let hhmm = hhmm_to_time(time)?;
        let mut day = after.with_timezone(&tz).date_naive();
        // 最多往后找 400 天：按月触发最坏 31 天，留足余量
        for _ in 0..400 {
            let hit = match every {
                None | Some(Every::Day) => true,
                Some(Every::Week) => {
                    day.weekday().num_days_from_monday() + 1 == weekday.unwrap_or(0) as u32
                }
                Some(Every::Month) => day.day() == month_day.unwrap_or(0) as u32,
            };
            if hit
                && let Some(at) = tz.from_local_datetime(&day.and_time(hhmm)).earliest()
                && at > after
            {
                return Some(at.with_timezone(&Utc));
            }
            day = day.checked_add_days(Days::new(1))?;
        }
        None
    }
}

impl Serialize for Trigger {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.config.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Trigger {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Trigger::parse(&v).map_err(D::Error::custom)
    }
}

// ══ 步骤 ══

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepType {
    UpdateRecord,
    CreateRecord,
    FindRecords,
    RunAutomation,
    AiGenerate,
    SendNotification,
    HttpRequest,
    ProcessData,
    FilterData,
    JoinData,
    Deduplicate,
    DropColumns,
    ImportRecords,
    Branch,
    Loop,
}

impl StepType {
    pub const ALL: &'static [StepType] = &[
        StepType::UpdateRecord,
        StepType::CreateRecord,
        StepType::FindRecords,
        StepType::RunAutomation,
        StepType::AiGenerate,
        StepType::SendNotification,
        StepType::HttpRequest,
        StepType::ProcessData,
        StepType::FilterData,
        StepType::JoinData,
        StepType::Deduplicate,
        StepType::DropColumns,
        StepType::ImportRecords,
        StepType::Branch,
        StepType::Loop,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            StepType::UpdateRecord => "update_record",
            StepType::CreateRecord => "create_record",
            StepType::FindRecords => "find_records",
            StepType::RunAutomation => "run_automation",
            StepType::AiGenerate => "ai_generate",
            StepType::SendNotification => "send_notification",
            StepType::HttpRequest => "http_request",
            StepType::ProcessData => "process_data",
            StepType::FilterData => "filter_data",
            StepType::JoinData => "join_data",
            StepType::Deduplicate => "deduplicate",
            StepType::DropColumns => "drop_columns",
            StepType::ImportRecords => "import_records",
            StepType::Branch => "branch",
            StepType::Loop => "loop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "GET" => Some(HttpMethod::Get),
            "POST" => Some(HttpMethod::Post),
            "PUT" => Some(HttpMethod::Put),
            "PATCH" => Some(HttpMethod::Patch),
            "DELETE" => Some(HttpMethod::Delete),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Patch => "PATCH",
            HttpMethod::Delete => "DELETE",
        }
    }
}

/// 更新谁：触发记录 / 指定记录 / 前面「查询记录」查到的每一条。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Target {
    Trigger,
    Record { record_id: String },
    Step { step_key: String },
}

/// 通知发给谁。M4 之前 base 就是默认用户一个人。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum To {
    Base,
    Users { user_ids: Vec<Uuid> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationChannel {
    InApp,
    Email,
    #[serde(rename = "dingtalk")]
    DingTalk,
    #[serde(rename = "wecom")]
    WeCom,
}

/// 表来源用字段 ID，批内来源用列名。组合键按位置对应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RowMatch {
    pub input: String,
    pub keys: Vec<String>,
    #[serde(default)]
    pub table_id: Option<Uuid>,
    #[serde(default)]
    pub source_keys: Vec<String>,
    #[serde(default)]
    pub mappings: Vec<MatchColumn>,
    #[serde(default)]
    pub when: Option<crate::import_plan::Conditions>,
    #[serde(default)]
    pub candidates: Option<crate::import_plan::Conditions>,
    #[serde(default)]
    pub review_missing: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchColumn {
    pub source: String,
    pub output: String,
}
impl RowMatch {
    pub fn sources(&self) -> impl Iterator<Item = &String> {
        self.source_keys
            .iter()
            .chain(self.mappings.iter().map(|m| &m.source))
    }
    pub fn inputs(&self) -> Vec<String> {
        let mut used = self.keys.clone();
        if self.table_id.is_none() {
            used.extend(self.sources().cloned());
        }
        for c in self.when.iter().chain(&self.candidates) {
            used.extend(c.fields());
        }
        used
    }
    fn validate(&self, join: bool) -> Result<(), String> {
        let invalid = |s: &String| s.trim().is_empty() || s.len() > 200 || s.contains("{{");
        let bad_keys = |v: &Vec<String>| {
            v.iter().any(invalid) || v.iter().collect::<HashSet<_>>().len() != v.len()
        };
        if self.input.is_empty()
            || !(1..=10).contains(&self.keys.len())
            || bad_keys(&self.keys)
            || bad_keys(&self.source_keys)
            || self.source_keys.len()
                != if join || self.table_id.is_some() {
                    self.keys.len()
                } else {
                    0
                }
        {
            return Err("请选择 1 至 10 个不重复的匹配列并逐一对应".into());
        }
        if join {
            if !(1..=30).contains(&self.mappings.len())
                || self
                    .mappings
                    .iter()
                    .any(|m| invalid(&m.source) || invalid(&m.output))
                || self
                    .mappings
                    .iter()
                    .map(|m| &m.output)
                    .collect::<HashSet<_>>()
                    .len()
                    != self.mappings.len()
            {
                return Err("请配置有效的关联字段和不重复的输出列".into());
            }
        } else if !self.mappings.is_empty()
            || self.when.is_some()
            || self.candidates.is_some()
            || self.review_missing
        {
            return Err("去重节点不支持关联选项".into());
        }
        if self.table_id.is_some()
            && (self.candidates.is_some() || self.sources().any(|s| Uuid::parse_str(s).is_err()))
        {
            return Err("请检查来源表字段".into());
        }
        for c in self.when.iter().chain(&self.candidates) {
            c.validate()?;
        }
        Ok(())
    }
}

/// 步骤配置。序列化形状就是合同里的一步：{ key, name?, type, …config }。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum StepConfig {
    Branch {
        source: BranchSource,
        condition: FilterGroup,
        #[serde(rename = "thenSteps")]
        then_steps: Vec<Step>,
        #[serde(rename = "elseSteps")]
        else_steps: Vec<Step>,
    },
    Loop {
        #[serde(rename = "findStepKey")]
        find_step_key: String,
        steps: Vec<Step>,
    },
    ProcessData {
        input: String,
        /// 同一类操作的列表，按顺序执行；后一个可以直接用前一个的输出列
        operations: Vec<crate::import_plan::ProcessingStep>,
    },
    FilterData {
        input: String,
        conditions: crate::import_plan::Conditions,
    },
    JoinData(RowMatch),
    Deduplicate(RowMatch),
    DropColumns {
        input: String,
        columns: Vec<String>,
    },
    ImportRecords {
        input: String,
        plan: crate::import_plan::PlanConfig,
    },
    UpdateRecord {
        table_id: Uuid,
        target: Target,
        fields: Map<String, Value>,
    },
    CreateRecord {
        table_id: Uuid,
        fields: Map<String, Value>,
    },
    FindRecords {
        table_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        filter: Option<FilterGroup>,
        sort: Vec<SortItem>,
        limit: u32,
    },
    RunAutomation {
        automation_id: Uuid,
        variables: HashMap<String, String>,
    },
    AiGenerate {
        connection_id: Uuid,
        prompt: String,
        input_fields: Vec<Uuid>,
        max_tokens: u32,
        output_keys: Vec<String>,
    },
    SendNotification {
        to: To,
        #[serde(default = "default_notification_channels")]
        channels: Vec<NotificationChannel>,
        title: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
    },
    HttpRequest {
        url: String,
        method: HttpMethod,
        #[serde(skip_serializing_if = "Option::is_none")]
        headers: Option<BTreeMap<String, String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
}

fn default_notification_channels() -> Vec<NotificationChannel> {
    vec![NotificationChannel::InApp]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BranchSource {
    Trigger,
    Step { step_key: String, index: usize },
    Item,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// 一条自动化内唯一，后面的步骤用 {{steps.<key>.…}} 引用它的输出
    pub key: String,
    pub name: Option<String>,
    pub config: StepConfig,
}

/// 展开分支和循环，供执行器加载表结构及认领时判定时限。
pub fn all_steps(steps: &[Step]) -> Vec<&Step> {
    fn visit<'a>(steps: &'a [Step], out: &mut Vec<&'a Step>) {
        for step in steps {
            out.push(step);
            match &step.config {
                StepConfig::Branch {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    visit(then_steps, out);
                    visit(else_steps, out);
                }
                StepConfig::Loop { steps, .. } => visit(steps, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    visit(steps, &mut out);
    out
}

/// 运行时限与失联回收阈值使用同一份已发布步骤。数据流程最多执行 3600 秒，
/// 额外预留一小时给调度、保存检查点和写回结果，达到 7200 秒才允许其他实例回收。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunTiming {
    pub timeout_secs: u64,
    pub stale_after_secs: i32,
}

impl RunTiming {
    const STANDARD: Self = Self {
        timeout_secs: RUN_TIMEOUT_SECS,
        stale_after_secs: 300,
    };
    pub const DATA: Self = Self {
        timeout_secs: 3600,
        stale_after_secs: 7200,
    };

    pub fn for_steps(steps: &[Step]) -> Self {
        if all_steps(steps).iter().any(|s| {
            matches!(
                s.config,
                StepConfig::ProcessData { .. }
                    | StepConfig::FilterData { .. }
                    | StepConfig::JoinData(_)
                    | StepConfig::Deduplicate(_)
                    | StepConfig::DropColumns { .. }
                    | StepConfig::ImportRecords { .. }
            )
        }) {
            Self::DATA
        } else {
            Self::STANDARD
        }
    }
}

impl Step {
    pub fn step_type(&self) -> StepType {
        match &self.config {
            StepConfig::Branch { .. } => StepType::Branch,
            StepConfig::Loop { .. } => StepType::Loop,
            StepConfig::ProcessData { .. } => StepType::ProcessData,
            StepConfig::FilterData { .. } => StepType::FilterData,
            StepConfig::JoinData(_) => StepType::JoinData,
            StepConfig::Deduplicate(_) => StepType::Deduplicate,
            StepConfig::DropColumns { .. } => StepType::DropColumns,
            StepConfig::ImportRecords { .. } => StepType::ImportRecords,
            StepConfig::UpdateRecord { .. } => StepType::UpdateRecord,
            StepConfig::CreateRecord { .. } => StepType::CreateRecord,
            StepConfig::FindRecords { .. } => StepType::FindRecords,
            StepConfig::RunAutomation { .. } => StepType::RunAutomation,
            StepConfig::AiGenerate { .. } => StepType::AiGenerate,
            StepConfig::SendNotification { .. } => StepType::SendNotification,
            StepConfig::HttpRequest { .. } => StepType::HttpRequest,
        }
    }

    /// 操作的表（通知与 HTTP 没有表）。
    pub fn table_id(&self) -> Option<Uuid> {
        match &self.config {
            StepConfig::Branch { .. } | StepConfig::Loop { .. } => None,
            StepConfig::JoinData(m) | StepConfig::Deduplicate(m) => m.table_id,
            StepConfig::ImportRecords { plan, .. } => Some(plan.table_id),
            StepConfig::UpdateRecord { table_id, .. }
            | StepConfig::CreateRecord { table_id, .. }
            | StepConfig::FindRecords { table_id, .. } => Some(*table_id),
            _ => None,
        }
    }

    /// target.kind = step 时引用的「查询记录」步骤。
    pub fn find_step_key(&self) -> Option<&str> {
        match &self.config {
            StepConfig::Loop { find_step_key, .. } => Some(find_step_key),
            StepConfig::UpdateRecord {
                target: Target::Step { step_key },
                ..
            } => Some(step_key),
            _ => None,
        }
    }

    /// 只看结构（类型、键名、取值范围、长度）：保存时和从库里读回来都用它。
    /// policy = Some(是否放开内网) 时才按 Webhook 的规则查 URL；读回库时传 None。
    pub fn parse(v: &Value, index: usize, policy: Option<bool>) -> Result<Step, AppError> {
        let p = format!("steps[{index}]");
        let obj = as_obj(v, &p)?;
        deny_unknown(obj, &["key", "name", "type", "config"], &p)?;
        let key = req_str(obj, "key", &p)?;
        if !is_step_key(&key) {
            return Err(inv(
                format!("{p}.key"),
                "只能是 1–32 位的小写字母、数字、下划线，且以字母开头",
            ));
        }
        let name = match obj.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let s = s.trim();
                if s.chars().count() > MAX_STEP_NAME_CHARS {
                    return Err(inv(
                        format!("{p}.name"),
                        format!("不能超过 {MAX_STEP_NAME_CHARS} 个字符"),
                    ));
                }
                Some(s.to_string())
            }
            Some(_) => return Err(inv(format!("{p}.name"), "必须是字符串")),
        };
        let ty = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| inv(format!("{p}.type"), "必填"))?;
        let kind = StepType::parse(ty)
            .ok_or_else(|| inv(format!("{p}.type"), format!("不认识的步骤类型 {ty}")))?;
        let cfg_v = obj
            .get("config")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let cfg = as_obj(&cfg_v, &format!("{p}.config"))?;
        let config = parse_step_config(kind, cfg, &format!("{p}.config"), policy)?;
        Ok(Step { key, name, config })
    }

    /// 从库里读回来：只看结构，不管条数（发布后被改坏也不至于读不出来）。
    pub fn from_values(raw: &[Value]) -> Result<Vec<Step>, AppError> {
        let steps: Vec<Step> = raw
            .iter()
            .enumerate()
            .map(|(i, v)| Step::parse(v, i, None))
            .collect::<Result<_, _>>()?;
        let mut node_count = 0;
        count_tree(&steps, 0, &mut node_count, "steps")?;
        validate_tree_references(&steps, &[], &[], false, "steps")?;
        Ok(steps)
    }

    /// 保存时：结构 + 模板（模板要看上下文表的字段，所以带 schema）。
    pub fn parse_many(
        raw: &[Value],
        ctx_schema: &TableSchema,
        allow_private: bool,
    ) -> Result<Vec<Step>, AppError> {
        Step::parse_many_with(raw, ctx_schema, allow_private, &HashSet::new())
    }

    /// 同上，另外带上触发器声明的变量名：模板里的 {{vars.*}} 只能引用这些。
    pub fn parse_many_with(
        raw: &[Value],
        ctx_schema: &TableSchema,
        allow_private: bool,
        vars: &HashSet<String>,
    ) -> Result<Vec<Step>, AppError> {
        Step::parse_many_for(raw, ctx_schema, allow_private, vars, &HashSet::new())
    }

    /// 同上，并带上入站 Webhook 声明的字段名：模板里的 {{trigger.body.*}} 只能引用这些。
    pub fn parse_many_for(
        raw: &[Value],
        ctx_schema: &TableSchema,
        allow_private: bool,
        vars: &HashSet<String>,
        body: &HashSet<String>,
    ) -> Result<Vec<Step>, AppError> {
        if raw.is_empty() || raw.len() > MAX_STEPS {
            return Err(inv("steps", format!("要 1–{MAX_STEPS} 个步骤")));
        }
        let field_ids: HashSet<Uuid> = ctx_schema.fields.iter().map(|f| f.id).collect();
        let mut steps = Vec::with_capacity(raw.len());
        let mut keys: Vec<String> = Vec::new();
        for (i, v) in raw.iter().enumerate() {
            let step = Step::parse(v, i, Some(allow_private))?;
            if keys.contains(&step.key) {
                return Err(inv(
                    format!("steps[{i}].key"),
                    format!("key 重复：{}", step.key),
                ));
            }
            let ctx = PathCtx {
                field_ids: &field_ids,
                earlier: &keys,
                allow_item: false,
                vars,
                body,
            };
            check_step_templates(v, &format!("steps[{i}]"), &ctx)?;
            if let Some(k) = step.find_step_key()
                && !keys.iter().any(|e| e == k)
            {
                return Err(inv(
                    format!("steps[{i}].config.target.stepKey"),
                    format!("要引用的查询步骤 {k} 不存在，或者排在当前步骤之后"),
                ));
            }
            keys.push(step.key.clone());
            steps.push(step);
        }
        let mut node_count = 0;
        count_tree(&steps, 0, &mut node_count, "steps")?;
        validate_tree_references(&steps, &[], &[], false, "steps")?;
        Ok(steps)
    }

    /// 对外的形状：{key, name?, type, config}——和保存时的入参一致，Step::parse 读得回来。
    pub fn to_value(&self) -> Value {
        let mut config = match serde_json::to_value(&self.config) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let mut out = Map::new();
        out.insert("key".into(), Value::String(self.key.clone()));
        if let Some(n) = &self.name {
            out.insert("name".into(), Value::String(n.clone()));
        }
        if let Some(t) = config.remove("type") {
            out.insert("type".into(), t);
        }
        out.insert("config".into(), Value::Object(config));
        Value::Object(out)
    }
}

fn check_step_templates(v: &Value, path: &str, ctx: &PathCtx<'_>) -> Result<(), AppError> {
    let Some(config) = v.get("config") else {
        return Ok(());
    };
    let mut shallow = config.clone();
    let children = if let Some(obj) = shallow.as_object_mut() {
        let then = obj
            .remove("thenSteps")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let otherwise = obj
            .remove("elseSteps")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let loop_steps = obj
            .remove("steps")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        vec![
            (then, ctx.allow_item),
            (otherwise, ctx.allow_item),
            (loop_steps, true),
        ]
    } else {
        vec![]
    };
    check_templates(&shallow, &format!("{path}.config"), ctx)?;
    for (children, allow_item) in children {
        let mut earlier = ctx.earlier.to_vec();
        for (i, child) in children.iter().enumerate() {
            let child_key = child.get("key").and_then(Value::as_str).unwrap_or("");
            let child_ctx = PathCtx {
                field_ids: ctx.field_ids,
                earlier: &earlier,
                allow_item,
                vars: ctx.vars,
                body: ctx.body,
            };
            check_step_templates(child, &format!("{path}.config.children[{i}]"), &child_ctx)?;
            if !child_key.is_empty() {
                earlier.push(child_key.to_string());
            }
        }
    }
    Ok(())
}

impl Serialize for Step {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Step {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Step::parse(&v, 0, None).map_err(D::Error::custom)
    }
}

/// 步骤 key：^[a-z][a-z0-9_]{0,31}$
pub fn is_step_key(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn parse_step_config(
    kind: StepType,
    cfg: &Map<String, Value>,
    p: &str,
    policy: Option<bool>,
) -> Result<StepConfig, AppError> {
    match kind {
        StepType::Branch => {
            deny_unknown(cfg, &["source", "condition", "thenSteps", "elseSteps"], p)?;
            let source: BranchSource =
                serde_json::from_value(cfg.get("source").cloned().unwrap_or(Value::Null))
                    .map_err(|_| inv(format!("{p}.source"), "分支来源不合法"))?;
            if let BranchSource::Step { step_key, index } = &source
                && (!is_step_key(step_key) || *index >= MAX_FIND_LIMIT as usize)
            {
                return Err(inv(format!("{p}.source"), "查询步骤或记录序号不合法"));
            }
            let condition: FilterGroup =
                serde_json::from_value(cfg.get("condition").cloned().unwrap_or(Value::Null))
                    .map_err(|_| inv(format!("{p}.condition"), "条件不合法"))?;
            if condition.children.is_empty() {
                return Err(inv(format!("{p}.condition"), "请添加至少一个条件"));
            }
            let then_steps =
                parse_child_steps(cfg.get("thenSteps"), &format!("{p}.thenSteps"), true)?;
            let else_steps =
                parse_child_steps(cfg.get("elseSteps"), &format!("{p}.elseSteps"), true)?;
            Ok(StepConfig::Branch {
                source,
                condition,
                then_steps,
                else_steps,
            })
        }
        StepType::Loop => {
            deny_unknown(cfg, &["findStepKey", "steps"], p)?;
            let find_step_key = req_str(cfg, "findStepKey", p)?;
            if !is_step_key(&find_step_key) {
                return Err(inv(format!("{p}.findStepKey"), "查询步骤 key 不合法"));
            }
            let steps = parse_child_steps(cfg.get("steps"), &format!("{p}.steps"), false)?;
            Ok(StepConfig::Loop {
                find_step_key,
                steps,
            })
        }
        StepType::FilterData => {
            deny_unknown(cfg, &["input", "conditions"], p)?;
            let input = req_str(cfg, "input", p)?;
            let conditions: crate::import_plan::Conditions =
                serde_json::from_value(cfg.get("conditions").cloned().unwrap_or(Value::Null))
                    .map_err(|_| inv(format!("{p}.conditions"), "过滤条件不合法"))?;
            if conditions.is_empty() {
                return Err(inv(format!("{p}.conditions"), "请添加过滤条件"));
            }
            conditions
                .validate()
                .map_err(|e| inv(format!("{p}.conditions"), e))?;
            Ok(StepConfig::FilterData { input, conditions })
        }
        StepType::JoinData | StepType::Deduplicate => {
            let m: RowMatch = serde_json::from_value(Value::Object(cfg.clone()))
                .map_err(|_| inv(p, "匹配配置无效"))?;
            let join = kind == StepType::JoinData;
            m.validate(join).map_err(|e| inv(p, e))?;
            Ok(if join {
                StepConfig::JoinData(m)
            } else {
                StepConfig::Deduplicate(m)
            })
        }
        StepType::DropColumns => {
            deny_unknown(cfg, &["input", "columns"], p)?;
            let input = req_str(cfg, "input", p)?;
            let columns: Vec<String> =
                serde_json::from_value(cfg.get("columns").cloned().unwrap_or(Value::Null))
                    .map_err(|_| inv(format!("{p}.columns"), "列名不合法"))?;
            if columns.is_empty()
                || columns.len() > 200
                || columns.iter().any(|c| c.trim().is_empty() || c.len() > 200)
                || columns.iter().collect::<HashSet<_>>().len() != columns.len()
            {
                return Err(inv(format!("{p}.columns"), "请选择 1 至 200 个不重复的列"));
            }
            Ok(StepConfig::DropColumns { input, columns })
        }
        StepType::ProcessData => {
            deny_unknown(cfg, &["input", "operation", "operations"], p)?;
            let input = req_str(cfg, "input", p)?;
            let mut operations = Vec::new();
            for (i, raw) in config_operations(cfg).into_iter().enumerate() {
                operations.push(
                    serde_json::from_value::<crate::import_plan::ProcessingStep>(raw.clone())
                        .map_err(|_| inv(format!("{p}.operations[{i}]"), "数据处理配置不合法"))?,
                );
            }
            if operations.is_empty() {
                return Err(inv(format!("{p}.operations"), "至少添加一个处理操作"));
            }
            if operations.iter().any(|s| {
                std::mem::discriminant(&s.operation)
                    != std::mem::discriminant(&operations[0].operation)
            }) {
                return Err(inv(
                    format!("{p}.operations"),
                    "一个处理节点只能放同一类操作",
                ));
            }
            let check = crate::import_plan::PlanConfig {
                table_id: Uuid::nil(),
                mappings: vec![crate::import_plan::Mapping {
                    source: "output".into(),
                    field_id: Uuid::nil(),
                }],
                steps: operations.clone(),
                match_groups: vec![],
                on_match: Default::default(),
                on_missing: Default::default(),
                update_fields: vec![],
                execution_mode: Default::default(),
                create_linked_records: false,
            };
            check
                .validate()
                .map_err(|e| inv(format!("{p}.operations"), e))?;
            Ok(StepConfig::ProcessData { input, operations })
        }
        StepType::ImportRecords => {
            deny_unknown(cfg, &["input", "plan"], p)?;
            let input = req_str(cfg, "input", p)?;
            let plan: crate::import_plan::PlanConfig =
                serde_json::from_value(cfg.get("plan").cloned().unwrap_or(Value::Null))
                    .map_err(|_| inv(format!("{p}.plan"), "导入配置不合法"))?;
            if !plan.steps.is_empty() {
                return Err(inv(format!("{p}.plan.steps"), "请将数据处理配置为独立节点"));
            }
            plan.validate().map_err(|e| inv(format!("{p}.plan"), e))?;
            Ok(StepConfig::ImportRecords { input, plan })
        }
        StepType::UpdateRecord => {
            deny_unknown(cfg, &["tableId", "target", "fields"], p)?;
            let table_id = req_uuid(cfg, "tableId", p)?;
            let target = parse_target(
                cfg.get("target")
                    .ok_or_else(|| inv(format!("{p}.target"), "必填"))?,
                p,
            )?;
            let fields = parse_fields(
                cfg.get("fields")
                    .ok_or_else(|| inv(format!("{p}.fields"), "必填"))?,
                p,
            )?;
            Ok(StepConfig::UpdateRecord {
                table_id,
                target,
                fields,
            })
        }
        StepType::CreateRecord => {
            deny_unknown(cfg, &["tableId", "fields"], p)?;
            let table_id = req_uuid(cfg, "tableId", p)?;
            let fields = parse_fields(
                cfg.get("fields")
                    .ok_or_else(|| inv(format!("{p}.fields"), "必填"))?,
                p,
            )?;
            Ok(StepConfig::CreateRecord { table_id, fields })
        }
        StepType::FindRecords => {
            deny_unknown(cfg, &["tableId", "filter", "sort", "limit"], p)?;
            let table_id = req_uuid(cfg, "tableId", p)?;
            let filter = opt_filter(cfg, "filter", p)?;
            let sort = match cfg.get("sort") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut out = Vec::with_capacity(items.len());
                    for (i, it) in items.iter().enumerate() {
                        out.push(
                            serde_json::from_value::<SortItem>(it.clone())
                                .map_err(|e| inv(format!("{p}.sort[{i}]"), e))?,
                        );
                    }
                    out
                }
                Some(_) => return Err(inv(format!("{p}.sort"), "必须是数组")),
            };
            let limit = match cfg.get("limit") {
                None | Some(Value::Null) => DEFAULT_FIND_LIMIT,
                Some(v) => v
                    .as_u64()
                    .filter(|n| (1..=MAX_FIND_LIMIT as u64).contains(n))
                    .ok_or_else(|| {
                        inv(
                            format!("{p}.limit"),
                            format!("必须是 1–{MAX_FIND_LIMIT} 的整数"),
                        )
                    })? as u32,
            };
            Ok(StepConfig::FindRecords {
                table_id,
                filter,
                sort,
                limit,
            })
        }
        StepType::RunAutomation => {
            deny_unknown(cfg, &["automationId", "variables"], p)?;
            let variables: HashMap<String, String> = serde_json::from_value(
                cfg.get("variables")
                    .cloned()
                    .unwrap_or(serde_json::json!({})),
            )
            .map_err(|_| inv(p, "变量必须为文本映射"))?;
            if variables.len() > 50 || variables.values().any(|v| v.len() > 2000) {
                return Err(inv(p, "变量过多或过长"));
            }
            Ok(StepConfig::RunAutomation {
                automation_id: req_uuid(cfg, "automationId", p)?,
                variables,
            })
        }
        StepType::AiGenerate => {
            deny_unknown(
                cfg,
                &[
                    "connectionId",
                    "prompt",
                    "inputFields",
                    "maxTokens",
                    "outputKeys",
                ],
                p,
            )?;
            let input_fields = req_uuid_vec(cfg, "inputFields", p)?;
            let prompt = req_str(cfg, "prompt", p)?;
            let max_tokens =
                cfg.get("maxTokens")
                    .and_then(Value::as_u64)
                    .filter(|n| (1..=2048).contains(n))
                    .ok_or_else(|| inv(p, "生成上限应在 1–2048 之间"))? as u32;
            let output_keys: Vec<String> = serde_json::from_value(
                cfg.get("outputKeys")
                    .cloned()
                    .unwrap_or(serde_json::json!([])),
            )
            .map_err(|_| inv(p, "输出列必须是文本数组"))?;
            if input_fields.is_empty()
                || input_fields.len() > 20
                || input_fields.iter().collect::<HashSet<_>>().len() != input_fields.len()
                || prompt.trim().is_empty()
                || prompt.len() > 4000
                || prompt.contains("{{")
                || output_keys.len() > 20
                || output_keys
                    .iter()
                    .any(|k| k.trim().is_empty() || k.len() > 64 || k.contains('.'))
                || output_keys.iter().collect::<HashSet<_>>().len() != output_keys.len()
            {
                return Err(inv(
                    p,
                    "请选择 1–20 个输入字段，使用固定提示词及不重复的输出键",
                ));
            }
            Ok(StepConfig::AiGenerate {
                connection_id: req_uuid(cfg, "connectionId", p)?,
                prompt,
                input_fields,
                max_tokens,
                output_keys,
            })
        }
        StepType::SendNotification => {
            deny_unknown(cfg, &["to", "channels", "title", "body", "recordId"], p)?;
            let to_v = cfg
                .get("to")
                .ok_or_else(|| inv(format!("{p}.to"), "必填"))?;
            let to_obj = as_obj(to_v, &format!("{p}.to"))?;
            deny_unknown(to_obj, &["kind", "userIds"], &format!("{p}.to"))?;
            let to = match to_obj.get("kind").and_then(Value::as_str) {
                Some("base") => To::Base,
                Some("users") => To::Users {
                    user_ids: req_uuid_vec(to_obj, "userIds", &format!("{p}.to"))?,
                },
                _ => return Err(inv(format!("{p}.to.kind"), "只能是 base 或 users")),
            };
            let channels = match cfg.get("channels") {
                None | Some(Value::Null) => default_notification_channels(),
                Some(Value::Array(items)) if !items.is_empty() => {
                    let mut out = Vec::with_capacity(items.len());
                    for (i, item) in items.iter().enumerate() {
                        let channel: NotificationChannel = serde_json::from_value(item.clone())
                            .map_err(|_| {
                                inv(
                                    format!("{p}.channels[{i}]"),
                                    "渠道只能是 in_app / email / dingtalk / wecom",
                                )
                            })?;
                        if out.contains(&channel) {
                            return Err(inv(format!("{p}.channels[{i}]"), "通知渠道不能重复"));
                        }
                        out.push(channel);
                    }
                    out
                }
                _ => return Err(inv(format!("{p}.channels"), "至少选择一个通知渠道")),
            };
            let title = req_str(cfg, "title", p)?;
            if title.chars().count() > MAX_TITLE_CHARS {
                return Err(inv(
                    format!("{p}.title"),
                    format!("不能超过 {MAX_TITLE_CHARS} 个字符"),
                ));
            }
            let body = match opt_str(cfg, "body", p)? {
                Some(b) if b.chars().count() > MAX_BODY_CHARS => {
                    return Err(inv(
                        format!("{p}.body"),
                        format!("不能超过 {MAX_BODY_CHARS} 个字符"),
                    ));
                }
                other => other,
            };
            let record_id = opt_str(cfg, "recordId", p)?;
            Ok(StepConfig::SendNotification {
                to,
                channels,
                title,
                body,
                record_id,
            })
        }
        StepType::HttpRequest => {
            deny_unknown(cfg, &["url", "method", "headers", "body"], p)?;
            let raw_url = req_str(cfg, "url", p)?;
            if !(raw_url.starts_with("http://") || raw_url.starts_with("https://"))
                || raw_url.len() > MAX_URL_LEN
            {
                return Err(inv(
                    format!("{p}.url"),
                    format!("必须是 http(s) 地址，且不超过 {MAX_URL_LEN} 个字符"),
                ));
            }
            // 模板占位符不是合法主机名：校验时先把 {{…}} 换成一个占位主机再查内网规则。
            // 从库里读回来（policy = None）不再查：保存时放开的地址不能因为后来关了开关就读不出来。
            if let Some(allow) = policy {
                let probe = replace_placeholders(&raw_url, "placeholder.invalid");
                check_url(&probe, allow).map_err(|e| refield(e, format!("{p}.url")))?;
            }
            let method = HttpMethod::parse(&req_str(cfg, "method", p)?).ok_or_else(|| {
                inv(
                    format!("{p}.method"),
                    "只能是 GET / POST / PUT / PATCH / DELETE",
                )
            })?;
            let headers = match cfg.get("headers") {
                None | Some(Value::Null) => None,
                Some(Value::Object(h)) => {
                    let mut out = BTreeMap::new();
                    for (k, v) in h {
                        if !is_header_name(k) {
                            return Err(inv(format!("{p}.headers.{k}"), "Header 名不合法"));
                        }
                        let lname = k.to_ascii_lowercase();
                        if lname == "x-mt-automation" {
                            return Err(inv(
                                format!("{p}.headers.{k}"),
                                "这个头由系统自动加，不能自己设",
                            ));
                        }
                        let vs = v
                            .as_str()
                            .ok_or_else(|| inv(format!("{p}.headers.{k}"), "值必须是字符串"))?;
                        if vs.chars().count() > MAX_HEADER_VALUE_LEN {
                            return Err(inv(
                                format!("{p}.headers.{k}"),
                                format!("不能超过 {MAX_HEADER_VALUE_LEN} 个字符"),
                            ));
                        }
                        out.insert(lname, vs.to_string());
                    }
                    if out.len() > MAX_HEADERS {
                        return Err(inv(
                            format!("{p}.headers"),
                            format!("最多 {MAX_HEADERS} 个"),
                        ));
                    }
                    Some(out)
                }
                Some(_) => return Err(inv(format!("{p}.headers"), "必须是对象")),
            };
            let body = match opt_str(cfg, "body", p)? {
                Some(b) if b.chars().count() > MAX_HTTP_BODY_CHARS => {
                    return Err(inv(format!("{p}.body"), "太长"));
                }
                other => other,
            };
            Ok(StepConfig::HttpRequest {
                url: raw_url,
                method,
                headers,
                body,
            })
        }
    }
}

fn parse_child_steps(
    raw: Option<&Value>,
    path: &str,
    allow_empty: bool,
) -> Result<Vec<Step>, AppError> {
    let items = raw
        .and_then(Value::as_array)
        .ok_or_else(|| inv(path, "必须是步骤数组"))?;
    if (!allow_empty && items.is_empty()) || items.len() > MAX_STEPS {
        return Err(inv(path, format!("要 1–{MAX_STEPS} 个步骤")));
    }
    let mut keys = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let step = Step::parse(item, i, None)?;
        if !keys.insert(step.key.clone()) {
            return Err(inv(format!("{path}[{i}].key"), "同一容器内 key 不能重复"));
        }
        out.push(step);
    }
    Ok(out)
}

fn count_tree(steps: &[Step], depth: usize, count: &mut usize, path: &str) -> Result<(), AppError> {
    if depth > 3 {
        return Err(inv(path, "容器最多嵌套 3 层"));
    }
    for (i, step) in steps.iter().enumerate() {
        *count += 1;
        if *count > MAX_STEPS {
            return Err(inv("steps", format!("整棵流程最多 {MAX_STEPS} 个步骤")));
        }
        match &step.config {
            StepConfig::Branch {
                then_steps,
                else_steps,
                ..
            } => {
                count_tree(
                    then_steps,
                    depth + 1,
                    count,
                    &format!("{path}[{i}].thenSteps"),
                )?;
                count_tree(
                    else_steps,
                    depth + 1,
                    count,
                    &format!("{path}[{i}].elseSteps"),
                )?;
            }
            StepConfig::Loop { steps, .. } => {
                count_tree(steps, depth + 1, count, &format!("{path}[{i}].steps"))?
            }
            StepConfig::AiGenerate { .. }
            | StepConfig::ProcessData { .. }
            | StepConfig::FilterData { .. }
            | StepConfig::JoinData(_)
            | StepConfig::Deduplicate(_)
            | StepConfig::DropColumns { .. }
            | StepConfig::ImportRecords { .. }
                if depth > 0 =>
            {
                return Err(inv(
                    format!("{path}[{i}].type"),
                    "容器内只允许查询、写入、通知、HTTP 与容器步骤",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 容器引用只继承当前作用域中已经完成的查询。兄弟分支之间不会共享步骤，
/// 循环体可以读取外层查询和本轮里较早的查询。
fn validate_tree_references(
    steps: &[Step],
    outer_finds: &[String],
    outer_producers: &[String],
    in_loop: bool,
    path: &str,
) -> Result<(), AppError> {
    let mut finds = outer_finds.to_vec();
    // update_record 的 target 还兼容指向 create_record（更新建出的那一条），与 executor 一致
    let mut producers = outer_producers.to_vec();
    for (i, step) in steps.iter().enumerate() {
        let base = format!("{path}[{i}].config");
        if let StepConfig::Loop { find_step_key, .. } = &step.config
            && !finds.iter().any(|prior| prior == find_step_key)
        {
            return Err(inv(
                format!("{base}.findStepKey"),
                format!("要引用的前置查询步骤 {find_step_key} 不存在，或不在当前作用域"),
            ));
        }
        if let StepConfig::UpdateRecord {
            target: Target::Step { step_key },
            ..
        } = &step.config
            && !producers.iter().any(|prior| prior == step_key)
        {
            return Err(inv(
                format!("{base}.target.stepKey"),
                format!("要引用的前置查询或新建记录步骤 {step_key} 不存在，或不在当前作用域"),
            ));
        }
        if let StepConfig::Branch {
            source: BranchSource::Step { step_key, .. },
            ..
        } = &step.config
            && !finds.iter().any(|prior| prior == step_key)
        {
            return Err(inv(
                format!("{base}.source.stepKey"),
                "分支来源必须是当前作用域中前面的查询步骤",
            ));
        }
        if matches!(
            step.config,
            StepConfig::Branch {
                source: BranchSource::Item,
                ..
            }
        ) && !in_loop
        {
            return Err(inv(
                format!("{base}.source"),
                "当前循环项只能在循环步骤内作为分支来源",
            ));
        }
        match &step.config {
            StepConfig::Branch {
                then_steps,
                else_steps,
                ..
            } => {
                validate_tree_references(
                    then_steps,
                    &finds,
                    &producers,
                    in_loop,
                    &format!("{base}.thenSteps"),
                )?;
                validate_tree_references(
                    else_steps,
                    &finds,
                    &producers,
                    in_loop,
                    &format!("{base}.elseSteps"),
                )?;
            }
            StepConfig::Loop { steps, .. } => {
                validate_tree_references(
                    steps,
                    &finds,
                    &producers,
                    true,
                    &format!("{base}.steps"),
                )?;
            }
            _ => {}
        }
        if let StepConfig::FindRecords { .. } = step.config {
            finds.push(step.key.clone());
            producers.push(step.key.clone());
        }
        if let StepConfig::CreateRecord { .. } = step.config {
            producers.push(step.key.clone());
        }
    }
    Ok(())
}

fn parse_target(v: &Value, p: &str) -> Result<Target, AppError> {
    let tp = format!("{p}.target");
    let obj = as_obj(v, &tp)?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("trigger") => {
            deny_unknown(obj, &["kind"], &tp)?;
            Ok(Target::Trigger)
        }
        Some("record") => {
            deny_unknown(obj, &["kind", "recordId"], &tp)?;
            Ok(Target::Record {
                record_id: req_str(obj, "recordId", &tp)?,
            })
        }
        Some("step") => {
            deny_unknown(obj, &["kind", "stepKey"], &tp)?;
            Ok(Target::Step {
                step_key: req_str(obj, "stepKey", &tp)?,
            })
        }
        _ => Err(inv(format!("{tp}.kind"), "只能是 trigger / record / step")),
    }
}

/// fields / sort 里以字段 id 为键的对象：键必须是 UUID，值原样保留（可能是模板）。
fn parse_fields(v: &Value, p: &str) -> Result<Map<String, Value>, AppError> {
    let fp = format!("{p}.fields");
    let obj = as_obj(v, &fp)?;
    if obj.is_empty() {
        return Err(inv(&fp, "至少写一个字段"));
    }
    for k in obj.keys() {
        if Uuid::parse_str(k).is_err() {
            return Err(inv(format!("{fp}.{k}"), "键必须是字段 id"));
        }
    }
    Ok(obj.clone())
}

// ══ 引用校验（要看库里的表 / 字段 / 视图，由仓储层喂上下文） ══

pub struct RefCtx<'a> {
    /// 触发器的上下文表
    pub ctx_schema: &'a TableSchema,
    /// 上下文表的表单视图 id
    pub form_views: &'a HashSet<Uuid>,
    /// 步骤里用到的表
    pub schema_of: &'a dyn Fn(Uuid) -> Option<TableSchema>,
}

/// 表、字段、视图是否都对得上（合同 §4.6 第二、三行）。
pub fn validate_refs(trigger: &Trigger, steps: &[Step], ctx: &RefCtx<'_>) -> Result<(), AppError> {
    fn updates_trigger(steps: &[Step]) -> bool {
        steps.iter().any(|step| match &step.config {
            StepConfig::UpdateRecord {
                target: Target::Trigger,
                ..
            } => true,
            StepConfig::Branch {
                then_steps,
                else_steps,
                ..
            } => updates_trigger(then_steps) || updates_trigger(else_steps),
            StepConfig::Loop { steps, .. } => updates_trigger(steps),
            _ => false,
        })
    }
    if trigger.kind() == TriggerType::RecordDeleted && updates_trigger(steps) {
        return Err(inv("steps", "记录删除后不能更新触发记录"));
    }
    let p = "trigger.config";
    match &trigger.config {
        TriggerConfig::RecordCreated { condition }
        | TriggerConfig::RecordDeleted { condition }
        | TriggerConfig::RecordUpdated { condition, .. } => {
            if let Some(g) = condition {
                check_filter_fields(g, p, ctx.ctx_schema)?;
            }
        }
        TriggerConfig::RecordEntersCondition { condition } => {
            check_filter_fields(condition, p, ctx.ctx_schema)?
        }
        TriggerConfig::FormSubmitted { view_id } => {
            if !ctx.form_views.contains(view_id) {
                return Err(inv(format!("{p}.viewId"), "不是这张表的表单视图"));
            }
        }
        TriggerConfig::ButtonClicked { field_id } => {
            let f = ctx
                .ctx_schema
                .get(*field_id)
                .ok_or_else(|| inv(format!("{p}.fieldId"), "不是这张表的字段"))?;
            if f.ty.as_str() != BUTTON_FIELD_TYPE {
                return Err(inv(format!("{p}.fieldId"), "要绑定按钮字段"));
            }
        }
        TriggerConfig::RelativeDate { field_id, .. } => {
            let f = ctx
                .ctx_schema
                .get(*field_id)
                .ok_or_else(|| inv(format!("{p}.fieldId"), "不是这张表的字段"))?;
            if !matches!(f.ty, FieldType::Date | FieldType::DateTime) {
                return Err(inv(
                    format!("{p}.fieldId"),
                    "相对日期提醒要选日期或日期时间字段",
                ));
            }
        }
        TriggerConfig::Schedule { .. }
        | TriggerConfig::Manual { .. }
        | TriggerConfig::FileUploaded { .. }
        | TriggerConfig::WebhookReceived { .. } => {}
    }
    for (i, id) in trigger.watch_field_ids().iter().enumerate() {
        if ctx.ctx_schema.get(*id).is_none() {
            return Err(inv(format!("{p}.watchFieldIds[{i}]"), "不是这张表的字段"));
        }
    }
    let mut find_tables = HashMap::<String, Uuid>::new();
    // update_record 的 target 还兼容指向 create_record（更新建出的那一条），与 executor 一致
    let mut producer_tables = HashMap::<String, Uuid>::new();
    for (i, step) in steps.iter().enumerate() {
        let sp = format!("steps[{i}].config");
        if let StepConfig::AiGenerate { input_fields, .. } = &step.config
            && (!trigger.kind().needs_record()
                || input_fields
                    .iter()
                    .any(|id| ctx.ctx_schema.get(*id).is_none_or(|f| !f.model_input())))
        {
            return Err(inv(
                format!("{sp}.inputFields"),
                "生成步骤需要记录触发器及本表可用的原值字段",
            ));
        }
        if let StepConfig::ProcessData { input, .. }
        | StepConfig::FilterData { input, .. }
        | StepConfig::JoinData(RowMatch { input, .. })
        | StepConfig::Deduplicate(RowMatch { input, .. })
        | StepConfig::DropColumns { input, .. }
        | StepConfig::ImportRecords { input, .. } = &step.config
        {
            let valid = input == "{{trigger.rows}}"
                || steps[..i].iter().any(|s| {
                    matches!(
                        s.config,
                        StepConfig::ProcessData { .. }
                            | StepConfig::FilterData { .. }
                            | StepConfig::JoinData(_)
                            | StepConfig::Deduplicate(_)
                            | StepConfig::DropColumns { .. }
                            | StepConfig::ImportRecords { .. }
                            | StepConfig::FindRecords { .. }
                    ) && input == &format!("{{{{steps.{}.rows}}}}", s.key)
                });
            if !valid {
                return Err(inv(
                    format!("{sp}.input"),
                    "请选择触发数据或前面数据节点的行输出",
                ));
            }
        }
        if let Some(tid) = step.table_id() {
            let schema =
                (ctx.schema_of)(tid).ok_or_else(|| inv(format!("{sp}.tableId"), "目标表不存在"))?;
            match &step.config {
                StepConfig::UpdateRecord { fields, .. }
                | StepConfig::CreateRecord { fields, .. } => {
                    for k in fields.keys() {
                        check_writable(schema.get_str(k), &format!("{sp}.fields.{k}"))?;
                    }
                }
                StepConfig::JoinData(m) | StepConfig::Deduplicate(m) => {
                    if m.sources().any(|id| schema.get_str(id).is_none()) {
                        return Err(inv(format!("{sp}.tableId"), "关联来源字段不存在"));
                    }
                }
                StepConfig::FindRecords { filter, sort, .. } => {
                    if let Some(g) = filter {
                        check_filter_fields(g, &format!("{sp}.filter"), &schema)?;
                    }
                    for (j, s) in sort.iter().enumerate() {
                        if schema.get_str(&s.field_id).is_none() {
                            return Err(inv(format!("{sp}.sort[{j}].fieldId"), "不是目标表的字段"));
                        }
                    }
                }
                StepConfig::ImportRecords { plan, .. } => {
                    for (j, mapping) in plan.mappings.iter().enumerate() {
                        check_writable(
                            schema.get(mapping.field_id),
                            &format!("{sp}.plan.mappings[{j}].fieldId"),
                        )?;
                    }
                    for id in plan.match_groups.iter().flatten() {
                        let field = schema.get(*id).ok_or_else(|| {
                            inv(format!("{sp}.plan.matchGroups"), "匹配字段不存在")
                        })?;
                        if field.ty.is_link()
                            || field.ty.is_file()
                            || field.ty == FieldType::MultiSelect
                        {
                            return Err(inv(
                                format!("{sp}.plan.matchGroups"),
                                "匹配字段类型不支持",
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        if let StepConfig::UpdateRecord {
            table_id,
            target: Target::Step { step_key },
            ..
        } = &step.config
            && producer_tables.get(step_key) != Some(table_id)
        {
            return Err(inv(
                format!("{sp}.target.stepKey"),
                "更新目标查询必须来自同一张表且位于当前作用域前面",
            ));
        }
        match &step.config {
            StepConfig::Branch {
                source,
                condition,
                then_steps,
                else_steps,
            } => {
                match source {
                    BranchSource::Trigger => {
                        check_filter_fields(condition, &format!("{sp}.condition"), ctx.ctx_schema)?;
                    }
                    BranchSource::Item => {
                        return Err(inv(
                            format!("{sp}.source"),
                            "当前循环项只能在循环步骤内作为分支来源",
                        ));
                    }
                    BranchSource::Step { step_key, .. } => {
                        let source_table = *find_tables.get(step_key).ok_or_else(|| {
                            inv(
                                format!("{sp}.source.stepKey"),
                                "分支来源查询不存在或不在当前作用域",
                            )
                        })?;
                        let source_schema = (ctx.schema_of)(source_table)
                            .ok_or_else(|| inv(format!("{sp}.source"), "分支来源表不存在"))?;
                        check_filter_fields(condition, &format!("{sp}.condition"), &source_schema)?;
                    }
                }
                validate_nested_refs(
                    then_steps,
                    &find_tables,
                    &producer_tables,
                    None,
                    &format!("{sp}.thenSteps"),
                    ctx,
                )?;
                validate_nested_refs(
                    else_steps,
                    &find_tables,
                    &producer_tables,
                    None,
                    &format!("{sp}.elseSteps"),
                    ctx,
                )?;
            }
            StepConfig::Loop {
                find_step_key,
                steps: children,
            } => {
                let item_table = *find_tables.get(find_step_key).ok_or_else(|| {
                    inv(
                        format!("{sp}.findStepKey"),
                        "循环来源查询不存在或不在当前作用域",
                    )
                })?;
                validate_nested_refs(
                    children,
                    &find_tables,
                    &producer_tables,
                    Some(item_table),
                    &format!("{sp}.steps"),
                    ctx,
                )?;
            }
            _ => {}
        }
        if let StepConfig::FindRecords { table_id, .. } = &step.config {
            find_tables.insert(step.key.clone(), *table_id);
            producer_tables.insert(step.key.clone(), *table_id);
        }
        if let StepConfig::CreateRecord { table_id, .. } = &step.config {
            producer_tables.insert(step.key.clone(), *table_id);
        }
    }
    Ok(())
}

fn validate_nested_refs(
    steps: &[Step],
    outer_finds: &HashMap<String, Uuid>,
    outer_producers: &HashMap<String, Uuid>,
    item_table: Option<Uuid>,
    path: &str,
    ctx: &RefCtx<'_>,
) -> Result<(), AppError> {
    let mut finds = outer_finds.clone();
    let mut producers = outer_producers.clone();
    for (i, step) in steps.iter().enumerate() {
        let sp = format!("{path}[{i}].config");
        match &step.config {
            StepConfig::CreateRecord { table_id, fields }
            | StepConfig::UpdateRecord {
                table_id, fields, ..
            } => {
                let schema = (ctx.schema_of)(*table_id)
                    .ok_or_else(|| inv(format!("{sp}.tableId"), "目标表不存在"))?;
                for key in fields.keys() {
                    check_writable(schema.get_str(key), &format!("{sp}.fields.{key}"))?;
                }
                if let StepConfig::UpdateRecord {
                    target: Target::Step { step_key },
                    ..
                } = &step.config
                    && finds.get(step_key) != Some(table_id)
                {
                    return Err(inv(
                        format!("{sp}.target.stepKey"),
                        "更新目标查询必须来自同一张表且位于当前作用域前面",
                    ));
                }
            }
            StepConfig::FindRecords {
                table_id,
                filter,
                sort,
                ..
            } => {
                let schema = (ctx.schema_of)(*table_id)
                    .ok_or_else(|| inv(format!("{sp}.tableId"), "目标表不存在"))?;
                if let Some(filter) = filter {
                    check_filter_fields(filter, &format!("{sp}.filter"), &schema)?;
                }
                for (j, item) in sort.iter().enumerate() {
                    if schema.get_str(&item.field_id).is_none() {
                        return Err(inv(format!("{sp}.sort[{j}].fieldId"), "不是目标表的字段"));
                    }
                }
                finds.insert(step.key.clone(), *table_id);
                producers.insert(step.key.clone(), *table_id);
            }
            StepConfig::Branch {
                source,
                condition,
                then_steps,
                else_steps,
            } => {
                let table_id = match source {
                    BranchSource::Trigger => ctx.ctx_schema.table_id,
                    BranchSource::Item => item_table.ok_or_else(|| {
                        inv(
                            format!("{sp}.source"),
                            "当前循环项只能在循环步骤内作为分支来源",
                        )
                    })?,
                    BranchSource::Step { step_key, .. } => {
                        *finds.get(step_key).ok_or_else(|| {
                            inv(
                                format!("{sp}.source.stepKey"),
                                "分支来源查询不存在或不在当前作用域",
                            )
                        })?
                    }
                };
                let schema = if matches!(source, BranchSource::Trigger) {
                    ctx.ctx_schema.clone()
                } else {
                    (ctx.schema_of)(table_id)
                        .ok_or_else(|| inv(format!("{sp}.source"), "分支来源表不存在"))?
                };
                check_filter_fields(condition, &format!("{sp}.condition"), &schema)?;
                validate_nested_refs(
                    then_steps,
                    &finds,
                    &producers,
                    item_table,
                    &format!("{sp}.thenSteps"),
                    ctx,
                )?;
                validate_nested_refs(
                    else_steps,
                    &finds,
                    &producers,
                    item_table,
                    &format!("{sp}.elseSteps"),
                    ctx,
                )?;
            }
            StepConfig::Loop {
                find_step_key,
                steps: children,
            } => {
                let table_id = *finds.get(find_step_key).ok_or_else(|| {
                    inv(
                        format!("{sp}.findStepKey"),
                        "循环来源查询不存在或不在当前作用域",
                    )
                })?;
                validate_nested_refs(
                    children,
                    &finds,
                    &producers,
                    Some(table_id),
                    &format!("{sp}.steps"),
                    ctx,
                )?;
            }
            _ => {}
        }
        if let StepConfig::CreateRecord { table_id, .. } = &step.config {
            producers.insert(step.key.clone(), *table_id);
        }
    }
    Ok(())
}

fn check_writable(f: Option<&FieldDef>, path: &str) -> Result<(), AppError> {
    let f = f.ok_or_else(|| inv(path, "不是目标表的字段"))?;
    if f.ty.as_str() == BUTTON_FIELD_TYPE {
        return Err(inv(path, "按钮字段没有值，不能写"));
    }
    if f.ty.is_file() {
        return Err(inv(path, "附件字段不能由自动化写入"));
    }
    if f.ty.is_read_only() {
        return Err(inv(path, "只读字段不能写"));
    }
    Ok(())
}

/// 筛选树里的每个字段都要属于这张表。path 是这棵树的位置（details.field 用）。
fn check_filter_fields(g: &FilterGroup, path: &str, schema: &TableSchema) -> Result<(), AppError> {
    let mut out = Vec::new();
    collect_rule_fields(g, path, &mut out);
    for (fid, fpath) in out {
        if schema.get_str(fid).is_none() {
            return Err(inv(fpath, "不是这张表的字段"));
        }
    }
    Ok(())
}

fn collect_rule_fields<'a>(g: &'a FilterGroup, path: &str, out: &mut Vec<(&'a str, String)>) {
    for (i, node) in g.children.iter().enumerate() {
        let np = format!("{path}.children[{i}]");
        match node {
            crate::query::FilterNode::Rule(r) => {
                out.push((r.field_id.as_str(), format!("{np}.fieldId")))
            }
            crate::query::FilterNode::Group(inner) => collect_rule_fields(inner, &np, out),
        }
    }
}

// ══ 模板 ══

/// 校验模板时能看到的东西：上下文表的字段 id、排在前面的步骤 key。
pub struct PathCtx<'a> {
    pub field_ids: &'a HashSet<Uuid>,
    pub earlier: &'a [String],
    /// `item.*` is available only in a loop body.
    pub allow_item: bool,
    /// 触发器声明的变量名
    pub vars: &'a HashSet<String>,
    /// 入站 Webhook 声明的字段名：`trigger.body.<name>` 只能引用这些；别的触发器为空集
    pub body: &'a HashSet<String>,
}

/// 遍历一个值里的所有字符串，逐个校验模板。
pub fn check_templates(v: &Value, path: &str, ctx: &PathCtx<'_>) -> Result<(), AppError> {
    match v {
        Value::String(s) => check_template(s, path, ctx),
        Value::Array(items) => {
            for (i, it) in items.iter().enumerate() {
                check_templates(it, &format!("{path}[{i}]"), ctx)?;
            }
            Ok(())
        }
        Value::Object(m) => {
            for (k, val) in m {
                check_templates(val, &format!("{path}.{k}"), ctx)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 模板语法：{{ }} 必须配对、不嵌套、不为空；路径第一段是字段 id / record / trigger / vars / steps。
pub fn check_template(s: &str, path: &str, ctx: &PathCtx<'_>) -> Result<(), AppError> {
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        if rest[..start].contains("}}") {
            return Err(inv(path, "多出一个 }}"));
        }
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(inv(path, "{{ 没有配对的 }}"));
        };
        let key = after[..end].trim();
        if key.contains("{{") {
            return Err(inv(path, "占位符里不能再有 {{"));
        }
        if key.is_empty() {
            return Err(inv(path, "不能有空占位符 {{}}"));
        }
        check_path(key, path, ctx)?;
        rest = &after[end + 2..];
    }
    if rest.contains("}}") {
        return Err(inv(path, "多出一个 }}"));
    }
    Ok(())
}

fn check_path(key: &str, path: &str, ctx: &PathCtx<'_>) -> Result<(), AppError> {
    let mut segs = key.split('.');
    let first = segs.next().unwrap_or("");
    let rest: Vec<&str> = segs.collect();
    if let Ok(id) = Uuid::parse_str(first) {
        if !ctx.field_ids.contains(&id) {
            return Err(inv(
                path,
                format!("占位符 {{{{{key}}}}} 指向的不是上下文表的字段"),
            ));
        }
        if !rest.is_empty() {
            return Err(inv(
                path,
                format!("字段占位符 {{{{{first}}}}} 不能再带子路径"),
            ));
        }
        return Ok(());
    }
    match first {
        "record" => match rest.as_slice() {
            ["id"] | ["version"] | ["tableId"] | ["createdAt"] | ["updatedAt"] => Ok(()),
            _ => Err(inv(
                path,
                "record 后面只能是 id / version / tableId / createdAt / updatedAt",
            )),
        },
        "item" if ctx.allow_item => match rest.as_slice() {
            ["id"] | ["index"] | ["tableId"] => Ok(()),
            [field] if Uuid::parse_str(field).is_ok() => Ok(()),
            ["data", field] if Uuid::parse_str(field).is_ok() => Ok(()),
            _ => Err(inv(path, "item 后面只能跟字段 id、id、index 或 tableId")),
        },
        "item" => Err(inv(path, "item 只能在循环步骤内引用")),
        "trigger" => match rest.as_slice() {
            ["fieldId"] | ["time"] | ["date"] | ["viewId"] => Ok(()),
            ["rows", ..] | ["before", ..] | ["after", ..] | ["fileName"] | ["sheetName"] => Ok(()),
            [b, ..] if *b == "body" => {
                // 只有「收到 Webhook」触发器有入站数据，而且只能引用声明过的字段；裸 trigger.body 不行
                if ctx.body.is_empty() {
                    return Err(inv(path, "trigger.body 只能在「收到 Webhook」触发器里用"));
                }
                match rest.as_slice() {
                    ["body", name] if ctx.body.contains(*name) => Ok(()),
                    _ => Err(inv(path, "trigger.body 后面只能跟触发器里声明的输入字段")),
                }
            }
            _ => Err(inv(
                path,
                "trigger 后面只能是 fieldId / time / date / viewId / body",
            )),
        },
        "vars" => match rest.as_slice() {
            [k] if ctx.vars.contains(*k) => Ok(()),
            [k] => Err(inv(
                path,
                format!("变量 {{{{vars.{k}}}}} 没有在触发器里定义"),
            )),
            _ => Err(inv(path, "vars 后面只能跟变量名")),
        },
        "steps" => {
            let Some(k) = rest.first() else {
                return Err(inv(path, "steps 后面要写步骤的 key"));
            };
            if ctx.earlier.iter().any(|e| e == k) {
                Ok(())
            } else {
                Err(inv(
                    path,
                    format!("占位符里的步骤 {k} 不存在，或者排在当前步骤之后"),
                ))
            }
        }
        _ => Err(inv(path, format!("不认识的占位符 {{{{{key}}}}}"))),
    }
}

/// 把 {{…}} 换成一段固定文本（校验 URL 时用）。
fn replace_placeholders(s: &str, with: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                out.push_str(with);
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 沿点号路径走一段：对象按键、数组按下标；记录（带 data 的对象）里的字段 id 可以直接写在
/// 记录下面，不必经过 data（合同写的是 steps.find1.records.0.<字段id>）。
fn step_into<'v>(cur: &'v Value, seg: &str) -> Option<&'v Value> {
    if let Some(obj) = cur.as_object() {
        if let Some(v) = obj.get(seg) {
            return Some(v);
        }
        if let Some(data) = obj.get("data").and_then(Value::as_object) {
            return data.get(seg);
        }
        return None;
    }
    cur.as_array()?.get(seg.parse::<usize>().ok()?)
}

#[derive(Debug, Clone, Default)]
pub struct TriggerValues {
    pub field_id: Option<Uuid>,
    pub time: Option<DateTime<Utc>>,
    pub date: Option<NaiveDate>,
    pub view_id: Option<Uuid>,
    /// 文件行及记录变更快照，仅在执行时提供给节点。
    pub data: Value,
}

/// 模板取不到值时的提示：变量点名是哪个变量，其余只写路径名、不写值。
fn missing_value(path: &str) -> String {
    match path.strip_prefix("vars.") {
        Some(name) => format!("变量「{name}」没有值（运行时未填写，触发器里也没设默认值）"),
        None => format!("取不到 {{{{{path}}}}} 的值"),
    }
}

/// 运行时模板能拿到的东西。
pub struct RunCtx<'a> {
    /// 触发记录（运行当时重新读的）
    pub record: Option<&'a Record>,
    /// 循环当前项；只在 loop 子步骤内存在，不写入运行日志。
    pub item: Option<Value>,
    /// 容器路径与循环序号；投递去重键使用它避免重复通知。
    pub step_path: Vec<String>,
    pub trigger: TriggerValues,
    /// 运行时填的变量值
    pub vars: &'a HashMap<String, String>,
    /// 前面步骤的输出，按执行顺序
    pub outputs: Vec<(String, Value)>,
    pub ctx_schema: Option<&'a TableSchema>,
    /// 步骤涉及的表（显示文本要查选项名）
    pub schemas: &'a HashMap<Uuid, TableSchema>,
    /// 步骤 key → 它操作的表
    pub step_tables: &'a HashMap<String, Uuid>,
    pub link_labels: HashMap<Uuid, String>,
}

impl<'a> RunCtx<'a> {
    pub fn set_output(&mut self, key: &str, v: Value) {
        self.outputs.push((key.to_string(), v));
    }

    /// 按点号路径取一个值；取不到返回 None。
    pub fn lookup(&self, path: &str) -> Option<Value> {
        let mut segs = path.split('.');
        let first = segs.next()?;
        let rest: Vec<&str> = segs.collect();
        if let Ok(id) = Uuid::parse_str(first) {
            let rec = self.record?;
            return if rest.is_empty() {
                rec.data.get(id.to_string()).cloned()
            } else {
                None
            };
        }
        match first {
            "record" => {
                let rec = self.record?;
                match *rest.first()? {
                    "id" => Some(Value::String(rec.id.to_string())),
                    "version" => Some(Value::Number(rec.version.into())),
                    "tableId" => Some(Value::String(rec.table_id.to_string())),
                    "createdAt" => Some(Value::String(time::fmt(rec.created_at))),
                    "updatedAt" => Some(Value::String(time::fmt(rec.updated_at))),
                    _ => None,
                }
            }
            "item" => {
                let mut value = self.item.as_ref()?;
                for segment in rest {
                    value = step_into(value, segment)?;
                }
                Some(value.clone())
            }
            "trigger" => match *rest.first()? {
                "fieldId" => self.trigger.field_id.map(|u| Value::String(u.to_string())),
                "time" => self.trigger.time.map(|t| Value::String(time::fmt(t))),
                "date" => self.trigger.date.map(|d| Value::String(d.to_string())),
                "viewId" => self.trigger.view_id.map(|u| Value::String(u.to_string())),
                key => {
                    let mut value = self.trigger.data.get(key)?;
                    for segment in &rest[1..] {
                        value = step_into(value, segment)?;
                    }
                    Some(value.clone())
                }
            },
            "vars" => self
                .vars
                .get(*rest.first()?)
                .map(|v| Value::String(v.clone())),
            "steps" => {
                let key = rest.first()?;
                let (_, out) = self.outputs.iter().rev().find(|(k, _)| k == key)?;
                let mut cur = out;
                for seg in &rest[1..] {
                    cur = step_into(cur, seg)?;
                }
                Some(cur.clone())
            }
            _ => None,
        }
    }

    fn field_for(&self, path: &str) -> Option<&'a FieldDef> {
        let segs: Vec<&str> = path.split('.').collect();
        match segs.first()? {
            first if Uuid::parse_str(first).is_ok() => self.ctx_schema?.get_str(first),
            // find_records 的输出：…records.<下标>.<字段id>（中间有没有一段 data 都认）
            &"steps" if segs.len() >= 5 && segs[2] == "records" => {
                let table = *self.step_tables.get(segs[1])?;
                let field = segs.last()?;
                self.schemas.get(&table)?.get_str(field)
            }
            _ => None,
        }
    }

    /// 一个值的显示文本（选项换名字、多选逗号连接、空 = 空串）。
    pub fn display(&self, path: &str, v: &Value) -> String {
        display_text_with_links(self.field_for(path), v, Some(&self.link_labels))
    }

    /// 收集配置模板中需要显示名称的关联，保留原始值供整值占位符使用。
    pub fn link_requests(&self, config: &Value) -> HashMap<Uuid, HashSet<Uuid>> {
        fn visit(ctx: &RunCtx<'_>, value: &Value, out: &mut HashMap<Uuid, HashSet<Uuid>>) {
            match value {
                Value::String(s) => {
                    let mut rest = s.as_str();
                    while let Some((_, after)) = rest.split_once("{{") {
                        let Some((path, next)) = after.split_once("}}") else {
                            break;
                        };
                        let path = path.trim();
                        if let Some((target, _, _)) =
                            ctx.field_for(path).and_then(FieldDef::link_options)
                            && let Some(ids) = ctx.lookup(path).as_ref().and_then(Value::as_array)
                        {
                            out.entry(target).or_default().extend(
                                ids.iter().filter_map(|v| {
                                    v.as_str().and_then(|s| Uuid::parse_str(s).ok())
                                }),
                            );
                        }
                        rest = next;
                    }
                }
                Value::Array(items) => items.iter().for_each(|v| visit(ctx, v, out)),
                Value::Object(items) => items.values().for_each(|v| visit(ctx, v, out)),
                _ => {}
            }
        }
        let mut requests = HashMap::new();
        visit(self, config, &mut requests);
        requests
    }

    /// 递归把一个配置值里的模板全部换掉。
    pub fn resolve(&self, v: &Value) -> Result<Value, String> {
        match v {
            Value::String(s) => self.resolve_string(s),
            Value::Array(items) => items.iter().map(|it| self.resolve(it)).collect(),
            Value::Object(m) => {
                let mut out = Map::with_capacity(m.len());
                for (k, val) in m {
                    out.insert(k.clone(), self.resolve(val)?);
                }
                Ok(Value::Object(out))
            }
            other => Ok(other.clone()),
        }
    }

    /// 整个值恰好是一个占位符 → 原样取值（保留类型）；混在文字里 → 显示文本。
    pub fn resolve_string(&self, s: &str) -> Result<Value, String> {
        let t = s.trim();
        if t.len() >= 4 && t.starts_with("{{") && t.ends_with("}}") {
            let inner = &t[2..t.len() - 2];
            if !inner.contains("{{") && !inner.contains("}}") {
                let path = inner.trim();
                return self.lookup(path).ok_or_else(|| missing_value(path));
            }
        }
        let mut out = String::with_capacity(s.len() + 32);
        let mut rest = s;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            match after.find("}}") {
                Some(end) => {
                    let path = after[..end].trim();
                    let v = self.lookup(path).ok_or_else(|| missing_value(path))?;
                    out.push_str(&self.display(path, &v));
                    rest = &after[end + 2..];
                }
                None => {
                    out.push_str(&rest[start..]);
                    return Ok(Value::String(out));
                }
            }
        }
        out.push_str(rest);
        Ok(Value::String(out))
    }

    /// 把一段节点配置里的模板（{{vars.*}} / {{trigger.*}} / {{steps.*}}）换成运行时的值，再还原成原类型。
    pub fn resolve_typed<T: Serialize + DeserializeOwned>(
        &self,
        v: &T,
        what: &str,
    ) -> Result<T, String> {
        let raw = serde_json::to_value(v).map_err(|_| format!("{what}配置不合法"))?;
        serde_json::from_value(self.resolve(&raw)?)
            .map_err(|_| format!("{what}里的模板取到的值类型不对"))
    }
}

// ══ 运行 ══

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Review,
    Success,
    Failed,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Queued => "queued",
            RunStatus::Running => "running",
            RunStatus::Review => "review",
            RunStatus::Success => "success",
            RunStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(RunStatus::Queued),
            "running" => Some(RunStatus::Running),
            "review" => Some(RunStatus::Review),
            "success" => Some(RunStatus::Success),
            "failed" => Some(RunStatus::Failed),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, RunStatus::Success | RunStatus::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Success,
    Failed,
    Skipped,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StepStatus::Success => "success",
            StepStatus::Failed => "failed",
            StepStatus::Skipped => "skipped",
        }
    }
}

/// 触发上下文（合同 §4.4 的 trigger）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTrigger {
    #[serde(rename = "type")]
    pub kind: TriggerType,
    #[serde(default)]
    pub record_id: Option<Uuid>,
    #[serde(default)]
    pub field_id: Option<Uuid>,
    #[serde(default, with = "ts_opt")]
    pub time: Option<DateTime<Utc>>,
    #[serde(default)]
    pub date: Option<NaiveDate>,
    #[serde(default)]
    pub view_id: Option<Uuid>,
    #[serde(default)]
    pub manual: bool,
}

impl RunTrigger {
    pub fn new(kind: TriggerType) -> Self {
        Self {
            kind,
            record_id: None,
            field_id: None,
            time: None,
            date: None,
            view_id: None,
            manual: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub key: String,
    /// 节点名称（运行当时的）；旧运行记录里没有
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: StepType,
    pub status: StepStatus,
    pub ms: u64,
    pub error: Option<String>,
    /// 只放状态码这类非业务值
    pub detail: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunError {
    pub step: String,
    /// 出错节点的名称；触发阶段出错时为空
    #[serde(default)]
    pub step_name: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: Uuid,
    pub automation_id: Uuid,
    pub status: RunStatus,
    pub trigger: RunTrigger,
    pub steps: Vec<StepResult>,
    pub error: Option<RunError>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(default, with = "ts_opt")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, with = "ts_opt")]
    pub finished_at: Option<DateTime<Utc>>,
}

/// 可选时间戳：有值 = RFC3339 字符串，没值 = null。
pub mod ts_opt {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        v: &Option<DateTime<Utc>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            None => s.serialize_none(),
            Some(d) => s.serialize_str(&time::fmt(*d)),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
        let v = Option::<String>::deserialize(d)?;
        v.map(|s| time::parse(&s).ok_or_else(|| D::Error::custom("时间格式不对")))
            .transpose()
    }
}

// ══ 对外的自动化形状与入参 ══

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: Uuid,
    pub base_id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// 编辑中的版本：有草稿是草稿，没有是线上的
    pub trigger: Trigger,
    pub steps: Vec<Step>,
    /// 旧自动化没有画布数据，编辑时可从步骤生成。
    #[serde(default)]
    pub graph: Option<crate::automation_graph::FlowGraph>,
    pub active: bool,
    #[serde(default, with = "ts_opt")]
    pub published_at: Option<DateTime<Utc>>,
    pub has_draft: bool,
    #[serde(default, with = "ts_opt")]
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_run_status: Option<RunStatus>,
    /// 下一次定时 / 相对日期触发的时间：按**线上**的触发器算，已发布且已启用才有值；
    /// 有草稿时它不会跟着草稿变，发布后才重算。其余触发器恒为 None
    #[serde(default, with = "crate::time::ts_opt")]
    pub next_run_at: Option<DateTime<Utc>>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

/// 核对期间用于判断线上触发器和节点配置是否发生变化。
pub fn flow_definition(a: &Automation) -> Value {
    serde_json::json!({
        "tableId": a.table_id,
        "trigger": a.trigger.to_value(),
        "steps": a.steps.iter().map(Step::to_value).collect::<Vec<_>>()
    })
}

/// 新建 / 整体替换的入参。trigger 与 steps 先收 JSON，再由 [AutomationInput::parse] 逐项校验。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutomationInput {
    pub table_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub trigger: Value,
    pub steps: Vec<Value>,
    #[serde(default)]
    pub graph: Option<crate::automation_graph::FlowGraph>,
}

/// 解析完的版本（可以直接落库）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedVersion {
    pub table_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub trigger: Trigger,
    pub steps: Vec<Step>,
    pub graph: Option<crate::automation_graph::FlowGraph>,
}

impl AutomationInput {
    /// 结构 + 模板校验。ctx_schema 是上下文表此刻的字段清单；表 / 字段 / 视图的存在性另见 [validate_refs]。
    pub fn parse(
        self,
        ctx_schema: &TableSchema,
        allow_private: bool,
    ) -> Result<ParsedVersion, AppError> {
        let name = clean_name(&self.name)?;
        let description = clean_description(self.description.as_deref())?;
        let trigger = Trigger::parse(&self.trigger)?;
        let raw = match &self.graph {
            Some(graph) => graph.compile(&self.steps)?,
            None => self.steps,
        };
        let vars: HashSet<String> = trigger.variables().iter().map(|v| v.key.clone()).collect();
        let body: HashSet<String> = crate::hook::declared_names(trigger.hook_fields());
        let steps = Step::parse_many_for(&raw, ctx_schema, allow_private, &vars, &body)?;
        Ok(ParsedVersion {
            table_id: self.table_id,
            name,
            description,
            trigger,
            steps,
            graph: self.graph,
        })
    }
}

pub fn clean_name(raw: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(inv("name", "不能为空"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(inv("name", format!("不能超过 {MAX_NAME_CHARS} 个字符")));
    }
    Ok(name.to_string())
}

pub fn clean_description(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(raw) = raw else { return Ok(None) };
    let d = raw.trim();
    if d.chars().count() > MAX_DESC_CHARS {
        return Err(inv(
            "description",
            format!("不能超过 {MAX_DESC_CHARS} 个字符"),
        ));
    }
    Ok((!d.is_empty()).then(|| d.to_string()))
}

/// PATCH：改名、改描述、启停。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchAutomation {
    #[serde(default)]
    pub name: crate::query::Maybe<String>,
    #[serde(default)]
    pub description: crate::query::Maybe<String>,
    #[serde(default)]
    pub active: Option<bool>,
}

// ══ 解析小工具 ══

/// 解析并校验 trigger.config.variables：key 唯一、不含点和花括号；说明和默认值限长。
fn parse_variables(cfg: &Map<String, Value>, p: &str) -> Result<Vec<Variable>, AppError> {
    let vp = format!("{p}.variables");
    let Some(raw) = cfg.get("variables") else {
        return Ok(Vec::new());
    };
    let items = raw
        .as_array()
        .ok_or_else(|| inv(vp.clone(), "变量须是列表"))?;
    if items.len() > MAX_VARIABLES {
        return Err(inv(vp, format!("变量最多 {MAX_VARIABLES} 个")));
    }
    let mut out: Vec<Variable> = Vec::with_capacity(items.len());
    for (i, v) in items.iter().enumerate() {
        let ip = format!("{vp}[{i}]");
        let mut var: Variable =
            serde_json::from_value(v.clone()).map_err(|_| inv(ip.clone(), "变量格式不正确"))?;
        var.key = var.key.trim().to_string();
        if var.key.is_empty()
            || var.key.len() > 64
            || var.key.contains('.')
            || var.key.contains("{{")
            || var.key.contains("}}")
        {
            return Err(inv(
                format!("{ip}.key"),
                "变量名不能为空，不超过 64 字节，不能带点号或花括号",
            ));
        }
        if out.iter().any(|v| v.key == var.key) {
            return Err(inv(format!("{ip}.key"), "变量名重复"));
        }
        var.description = var.description.trim().to_string();
        if var.description.len() > 200 {
            return Err(inv(format!("{ip}.description"), "变量说明不超过 200 字节"));
        }
        var.default = var.default.trim().to_string();
        if var.default.len() > 1000 {
            return Err(inv(format!("{ip}.default"), "默认值不超过 1000 字节"));
        }
        out.push(var);
    }
    Ok(out)
}

fn as_obj<'a>(v: &'a Value, path: &str) -> Result<&'a Map<String, Value>, AppError> {
    v.as_object().ok_or_else(|| inv(path, "必须是对象"))
}

fn deny_unknown(obj: &Map<String, Value>, allowed: &[&str], path: &str) -> Result<(), AppError> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(inv(
                if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                },
                "不认识的键",
            ));
        }
    }
    Ok(())
}

/// 处理节点里的操作列表。新配置是 operations 数组；旧配置只有一个 operation，读出来当单元素列表。
pub fn config_operations(cfg: &Map<String, Value>) -> Vec<&Value> {
    match (cfg.get("operations"), cfg.get("operation")) {
        (Some(Value::Array(items)), _) => items.iter().collect(),
        (Some(other), _) => vec![other],
        (None, Some(single)) => vec![single],
        (None, None) => vec![],
    }
}

fn req_str(obj: &Map<String, Value>, key: &str, path: &str) -> Result<String, AppError> {
    let k = format!("{path}.{key}");
    let s = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| inv(k.clone(), "必填，且必须是字符串"))?;
    let t = s.trim();
    if t.is_empty() {
        return Err(inv(k, "不能为空"));
    }
    Ok(t.to_string())
}

fn opt_str(obj: &Map<String, Value>, key: &str, path: &str) -> Result<Option<String>, AppError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(inv(format!("{path}.{key}"), "必须是字符串")),
    }
}

fn req_uuid(obj: &Map<String, Value>, key: &str, path: &str) -> Result<Uuid, AppError> {
    let k = format!("{path}.{key}");
    obj.get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| inv(k, "必须是 UUID"))
}

fn opt_uuid_vec(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Option<Vec<Uuid>>, AppError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(_)) => Ok(Some(req_uuid_vec(obj, key, path)?)),
        Some(_) => Err(inv(format!("{path}.{key}"), "必须是数组")),
    }
}

fn req_uuid_vec(obj: &Map<String, Value>, key: &str, path: &str) -> Result<Vec<Uuid>, AppError> {
    let k = format!("{path}.{key}");
    let arr = obj
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| inv(k.clone(), "必须是数组"))?;
    arr.iter()
        .enumerate()
        .map(|(i, v)| {
            v.as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| inv(format!("{k}[{i}]"), "必须是 UUID"))
        })
        .collect()
}

fn opt_ranged(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    lo: u32,
    hi: u32,
) -> Result<Option<u32>, AppError> {
    let k = format!("{path}.{key}");
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| (*n as u32) >= lo && (*n as u32) <= hi && *n <= u64::from(u32::MAX))
            .map(|n| Some(n as u32))
            .ok_or_else(|| inv(k, format!("必须是 {lo}–{hi} 的整数"))),
    }
}

fn req_filter(obj: &Map<String, Value>, key: &str, path: &str) -> Result<FilterGroup, AppError> {
    let k = format!("{path}.{key}");
    let v = obj.get(key).ok_or_else(|| inv(k.clone(), "必填"))?;
    serde_json::from_value::<FilterGroup>(v.clone()).map_err(|e| inv(k, e))
}

fn opt_filter(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Option<FilterGroup>, AppError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let k = format!("{path}.{key}");
            serde_json::from_value::<FilterGroup>(v.clone())
                .map(Some)
                .map_err(|e| inv(k, e))
        }
    }
}

/// HH:MM（24 小时）。
pub fn parse_hhmm(s: &str, path: &str) -> Result<String, AppError> {
    let b = s.as_bytes();
    let ok = b.len() == 5
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b':'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && s[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && s[3..].parse::<u8>().is_ok_and(|m| m < 60);
    if ok {
        Ok(s.to_string())
    } else {
        Err(inv(path, "时间要写成 HH:MM（24 小时制）"))
    }
}

pub fn hhmm_to_time(s: &str) -> Option<chrono::NaiveTime> {
    chrono::NaiveTime::parse_from_str(s, "%H:%M").ok()
}

fn is_header_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// 把一个错误换到指定的字段路径上（details.field 重写，message 前缀重写）。
fn refield(e: AppError, field: String) -> AppError {
    let reason = e
        .details
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .unwrap_or_else(|| e.message.clone());
    AppError::new(e.code, format!("{field}：{reason}"))
        .with_details(serde_json::json!({ "field": field, "reason": reason }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx_schema() -> TableSchema {
        TableSchema::new(
            "00000000-0000-0000-0000-000000000001".parse().unwrap(),
            vec![
                ctx_field(
                    "11111111-1111-1111-1111-111111111111",
                    FieldType::SingleLineText,
                    "tit",
                    json!({}),
                ),
                ctx_field(
                    "22222222-2222-2222-2222-222222222222",
                    FieldType::Number,
                    "amt",
                    json!({}),
                ),
                ctx_field(
                    "33333333-3333-3333-3333-333333333333",
                    FieldType::SingleSelect,
                    "sta",
                    json!({"choices":[{"id":"opt-a","name":"进行中"},{"id":"opt-b","name":"已完成"}]}),
                ),
                ctx_field(
                    "44444444-4444-4444-4444-444444444444",
                    FieldType::Date,
                    "due",
                    json!({}),
                ),
                ctx_field(
                    "55555555-5555-5555-5555-555555555555",
                    FieldType::Checkbox,
                    "chk",
                    json!({}),
                ),
            ],
        )
    }

    fn ctx_field(id: &str, ty: FieldType, key: &str, options: Value) -> FieldDef {
        serde_json::from_value(json!({
            "id": id, "tableId": "00000000-0000-0000-0000-000000000001", "key": key,
            "name": key, "type": ty, "options": options, "isPrimary": false, "isRequired": false,
            "createdAt": "2026-12-10T00:00:00.000Z", "updatedAt": "2026-12-10T00:00:00.000Z"
        }))
        .unwrap()
    }

    /// 出错位置：details.field
    fn fld(e: &AppError) -> Value {
        e.details
            .as_ref()
            .and_then(|d| d.get("field"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    #[test]
    fn file_trigger_preserves_only_valid_sample_columns() {
        let trigger = Trigger::parse(&json!({"type":"file_uploaded","config":{
            "sampleColumns":["外部单号","筛选标记"]
        }}))
        .unwrap();
        assert_eq!(
            trigger.to_value()["config"]["sampleColumns"],
            json!(["外部单号", "筛选标记"])
        );
        assert!(Trigger::parse(&trigger.to_value()).is_ok());
        assert_eq!(
            Trigger::parse(&json!({"type":"file_uploaded","config":{}}))
                .unwrap()
                .to_value()["config"],
            json!({})
        );
        for columns in [
            json!(["重复", "重复"]),
            json!([""]),
            json!("列名"),
            json!([1]),
        ] {
            let error =
                Trigger::parse(&json!({"type":"file_uploaded","config":{"sampleColumns":columns}}))
                    .unwrap_err();
            assert_eq!(fld(&error), "trigger.config.sampleColumns");
        }
    }

    #[test]
    fn trigger_parses_each_type_and_rejects_unknown_keys() {
        let manual = Trigger::parse(&json!({"type":"manual","config":{}})).unwrap();
        assert_eq!(manual.kind(), TriggerType::Manual);
        assert!(!manual.kind().needs_record());
        assert_eq!(manual.to_value(), json!({"type":"manual","config":{}}));
        assert!(Trigger::parse(&json!({"type":"manual","config":{"extra":1}})).is_err());
        let t = Trigger::parse(&json!({"type":"record_updated","config":{"watchFieldIds":["11111111-1111-1111-1111-111111111111"]}})).unwrap();
        assert_eq!(t.kind(), TriggerType::RecordUpdated);
        assert_eq!(t.watch_field_ids().len(), 1);
        let t = Trigger::parse(
            &json!({"type":"schedule","config":{"every":"month","time":"09:00","monthDay":1}}),
        )
        .unwrap();
        assert_eq!(t.kind(), TriggerType::Schedule);
        assert_eq!(t.to_value()["type"], json!("schedule"));
        assert_eq!(t.to_value()["config"]["monthDay"], json!(1));

        let e = Trigger::parse(&json!({"type":"schedule","config":{"every":"week","time":"9:00"}}))
            .unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.time"));
        let e = Trigger::parse(&json!({"type":"relative_date","config":{"fieldId":"x","daysBefore":400,"time":"09:00"}})).unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.fieldId"));
        let e = Trigger::parse(&json!({"type":"relative_date","config":{"fieldId":"44444444-4444-4444-4444-444444444444","daysBefore":400,"time":"09:00"}})).unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.daysBefore"));
        let e = Trigger::parse(&json!({"type":"button_clicked","config":{"fieldId":"55555555-5555-5555-5555-555555555555","extra":1}})).unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.extra"));
    }

    #[test]
    fn t3_webhook_trigger_parses_fields_and_gates_body_paths() {
        let t = Trigger::parse(&json!({"type":"webhook_received","config":{
            "fields":[{"name":"amount","type":"number","required":true},{"name":"memo","type":"string","maxLength":20}],
            "sample":{"eventId":"e1","amount":38.5,"memo":"交通"}
        }}))
        .unwrap();
        assert_eq!(t.kind(), TriggerType::WebhookReceived);
        assert!(t.kind().from_webhook() && !t.kind().needs_record() && !t.kind().scheduled());
        assert_eq!(t.hook_fields().len(), 2);
        assert_eq!(
            t.hook_retention_days(),
            Some(crate::hook::DEFAULT_HOOK_RETENTION_DAYS)
        );
        assert_eq!(t.to_value()["config"]["retentionDays"], json!(7));
        // 样例与声明不一致、没有必填字段、字段名不合规、保留天数越界都拒
        let e = Trigger::parse(&json!({"type":"webhook_received","config":{
            "fields":[{"name":"amount","type":"number","required":true}],"sample":{"amount":"x"}
        }}))
        .unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.sample.amount"));
        assert!(Trigger::parse(&json!({"type":"webhook_received","config":{"fields":[{"name":"a","type":"string"}]}})).is_err());
        assert!(Trigger::parse(&json!({"type":"webhook_received","config":{"fields":[{"name":"A","type":"string","required":true}]}})).is_err());
        assert!(Trigger::parse(&json!({"type":"webhook_received","config":{"fields":[{"name":"a","type":"string","required":true}],"retentionDays":0}})).is_err());
        assert!(Trigger::parse(&json!({"type":"webhook_received","config":{"fields":[{"name":"a","type":"string","required":true}],"extra":1}})).is_err());

        // 模板：声明的字段能进 trigger.body.*，没声明的不能；别的触发器一个都不能
        let schema = ctx_schema();
        let body = crate::hook::declared_names(t.hook_fields());
        let none = HashSet::new();
        let vars = HashSet::new();
        let step = |memo: &str| {
            json!({"key":"c","type":"create_record","config":{"tableId":schema.table_id.to_string(),
                "fields":{"33333333-3333-3333-3333-333333333333":"{{trigger.body.amount}}","44444444-4444-4444-4444-444444444444":memo}}})
        };
        assert!(
            Step::parse_many_for(
                std::slice::from_ref(&step("{{trigger.body.memo}}")),
                &schema,
                false,
                &vars,
                &body
            )
            .is_ok()
        );
        // 裸 trigger.body 不行：只能引用声明过的字段
        let bare = Step::parse_many_for(
            std::slice::from_ref(&step("{{trigger.body}}")),
            &schema,
            false,
            &vars,
            &body,
        )
        .unwrap_err();
        assert!(bare.message.contains("trigger.body 后面只能跟"));
        let e = Step::parse_many_for(
            std::slice::from_ref(&step("{{trigger.body.nope}}")),
            &schema,
            false,
            &vars,
            &body,
        )
        .unwrap_err();
        assert!(e.message.contains("trigger.body"));
        assert!(
            Step::parse_many_for(
                std::slice::from_ref(&step("{{trigger.body.amount}}")),
                &schema,
                false,
                &vars,
                &none
            )
            .is_err()
        );
        assert!(
            Step::parse_many_with(
                std::slice::from_ref(&step("{{trigger.body.amount}}")),
                &schema,
                false,
                &vars
            )
            .is_err()
        );
        // 别的触发器：连裸 trigger.body 也拒，提示要用「收到 Webhook」触发器
        let bare_other = Step::parse_many_for(
            std::slice::from_ref(&step("{{trigger.body}}")),
            &schema,
            false,
            &vars,
            &none,
        )
        .unwrap_err();
        assert!(bare_other.message.contains("收到 Webhook"));
    }

    #[test]
    fn ai_step_requires_unique_inputs_and_output_keys() {
        let id = Uuid::from_u128(1);
        let mut cfg = json!({"connectionId":id, "inputFields":[id],"prompt":"摘要","maxTokens":100,"outputKeys":["分类","摘要"]});
        let parse = |v: &Value| {
            parse_step_config(StepType::AiGenerate, v.as_object().unwrap(), "生成", None)
        };
        assert!(parse(&cfg).is_ok());
        for keys in [json!(["x", "x"]), json!(["x.y"]), json!([" "])] {
            cfg["outputKeys"] = keys;
            assert!(parse(&cfg).is_err());
        }
        cfg["outputKeys"] = json!([]);
        cfg["inputFields"] = json!([id, id]);
        assert!(parse(&cfg).is_err());
    }

    #[test]
    fn steps_check_keys_types_and_templates() {
        let schema = ctx_schema();
        let t = "00000000-0000-0000-0000-000000000009";
        let good = vec![
            json!({"key":"find1","type":"find_records","config":{"tableId":t,"filter":{"children":[{"fieldId":"22222222-2222-2222-2222-222222222222","op":"gt","value":10}]},"sort":[{"fieldId":"22222222-2222-2222-2222-222222222222","direction":"desc"}],"limit":5}}),
            json!({"key":"upd","name":"改状态","type":"update_record","config":{"tableId":t,"target":{"kind":"step","stepKey":"find1"},"fields":{"33333333-3333-3333-3333-333333333333":"{{steps.find1.count}}"}}}),
            json!({"key":"n","type":"send_notification","config":{"to":{"kind":"base"},"title":"有 {{steps.find1.count}} 条","body":"「{{11111111-1111-1111-1111-111111111111}}」"}}),
        ];
        let steps = Step::parse_many(&good, &schema, false).unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].find_step_key(), Some("find1"));
        assert_eq!(steps[1].to_value()["type"], json!("update_record"));
        assert_eq!(steps[1].to_value()["name"], json!("改状态"));
        let back = Step::from_values(&good).unwrap();
        assert_eq!(back, steps);
        // 存库用的 to_value 必须能原样读回来
        let stored: Vec<Value> = steps.iter().map(Step::to_value).collect();
        assert_eq!(stored[1]["config"]["target"]["kind"], json!("step"));
        assert_eq!(stored[0]["config"]["limit"], json!(5));
        assert_eq!(Step::from_values(&stored).unwrap(), steps);

        let e = Step::parse_many(
            &[json!({"key":"Bad Key","type":"create_record","config":{"tableId":t,"fields":{}}})],
            &schema,
            false,
        )
        .unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].key"));
        let e = Step::parse_many(&[json!({"key":"a","type":"create_record","config":{"tableId":t,"fields":{"not-a-uuid":1}}})], &schema, false).unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.fields.not-a-uuid"));
        let e = Step::parse_many(&[json!({"key":"a","type":"http_request","config":{"url":"http://127.0.0.1/x","method":"GET"}})], &schema, false).unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.url"));
        let e = Step::parse_many(&[json!({"key":"a","type":"http_request","config":{"url":"http://10.0.0.1/x","method":"GET"}})], &schema, true).unwrap();
        assert_eq!(e.len(), 1);
        // 模板：步骤引用必须排在前面；字段必须是上下文表的
        let e = Step::parse_many(&[json!({"key":"a","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{steps.later.count}}"}}), json!({"key":"later","type":"send_notification","config":{"to":{"kind":"base"},"title":"x"}})], &schema, false).unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.title"));
        let e = Step::parse_many(&[json!({"key":"a","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{99999999-9999-9999-9999-999999999999}}"}})], &schema, false).unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.title"));
        assert!(Step::parse_many(&[json!({"key":"a","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{record.id}} {{trigger.time}} {{44444444-4444-4444-4444-444444444444}}"}})], &schema, false).is_ok());
    }

    #[test]
    fn branch_and_loop_validate_scope_references_and_round_trip() {
        let schema = ctx_schema();
        let table = "00000000-0000-0000-0000-000000000009";
        let field = "22222222-2222-2222-2222-222222222222";
        let steps = vec![
            json!({"key":"find_budget","type":"find_records","config":{"tableId":table,"limit":10}}),
            json!({"key":"process","type":"loop","config":{"findStepKey":"find_budget","steps":[
                {"key":"warn","type":"send_notification","config":{"to":{"kind":"users","userIds":["11111111-1111-1111-1111-111111111111"]},"title":"超支 {{item.22222222-2222-2222-2222-222222222222}}"}},
                {"key":"check","type":"branch","config":{"source":{"kind":"item"},"condition":{"conj":"and","children":[{"fieldId":field,"op":"gt","value":100}]},"thenSteps":[{"key":"hit","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{steps.warn.notificationId}}"}}],"elseSteps":[]}}
            ]}}),
        ];
        let parsed = Step::parse_many(&steps, &schema, false).unwrap();
        assert_eq!(parsed[1].step_type(), StepType::Loop);
        let stored: Vec<_> = parsed.iter().map(Step::to_value).collect();
        assert_eq!(Step::from_values(&stored).unwrap(), parsed);

        let invalid_ref = vec![
            json!({"key":"find_budget","type":"find_records","config":{"tableId":table}}),
            json!({"key":"loop_rows","type":"loop","config":{"findStepKey":"find_budget","steps":[{"key":"warn","type":"send_notification","config":{"to":{"kind":"base"},"title":"x"}}]}}),
            json!({"key":"outside","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{steps.warn.notificationId}}"}}),
        ];
        assert!(Step::parse_many(&invalid_ref, &schema, false).is_err());
        let not_query = vec![
            json!({"key":"create","type":"create_record","config":{"tableId":table,"fields":{}}}),
            json!({"key":"loop_rows","type":"loop","config":{"findStepKey":"create","steps":[{"key":"warn","type":"send_notification","config":{"to":{"kind":"base"},"title":"x"}}]}}),
        ];
        assert!(Step::parse_many(&not_query, &schema, false).is_err());

        let cross_branch = vec![json!({"key":"route","type":"branch","config":{
            "source":{"kind":"trigger"},"condition":{"conj":"and","children":[{"fieldId":field,"op":"gt","value":0}],},
            "thenSteps":[{"key":"private_find","type":"find_records","config":{"tableId":table,"limit":10}}],
            "elseSteps":[{"key":"bad_loop","type":"loop","config":{"findStepKey":"private_find","steps":[{"key":"inner","type":"send_notification","config":{"to":{"kind":"base"},"title":"x"}}]}}]
        }})];
        let error = Step::parse_many(&cross_branch, &schema, false).unwrap_err();
        assert_eq!(
            fld(&error),
            json!("steps[0].config.elseSteps[0].config.findStepKey")
        );
        let item_outside_loop = [json!({
            "key":"notify","type":"send_notification","config":{"to":{"kind":"base"},"title":"{{item.id}}"}
        })];
        assert!(Step::parse_many(&item_outside_loop, &schema, false).is_err());
    }

    #[test]
    fn run_timing_includes_each_data_node_and_nested_steps() {
        let input = "{{trigger.rows}}";
        let data = [
            json!({"key":"p","type":"process_data","config":{"input":input,"operations":[{"id":"a","type":"transform","input":["a"],"output":"a","action":"trim","argument":"","replacement":""}]}}),
            json!({"key":"f","type":"filter_data","config":{"input":input,"conditions":{"rules":[{"field":"a","op":"greater","value":"1"}],"any":false}}}),
            json!({"key":"j","type":"join_data","config":{"input":input,"keys":["a"],"sourceKeys":["a"],"mappings":[{"source":"b","output":"c"}]}}),
            json!({"key":"u","type":"deduplicate","config":{"input":input,"keys":["a"]}}),
            json!({"key":"d","type":"drop_columns","config":{"input":input,"columns":["b"]}}),
            json!({"key":"i","type":"import_records","config":{"input":input,"plan":{"tableId":Uuid::nil(),"mappings":[{"source":"a","fieldId":Uuid::nil()}]}}}),
        ];
        for node in data {
            let steps = Step::from_values(&[node]).unwrap();
            let timing = RunTiming::for_steps(&steps);
            assert_eq!((timing.timeout_secs, timing.stale_after_secs), (3600, 7200));
            let nested = Step {
                key: "loop".into(),
                name: None,
                config: StepConfig::Loop {
                    find_step_key: "find".into(),
                    steps,
                },
            };
            assert_eq!(RunTiming::for_steps(&[nested]), timing);
        }
        let ordinary = Step::from_values(&[json!({
            "key":"notify","type":"send_notification","config":{"to":{"kind":"base"},"title":"ok"}
        })])
        .unwrap();
        let timing = RunTiming::for_steps(&ordinary);
        assert_eq!((timing.timeout_secs, timing.stale_after_secs), (120, 300));
    }

    #[test]
    fn process_node_holds_one_kind_of_operations() {
        let schema = ctx_schema();
        let trim = json!({"id":"a","type":"transform","input":["摘要"],"output":"摘要","action":"trim","argument":"","replacement":""});
        let num = json!({"id":"b","type":"transform","input":["金额"],"output":"金额","action":"number","argument":"","replacement":""});
        let rules = json!({"id":"c","type":"rules","output":"分类","rules":[{"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"}]});
        let node = |config: Value| json!({"key":"p","type":"process_data","config":config});
        let steps = Step::parse_many(
            &[node(
                json!({"input":"{{trigger.rows}}","operations":[trim, num]}),
            )],
            &schema,
            false,
        )
        .unwrap();
        let StepConfig::ProcessData { operations, .. } = &steps[0].config else {
            panic!("process node")
        };
        assert_eq!(operations.len(), 2);
        assert_eq!(operations[1].operation.output(), "金额");
        // 存库形状是 operations 数组，读回来一致
        assert_eq!(Step::from_values(&[steps[0].to_value()]).unwrap(), steps);
        // 旧配置只有一个 operation，自动当成单元素列表
        let legacy = Step::parse_many(
            &[node(json!({"input":"{{trigger.rows}}","operation":rules}))],
            &schema,
            false,
        )
        .unwrap();
        let StepConfig::ProcessData { operations, .. } = &legacy[0].config else {
            panic!("process node")
        };
        assert_eq!(operations.len(), 1);
        assert_eq!(
            legacy[0].to_value()["config"]["operations"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // 混放、空列表都不行
        let e = Step::parse_many(
            &[node(
                json!({"input":"{{trigger.rows}}","operations":[trim, rules]}),
            )],
            &schema,
            false,
        )
        .unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.operations"));
        let e = Step::parse_many(
            &[node(json!({"input":"{{trigger.rows}}","operations":[]}))],
            &schema,
            false,
        )
        .unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.operations"));
    }

    #[test]
    fn trigger_variables_feed_templates() {
        let schema = ctx_schema();
        let rules = json!({"id":"c","type":"rules","output":"分类","rules":[{"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"{{vars.keyword}}"}]},"value":"{{vars.category}}"}],"fallback":"{{vars.fallback}}"});
        let node = json!({"key":"p","type":"process_data","config":{"input":"{{trigger.rows}}","operations":[rules]}});
        let keys =
            |names: &[&str]| -> HashSet<String> { names.iter().map(|s| s.to_string()).collect() };
        // 触发器声明了的变量可以写进规则的条件值 / 分类值 / 兜底值
        let steps = Step::parse_many_with(
            std::slice::from_ref(&node),
            &schema,
            false,
            &keys(&["keyword", "category", "fallback"]),
        )
        .unwrap();
        let StepConfig::ProcessData { operations, .. } = &steps[0].config else {
            panic!("process node")
        };
        assert!(matches!(
            &operations[0].operation,
            crate::import_plan::Operation::Rules { .. }
        ));
        // 没声明的变量在保存时就拦下，错误定位到具体那个值
        let e = Step::parse_many(std::slice::from_ref(&node), &schema, false).unwrap_err();
        assert_eq!(fld(&e), json!("steps[0].config.operations[0].fallback"));
        assert!(
            e.message
                .contains("变量 {{vars.fallback}} 没有在触发器里定义")
        );
        let e = Step::parse_many_with(
            std::slice::from_ref(&node),
            &schema,
            false,
            &keys(&["keyword"]),
        )
        .unwrap_err();
        assert_eq!(
            (fld(&e), e.message.clone()),
            (
                json!("steps[0].config.operations[0].fallback"),
                "steps[0].config.operations[0].fallback：变量 {{vars.fallback}} 没有在触发器里定义"
                    .to_string()
            )
        );
        // vars 后面只能跟一个变量名
        let bad = json!({"key":"p","type":"process_data","config":{"input":"{{trigger.rows}}","operations":[{"id":"c","type":"transform","input":[],"output":"备注","action":"constant","argument":"{{vars.a.b}}","replacement":""}]}});
        let e = Step::parse_many_with(&[bad], &schema, false, &keys(&["a"])).unwrap_err();
        assert_eq!(
            e.message,
            "steps[0].config.operations[0].argument：vars 后面只能跟变量名"
        );
        // 变量声明本身
        let t = Trigger::parse(&json!({"type":"manual","config":{"variables":[{"key":" A ","description":"限额","required":true,"default":"1000"}]}}))
            .unwrap();
        assert_eq!(t.variables().len(), 1);
        assert_eq!(t.variables()[0].key, "A");
        assert!(t.variables()[0].required);
        assert_eq!(t.to_value()["config"]["variables"][0]["default"], "1000");
        let e = Trigger::parse(
            &json!({"type":"manual","config":{"variables":[{"key":"a.b"},{"key":"a.b"}]}}),
        )
        .unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.variables[0].key"));
        let e = Trigger::parse(
            &json!({"type":"manual","config":{"variables":[{"key":"A"},{"key":"A"}]}}),
        )
        .unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.variables[1].key"));
        assert!(e.message.ends_with("变量名重复"));
        // 其它触发器不收变量；文件上传触发器的变量和样例列并存；旧配置照常
        let e = Trigger::parse(&json!({"type":"record_created","config":{"variables":[]}}))
            .unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.variables"));
        let t = Trigger::parse(&json!({"type":"file_uploaded","config":{"sampleColumns":["摘要"],"variables":[{"key":"month"}]}}))
            .unwrap();
        assert_eq!(t.variables()[0].key, "month");
        assert!(
            Trigger::parse(&json!({"type":"file_uploaded","config":{"sampleColumns":["摘要"]}}))
                .is_ok()
        );
        assert!(Trigger::parse(&json!({"type":"manual","config":{}})).is_ok());
    }

    #[test]
    fn refs_are_checked_against_schemas() {
        let schema = ctx_schema();
        let t = "00000000-0000-0000-0000-000000000009";
        let other = TableSchema::new(t.parse().unwrap(), schema.fields.clone());
        let views: HashSet<Uuid> = HashSet::new();
        let schema_of = |id: Uuid| (id.to_string() == t).then(|| other.clone());
        let ctx = RefCtx {
            ctx_schema: &schema,
            form_views: &views,
            schema_of: &schema_of,
        };
        let trig = Trigger::parse(&json!({"type":"record_created","config":{"condition":{"children":[{"fieldId":"22222222-2222-2222-2222-222222222222","op":"gt","value":1}]}}})).unwrap();
        let steps = Step::parse_many(&[json!({"key":"a","type":"create_record","config":{"tableId":t,"fields":{"33333333-3333-3333-3333-333333333333":"x"}}})], &schema, false).unwrap();
        validate_refs(&trig, &steps, &ctx).unwrap();
        let missing = Trigger::parse(&json!({"type":"button_clicked","config":{"fieldId":"22222222-2222-2222-2222-222222222222"}})).unwrap();
        let e = validate_refs(&missing, &steps, &ctx).unwrap_err();
        assert_eq!(fld(&e), json!("trigger.config.fieldId"));
        let bad_steps = Step::parse_many(&[json!({"key":"a","type":"create_record","config":{"tableId":t,"fields":{"55555555-5555-5555-5555-555555555555":true}}})], &schema, false).unwrap();
        let bad_other = TableSchema::new(
            t.parse().unwrap(),
            vec![ctx_field(
                "33333333-3333-3333-3333-333333333333",
                FieldType::SingleSelect,
                "sta",
                json!({}),
            )],
        );
        let schema_of2 = |id: Uuid| (id.to_string() == t).then(|| bad_other.clone());
        let ctx2 = RefCtx {
            ctx_schema: &schema,
            form_views: &views,
            schema_of: &schema_of2,
        };
        let e = validate_refs(&trig, &bad_steps, &ctx2).unwrap_err();
        assert_eq!(
            fld(&e),
            json!("steps[0].config.fields.55555555-5555-5555-5555-555555555555")
        );

        let nested = Step::parse_many(
            &[json!({"key":"route","type":"branch","config":{
                "source":{"kind":"trigger"},
                "condition":{"conj":"and","children":[{"fieldId":"22222222-2222-2222-2222-222222222222","op":"gt","value":0}]},
                "thenSteps":[{"key":"write","type":"create_record","config":{"tableId":t,"fields":{"55555555-5555-5555-5555-555555555555":true}}}],
                "elseSteps":[]
            }})],
            &schema,
            false,
        )
        .unwrap();
        let error = validate_refs(&trig, &nested, &ctx2).unwrap_err();
        assert_eq!(
            fld(&error),
            json!(
                "steps[0].config.thenSteps[0].config.fields.55555555-5555-5555-5555-555555555555"
            )
        );
    }

    #[test]
    fn linked_templates_keep_raw_values_and_display_names() {
        let field_id = "66666666-6666-6666-6666-666666666666";
        let target: Uuid = "00000000-0000-0000-0000-000000000009".parse().unwrap();
        let linked: Uuid = "77777777-7777-7777-7777-777777777777".parse().unwrap();
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![ctx_field(
                field_id,
                FieldType::Link,
                "lnk",
                json!({ "tableId": target }),
            )],
        );
        let rec = Record {
            id: Uuid::nil(),
            table_id: schema.table_id,
            version: 1,
            data: json!({ field_id: [linked] }),
            created_at: time::now_ms(),
            updated_at: time::now_ms(),
            created_by: None,
            updated_by: None,
            derived: None,
            formula_errors: None,
        };
        let vars = HashMap::new();
        let schemas = HashMap::new();
        let step_tables = HashMap::new();
        let mut ctx = RunCtx {
            record: Some(&rec),
            item: None,
            step_path: vec![],
            trigger: TriggerValues::default(),
            vars: &vars,
            outputs: vec![],
            ctx_schema: Some(&schema),
            schemas: &schemas,
            step_tables: &step_tables,
            link_labels: HashMap::from([(linked, "甲公司".into())]),
        };
        let template = format!("客户 {{{{{field_id}}}}}");
        assert_eq!(
            ctx.link_requests(&json!({ "body": template }))[&target],
            HashSet::from([linked])
        );
        assert_eq!(ctx.resolve_string(&template).unwrap(), json!("客户 甲公司"));
        assert_eq!(
            ctx.resolve_string(&format!("{{{{{field_id}}}}}")).unwrap(),
            json!([linked])
        );
        ctx.link_labels.clear();
        assert_eq!(
            ctx.resolve_string(&template).unwrap(),
            json!("客户 记录不可用")
        );
    }

    #[test]
    fn templates_resolve_raw_or_display() {
        let schema = ctx_schema();
        let t = "00000000-0000-0000-0000-000000000009";
        let other = TableSchema::new(
            t.parse().unwrap(),
            vec![ctx_field(
                "33333333-3333-3333-3333-333333333333",
                FieldType::SingleSelect,
                "sta",
                json!({}),
            )],
        );
        let schemas: HashMap<Uuid, TableSchema> =
            [(t.parse().unwrap(), other)].into_iter().collect();
        let step_tables: HashMap<String, Uuid> = [("f".to_string(), t.parse().unwrap())]
            .into_iter()
            .collect();
        let rec = Record {
            id: "00000000-0000-0000-0000-00000000000a".parse().unwrap(),
            table_id: schema.table_id,
            version: 3,
            data: json!({"11111111-1111-1111-1111-111111111111":"买牛奶","22222222-2222-2222-2222-222222222222":350.5,"33333333-3333-3333-3333-333333333333":"opt-a"}),
            created_at: time::now_ms(),
            updated_at: time::now_ms(),
            created_by: None,
            updated_by: None,
            derived: None,
            formula_errors: None,
        };
        let vars = HashMap::from([("a".to_string(), "x".to_string())]);
        let mut ctx = RunCtx {
            record: Some(&rec),
            item: None,
            step_path: vec![],
            trigger: TriggerValues {
                time: Some(time::now_ms()),
                ..Default::default()
            },
            vars: &vars,
            outputs: vec![],
            ctx_schema: Some(&schema),
            schemas: &schemas,
            step_tables: &step_tables,
            link_labels: HashMap::new(),
        };
        assert_eq!(
            ctx.resolve_string("{{22222222-2222-2222-2222-222222222222}}")
                .unwrap(),
            json!(350.5)
        );
        assert_eq!(
            ctx.resolve_string(" 花了 {{22222222-2222-2222-2222-222222222222}} 元 ")
                .unwrap(),
            json!(" 花了 350.5 元 ")
        );
        assert_eq!(
            ctx.resolve_string("{{record.id}}").unwrap(),
            json!(rec.id.to_string())
        );
        // 运行时填的变量；没填的取不到
        assert_eq!(ctx.resolve_string("{{vars.a}}").unwrap(), json!("x"));
        assert_eq!(ctx.resolve_string("值 {{vars.a}}").unwrap(), json!("值 x"));
        let e = ctx.resolve_string("{{vars.b}}").unwrap_err();
        assert!(e.contains("变量「b」没有值"), "{e}");
        assert_eq!(
            ctx.resolve_string("状态：{{33333333-3333-3333-3333-333333333333}}")
                .unwrap(),
            json!("状态：进行中")
        );
        ctx.set_output("f", json!({"count":2,"records":[{"data":{"33333333-3333-3333-3333-333333333333":"opt-a"}}]}));
        assert_eq!(ctx.resolve_string("{{steps.f.count}}").unwrap(), json!(2));
        assert_eq!(
            ctx.resolve_string("{{steps.f.records.0.data.33333333-3333-3333-3333-333333333333}}")
                .unwrap(),
            json!("opt-a")
        );
        assert!(
            ctx.resolve_string("x{{steps.f.records.5.a}}")
                .unwrap_err()
                .contains("steps.f.records.5.a")
        );
        let e = ctx.resolve_string("{{steps.nope.count}}").unwrap_err();
        assert!(e.contains("steps.nope.count"));
        // 对象与数组里的字符串也会被替换
        let v = ctx.resolve(&json!({"a":["{{record.version}}", {"b":"{{33333333-3333-3333-3333-333333333333}}"}]})).unwrap();
        assert_eq!(v["a"][0], json!(3));
        assert_eq!(v["a"][1]["b"], json!("opt-a"));
    }

    #[test]
    fn schedule_next_run_follows_local_calendar() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let daily =
            Trigger::parse(&json!({"type":"schedule","config":{"every":"day","time":"09:00"}}))
                .unwrap();
        // 上海 2026-12-10 10:00 → 下一次是明天 09:00 = 2026-12-11T01:00Z
        let after = time::parse("2026-12-10T02:00:00.000Z").unwrap();
        assert_eq!(
            daily.next_run(after, tz),
            time::parse("2026-12-11T01:00:00.000Z")
        );
        // 08:00 当天还没到
        let early = time::parse("2026-12-10T00:00:00.000Z").unwrap();
        assert_eq!(
            daily.next_run(early, tz),
            time::parse("2026-12-10T01:00:00.000Z")
        );
        // 2026-12-10 是周五：按周（weekday = 4，周四）下一次是 12-17
        let weekly = Trigger::parse(
            &json!({"type":"schedule","config":{"every":"week","time":"09:00","weekday":4}}),
        )
        .unwrap();
        assert_eq!(
            weekly.next_run(after, tz),
            time::parse("2026-12-17T01:00:00.000Z")
        );
        let monthly = Trigger::parse(
            &json!({"type":"schedule","config":{"every":"month","time":"09:00","monthDay":1}}),
        )
        .unwrap();
        assert_eq!(
            monthly.next_run(after, tz),
            time::parse("2027-01-01T01:00:00.000Z")
        );
        let rel = Trigger::parse(&json!({"type":"relative_date","config":{"fieldId":"44444444-4444-4444-4444-444444444444","daysBefore":3,"time":"08:30"}})).unwrap();
        assert_eq!(
            rel.next_run(after, tz),
            time::parse("2026-12-11T00:30:00.000Z")
        );
        let created = Trigger::parse(&json!({"type":"record_created"})).unwrap();
        assert_eq!(created.next_run(after, tz), None);
    }

    #[test]
    fn run_shapes_roundtrip() {
        let run: Run = serde_json::from_value(json!({
            "id":"00000000-0000-0000-0000-000000000001","automationId":"00000000-0000-0000-0000-000000000002",
            "status":"success","trigger":{"type":"button_clicked","recordId":"00000000-0000-0000-0000-00000000000a","manual":false},
            "steps":[{"key":"a","type":"http_request","status":"success","ms":12,"error":null,"detail":{"status":200}}],
            "error":null,"createdAt":"2026-12-10T13:53:35.983Z","startedAt":"2026-12-10T13:53:36.000Z","finishedAt":null
        })).unwrap();
        assert_eq!(run.trigger.kind, TriggerType::ButtonClicked);
        let out = serde_json::to_value(&run).unwrap();
        assert_eq!(
            out["trigger"]["recordId"],
            json!("00000000-0000-0000-0000-00000000000a")
        );
        assert!(out["finishedAt"].is_null());
        let p: PatchAutomation = serde_json::from_value(json!({"active":true})).unwrap();
        assert_eq!(p.active, Some(true));
    }
}
