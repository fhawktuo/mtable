//! 日历 / 甘特的取数（合同 §2.4 events）与看板（§2.3 kanban）的请求 / 响应形状。

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::dependency::{Conflict, DependencyKind};
use crate::error::AppError;
use crate::field::invalid;
use crate::query::{FilterGroup, Maybe};
use crate::time;

/// 一页事件最多这么多条。
pub const MAX_EVENTS: u64 = 5000;
pub const DEFAULT_EVENTS: u64 = 1000;
/// 一次最多看这么多天（三个月出头），免得一次拉一整年。
pub const MAX_EVENT_SPAN_DAYS: i64 = 92;
/// 看板每一列最多取这么多条（列底写着「还有 N 条」，点开再看全部）。
pub const MAX_KANBAN_PER_STACK: u64 = 500;
pub const DEFAULT_KANBAN_PER_STACK: u64 = 100;

/// `POST /views/:id/events` 的请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventsQuery {
    /// 起止日（YYYY-MM-DD），闭区间。
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub limit: Option<u64>,
    /// 日期时间字段按哪个时区落到日历格子上；省略用服务端默认时区。
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl EventsQuery {
    pub fn tz(&self, default_tz: chrono_tz::Tz) -> Result<chrono_tz::Tz, AppError> {
        match self.time_zone.as_deref() {
            None | Some("") => Ok(default_tz),
            Some(s) => s
                .parse()
                .map_err(|_| invalid("timeZone", format!("不认识的时区：{s}"))),
        }
    }

    /// 严格解析起止日并校验先后与跨度。
    pub fn range(&self) -> Result<(NaiveDate, NaiveDate), AppError> {
        let from = time::parse_date(&self.from)
            .ok_or_else(|| invalid("from", "日期格式应为 YYYY-MM-DD"))?;
        let to =
            time::parse_date(&self.to).ok_or_else(|| invalid("to", "日期格式应为 YYYY-MM-DD"))?;
        if to < from {
            return Err(invalid("to", "不能早于 from"));
        }
        if (to - from).num_days() >= MAX_EVENT_SPAN_DAYS {
            return Err(invalid(
                "to",
                format!("一次最多看 {MAX_EVENT_SPAN_DAYS} 天"),
            ));
        }
        Ok((from, to))
    }

    pub fn limit(&self) -> Result<u64, AppError> {
        match self.limit {
            None => Ok(DEFAULT_EVENTS),
            Some(n) if (1..=MAX_EVENTS).contains(&n) => Ok(n),
            Some(_) => Err(invalid("limit", format!("取 1 到 {MAX_EVENTS} 条"))),
        }
    }
}

/// 一条记录在日历 / 甘特上的样子。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub record_id: Uuid,
    pub version: i32,
    /// 日期字段是 YYYY-MM-DD（全天）；日期时间与系统时间是 RFC3339 的 UTC 文本。
    pub start: String,
    /// 没有结束字段或值为空时是 null：前端画成一个格子的点。
    pub end: Option<String>,
    pub all_day: bool,
    /// 显示字段的文本；没有就是空串（前端可以回退到记录 id）。
    pub title: String,
    /// 标题各字段的原值，供客户端按字段类型和权限展示关联名称。
    pub title_parts: Vec<EventTitlePart>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTitlePart {
    pub field_id: Uuid,
    pub value: Value,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsResult {
    pub events: Vec<Event>,
    pub truncated: bool,
    /// 每天按配置顺序排列的统计值，统计不受事件显示条数限制。
    pub daily_summaries: std::collections::BTreeMap<String, Vec<Option<f64>>>,
    /// V2 甘特依赖连线（合同 §2.5 dependencies）：前置 → 当前，两端都可见才返回；
    /// 视图没配前置字段时为空数组（不序列化）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<DependencyEdge>,
    /// V2 甘特依赖冲突（只提示不改期）：后继锚点早于「前置锚点 + 缓冲」的边。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<DependencyConflict>,
}

/// `POST /views/:id/dependencies` 的请求体（合同 §2.6，V2 甘特整表依赖）。不走日期窗口：
/// 按视图筛选（可再叠加 filter）取一页记录，与甘特条形用的是同一集合。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DependenciesQuery {
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl DependenciesQuery {
    pub fn tz(&self, default_tz: chrono_tz::Tz) -> Result<chrono_tz::Tz, AppError> {
        match self.time_zone.as_deref() {
            None | Some("") => Ok(default_tz),
            Some(s) => s
                .parse()
                .map_err(|_| invalid("timeZone", format!("不认识的时区：{s}"))),
        }
    }

    pub fn limit(&self) -> Result<u64, AppError> {
        match self.limit {
            None => Ok(DEFAULT_EVENTS),
            Some(n) if (1..=MAX_EVENTS).contains(&n) => Ok(n),
            Some(_) => Err(invalid("limit", format!("取 1 到 {MAX_EVENTS} 条"))),
        }
    }
}

/// 甘特整表依赖的响应：`fieldId` 是视图当前的前置字段（对当前身份不可见时为 null，与 `GET /views`
/// 的口径一致，不泄漏隐藏字段的 id）；视图没配时其余全空。
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependenciesResult {
    pub field_id: Option<Uuid>,
    pub dependencies: Vec<DependencyEdge>,
    pub conflicts: Vec<DependencyConflict>,
    /// 记录太多超过 limit：被截掉的那部分里若含前置，对应连线会带 truncated "from"。
    pub truncated: bool,
}

/// 一条依赖连线。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyEdge {
    pub field_id: Uuid,
    /// 前置记录。
    pub from_record_id: Uuid,
    /// 当前（后继）记录。
    pub to_record_id: Uuid,
    pub kind: DependencyKind,
    pub lag_days: i32,
    /// 哪一端不在这次窗口的事件里（窗口外、被条数上限截掉、没有日期或被视图筛选滤掉）：
    /// `"from"` 前置、`"to"` 后继；两端都在窗口里是 None。前端把截断线画到窗口边缘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<String>,
}

/// 一条冲突：后继的实际锚点 `actual` 早于允许的最早日 `earliest`（都是视图时区的日历日）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyConflict {
    pub field_id: Uuid,
    pub from_record_id: Uuid,
    pub to_record_id: Uuid,
    pub kind: DependencyKind,
    pub lag_days: i32,
    pub earliest: NaiveDate,
    pub actual: NaiveDate,
}

impl DependencyConflict {
    pub fn from_edge(edge: &DependencyEdge, conflict: Conflict) -> Self {
        Self {
            field_id: edge.field_id,
            from_record_id: edge.from_record_id,
            to_record_id: edge.to_record_id,
            kind: edge.kind,
            lag_days: edge.lag_days,
            earliest: conflict.earliest,
            actual: conflict.actual,
        }
    }
}

/// `PUT /views/:id/dependencies/:from/:to` 的请求体（合同 API-M7 §1.7）：给哪个改哪个。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchDependency {
    #[serde(default)]
    pub kind: Option<DependencyKind>,
    #[serde(default)]
    pub lag_days: Option<i32>,
}

/// 单列续页。key 为 null 表示空值列，沿用首次请求的筛选与视图排序。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KanbanPage {
    pub key: Option<String>,
    pub cursor: String,
}

/// `POST /views/:id/kanban` 的请求体。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KanbanQuery {
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub page: Option<KanbanPage>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl KanbanQuery {
    pub fn limit(&self) -> Result<u64, AppError> {
        match self.limit {
            None => Ok(DEFAULT_KANBAN_PER_STACK),
            Some(n) if (1..=MAX_KANBAN_PER_STACK).contains(&n) => Ok(n),
            Some(_) => Err(invalid(
                "limit",
                format!("每列取 1 到 {MAX_KANBAN_PER_STACK} 条"),
            )),
        }
    }
}

/// 看板的一列（一个分组）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KanbanStack {
    pub key: Option<String>,
    pub value: serde_json::Value,
    pub label: Option<String>,
    pub color: Option<String>,
    /// 这一组一共有多少条（不受 limit 影响）。
    pub count: i64,
    /// 选中这一组的筛选规则（下钻用）。
    pub filter: Option<crate::query::FilterRule>,
    /// 列底汇总；视图没配 stackFieldId + stackFn 时是 null。
    pub values: Option<std::collections::BTreeMap<String, Option<serde_json::Value>>>,
    /// 这一列的记录（受 limit 影响，还有更多时 nextCursor 非空）。
    pub records: Vec<crate::record::Record>,
    pub next_cursor: Option<String>,
}
