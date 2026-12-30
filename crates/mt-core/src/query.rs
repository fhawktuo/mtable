//! 查询编译器（技术方案 D7）：筛选 / 排序 / 游标的 AST → 参数化 SQL 片段。
//!
//! 原则：
//! - 值一律走绑定参数（$n）。能拼进 SQL 的只有本文件里的字面量和字段短键
//!   （短键在库上受 CHECK ^[a-z0-9]{3}$ 约束，不是用户输入）。
//! - 算子按字段类型白名单（合同 §3），不在白名单里的直接 400。
//! - 翻页用 keyset 游标，不用 OFFSET；游标带排序指纹，排序一变旧游标就作废。
//! - 零 IO、零异步：只输出「SQL 片段 + 参数」，由 mt-db 去执行。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::{FieldDef, FieldType, invalid};
use crate::record::TableSchema;
use crate::stats::{Granularity, GroupBy, GroupByParam};
use crate::time;
use crate::within::WithinValue;

pub const MAX_FILTER_RULES: usize = 50;
pub const MAX_FILTER_DEPTH: usize = 5;
pub const MAX_SORT_KEYS: usize = 10;
pub const MAX_IN_ITEMS: usize = 500;
pub const DEFAULT_LIMIT: u64 = 50;
pub const MAX_LIMIT: u64 = 1000;

/// 占位符前缀。单独写成常量，避免在格式化串里出现易错的转义。
const DOL: char = '$';

// ───────────── AST ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Conj {
    #[default]
    And,
    Or,
    /// 仅服务端合取多个独立的筛选树。对外仍是 and，客户端不能声明这种分组。
    #[serde(rename = "and", skip_deserializing)]
    InternalAnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Neq,
    Ieq,
    Nieq,
    Contains,
    #[serde(alias = "not_contains_any")]
    NotContains,
    ContainsAll,
    NotContainsAll,
    StartsWith,
    EndsWith,
    IsEmpty,
    IsNotEmpty,
    Gt,
    Gte,
    Lt,
    Lte,
    In,
    NotIn,
    IsBetween,
    IsWithin,
    IsChecked,
    IsNotChecked,
}

impl FilterOp {
    pub fn as_str(self) -> &'static str {
        match self {
            FilterOp::Eq => "eq",
            FilterOp::Neq => "neq",
            FilterOp::Ieq => "ieq",
            FilterOp::Nieq => "nieq",
            FilterOp::Contains => "contains",
            FilterOp::NotContains => "not_contains",
            FilterOp::ContainsAll => "contains_all",
            FilterOp::NotContainsAll => "not_contains_all",
            FilterOp::StartsWith => "starts_with",
            FilterOp::EndsWith => "ends_with",
            FilterOp::IsEmpty => "is_empty",
            FilterOp::IsNotEmpty => "is_not_empty",
            FilterOp::Gt => "gt",
            FilterOp::Gte => "gte",
            FilterOp::Lt => "lt",
            FilterOp::Lte => "lte",
            FilterOp::In => "in",
            FilterOp::NotIn => "not_in",
            FilterOp::IsBetween => "is_between",
            FilterOp::IsWithin => "is_within",
            FilterOp::IsChecked => "is_checked",
            FilterOp::IsNotChecked => "is_not_checked",
        }
    }
}

/// 每种字段类型开放的算子（合同 §3 的白名单）。
pub fn ops_for(ty: FieldType) -> &'static [FilterOp] {
    use FilterOp::*;
    match ty {
        FieldType::SingleLineText | FieldType::LongText => &[
            Eq,
            Neq,
            Ieq,
            Nieq,
            Contains,
            NotContains,
            StartsWith,
            EndsWith,
            IsEmpty,
            IsNotEmpty,
        ],
        FieldType::Number | FieldType::AutoNumber => &[
            Eq, Neq, Gt, Gte, Lt, Lte, In, NotIn, IsBetween, IsEmpty, IsNotEmpty,
        ],
        FieldType::SingleSelect => &[Eq, Neq, In, NotIn, IsEmpty, IsNotEmpty],
        FieldType::MultiSelect => &[
            Contains,
            ContainsAll,
            NotContainsAll,
            NotContains,
            IsEmpty,
            IsNotEmpty,
        ],
        FieldType::CreatedBy | FieldType::UpdatedBy => &[Eq, Neq, IsEmpty, IsNotEmpty],
        FieldType::Collaborator | FieldType::Link => &[Contains, NotContains, IsEmpty, IsNotEmpty],
        FieldType::Checkbox => &[Eq, IsChecked, IsNotChecked],
        FieldType::Date | FieldType::DateTime | FieldType::CreatedAt | FieldType::UpdatedAt => &[
            Eq, Neq, Gt, Gte, Lt, Lte, IsBetween, IsWithin, IsEmpty, IsNotEmpty,
        ],
        // 按钮没有值：不能筛选，也不能排序（sort_key_exprs 另行拒绝）。
        FieldType::Button | FieldType::Attachment => &[],
        FieldType::Rollup | FieldType::ConditionalRollup | FieldType::Formula => &[],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterRule {
    pub field_id: String,
    pub op: FilterOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value2: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterGroup {
    #[serde(default)]
    pub conj: Conj,
    #[serde(default)]
    pub children: Vec<FilterNode>,
}

impl FilterGroup {
    /// 权限、视图快照、用户筛选和分组条件各自校验规则数和层数。
    /// 只去掉完全相同的树，不能把两个不同的 OR 组拍平。
    pub fn intersect(filters: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        let mut groups = Vec::new();
        for group in filters.into_iter().flatten() {
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        if groups.len() < 2 {
            return groups.pop();
        }
        Some(Self {
            conj: Conj::InternalAnd,
            children: groups.into_iter().map(FilterNode::Group).collect(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilterNode {
    Rule(FilterRule),
    Group(FilterGroup),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SortItem {
    pub field_id: String,
    #[serde(default)]
    pub direction: Direction,
}

/// is_within 的相对区间。周从周一开始。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateBucket {
    Today,
    Yesterday,
    Tomorrow,
    ThisWeek,
    LastWeek,
    NextWeek,
    ThisMonth,
    LastMonth,
    NextMonth,
    ThisYear,
    LastYear,
}

impl DateBucket {
    /// 返回 [起, 止) 两个 UTC 时刻，按 given 时区划日界。
    pub fn range(self, now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
        let today = now.with_timezone(&tz).date_naive();
        let weekday = today.weekday().num_days_from_monday();
        let monday = sub_days(today, u64::from(weekday));
        let month_start = month_floor(today);
        let (start, end) = match self {
            DateBucket::Today => (today, add_days(today, 1)),
            DateBucket::Yesterday => (sub_days(today, 1), today),
            DateBucket::Tomorrow => (add_days(today, 1), add_days(today, 2)),
            DateBucket::ThisWeek => (monday, add_days(monday, 7)),
            DateBucket::LastWeek => (sub_days(monday, 7), monday),
            DateBucket::NextWeek => (add_days(monday, 7), add_days(monday, 14)),
            DateBucket::ThisMonth => (month_start, add_months(month_start, 1)),
            DateBucket::LastMonth => (add_months(month_start, -1), month_start),
            DateBucket::NextMonth => (add_months(month_start, 1), add_months(month_start, 2)),
            DateBucket::ThisYear => {
                let y = NaiveDate::from_ymd_opt(today.year(), 1, 1).expect("1 月 1 日总是存在");
                (y, add_months(y, 12))
            }
            DateBucket::LastYear => {
                let y = NaiveDate::from_ymd_opt(today.year() - 1, 1, 1).expect("上一年总存在");
                (y, add_months(y, 12))
            }
        };
        (local_midnight(start, tz), local_midnight(end, tz))
    }
}

pub(crate) fn add_days(d: NaiveDate, n: u64) -> NaiveDate {
    d.checked_add_days(Days::new(n)).expect("日期溢出")
}

pub(crate) fn sub_days(d: NaiveDate, n: u64) -> NaiveDate {
    d.checked_sub_days(Days::new(n)).expect("日期溢出")
}

fn month_floor(d: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(d.year(), d.month(), 1).expect("1 日总是存在")
}

/// 在「某月 1 日」的基础上加减月份。
fn add_months(month_start: NaiveDate, n: i32) -> NaiveDate {
    let total = month_start.year() * 12 + month_start.month() as i32 - 1 + n;
    let year = total.div_euclid(12);
    let month = u32::try_from(total.rem_euclid(12) + 1).expect("1..=12");
    NaiveDate::from_ymd_opt(year, month, 1).expect("总存在")
}

/// 本地零点对应的 UTC 时刻。零点可能出现两次（夏令时在零点回拨），取早的一次；也可能不存在
/// （夏令时在零点拨快，如 America/Santiago 9 月第一个周日 00:00 直接跳到 01:00），这时按切换前的偏移解释，
/// 落在切换瞬间（当地 01:00）——与前端 `zonedWallClockToMs` 的口径一致（两个候选核对）。
pub(crate) fn local_midnight(d: NaiveDate, tz: Tz) -> DateTime<Utc> {
    let naive = d.and_hms_opt(0, 0, 0).expect("合法时间");
    if let Some(dt) = tz.from_local_datetime(&naive).earliest() {
        return dt.with_timezone(&Utc);
    }
    let noon_before = d
        .pred_opt()
        .expect("前一天存在")
        .and_hms_opt(12, 0, 0)
        .expect("合法时间");
    let offset = tz
        .offset_from_local_datetime(&noon_before)
        .single()
        .expect("中午不会落在切换点上");
    Utc.from_utc_datetime(
        &(naive
            - chrono::Duration::seconds(i64::from(chrono::Offset::fix(&offset).local_minus_utc()))),
    )
}

/// 求值的上下文：相对区间要按请求方时区、在请求时刻算。
#[derive(Debug, Clone, Copy)]
pub struct QueryCtx {
    pub now: DateTime<Utc>,
    pub tz: Tz,
}

/// 「没传」与「传了 null」在查询里含义不同：没传用视图保存的，传 null 是明确不用。
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Maybe<T> {
    #[default]
    Skip,
    Set(Option<T>),
}

impl<T> Maybe<T> {
    /// 建新东西时用：没传 = 空，传 null 也是空。
    pub fn into_opt(self) -> Option<T> {
        match self {
            Maybe::Skip => None,
            Maybe::Set(v) => v,
        }
    }

    pub fn or(self, fallback: T) -> T {
        match self {
            Maybe::Skip => fallback,
            Maybe::Set(Some(v)) => v,
            Maybe::Set(None) => fallback,
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Maybe<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Maybe::Set(Option::<T>::deserialize(d)?))
    }
}

/// 记录查询参数（合同 §2.5）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordQuery {
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub sort: Maybe<Vec<SortItem>>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    /// M2：按一个字段分组取记录（合同 §2.3）。不传 = 不分组。
    /// 三种写法都收：字段 id、`{ fieldId, granularity }`、以及只含一项的数组。
    #[serde(default)]
    pub group_by: GroupByParam,
}

impl RecordQuery {
    pub fn limit(&self) -> Result<i64, AppError> {
        match self.limit {
            None => Ok(i64::try_from(DEFAULT_LIMIT).expect("常量")),
            Some(n) if (1..=MAX_LIMIT).contains(&n) => Ok(i64::try_from(n).expect("已限幅")),
            Some(_) => Err(invalid("limit", format!("取值范围 1–{MAX_LIMIT}"))),
        }
    }

    pub fn tz(&self, default_tz: Tz) -> Result<Tz, AppError> {
        match self.time_zone.as_deref() {
            None | Some("") => Ok(default_tz),
            Some(s) => s
                .parse::<Tz>()
                .map_err(|_| invalid("timeZone", format!("不认识的时区：{s}"))),
        }
    }

    pub fn ctx(&self, default_tz: Tz) -> Result<QueryCtx, AppError> {
        Ok(QueryCtx {
            now: time::now_ms(),
            tz: self.tz(default_tz)?,
        })
    }
}

// ───────────── 输出：SQL 片段 + 参数 ─────────────

/// 绑定参数。数字 / 时间都以文本传入并在 SQL 里显式转型：类型由我们定，不靠驱动推断。
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Text(String),
    TextArr(Vec<String>),
    Bool(bool),
}

#[derive(Debug, Clone, Default)]
pub struct SelectSql {
    pub where_sql: String,
    pub order_sql: String,
    pub params: Vec<Param>,
}

impl SelectSql {
    /// 登记一个参数，返回它的占位符（如 $3）。
    pub fn bind(&mut self, p: Param) -> String {
        self.params.push(p);
        format!("{DOL}{}", self.params.len())
    }
}

fn cursor_invalid() -> AppError {
    AppError::new(ErrorCode::CursorInvalid, "游标不合法，请从第一页重新开始")
}

fn cursor_stale() -> AppError {
    AppError::new(
        ErrorCode::CursorStale,
        "排序或筛选已变化，游标作废，请从第一页重新开始",
    )
}

fn op_not_allowed(rule: &FilterRule, f: &FieldDef) -> AppError {
    invalid(
        &format!("filter.{}", rule.op.as_str()),
        format!("{} 不能用于 {} 类型的字段", rule.op.as_str(), f.name),
    )
}

// ───────────── 表达式 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Text,
    Number,
    Int,
    Bool,
    Ts,
}

impl ValueKind {
    /// 把游标里的值绑成参数，返回带转型的占位符。
    fn cursor_param(self, v: &Value, q: &mut SelectSql) -> Result<String, AppError> {
        let bad = || cursor_invalid();
        Ok(match (self, v) {
            (ValueKind::Text, Value::String(s)) => q.bind(Param::Text(s.clone())),
            (ValueKind::Ts, Value::String(s)) => {
                if time::parse(s).is_none() {
                    return Err(bad());
                }
                format!("{}::timestamptz", q.bind(Param::Text(s.clone())))
            }
            (ValueKind::Number, Value::Number(n)) => {
                format!("{}::numeric", q.bind(Param::Text(n.to_string())))
            }
            (ValueKind::Int, Value::Number(n)) if n.is_i64() || n.is_u64() => {
                format!("{}::int", q.bind(Param::Text(n.to_string())))
            }
            (ValueKind::Bool, Value::Bool(b)) => format!("{}::boolean", q.bind(Param::Bool(*b))),
            _ => return Err(bad()),
        })
    }
}

/// 排序键的表达式。emit 每调用一次会重新绑定它用到的参数，返回的表达式可直接拼进 SQL。
pub struct KeyExpr {
    /// Send：排序键会跨 .await 存活（分组游标要用），整个查询的 future 必须能交给 tokio。
    pub(crate) emit: Box<dyn Fn(&mut SelectSql) -> String + Send>,
    pub(crate) kind: ValueKind,
    pub(crate) dir: Direction,
}

impl KeyExpr {
    pub fn group_count(desc: bool) -> Self {
        Self {
            emit: Box::new(|_| "r.group_count".to_string()),
            kind: ValueKind::Int,
            dir: if desc {
                Direction::Desc
            } else {
                Direction::Asc
            },
        }
    }

    /// 把表达式写进 SQL（顺带绑定它用的参数）。SELECT 里要把键值本身查出来时用。
    pub fn sql(&self, q: &mut SelectSql) -> String {
        (self.emit)(q)
    }
}

fn key_expr(f: &FieldDef, dir: Direction) -> KeyExpr {
    let key = f.key.clone();
    match f.ty {
        FieldType::SingleLineText | FieldType::LongText | FieldType::Date | FieldType::DateTime => {
            KeyExpr {
                emit: Box::new(move |_| format!("NULLIF(r.data->>'{key}', '')")),
                kind: ValueKind::Text,
                dir,
            }
        }
        FieldType::Number | FieldType::AutoNumber => KeyExpr {
            emit: Box::new(move |_| format!("(r.data->>'{key}')::numeric")),
            kind: ValueKind::Number,
            dir,
        },
        FieldType::SingleSelect | FieldType::MultiSelect => {
            let first_only = f.ty == FieldType::SingleSelect;
            let ids: Vec<String> = f.choices().iter().map(|c| c.id.clone()).collect();
            KeyExpr {
                emit: Box::new(move |q: &mut SelectSql| {
                    let arr = q.bind(Param::TextArr(ids.clone()));
                    let inner = if first_only {
                        format!("r.data->>'{key}'")
                    } else {
                        format!("(r.data->'{key}'->>0)")
                    };
                    format!("array_position({arr}::text[], {inner})")
                }),
                kind: ValueKind::Int,
                dir,
            }
        }
        FieldType::Checkbox => KeyExpr {
            emit: Box::new(move |_| format!("(r.data->'{key}' = 'true'::jsonb)")),
            kind: ValueKind::Bool,
            dir,
        },
        FieldType::CreatedAt | FieldType::UpdatedAt => {
            let col = if f.ty == FieldType::CreatedAt {
                "r.created_at"
            } else {
                "r.updated_at"
            };
            KeyExpr {
                emit: Box::new(move |_| col.to_string()),
                kind: ValueKind::Ts,
                dir,
            }
        }
        // 按钮、附件没有可排序的值；sort_key_exprs 已经在前面拒绝，这里只是把 match 补全。
        // link 是 uuid 数组、派生字段读时直算，首版同样不排序。
        FieldType::CreatedBy
        | FieldType::UpdatedBy
        | FieldType::Collaborator
        | FieldType::Button
        | FieldType::Attachment
        | FieldType::Link
        | FieldType::Rollup
        | FieldType::ConditionalRollup
        | FieldType::Formula => KeyExpr {
            emit: Box::new(|_| "NULL".to_string()),
            kind: ValueKind::Text,
            dir,
        },
    }
}

// ───────────── 排序与游标 ─────────────

pub fn sort_fingerprint(sort: &[SortItem]) -> u64 {
    let mut h = DefaultHasher::new();
    for s in sort {
        s.field_id.hash(&mut h);
        s.direction.hash(&mut h);
    }
    h.finish()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    /// 排序指纹；排序一变，旧游标就作废。
    pub s: u64,
    /// 最后一条记录在各排序键上的值（null 表示空）。
    pub v: Vec<Value>,
    pub id: String,
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url（无填充）。
fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for c in vals.chunks(4) {
        let n = (u32::from(c[0]) << 18)
            | (u32::from(*c.get(1)?) << 12)
            | (u32::from(c.get(2).copied().unwrap_or(0)) << 6)
            | u32::from(c.get(3).copied().unwrap_or(0));
        out.push((n >> 16) as u8);
        if c.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if c.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub fn encode_cursor(c: &Cursor) -> String {
    b64_encode(&serde_json::to_vec(c).expect("游标可序列化"))
}

pub fn decode_cursor(s: &str) -> Result<Cursor, AppError> {
    let bytes = b64_decode(s).ok_or_else(cursor_invalid)?;
    let c: Cursor = serde_json::from_slice(&bytes).map_err(|_| cursor_invalid())?;
    // id 会在 SQL 里转型成 uuid：先在这里验，免得把 22P02 当成 500 抛出去
    Uuid::parse_str(&c.id).map_err(|_| cursor_invalid())?;
    // 分组并按组数量排序时，在用户排序键之前还有组数量、组键。
    if c.v.len() > MAX_SORT_KEYS + 2 {
        return Err(cursor_invalid());
    }
    Ok(c)
}

/// 一页取完后，用最后一条记录算下一页的游标。没有排序时是默认顺序（position, id），v = [position]。
#[allow(clippy::too_many_arguments)]
pub fn next_cursor(
    schema: &TableSchema,
    sort: &[SortItem],
    keyed: &Map<String, Value>,
    position: i64,
    id: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> Cursor {
    if sort.is_empty() {
        Cursor {
            s: 0,
            v: vec![json!(position)],
            id: id.to_string(),
        }
    } else {
        Cursor {
            s: sort_fingerprint(sort),
            v: sort_key_values(schema, sort, keyed, created_at, updated_at),
            id: id.to_string(),
        }
    }
}

/// 排序键在一条记录上的取值，与 ORDER BY 里的表达式一一对应（空值 = null）。
pub fn sort_key_values(
    schema: &TableSchema,
    sort: &[SortItem],
    keyed: &Map<String, Value>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> Vec<Value> {
    sort.iter()
        .map(|item| {
            let Some(f) = schema.get_str(&item.field_id) else {
                return Value::Null;
            };
            let raw = keyed.get(&f.key);
            match f.ty {
                FieldType::CreatedAt => Value::String(time::fmt(created_at)),
                FieldType::UpdatedAt => Value::String(time::fmt(updated_at)),
                FieldType::Number | FieldType::AutoNumber => raw
                    .filter(|v| v.is_number())
                    .cloned()
                    .unwrap_or(Value::Null),
                FieldType::SingleSelect => choice_index(f, raw.and_then(|v| v.as_str())),
                FieldType::MultiSelect => {
                    choice_index(f, raw.and_then(|v| v.get(0)).and_then(|v| v.as_str()))
                }
                FieldType::Checkbox => raw
                    .and_then(|v| v.as_bool())
                    .map(Value::Bool)
                    .unwrap_or(Value::Null),
                _ => match raw {
                    // 与 r.data->>'k' 的文本化结果保持一致
                    Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                    Some(v @ (Value::Number(_) | Value::Bool(_))) => Value::String(v.to_string()),
                    _ => Value::Null,
                },
            }
        })
        .collect()
}

/// 选项在 choices 里的序号（1 起，与 array_position 一致）；没选或选项已不存在 = null。
fn choice_index(f: &FieldDef, id: Option<&str>) -> Value {
    match id.and_then(|id| f.choices().iter().position(|c| c.id == id)) {
        Some(i) => json!(i + 1),
        None => Value::Null,
    }
}

/// 排序键的表达式列表（与 sort 一一对应）。排序字段必须存在。
pub fn sort_key_exprs(schema: &TableSchema, sort: &[SortItem]) -> Result<Vec<KeyExpr>, AppError> {
    sort.iter()
        .map(|item| {
            let f = schema.get_str(&item.field_id).ok_or_else(|| {
                AppError::new(
                    ErrorCode::SortFieldUnknown,
                    format!("排序字段不存在：{}", item.field_id),
                )
                .with_details(json!({ "field": "sort", "fieldId": item.field_id }))
            })?;
            if matches!(
                f.ty,
                FieldType::Collaborator | FieldType::CreatedBy | FieldType::UpdatedBy
            ) {
                return Err(invalid("sort", "成员字段暂不支持排序"));
            }
            if f.ty == FieldType::Button || f.ty == FieldType::Attachment || f.ty.is_derived() {
                let what = if f.ty == FieldType::Button {
                    "按钮"
                } else if f.ty == FieldType::Attachment {
                    "附件"
                } else {
                    "计算"
                };
                return Err(AppError::new(
                    ErrorCode::ValidationFailed,
                    format!("{what}字段不能排序：{}", f.name),
                )
                .with_details(json!({ "field": "sort", "fieldId": item.field_id })));
            }
            Ok(key_expr(f, item.direction))
        })
        .collect()
}

/// 编译 ORDER BY（含末尾的 r.id 兜底），写进 q.order_sql。空排序由调用方用默认顺序。
pub fn compile_sort(
    schema: &TableSchema,
    sort: &[SortItem],
    q: &mut SelectSql,
) -> Result<(), AppError> {
    if sort.len() > MAX_SORT_KEYS {
        return Err(invalid("sort", format!("最多 {MAX_SORT_KEYS} 个排序键")));
    }
    let keys = sort_key_exprs(schema, sort)?;
    q.order_sql = order_sql(&keys, q);
    Ok(())
}

/// 任意一组键的 ORDER BY：每个键先按「是否为空」升序（空值一律排最后），再按键本身，末尾 r.id 兜底。
/// 分组查询把组键放在第一个：组键相等时才轮到排序键。
pub fn order_sql(keys: &[KeyExpr], q: &mut SelectSql) -> String {
    let mut parts = Vec::with_capacity(keys.len() * 2 + 1);
    for k in keys {
        let e = (k.emit)(q);
        parts.push(format!("({e}) IS NULL"));
        parts.push(format!(
            "{e} {} NULLS LAST",
            if k.dir == Direction::Asc {
                "ASC"
            } else {
                "DESC"
            }
        ));
    }
    parts.push("r.id ASC".to_string());
    parts.join(", ")
}

/// 分组查询的排序指纹：分组字段、粒度、排序键都算进去，任何一个变了旧游标就作废。
/// 不分组时的值与 sort_fingerprint 相同。
pub fn grouped_fingerprint(group: Option<&GroupBy>, sort: &[SortItem]) -> u64 {
    let mut h = DefaultHasher::new();
    if let Some(g) = group {
        g.field_id.hash(&mut h);
        g.granularity.map(Granularity::as_str).hash(&mut h);
        if let Some(order) = g.order {
            order.hash(&mut h);
        }
    }
    for s in sort {
        s.field_id.hash(&mut h);
        s.direction.hash(&mut h);
    }
    h.finish()
}

/// 编译「排在游标之后」的条件，与 order_sql 的键顺序严格对应。
pub fn compile_grouped_cursor(
    keys: &[KeyExpr],
    fingerprint: u64,
    cursor: &Cursor,
    q: &mut SelectSql,
) -> Result<String, AppError> {
    if cursor.s != fingerprint || cursor.v.len() != keys.len() {
        return Err(cursor_stale());
    }
    after_expr(keys, &cursor.v, 0, &cursor.id, q)
}

/// 编译「排在游标之后」的条件，与 compile_sort 的顺序严格对应。
pub fn compile_cursor(
    schema: &TableSchema,
    sort: &[SortItem],
    cursor: &Cursor,
    q: &mut SelectSql,
) -> Result<String, AppError> {
    if sort.is_empty() {
        if cursor.s != 0 || cursor.v.len() != 1 {
            return Err(cursor_stale());
        }
        let Some(pos) = cursor.v[0].as_i64() else {
            return Err(cursor_invalid());
        };
        let p = q.bind(Param::Text(pos.to_string()));
        let i = q.bind(Param::Text(cursor.id.clone()));
        return Ok(format!("(r.position, r.id) > ({p}::bigint, {i}::uuid)"));
    }
    // 排序本身在更早的地方校验过；走到这里字段还不认识，说明游标来自别的排序
    let keys = sort_key_exprs(schema, sort).map_err(|_| cursor_invalid())?;
    compile_grouped_cursor(&keys, sort_fingerprint(sort), cursor, q)
}

/// SQL 里以文本选出的键值（CAST(… AS text)）→ 游标里的值。空值是 null。
pub fn value_from_sql_text(kind: ValueKind, s: Option<&str>) -> Result<Value, AppError> {
    let Some(s) = s else {
        return Ok(Value::Null);
    };
    Ok(match kind {
        ValueKind::Text | ValueKind::Ts => Value::String(s.to_string()),
        ValueKind::Int => json!(s.parse::<i64>().map_err(|_| cursor_invalid())?),
        ValueKind::Number => serde_json::from_str::<Value>(s).map_err(|_| cursor_invalid())?,
        // PG 的布尔转文本是 t / f
        ValueKind::Bool => Value::Bool(matches!(s, "t" | "true")),
    })
}

/// (k1, k2, …, id) 字典序大于游标的条件。空值排最后，所以：
/// 游标键为空 → 剩下的只有「该键也为空」的行；游标键有值 → 更大的，或该键为空的，或相等时看下一个键。
fn after_expr(
    keys: &[KeyExpr],
    vals: &[Value],
    i: usize,
    cursor_id: &str,
    q: &mut SelectSql,
) -> Result<String, AppError> {
    if i == keys.len() {
        let id_ph = q.bind(Param::Text(cursor_id.to_string()));
        return Ok(format!("r.id > {id_ph}::uuid"));
    }
    let k = &keys[i];
    let e = (k.emit)(q);
    if vals[i].is_null() {
        let next = after_expr(keys, vals, i + 1, cursor_id, q)?;
        return Ok(format!("({e} IS NULL AND {next})"));
    }
    let c = k.kind.cursor_param(&vals[i], q)?;
    let next = after_expr(keys, vals, i + 1, cursor_id, q)?;
    let cmp = if k.dir == Direction::Asc { ">" } else { "<" };
    Ok(format!(
        "(({e} IS NOT NULL AND {e} {cmp} {c}) OR {e} IS NULL OR ({e} = {c} AND {next}))"
    ))
}

// ───────────── 筛选 ─────────────

fn stats(g: &FilterGroup, depth: usize, rules: &mut usize, max_depth: &mut usize) {
    *max_depth = (*max_depth).max(depth);
    for c in &g.children {
        if let FilterNode::Group(inner) = c {
            stats(inner, depth + 1, rules, max_depth);
        } else {
            *rules += 1;
        }
    }
}

fn validate_size(group: &FilterGroup) -> Result<(), AppError> {
    // compile_filter 和 resolve_user 会递归校验每一棵原树，内部合取不占用户配额。
    if group.conj == Conj::InternalAnd {
        return Ok(());
    }
    let (mut rules, mut max_depth) = (0, 1);
    stats(group, 1, &mut rules, &mut max_depth);
    if rules > MAX_FILTER_RULES {
        return Err(invalid("filter", format!("最多 {MAX_FILTER_RULES} 条规则")));
    }
    if max_depth > MAX_FILTER_DEPTH {
        return Err(invalid("filter", format!("最多嵌套 {MAX_FILTER_DEPTH} 层")));
    }
    Ok(())
}

/// 把筛选树编译成一段带括号、自足的条件，追加到 out。空组编译成 TRUE。
pub fn compile_filter(
    schema: &TableSchema,
    group: &FilterGroup,
    ctx: &QueryCtx,
    q: &mut SelectSql,
    out: &mut String,
) -> Result<(), AppError> {
    validate_size(group)?;
    if group.children.is_empty() {
        out.push_str("TRUE");
        return Ok(());
    }
    out.push('(');
    for (i, child) in group.children.iter().enumerate() {
        if i > 0 {
            out.push_str(if group.conj == Conj::Or {
                " OR "
            } else {
                " AND "
            });
        }
        match child {
            FilterNode::Rule(rule) => {
                // 每条规则包一对括号，再由组用 AND / OR 连接
                out.push('(');
                compile_rule(schema, rule, ctx, q, out)?;
                out.push(')');
            }
            FilterNode::Group(inner) => compile_filter(schema, inner, ctx, q, out)?,
        }
    }
    out.push(')');
    Ok(())
}

/// 「当前用户」占位值：成员条件的 value 是 `{"token":"currentUser"}`，执行时换成请求者的 id。
/// 其它对象值（如 is_within 的 `{kind, n}`）不是它，交给 [compile_filter] 按算子解析。
pub fn is_user_token(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Object(m)) => {
            m.len() == 1 && m.get("token").and_then(Value::as_str) == Some("currentUser")
        }
        _ => false,
    }
}

/// 保存时仅在副本上用占位 UUID 验证。执行时必须传入本次请求的用户。
pub fn resolve_user(
    schema: &TableSchema,
    group: &mut FilterGroup,
    user: Option<Uuid>,
) -> Result<(), AppError> {
    validate_size(group)?;
    for node in &mut group.children {
        match node {
            FilterNode::Group(g) => resolve_user(schema, g, user)?,
            FilterNode::Rule(r) if is_user_token(r.value.as_ref()) => {
                let id = user.ok_or_else(|| invalid("filter.value", "当前用户条件需要登录身份"))?;
                r.value = Some(match (schema.get_str(&r.field_id).map(|f| f.ty), r.op) {
                    (Some(FieldType::Collaborator), FilterOp::Contains) => json!([id]),
                    (
                        Some(FieldType::CreatedBy | FieldType::UpdatedBy),
                        FilterOp::Eq | FilterOp::Neq,
                    ) => json!(id),
                    _ => return Err(invalid("filter.value", "当前用户只能用于成员字段")),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn compile_rule(
    schema: &TableSchema,
    rule: &FilterRule,
    ctx: &QueryCtx,
    q: &mut SelectSql,
    out: &mut String,
) -> Result<(), AppError> {
    let Some(f) = schema.get_str(&rule.field_id) else {
        return Err(AppError::new(
            ErrorCode::FilterFieldUnknown,
            format!("筛选字段不存在：{}", rule.field_id),
        )
        .with_details(json!({ "field": "filter", "fieldId": rule.field_id })));
    };
    if !ops_for(f.ty).contains(&rule.op) {
        return Err(op_not_allowed(rule, f));
    }
    if f.ty == FieldType::Collaborator
        && matches!(rule.op, FilterOp::Contains | FilterOp::NotContains)
        && want_strings(rule)?
            .iter()
            .any(|v| Uuid::parse_str(v).is_err())
    {
        return Err(bad_value(rule, "value"));
    }
    let sql = match f.ty {
        FieldType::SingleLineText | FieldType::LongText => text_rule(&f.key, rule, q)?,
        FieldType::Number | FieldType::AutoNumber => number_rule(&f.key, rule, q)?,
        FieldType::SingleSelect => single_select_rule(&f.key, rule, q)?,
        FieldType::CreatedBy | FieldType::UpdatedBy => {
            let col = if f.ty == FieldType::CreatedBy {
                "r.created_by"
            } else {
                "r.updated_by"
            };
            match rule.op {
                FilterOp::IsEmpty => format!("{col} IS NULL"),
                FilterOp::IsNotEmpty => format!("{col} IS NOT NULL"),
                _ => {
                    let id = Uuid::parse_str(&want_text(rule, Arg::V)?)
                        .map_err(|_| bad_value(rule, "value"))?;
                    let op = if rule.op == FilterOp::Eq {
                        "="
                    } else {
                        "IS DISTINCT FROM"
                    };
                    format!("{col} {op} {}::uuid", q.bind(Param::Text(id.to_string())))
                }
            }
        }
        FieldType::MultiSelect | FieldType::Collaborator | FieldType::Link => {
            multi_select_rule(f, rule, q)?
        }
        FieldType::Checkbox => checkbox_rule(&f.key, rule, q)?,
        FieldType::Date => date_rule(&f.key, rule, ctx, q, false)?,
        FieldType::DateTime => date_rule(&f.key, rule, ctx, q, true)?,
        FieldType::CreatedAt => ts_rule("r.created_at", rule, ctx, q)?,
        FieldType::UpdatedAt => ts_rule("r.updated_at", rule, ctx, q)?,
        // 派生字段不支持筛选。
        FieldType::Button
        | FieldType::Attachment
        | FieldType::Rollup
        | FieldType::ConditionalRollup
        | FieldType::Formula => return Err(op_not_allowed(rule, f)),
    };
    out.push_str(&sql);
    Ok(())
}

#[derive(Clone, Copy)]
enum Arg {
    V,
    V2,
}

impl Arg {
    fn name(self) -> &'static str {
        match self {
            Arg::V => "value",
            Arg::V2 => "value2",
        }
    }
}

fn bad_value(rule: &FilterRule, what: &str) -> AppError {
    invalid(
        &format!("filter.{}", rule.op.as_str()),
        format!("{what} 格式不对"),
    )
}

fn value(rule: &FilterRule, which: Arg) -> Result<&Value, AppError> {
    let v = match which {
        Arg::V => rule.value.as_ref(),
        Arg::V2 => rule.value2.as_ref(),
    };
    v.ok_or_else(|| {
        invalid(
            &format!("filter.{}", rule.op.as_str()),
            format!("缺少 {}", which.name()),
        )
    })
}

fn want_text(rule: &FilterRule, which: Arg) -> Result<String, AppError> {
    match value(rule, which)? {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(bad_value(rule, which.name())),
    }
}

fn want_number(rule: &FilterRule, which: Arg) -> Result<String, AppError> {
    match value(rule, which)? {
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(bad_value(rule, which.name())),
    }
}

fn want_numbers(rule: &FilterRule) -> Result<Vec<String>, AppError> {
    match value(rule, Arg::V)? {
        Value::Array(a) => a
            .iter()
            .map(|v| match v {
                Value::Number(n) => Ok(n.to_string()),
                _ => Err(bad_value(rule, "value")),
            })
            .collect(),
        _ => Err(bad_value(rule, "value")),
    }
}

fn want_strings(rule: &FilterRule) -> Result<Vec<String>, AppError> {
    match value(rule, Arg::V)? {
        Value::Array(a) => a
            .iter()
            .map(|v| match v {
                Value::String(s) => Ok(s.clone()),
                _ => Err(bad_value(rule, "value")),
            })
            .collect(),
        _ => Err(bad_value(rule, "value")),
    }
}

fn want_bool(rule: &FilterRule) -> Result<bool, AppError> {
    match value(rule, Arg::V)? {
        Value::Bool(b) => Ok(*b),
        _ => Err(bad_value(rule, "value")),
    }
}

fn want_items<T>(rule: &FilterRule, items: Vec<T>) -> Result<Vec<T>, AppError> {
    if items.len() > MAX_IN_ITEMS || items.is_empty() {
        return Err(invalid(
            &format!("filter.{}", rule.op.as_str()),
            format!("value 应为 1–{MAX_IN_ITEMS} 项的数组"),
        ));
    }
    Ok(items)
}

/// 把若干文本参数绑成一个列表："$3::numeric, $4::numeric"。比数组转型更直白。
fn in_list(q: &mut SelectSql, items: &[String], cast: &'static str) -> String {
    items
        .iter()
        .map(|s| format!("{}{cast}", q.bind(Param::Text(s.clone()))))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 日期值：YYYY-MM-DD；带时间的值只取日期部分（按值自带的时区偏移）。
fn date_text(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    if let Some(d) = time::parse_date(s) {
        return Some(d.to_string());
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.date_naive().to_string())
}

/// 日期时间值：任意 RFC3339 → 规范的 UTC 毫秒文本。
fn date_time_text(v: &Value) -> Option<String> {
    v.as_str().and_then(time::parse).map(time::fmt)
}

/// is_within 的取值：旧桶名或 {kind: next_days | past_days, n}；错误落点带 value 路径（如 filter.is_within.value.n）。
fn want_bucket(rule: &FilterRule) -> Result<WithinValue, AppError> {
    WithinValue::from_value(value(rule, Arg::V)?).map_err(|e| {
        invalid(
            &format!("filter.{}.{}", rule.op.as_str(), e.field),
            e.reason,
        )
    })
}

fn text_rule(key: &str, rule: &FilterRule, q: &mut SelectSql) -> Result<String, AppError> {
    let e = format!("r.data->>'{key}'");
    let t = |w: Arg| want_text(rule, w);
    Ok(match rule.op {
        FilterOp::Eq => format!("{e} = {}", q.bind(Param::Text(t(Arg::V)?))),
        FilterOp::Neq => {
            format!("{e} IS DISTINCT FROM {}", q.bind(Param::Text(t(Arg::V)?)))
        }
        FilterOp::Ieq => {
            format!("lower({e}) = lower({})", q.bind(Param::Text(t(Arg::V)?)))
        }
        FilterOp::Nieq => {
            format!(
                "lower({e}) IS DISTINCT FROM lower({})",
                q.bind(Param::Text(t(Arg::V)?))
            )
        }
        FilterOp::Contains => {
            format!(
                "strpos(lower({e}), lower({})) > 0",
                q.bind(Param::Text(t(Arg::V)?))
            )
        }
        FilterOp::NotContains => format!(
            "{e} IS NULL OR strpos(lower({e}), lower({})) = 0",
            q.bind(Param::Text(t(Arg::V)?))
        ),
        FilterOp::StartsWith => {
            let p = q.bind(Param::Text(t(Arg::V)?));
            format!("left(lower({e}), char_length({p})) = lower({p})")
        }
        FilterOp::EndsWith => {
            let p = q.bind(Param::Text(t(Arg::V)?));
            format!("right(lower({e}), char_length({p})) = lower({p})")
        }
        FilterOp::IsEmpty => format!("{e} IS NULL OR {e} = ''"),
        FilterOp::IsNotEmpty => format!("{e} IS NOT NULL AND {e} <> ''"),
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

fn number_rule(key: &str, rule: &FilterRule, q: &mut SelectSql) -> Result<String, AppError> {
    let e = format!("(r.data->>'{key}')::numeric");
    let mut n =
        |w: Arg| want_number(rule, w).map(|s| format!("{}::numeric", q.bind(Param::Text(s))));
    Ok(match rule.op {
        FilterOp::Eq => format!("{e} = {}", n(Arg::V)?),
        FilterOp::Neq => format!("{e} IS DISTINCT FROM {}", n(Arg::V)?),
        FilterOp::Gt => format!("{e} > {}", n(Arg::V)?),
        FilterOp::Gte => format!("{e} >= {}", n(Arg::V)?),
        FilterOp::Lt => format!("{e} < {}", n(Arg::V)?),
        FilterOp::Lte => format!("{e} <= {}", n(Arg::V)?),
        FilterOp::In => {
            let items = want_items(rule, want_numbers(rule)?)?;
            format!("{e} IN ({})", in_list(q, &items, "::numeric"))
        }
        FilterOp::NotIn => {
            let items = want_items(rule, want_numbers(rule)?)?;
            format!(
                "{e} IS NULL OR {e} NOT IN ({})",
                in_list(q, &items, "::numeric")
            )
        }
        FilterOp::IsBetween => format!("{e} >= {} AND {e} <= {}", n(Arg::V)?, n(Arg::V2)?),
        FilterOp::IsEmpty => format!("{e} IS NULL"),
        FilterOp::IsNotEmpty => format!("{e} IS NOT NULL"),
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

fn op_not_allowed_pub(op: FilterOp, key: &str) -> AppError {
    invalid(
        &format!("filter.{}", op.as_str()),
        format!("算子与字段不匹配（{key}）"),
    )
}

fn single_select_rule(key: &str, rule: &FilterRule, q: &mut SelectSql) -> Result<String, AppError> {
    let e = format!("r.data->>'{key}'");
    Ok(match rule.op {
        FilterOp::Eq => format!("{e} = {}", q.bind(Param::Text(want_text(rule, Arg::V)?))),
        FilterOp::Neq => {
            format!(
                "{e} IS DISTINCT FROM {}",
                q.bind(Param::Text(want_text(rule, Arg::V)?))
            )
        }
        FilterOp::In => {
            let items = want_items(rule, want_strings(rule)?)?;
            format!("{e} IN ({})", in_list(q, &items, ""))
        }
        FilterOp::NotIn => {
            let items = want_items(rule, want_strings(rule)?)?;
            format!("{e} IS NULL OR {e} NOT IN ({})", in_list(q, &items, ""))
        }
        FilterOp::IsEmpty => format!("{e} IS NULL OR {e} = ''"),
        FilterOp::IsNotEmpty => format!("{e} IS NOT NULL AND {e} <> ''"),
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

fn multi_select_rule(
    f: &FieldDef,
    rule: &FilterRule,
    q: &mut SelectSql,
) -> Result<String, AppError> {
    // 目标表在回收站时，保留原关联待恢复，所有筛选按读响应里的空数组判断。
    let key = &f.key;
    let j = if f.ty == FieldType::Link && f.invalidated {
        "'[]'::jsonb".to_string()
    } else {
        format!("r.data->'{key}'")
    };
    let non_empty =
        format!("(CASE WHEN jsonb_typeof({j}) = 'array' THEN {j} <> '[]'::jsonb ELSE FALSE END)");
    let arr = |rule: &FilterRule, q: &mut SelectSql| -> Result<String, AppError> {
        let items = want_items(rule, want_strings(rule)?)?;
        if items.is_empty() {
            return Err(bad_value(rule, "value"));
        }
        Ok(format!("{}::text[]", q.bind(Param::TextArr(items))))
    };
    Ok(match rule.op {
        FilterOp::Contains => format!("coalesce({j}, '[]'::jsonb) ?| {}", arr(rule, q)?),
        FilterOp::ContainsAll => format!("coalesce({j}, '[]'::jsonb) ?& {}", arr(rule, q)?),
        FilterOp::NotContainsAll => {
            format!("NOT (coalesce({j}, '[]'::jsonb) ?& {})", arr(rule, q)?)
        }
        FilterOp::NotContains => {
            format!("NOT (coalesce({j}, '[]'::jsonb) ?| {})", arr(rule, q)?)
        }
        FilterOp::IsEmpty => format!("NOT {non_empty}"),
        FilterOp::IsNotEmpty => non_empty,
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

fn checkbox_rule(key: &str, rule: &FilterRule, q: &mut SelectSql) -> Result<String, AppError> {
    let c = format!("r.data->'{key}'");
    Ok(match rule.op {
        FilterOp::Eq => {
            let p = q.bind(Param::Bool(want_bool(rule)?));
            format!("{c} IS NOT DISTINCT FROM to_jsonb({p}::boolean)")
        }
        FilterOp::IsChecked => format!("{c} = 'true'::jsonb"),
        FilterOp::IsNotChecked => format!("{c} IS DISTINCT FROM 'true'::jsonb"),
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

/// date 与 dateTime 共用：两者在库里都是规范的 ISO 文本，字典序 = 时间序。
#[allow(clippy::too_many_arguments)]
fn date_rule(
    key: &str,
    rule: &FilterRule,
    ctx: &QueryCtx,
    q: &mut SelectSql,
    is_time: bool,
) -> Result<String, AppError> {
    let e = format!("r.data->>'{key}'");
    let canon = |which: Arg| -> Result<String, AppError> {
        let v = value(rule, which)?;
        let got = if is_time {
            date_time_text(v)
        } else {
            date_text(v)
        };
        got.ok_or_else(|| bad_value(rule, which.name()))
    };
    let mut p = |which: Arg| -> Result<String, AppError> { Ok(q.bind(Param::Text(canon(which)?))) };
    Ok(match rule.op {
        FilterOp::Eq => format!("{e} = {}", p(Arg::V)?),
        FilterOp::Neq => format!("{e} IS DISTINCT FROM {}", p(Arg::V)?),
        FilterOp::Gt => format!("{e} > {}", p(Arg::V)?),
        FilterOp::Gte => format!("{e} >= {}", p(Arg::V)?),
        FilterOp::Lt => format!("{e} < {}", p(Arg::V)?),
        FilterOp::Lte => format!("{e} <= {}", p(Arg::V)?),
        FilterOp::IsBetween => format!("{e} >= {} AND {e} <= {}", p(Arg::V)?, p(Arg::V2)?),
        FilterOp::IsWithin => {
            let (start, end) = want_bucket(rule)?.range(ctx.now, ctx.tz);
            let to_text = |dt: DateTime<Utc>| -> String {
                if is_time {
                    time::fmt(dt)
                } else {
                    dt.with_timezone(&ctx.tz).date_naive().to_string()
                }
            };
            let a = q.bind(Param::Text(to_text(start)));
            let b = q.bind(Param::Text(to_text(end)));
            format!("{e} >= {a} AND {e} < {b}")
        }
        FilterOp::IsEmpty => format!("{e} IS NULL OR {e} = ''"),
        FilterOp::IsNotEmpty => format!("{e} IS NOT NULL AND {e} <> ''"),
        other => return Err(op_not_allowed_pub(other, key)),
    })
}

fn ts_rule(
    col: &str,
    rule: &FilterRule,
    ctx: &QueryCtx,
    q: &mut SelectSql,
) -> Result<String, AppError> {
    let e = col.to_string();
    let mut p = |which: Arg| -> Result<String, AppError> {
        let s = date_time_text(value(rule, which)?).ok_or_else(|| bad_value(rule, which.name()))?;
        Ok(format!("{}::timestamptz", q.bind(Param::Text(s))))
    };
    Ok(match rule.op {
        FilterOp::Eq => format!("{e} = {}", p(Arg::V)?),
        FilterOp::Neq => format!("{e} IS DISTINCT FROM {}", p(Arg::V)?),
        FilterOp::Gt => format!("{e} > {}", p(Arg::V)?),
        FilterOp::Gte => format!("{e} >= {}", p(Arg::V)?),
        FilterOp::Lt => format!("{e} < {}", p(Arg::V)?),
        FilterOp::Lte => format!("{e} <= {}", p(Arg::V)?),
        FilterOp::IsBetween => format!("{e} >= {} AND {e} <= {}", p(Arg::V)?, p(Arg::V2)?),
        FilterOp::IsWithin => {
            let (start, end) = want_bucket(rule)?.range(ctx.now, ctx.tz);
            let a = q.bind(Param::Text(time::fmt(start)));
            let b = q.bind(Param::Text(time::fmt(end)));
            format!("{e} >= {a}::timestamptz AND {e} < {b}::timestamptz")
        }
        // 记录自身的时间永远有值
        FilterOp::IsEmpty => "FALSE".to_string(),
        FilterOp::IsNotEmpty => "TRUE".to_string(),
        other => return Err(op_not_allowed_pub(other, col)),
    })
}

/// 视图配置里保存的筛选 / 排序（JSON）→ AST。null / 缺省 = 没有。
pub fn filter_from_json(v: &Value) -> Result<FilterGroup, AppError> {
    match v {
        Value::Null => Ok(FilterGroup::default()),
        Value::Object(_) => serde_json::from_value(v.clone()).map_err(|e| invalid("filter", e)),
        _ => Err(invalid("filter", "必须是对象")),
    }
}

pub fn sort_from_json(v: &Value) -> Result<Vec<SortItem>, AppError> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(_) => serde_json::from_value(v.clone()).map_err(|e| invalid("sort", e)),
        _ => Err(invalid("sort", "必须是数组")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{Choice, FieldOptions};

    fn field(n: u8, key: &str, ty: FieldType, options: Option<FieldOptions>) -> FieldDef {
        let mut f = FieldDef::validate_new(crate::field::NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: format!("f{n}"),
            ty,
            options,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap();
        f.key = key.to_string();
        f
    }

    fn id(n: u8) -> String {
        Uuid::from_u128(u128::from(n)).to_string()
    }

    fn schema() -> TableSchema {
        let choices = FieldOptions::Select {
            choices: vec![
                Choice {
                    id: "a1b2c3d4".into(),
                    name: "甲".into(),
                    color: None,
                },
                Choice {
                    id: "e5f6a7b8".into(),
                    name: "乙".into(),
                    color: None,
                },
            ],
        };
        TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "tit", FieldType::SingleLineText, None),
                field(2, "amt", FieldType::Number, None),
                field(3, "sta", FieldType::SingleSelect, Some(choices.clone())),
                field(4, "tag", FieldType::MultiSelect, Some(choices)),
                field(5, "don", FieldType::Checkbox, None),
                field(6, "day", FieldType::Date, None),
                field(7, "at7", FieldType::DateTime, None),
                field(8, "cre", FieldType::CreatedAt, None),
            ],
        )
    }

    fn run(s: &TableSchema, filter: Value) -> (String, Vec<Param>) {
        let g = filter_from_json(&filter).unwrap();
        let mut q = SelectSql::default();
        let mut out = String::new();
        compile_filter(
            s,
            &g,
            &QueryCtx {
                now: time::now_ms(),
                tz: Tz::Asia__Shanghai,
            },
            &mut q,
            &mut out,
        )
        .unwrap();
        (out, q.params)
    }

    #[test]
    fn internal_intersection_checks_each_filter_and_cannot_be_requested() {
        let mut nested = FilterGroup::default();
        for _ in 1..MAX_FILTER_DEPTH {
            nested = FilterGroup {
                children: vec![FilterNode::Group(nested)],
                ..Default::default()
            };
        }
        let same = FilterGroup::intersect([Some(nested.clone()), Some(nested.clone())]).unwrap();
        assert_eq!(same, nested);
        let mut merged =
            FilterGroup::intersect([Some(nested), Some(FilterGroup::default())]).unwrap();
        resolve_user(&schema(), &mut merged, None).unwrap();
        let external = json!(merged);
        assert_eq!(external["conj"], "and");
        let mut submitted = filter_from_json(&external).unwrap();
        assert!(resolve_user(&schema(), &mut submitted, None).is_err());
        assert!(filter_from_json(&json!({"conj":"internaland","children":[]})).is_err());
    }

    #[test]
    fn filter_tree_compiles_to_bound_params() {
        let s = schema();
        let (sql, params) = run(
            &s,
            json!({"conj":"and","children":[
                {"fieldId": id(2), "op": "gte", "value": 100},
                {"conj":"or","children":[
                    {"fieldId": id(3), "op": "eq", "value": "a1b2c3d4"},
                    {"fieldId": id(1), "op": "is_empty"}]},
                {"fieldId": id(2), "op": "in", "value": [1, 2.5]}
            ]}),
        );
        assert_eq!(
            sql,
            "(((r.data->>'amt')::numeric >= $1::numeric) AND ((r.data->>'sta' = $2) OR (r.data->>'tit' IS NULL OR r.data->>'tit' = '')) AND ((r.data->>'amt')::numeric IN ($3::numeric, $4::numeric)))"
        );
        assert_eq!(
            params,
            vec![
                Param::Text("100".into()),
                Param::Text("a1b2c3d4".into()),
                Param::Text("1".into()),
                Param::Text("2.5".into())
            ]
        );
    }

    #[test]
    fn multi_negative_operators() {
        for (op, sqlop) in [
            ("not_contains_all", "?&"),
            ("not_contains_any", "?|"),
            ("not_contains", "?|"),
        ] {
            let (sql, _) = run(
                &schema(),
                json!({"children":[{"fieldId":id(4),"op":op,"value":["a","b"]}]}),
            );
            assert!(sql.contains("NOT (coalesce") && sql.contains(sqlop));
        }
    }

    #[test]
    fn each_type_ops() {
        let s = schema();
        let tz = Tz::Asia__Shanghai;
        let one = |filter: Value| -> (String, Vec<Param>) {
            let g = filter_from_json(&filter).unwrap();
            let mut q = SelectSql::default();
            let mut out = String::new();
            compile_filter(
                &s,
                &g,
                &QueryCtx {
                    now: time::now_ms(),
                    tz,
                },
                &mut q,
                &mut out,
            )
            .unwrap();
            (out, q.params)
        };
        assert_eq!(
            one(json!({"children":[{"fieldId": id(1), "op":"starts_with", "value":"Ab"}]})).0,
            "((left(lower(r.data->>'tit'), char_length($1)) = lower($1)))"
        );
        assert_eq!(
            one(
                json!({"children":[{"fieldId": id(4), "op":"contains_all", "value":["a1b2c3d4"]}]})
            )
            .0,
            "((coalesce(r.data->'tag', '[]'::jsonb) ?& $1::text[]))"
        );
        assert_eq!(
            one(json!({"children":[{"fieldId": id(5), "op":"is_not_checked"}]})).0,
            "((r.data->'don' IS DISTINCT FROM 'true'::jsonb))"
        );
        assert_eq!(one(json!({"children":[{"fieldId": id(6), "op":"eq", "value":"2026-12-10T09:00:00+08:00"}]})).0, "((r.data->>'day' = $1))");
        assert_eq!(one(json!({"children":[{"fieldId": id(7), "op":"eq", "value":"2026-12-10T09:00:00+08:00"}]})).1, vec![Param::Text("2026-12-10T01:00:00.000Z".into())]);
        assert_eq!(
            one(
                json!({"children":[{"fieldId": id(8), "op":"gte", "value":"2026-01-01T00:00:00Z"}]})
            )
            .0,
            "((r.created_at >= $1::timestamptz))"
        );
        assert_eq!(
            one(json!({"children":[{"fieldId": id(6), "op":"is_within", "value":"this_week"}]})).0,
            "((r.data->>'day' >= $1 AND r.data->>'day' < $2))"
        );
    }

    /// Q1：未来 / 过去 N 天编译成半开区间；日期列按本地日、时间列按本地午夜的 UTC 时刻；n 不合法时落点在 value.n。
    #[test]
    fn q1_within_days_compile_to_half_open_bounds() {
        let s = schema();
        // 上海 2026-12-30 12:30
        let now = time::parse("2026-12-30T04:30:00.000Z").unwrap();
        let one = |filter: Value| -> Result<(String, Vec<Param>), AppError> {
            let g = filter_from_json(&filter)?;
            let mut q = SelectSql::default();
            let mut out = String::new();
            compile_filter(
                &s,
                &g,
                &QueryCtx {
                    now,
                    tz: Tz::Asia__Shanghai,
                },
                &mut q,
                &mut out,
            )?;
            Ok((out, q.params))
        };
        let (sql, params) = one(
            json!({"children":[{"fieldId": id(6), "op":"is_within", "value":{"kind":"next_days","n":3}}]}),
        )
        .unwrap();
        assert_eq!(sql, "((r.data->>'day' >= $1 AND r.data->>'day' < $2))");
        assert_eq!(
            params,
            vec![
                Param::Text("2026-12-31".into()),
                Param::Text("2027-01-03".into())
            ]
        );
        let (sql, params) = one(
            json!({"children":[{"fieldId": id(7), "op":"is_within", "value":{"kind":"past_days","n":3}}]}),
        )
        .unwrap();
        assert_eq!(sql, "((r.data->>'at7' >= $1 AND r.data->>'at7' < $2))");
        assert_eq!(
            params,
            vec![
                Param::Text("2026-12-26T16:00:00.000Z".into()),
                Param::Text("2026-12-29T16:00:00.000Z".into()),
            ]
        );
        let (sql, params) = one(
            json!({"children":[{"fieldId": id(8), "op":"is_within", "value":{"kind":"next_days","n":1}}]}),
        )
        .unwrap();
        assert_eq!(
            sql,
            "((r.created_at >= $1::timestamptz AND r.created_at < $2::timestamptz))"
        );
        assert_eq!(
            params,
            vec![
                Param::Text("2026-12-30T16:00:00.000Z".into()),
                Param::Text("2026-12-31T16:00:00.000Z".into()),
            ]
        );
        // 输入不合法：落点带 value 路径
        let field = |v: Value| {
            one(json!({"children":[{"fieldId": id(6), "op":"is_within", "value": v}]}))
                .unwrap_err()
                .details
                .unwrap()["field"]
                .clone()
        };
        assert_eq!(
            field(json!({"kind":"next_days","n":0})),
            "filter.is_within.value.n"
        );
        assert_eq!(
            field(json!({"kind":"past_days","n":-1})),
            "filter.is_within.value.n"
        );
        assert_eq!(
            field(json!({"kind":"past_days","n":1001})),
            "filter.is_within.value.n"
        );
        assert_eq!(
            field(json!({"kind":"past_days"})),
            "filter.is_within.value.n"
        );
        assert_eq!(
            field(json!({"kind":"tomorrow","n":1})),
            "filter.is_within.value.kind"
        );
        assert_eq!(field(json!([3])), "filter.is_within.value");
        assert_eq!(field(json!("next_weekk")), "filter.is_within.value");
    }

    #[test]
    fn whitelist_and_value_errors() {
        let s = schema();
        let err = |filter: Value| {
            let g = filter_from_json(&filter).unwrap();
            let mut q = SelectSql::default();
            let mut out = String::new();
            compile_filter(
                &s,
                &g,
                &QueryCtx {
                    now: time::now_ms(),
                    tz: Tz::UTC,
                },
                &mut q,
                &mut out,
            )
            .unwrap_err()
        };
        assert_eq!(
            err(json!({"children":[{"fieldId": id(5), "op":"gt", "value": true}]})).code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            err(json!({"children":[{"fieldId": id(1), "op":"contains_all", "value":["x"]}]})).code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            err(json!({"children":[{"fieldId": id(2), "op":"eq", "value":"abc"}]})).code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            err(json!({"children":[{"fieldId": id(2), "op":"is_between", "value":1}]}))
                .details
                .unwrap()["field"],
            "filter.is_between"
        );
        assert_eq!(err(json!({"children":[{"fieldId": "00000000-0000-0000-0000-00000000ffff", "op":"eq", "value":1}]})).code, ErrorCode::FilterFieldUnknown);
        assert!(
            filter_from_json(&json!({"children":[{"fieldId":"x","op":"like"}]})).is_err(),
            "未知算子在反序列化时就被拒"
        );
        let deep = json!({"children":[{"conj":"or","children":[{"conj":"or","children":[{"conj":"or","children":[{"conj":"or","children":[{"conj":"or","children":[{"fieldId": id(1), "op":"is_empty"}]}]}]}]}]}]});
        assert_eq!(err(deep).code, ErrorCode::ValidationFailed, "超过 5 层");
    }

    #[test]
    fn sort_and_keyset_cursor() {
        let s = schema();
        let sort =
            sort_from_json(&json!([{"fieldId": id(3), "direction":"desc"}, {"fieldId": id(2)}]))
                .unwrap();
        let mut q = SelectSql::default();
        compile_sort(&s, &sort, &mut q).unwrap();
        assert_eq!(
            q.order_sql,
            "(array_position($1::text[], r.data->>'sta')) IS NULL, array_position($1::text[], r.data->>'sta') DESC NULLS LAST, ((r.data->>'amt')::numeric) IS NULL, (r.data->>'amt')::numeric ASC NULLS LAST, r.id ASC"
        );

        let keyed = Map::from_iter([
            ("sta".to_string(), json!("e5f6a7b8")),
            ("amt".to_string(), json!(12.5)),
        ]);
        let cur = next_cursor(
            &s,
            &sort,
            &keyed,
            99,
            Uuid::max(),
            time::now_ms(),
            time::now_ms(),
        );
        assert_eq!(cur.v, vec![json!(2), json!(12.5)]);
        let round = decode_cursor(&encode_cursor(&cur)).unwrap();
        assert_eq!(round, cur);

        let mut q = SelectSql::default();
        let cond = compile_cursor(&s, &sort, &cur, &mut q).unwrap();
        let sta = "array_position($1::text[], r.data->>'sta')";
        let amt = "(r.data->>'amt')::numeric";
        // 期望值用与实现相同的部件拼出来，避免手抄长串
        let expected = format!(
            "(({sta} IS NOT NULL AND {sta} < $2::int) OR {sta} IS NULL OR ({sta} = $2::int AND (({amt} IS NOT NULL AND {amt} > $3::numeric) OR {amt} IS NULL OR ({amt} = $3::numeric AND r.id > $4::uuid))))"
        );
        assert_eq!(cond, expected);
        assert_eq!(
            q.params,
            vec![
                Param::TextArr(vec!["a1b2c3d4".into(), "e5f6a7b8".into()]),
                Param::Text("2".into()),
                Param::Text("12.5".into()),
                Param::Text(Uuid::max().to_string())
            ]
        );

        // 空的游标键：只剩「该键也为空」的行
        let empty_key = Cursor {
            s: sort_fingerprint(&sort),
            v: vec![Value::Null, json!(1)],
            id: Uuid::nil().to_string(),
        };
        let mut q = SelectSql::default();
        let cond = compile_cursor(&s, &sort, &empty_key, &mut q).unwrap();
        assert!(
            cond.starts_with("(array_position($1::text[], r.data->>'sta') IS NULL AND "),
            "{cond}"
        );

        // 排序变了 → 游标作废；解不开 → 不合法
        let other = sort_from_json(&json!([{"fieldId": id(2)}])).unwrap();
        let mut q = SelectSql::default();
        assert_eq!(
            compile_cursor(&s, &other, &cur, &mut q).unwrap_err().code,
            ErrorCode::CursorStale
        );
        assert_eq!(
            decode_cursor("@@@@").unwrap_err().code,
            ErrorCode::CursorInvalid
        );
        let bad = Cursor {
            s: 0,
            v: vec![json!(1)],
            id: "not-a-uuid".into(),
        };
        assert_eq!(
            decode_cursor(&encode_cursor(&bad)).unwrap_err().code,
            ErrorCode::CursorInvalid
        );

        // 默认顺序（position, id）
        let mut q = SelectSql::default();
        let pos = Cursor {
            s: 0,
            v: vec![json!(4096)],
            id: Uuid::nil().to_string(),
        };
        assert_eq!(
            compile_cursor(&s, &[], &pos, &mut q).unwrap(),
            "(r.position, r.id) > ($1::bigint, $2::uuid)"
        );
        assert_eq!(compile_sort(&s, &[], &mut q).unwrap(), ());
        assert_eq!(
            compile_sort(
                &s,
                &vec![
                    SortItem {
                        field_id: "x".into(),
                        direction: Direction::Asc
                    };
                    11
                ],
                &mut q
            )
            .unwrap_err()
            .code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            compile_sort(
                &s,
                &sort_from_json(&json!([{"fieldId":"zz"}])).unwrap(),
                &mut q
            )
            .unwrap_err()
            .code,
            ErrorCode::SortFieldUnknown
        );
    }

    #[test]
    fn buckets_start_on_monday_in_tz() {
        // 周三 00:30（上海）= 周二 16:30Z：按上海算属于本周，按 UTC 算还是本周（周二），但日的边界不同
        let now = time::parse("2026-12-09T16:30:00.000Z").unwrap();
        let (a, b) = DateBucket::Today.range(now, Tz::Asia__Shanghai);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2026-12-09T16:00:00.000Z".into(),
                "2026-12-10T16:00:00.000Z".into()
            )
        );
        let (a, b) = DateBucket::Today.range(now, Tz::UTC);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2026-12-09T00:00:00.000Z".into(),
                "2026-12-10T00:00:00.000Z".into()
            )
        );
        let (a, b) = DateBucket::ThisWeek.range(now, Tz::UTC);
        assert_eq!(
            time::fmt(a),
            "2026-12-07T00:00:00.000Z",
            "2026-12-09 是周三，本周一是 12-07"
        );
        assert_eq!(time::fmt(b), "2026-12-14T00:00:00.000Z");
        let (a, b) = DateBucket::LastMonth.range(now, Tz::UTC);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2026-11-01T00:00:00.000Z".into(),
                "2026-12-01T00:00:00.000Z".into()
            )
        );
        let (a, b) =
            DateBucket::NextMonth.range(time::parse("2026-12-31T00:00:00Z").unwrap(), Tz::UTC);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2027-01-01T00:00:00.000Z".into(),
                "2027-02-01T00:00:00.000Z".into()
            )
        );
        let (a, _) = DateBucket::ThisYear.range(now, Tz::UTC);
        assert_eq!(time::fmt(a), "2026-01-01T00:00:00.000Z");
    }

    #[test]
    fn query_shape() {
        let q: RecordQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(q.filter, Maybe::Skip);
        assert_eq!(q.sort, Maybe::Skip);
        assert_eq!(q.limit().unwrap(), 50);
        let q: RecordQuery =
            serde_json::from_value(json!({"filter": null, "sort": [], "limit": 1001})).unwrap();
        assert_eq!(q.filter, Maybe::Set(None));
        assert_eq!(q.limit().unwrap_err().code, ErrorCode::ValidationFailed);
        let q: RecordQuery = serde_json::from_value(json!({"timeZone": "Mars/Olympus"})).unwrap();
        assert_eq!(
            q.tz(Tz::UTC).unwrap_err().details.unwrap()["field"],
            "timeZone"
        );
        assert!(
            serde_json::from_value::<RecordQuery>(json!({"offset": 10})).is_err(),
            "不支持 offset"
        );
        assert_eq!(Maybe::<u8>::Skip.or(7), 7);
        assert_eq!(Maybe::Set(Some(3)).or(7), 3);
        assert_eq!(Maybe::<u8>::Set(None).or(7), 7);
        assert_eq!(
            serde_json::to_string(&FilterOp::IsWithin).unwrap(),
            "\"is_within\""
        );
        assert_eq!(serde_json::to_string(&Direction::Desc).unwrap(), "\"desc\"");
    }
}
