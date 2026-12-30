//! 分组与汇总（合同 §2.2）：列底汇总、分组标题、看板列底、仪表盘组件共用的一套「组 + 聚合」。
//!
//! 这里只负责语义与 SQL 片段：组键怎么算、组怎么排、每组怎么下钻、汇总函数怎么写成 SQL。
//! 执行在 mt-db。分组键在 SQL 里的别名固定是 m0 / m1（多选字段靠 LATERAL 展开，一条记录在每组各出现一次）。

use chrono::{Datelike, Duration, NaiveDate};
use chrono_tz::Tz;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::AppError;
use crate::field::{FieldDef, FieldType, invalid};
use crate::query::{
    self, FilterGroup, FilterOp, FilterRule, KeyExpr, Maybe, Param, QueryCtx, SelectSql,
    compile_filter,
};
use crate::record::TableSchema;

/// aggregates 最多几项（合同 §2.2）
pub const MAX_AGGREGATES: usize = 20;
/// 透视表最多两层（行 × 列）
pub const MAX_GROUP_LEVELS: usize = 2;
/// 折线 / 面积补空桶的上限：超过说明区间大到离谱
pub const MAX_BUCKETS: usize = 2000;

pub fn is_date_like(ty: FieldType) -> bool {
    matches!(
        ty,
        FieldType::Date | FieldType::DateTime | FieldType::CreatedAt | FieldType::UpdatedAt
    )
}

// ───────────── 输入类型 ─────────────

/// 日期桶的粒度。周从周一开始；dateTime / createdAt / updatedAt 按请求的时区划日界。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    #[default]
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Granularity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }

    /// 一个日历日所在的桶键：day / week 是 YYYY-MM-DD（week 取周一），month 是 YYYY-MM，year 是 YYYY。
    pub fn key_of(self, d: NaiveDate) -> String {
        match self {
            Self::Day => d.to_string(),
            Self::Week => week_start(d).to_string(),
            Self::Month => format!("{}-{:02}", d.year(), d.month()),
            Self::Quarter => format!("{}-Q{}", d.year(), (d.month() - 1) / 3 + 1),
            Self::Year => d.year().to_string(),
        }
    }

    /// 桶键 → 桶内第一天。桶键形状不对（位数、非数字）就是 None。
    pub fn first_day(self, key: &str) -> Option<NaiveDate> {
        let shape_ok = match self {
            Self::Day | Self::Week => {
                key.len() == 10 && key.as_bytes()[4] == b'-' && key.as_bytes()[7] == b'-'
            }
            Self::Month => key.len() == 7 && key.as_bytes()[4] == b'-',
            Self::Quarter => {
                key.len() == 7
                    && key.as_bytes()[4..6] == *b"-Q"
                    && (b'1'..=b'4').contains(&key.as_bytes()[6])
            }
            Self::Year => key.len() == 4,
        };
        if !shape_ok
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-' || (self == Self::Quarter && b == b'Q'))
        {
            return None;
        }
        let full = match self {
            Self::Day | Self::Week => key.to_string(),
            Self::Month => format!("{key}-01"),
            Self::Quarter => format!(
                "{}-{:02}-01",
                &key[..4],
                (u32::from(key.as_bytes()[6] - b'1') * 3) + 1
            ),
            Self::Year => format!("{key}-01-01"),
        };
        NaiveDate::parse_from_str(&full, "%Y-%m-%d").ok()
    }

    /// 桶键 → [第一天, 最后一天]。week 的键不是周一时按那一周的周一起算。
    pub fn span(self, key: &str) -> Option<(NaiveDate, NaiveDate)> {
        let first = self.first_day(key)?;
        match self {
            Self::Day => Some((first, first)),
            Self::Week => {
                let mon = week_start(first);
                Some((mon, add_days(mon, 6)?))
            }
            Self::Month => {
                let next = add_days(first, 32)?;
                let next_month = NaiveDate::from_ymd_opt(next.year(), next.month(), 1)?;
                Some((first, add_days(next_month, -1)?))
            }
            Self::Quarter => {
                let next = first.checked_add_months(chrono::Months::new(3))?;
                Some((first, add_days(next, -1)?))
            }
            Self::Year => Some((first, NaiveDate::from_ymd_opt(first.year(), 12, 31)?)),
        }
    }

    /// 同粒度的下一个桶键。
    pub fn next_key(self, key: &str) -> Option<String> {
        let (_, last) = self.span(key)?;
        Some(self.key_of(add_days(last, 1)?))
    }

    /// 把客户端给的键规范成桶键（week 粒度下周三 → 那一周的周一）。
    pub fn normalize_key(self, key: &str) -> Option<String> {
        Some(self.key_of(self.first_day(key)?))
    }
}

fn week_start(d: NaiveDate) -> NaiveDate {
    match add_days(d, -i64::from(d.weekday().num_days_from_monday())) {
        Some(d) => d,
        None => d,
    }
}

/// 加减天数；越界（年份到头）返回 None 而不是 panic。
fn add_days(d: NaiveDate, n: i64) -> Option<NaiveDate> {
    d.checked_add_signed(Duration::days(n))
}

/// from 到 to（含）之间的全部桶键，用于折线 / 面积补空桶。
/// 两个键都先规范成桶键；from 晚于 to 是请求错误。
pub fn iter_buckets(gran: Granularity, from: &str, to: &str) -> Result<Vec<String>, AppError> {
    let from = gran
        .normalize_key(from)
        .ok_or_else(|| invalid("source.from", format!("不是合法的桶键：{from}")))?;
    let to = gran
        .normalize_key(to)
        .ok_or_else(|| invalid("source.to", format!("不是合法的桶键：{to}")))?;
    if from > to {
        return Err(invalid("source.to", "不能早于 from"));
    }
    let mut out = Vec::new();
    let mut cur = from;
    loop {
        if out.len() >= MAX_BUCKETS {
            return Err(invalid(
                "source.from",
                format!("区间太大：最多 {MAX_BUCKETS} 个桶"),
            ));
        }
        out.push(cur.clone());
        if cur == to {
            break;
        }
        cur = gran
            .next_key(&cur)
            .ok_or_else(|| invalid("source.from", format!("区间越界：{cur}")))?;
    }
    Ok(out)
}

/// 汇总函数（合同 §2.2 的白名单）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggFn {
    /// 非空值的个数
    Count,
    /// 空值的个数
    Empty,
    /// 去重后的非空值个数（多选按整组取值去重）
    Distinct,
    Sum,
    Avg,
    Min,
    Max,
    /// 中位数（P4）：忽略空值，偶数个取中间两个的平均
    Median,
    /// 标准差（P4，总体口径：除以 n 而不是 n-1）
    StdDev,
    /// 极差（P4）：最大值减最小值
    Range,
    /// 勾选的个数
    Checked,
    /// 未勾选的个数（含空值）
    Unchecked,
    Earliest,
    Latest,
}

impl AggFn {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Empty => "empty",
            Self::Distinct => "distinct",
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
            Self::Median => "median",
            Self::StdDev => "std_dev",
            Self::Range => "range",
            Self::Checked => "checked",
            Self::Unchecked => "unchecked",
            Self::Earliest => "earliest",
            Self::Latest => "latest",
        }
    }

    /// 这个函数能不能用在这种字段上。
    pub fn applies_to(self, ty: FieldType) -> bool {
        match self {
            // 按钮没有值，什么汇总都不做。
            Self::Count | Self::Empty | Self::Distinct => {
                ty != FieldType::Button && ty != FieldType::Attachment
            }
            Self::Sum
            | Self::Avg
            | Self::Min
            | Self::Max
            | Self::Median
            | Self::StdDev
            | Self::Range => matches!(ty, FieldType::Number | FieldType::AutoNumber),
            Self::Checked | Self::Unchecked => ty == FieldType::Checkbox,
            Self::Earliest | Self::Latest => is_date_like(ty),
        }
    }

    /// 汇总字段的结果类型由聚合方式决定。
    pub fn applies_to_field(self, field: &FieldDef) -> bool {
        // 公式按结果类型开放：数字公式可以求和、求中位数（与统计 SQL 的处理一致）。
        if self.applies_to(field.value_type()) {
            return true;
        }
        let agg = field
            .rollup_options()
            .map(|(_, _, agg)| agg)
            .or_else(|| field.conditional_rollup_options().map(|(_, _, agg, _)| agg));
        matches!(
            self,
            Self::Sum
                | Self::Avg
                | Self::Min
                | Self::Max
                | Self::Median
                | Self::StdDev
                | Self::Range
        ) && matches!(
            agg,
            Some(
                crate::field::RollupAgg::Count
                    | crate::field::RollupAgg::CountFilled
                    | crate::field::RollupAgg::CountEmpty
                    | crate::field::RollupAgg::CountUnique
                    | crate::field::RollupAgg::Sum
                    | crate::field::RollupAgg::Avg
            )
        )
    }

    /// 结果是文本（最早 / 最晚的 ISO 时间）而不是数字。
    pub fn is_text(self) -> bool {
        matches!(self, Self::Earliest | Self::Latest)
    }

    /// 空分组和补齐的日期桶中，求和与计数类为 0，其余为 null。
    pub fn empty_is_zero(self) -> bool {
        matches!(
            self,
            Self::Count
                | Self::Empty
                | Self::Distinct
                | Self::Sum
                | Self::Checked
                | Self::Unchecked
        )
    }
}

// ───────────── 反序列化：groupBy 可以直接写字段 id ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupOrder {
    Default,
    CountAsc,
    CountDesc,
}

/// 按哪个字段分组；granularity 只对日期类字段有意义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupBy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<GroupOrder>,
    pub field_id: Uuid,
    #[serde(default)]
    pub granularity: Option<Granularity>,
}

/// 三种写法都能落到 GroupBy：字段 id 字符串、`{ fieldId, granularity }` 对象。
#[derive(Deserialize)]
#[serde(untagged)]
enum GroupByShape {
    Id(Uuid),
    Spec(GroupBy),
}

impl GroupByShape {
    fn into_group(self) -> GroupBy {
        match self {
            Self::Id(id) => GroupBy {
                order: None,
                field_id: id,
                granularity: None,
            },
            Self::Spec(g) => g,
        }
    }
}

impl<'de> Deserialize<'de> for GroupByOrId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(GroupByOrId(GroupByShape::deserialize(d)?.into_group()))
    }
}

/// 「字段 id 或对象」两种写法都能落到 GroupBy 的包装。
// 手写 Deserialize（见上），这里不能再 derive
#[derive(Debug, Clone)]
pub struct GroupByOrId(pub GroupBy);

/// 记录查询里的 groupBy（合同 §2.3）：比 [GroupByOrId] 再宽一档 —— 也接受数组，
/// 因为前端把「分组」统一表达成数组（`[]` = 不分组，`[{…}]` = 按这一个字段分组）。
/// M2 只支持一层，数组多于一项直接报错，不静默丢掉后面的。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupByParam(pub Option<GroupBy>);

impl GroupByParam {
    /// 不分组。
    pub fn none() -> Self {
        Self(None)
    }

    pub fn as_ref(&self) -> Option<&GroupBy> {
        self.0.as_ref()
    }

    pub fn is_some(&self) -> bool {
        self.0.is_some()
    }
}

/// 单个分组项：字段 id 字符串或 { fieldId, granularity } 对象。
/// 不走 untagged 枚举，好让错误信息说清楚到底哪里不对。
fn group_from_value(v: Value) -> Result<GroupBy, String> {
    match &v {
        Value::String(s) => Uuid::parse_str(s)
            .map(|field_id| GroupBy {
                order: None,
                field_id,
                granularity: None,
            })
            .map_err(|_| format!("分组字段 id 不是合法 UUID：{s}")),
        Value::Object(_) => serde_json::from_value::<GroupBy>(v)
            .map_err(|e| format!("分组写法不合法（要 fieldId，可带 granularity）：{e}")),
        _ => {
            Err("groupBy 要写成字段 id 字符串、{ fieldId, granularity } 对象，或它们的数组".into())
        }
    }
}

impl<'de> Deserialize<'de> for GroupByParam {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        // 先收成 JSON 值：数组 / 单值两种写法都能解释，且错误信息可读
        let v = Value::deserialize(d)?;
        let mut items = match v {
            Value::Array(a) => a,
            other => vec![other],
        };
        match items.len() {
            0 => Ok(GroupByParam(None)),
            1 => {
                let one = items.pop().expect("刚判过长度");
                group_from_value(one)
                    .map(|g| GroupByParam(Some(g)))
                    .map_err(D::Error::custom)
            }
            n => Err(D::Error::custom(format!(
                "M2 只支持一层分组，最多给 1 项，收到 {n} 项"
            ))),
        }
    }
}

/// 单个汇总项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Aggregate {
    pub field_id: Uuid,
    #[serde(rename = "fn")]
    pub func: AggFn,
}

/// stats / 仪表盘取数共用的一段：聚合哪些字段、用什么筛选、按什么时区。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatsQuery {
    #[serde(default)]
    pub aggregates: Vec<Aggregate>,
    /// 分几层、按什么字段分。公开接口只收一层；透视（行 × 列）在内部用两层。
    #[serde(default)]
    pub group_by: Vec<GroupByOrId>,
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl StatsQuery {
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
            now: crate::time::now_ms(),
            tz: self.tz(default_tz)?,
        })
    }

    /// 请求里的筛选：没传 = 没有额外筛选（视图默认值由调用方先并进来）。
    pub fn filter(&self) -> Option<&FilterGroup> {
        match &self.filter {
            Maybe::Skip => None,
            Maybe::Set(f) => f.as_ref(),
        }
    }
}

/// 分组字段必须存在；粒度只能给日期类字段。返回字段定义。
pub fn validate_group_by<'a>(
    schema: &'a TableSchema,
    g: &GroupBy,
) -> Result<&'a FieldDef, AppError> {
    let f = schema
        .get(g.field_id)
        .ok_or_else(|| invalid("groupBy.fieldId", format!("分组字段不存在：{}", g.field_id)))?;
    if f.ty == FieldType::Button || f.ty == FieldType::Attachment {
        return Err(invalid(
            "groupBy.fieldId",
            format!("{} 没有可分组的值，不能分组", f.name),
        ));
    }
    if g.granularity.is_some() && !is_date_like(f.ty) {
        return Err(invalid(
            "groupBy.granularity",
            format!("{} 不是日期类字段，不能按粒度分组", f.name),
        ));
    }
    Ok(f)
}

/// 汇总字段必须存在，函数必须适用于该字段类型。返回字段定义。
pub fn validate_aggregate<'a>(
    schema: &'a TableSchema,
    a: &Aggregate,
    prefix: &str,
) -> Result<&'a FieldDef, AppError> {
    let f = schema.get(a.field_id).ok_or_else(|| {
        invalid(
            &format!("{prefix}.fieldId"),
            format!("汇总字段不存在：{}", a.field_id),
        )
    })?;
    if !a.func.applies_to_field(f) {
        return Err(invalid(
            &format!("{prefix}.fn"),
            format!("{} 不能用于 {} 类型的字段", a.func.as_str(), f.name),
        ));
    }
    Ok(f)
}

// ───────────── 分组键的 SQL ─────────────

/// 组键的种类：决定 SQL 表达式、组顺序与下钻筛选的写法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// 单选 / 多选：键是选项 id，顺序按选项顺序
    Choice,
    /// 复选框：键是 "true" / "false"，已勾选在前，没有空值组
    Checkbox,
    /// 文本、日期桶：键是文本，按值升序
    Text,
    /// 数字：键是数字，按值升序
    Number,
}

/// 一个分组键在 SQL 里的全部信息。
#[derive(Debug, Clone)]
pub struct GroupKeySql {
    pub field_id: Uuid,
    pub kind: KeyKind,
    /// 多选字段需要 LATERAL 展开：这段 JOIN 要接在 FROM mt_data.record r 后面
    pub lateral: Option<String>,
    /// 原始键的 SQL 表达式（文本；数字是 float8）
    pub raw: String,
}

/// 组键表达式。需要绑参数时（时区）经 q 绑定。
pub fn group_key_sql(
    f: &FieldDef,
    granularity: Option<Granularity>,
    tz: Tz,
    q: &mut SelectSql,
) -> GroupKeySql {
    let k = &f.key;
    let (kind, lateral, raw) = match f.ty {
        FieldType::MultiSelect => (
            KeyKind::Choice,
            Some(format!(
                // 没选任何值的记录也要出现一次（键为空，落进空值组），不能凭空消失
                "LEFT JOIN LATERAL (SELECT CASE WHEN jsonb_typeof(t.val) = 'null' THEN NULL ELSE t.val #>> '{{}}' END AS val \
                 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(r.data->'{k}') = 'array' AND jsonb_array_length(r.data->'{k}') > 0 THEN r.data->'{k}' ELSE '[null]'::jsonb END) AS t(val)) m0 ON TRUE"
            )),
            "m0.val".to_string(),
        ),
        FieldType::SingleSelect => (KeyKind::Choice, None, format!("NULLIF(r.data->>'{k}', '')")),
        FieldType::Checkbox => (
            KeyKind::Checkbox,
            None,
            format!("CASE WHEN r.data->'{k}' = 'true'::jsonb THEN 'true' ELSE 'false' END"),
        ),
        FieldType::Number | FieldType::AutoNumber => (
            KeyKind::Number,
            None,
            format!("CAST((r.data->>'{k}')::numeric AS float8)"),
        ),
        FieldType::SingleLineText | FieldType::LongText => {
            (KeyKind::Text, None, format!("NULLIF(r.data->>'{k}', '')"))
        }
        // 关联按每个记录 id 分组。派生字段由统计读取路径补入 data 后按值分组。
        FieldType::CreatedBy => (KeyKind::Text, None, "r.created_by::text".into()),
        FieldType::UpdatedBy => (KeyKind::Text, None, "r.updated_by::text".into()),
        // 失效关联的原始 UUID 只用于将来恢复，分组与筛选均按空数组处理。
        FieldType::Link if f.invalidated => (KeyKind::Text, None, "NULL::text".into()),
        FieldType::Collaborator
        | FieldType::Link
        | FieldType::Rollup
        | FieldType::ConditionalRollup
        | FieldType::Formula => (
            if f.ty.is_derived() && AggFn::Sum.applies_to_field(f) {
                KeyKind::Number
            } else {
                KeyKind::Text
            },
            Some(format!(
                "LEFT JOIN LATERAL (SELECT DISTINCT CASE WHEN t.val = 'null'::jsonb THEN NULL ELSE t.val #>> '{{}}' END AS val \
                 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(r.data->'{k}') = 'array' \
                 THEN CASE WHEN r.data->'{k}' = '[]'::jsonb THEN '[null]'::jsonb ELSE r.data->'{k}' END \
                 ELSE jsonb_build_array(r.data->'{k}') END) AS t(val)) m0 ON TRUE"
            )),
            if f.ty.is_derived() && AggFn::Sum.applies_to_field(f) {
                "CAST(m0.val AS numeric)".to_string()
            } else {
                "m0.val".to_string()
            },
        ),
        FieldType::Button | FieldType::Attachment => (KeyKind::Text, None, "NULL".to_string()),
        FieldType::Date => {
            let base = format!("NULLIF(r.data->>'{k}', '')");
            let raw = match granularity.unwrap_or_default() {
                Granularity::Day => format!("NULLIF(substr({base}, 1, 10), '')"),
                Granularity::Week => {
                    format!("to_char(date_trunc('week', ({base})::date)::date, 'YYYY-MM-DD')")
                }
                Granularity::Month => format!("NULLIF(substr({base}, 1, 7), '')"),
                Granularity::Quarter => format!(
                    "to_char(({base})::date, 'YYYY') || '-Q' || extract(quarter from ({base})::date)::int::text"
                ),
                Granularity::Year => format!("NULLIF(substr({base}, 1, 4), '')"),
            };
            (KeyKind::Text, None, raw)
        }
        FieldType::DateTime => {
            let tzp = q.bind(Param::Text(tz.name().to_string()));
            let base = format!("((NULLIF(r.data->>'{k}', ''))::timestamptz AT TIME ZONE {tzp})");
            (
                KeyKind::Text,
                None,
                ts_bucket(&base, granularity.unwrap_or_default()),
            )
        }
        FieldType::CreatedAt | FieldType::UpdatedAt => {
            let col = if f.ty == FieldType::CreatedAt {
                "r.created_at"
            } else {
                "r.updated_at"
            };
            let tzp = q.bind(Param::Text(tz.name().to_string()));
            let base = format!("({col} AT TIME ZONE {tzp})");
            (
                KeyKind::Text,
                None,
                ts_bucket(&base, granularity.unwrap_or_default()),
            )
        }
    };
    GroupKeySql {
        field_id: f.id,
        kind,
        lateral,
        raw,
    }
}

/// 已换成请求时区的本地时间戳 → 桶键。
fn ts_bucket(base: &str, gran: Granularity) -> String {
    match gran {
        Granularity::Day => format!("to_char({base}, 'YYYY-MM-DD')"),
        Granularity::Week => format!("to_char(date_trunc('week', {base})::date, 'YYYY-MM-DD')"),
        Granularity::Month => format!("to_char({base}, 'YYYY-MM')"),
        Granularity::Quarter => {
            format!("to_char({base}, 'YYYY') || '-Q' || extract(quarter from {base})::int::text")
        }
        Granularity::Year => format!("to_char({base}, 'YYYY')"),
    }
}

// ───────────── 汇总的 SQL ─────────────

/// 「这个字段在这行上有值」的谓词。
fn nonempty_sql(f: &FieldDef) -> String {
    let k = &f.key;
    match f.ty {
        FieldType::Link if f.invalidated => "FALSE".into(),
        FieldType::MultiSelect
        | FieldType::Collaborator
        | FieldType::Link
        | FieldType::Rollup
        | FieldType::ConditionalRollup => format!(
            "(r.data->'{k}' IS NOT NULL AND r.data->'{k}' <> 'null'::jsonb AND r.data->'{k}' <> '[]'::jsonb AND r.data->'{k}' <> '\"\"'::jsonb)"
        ),
        FieldType::Checkbox => {
            format!("(jsonb_typeof(r.data->'{k}') IS NOT DISTINCT FROM 'boolean')")
        }
        FieldType::CreatedBy => "r.created_by IS NOT NULL".into(),
        FieldType::UpdatedBy => "r.updated_by IS NOT NULL".into(),
        FieldType::CreatedAt | FieldType::UpdatedAt => "TRUE".to_string(),
        _ => format!("NULLIF(r.data->>'{k}', '') IS NOT NULL"),
    }
}

/// 汇总函数的 SQL：结果一律转成文本，由 parse_agg 还原成 JSON（数字 / 文本 / null）。
pub fn agg_sql(f: &FieldDef, func: AggFn) -> String {
    let k = &f.key;
    let ne = nonempty_sql(f);
    match func {
        AggFn::Count => format!("(COUNT(*) FILTER (WHERE {ne}))::text"),
        AggFn::Empty => format!("(COUNT(*) FILTER (WHERE NOT ({ne})))::text"),
        AggFn::Distinct => {
            let val = match f.ty {
                FieldType::MultiSelect
                | FieldType::Collaborator
                | FieldType::Link
                | FieldType::Rollup
                | FieldType::ConditionalRollup => format!("r.data->'{k}'"),
                FieldType::CreatedBy => "r.created_by".into(),
                FieldType::UpdatedBy => "r.updated_by".into(),
                FieldType::CreatedAt => "r.created_at".to_string(),
                FieldType::UpdatedAt => "r.updated_at".to_string(),
                _ => format!("NULLIF(r.data->>'{k}', '')"),
            };
            format!("(COUNT(DISTINCT {val}) FILTER (WHERE {ne}))::text")
        }
        AggFn::Sum => format!("COALESCE(SUM((r.data->>'{k}')::numeric), 0)::text"),
        AggFn::Avg => format!("AVG((r.data->>'{k}')::numeric)::text"),
        AggFn::Min => format!("MIN((r.data->>'{k}')::numeric)::text"),
        AggFn::Max => format!("MAX((r.data->>'{k}')::numeric)::text"),
        // P4：三项都是空集 null、单值标准差与极差为 0，聚合函数天然如此，不补 COALESCE。
        AggFn::Median => format!(
            "(percentile_cont(0.5) WITHIN GROUP (ORDER BY (r.data->>'{k}')::numeric))::text"
        ),
        AggFn::StdDev => format!("stddev_pop((r.data->>'{k}')::numeric)::text"),
        AggFn::Range => {
            format!("(MAX((r.data->>'{k}')::numeric) - MIN((r.data->>'{k}')::numeric))::text")
        }
        AggFn::Checked => format!("(COUNT(*) FILTER (WHERE r.data->'{k}' = 'true'::jsonb))::text"),
        AggFn::Unchecked => {
            format!("(COUNT(*) FILTER (WHERE r.data->'{k}' IS DISTINCT FROM 'true'::jsonb))::text")
        }
        AggFn::Earliest | AggFn::Latest => {
            let name = if func == AggFn::Earliest {
                "MIN"
            } else {
                "MAX"
            };
            match f.ty {
                FieldType::CreatedAt | FieldType::UpdatedAt => {
                    let col = if f.ty == FieldType::CreatedAt {
                        "r.created_at"
                    } else {
                        "r.updated_at"
                    };
                    format!(
                        "to_char({name}({col}) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')"
                    )
                }
                _ => format!("{name}(NULLIF(r.data->>'{k}', ''))"),
            }
        }
    }
}

/// SQL 文本结果 → JSON 值。计数与数值都是数字，最早 / 最晚是文本；空集无定义是 null。
pub fn parse_agg(func: AggFn, s: Option<&str>) -> Option<Value> {
    let s = s?;
    if func.is_text() {
        return Some(Value::String(s.to_string()));
    }
    if let Ok(i) = s.parse::<i64>() {
        return Some(json!(i));
    }
    s.parse::<f64>().ok().map(|n| json!(n))
}

pub fn group_key_expr(kind: KeyKind, raw: &str, f: &FieldDef) -> KeyExpr {
    let raw = raw.to_string();
    match kind {
        KeyKind::Choice => {
            let ids: Vec<String> = f.choices().iter().map(|c| c.id.clone()).collect();
            KeyExpr {
                emit: Box::new(move |q: &mut SelectSql| {
                    let arr = q.bind(Param::TextArr(ids.clone()));
                    format!("array_position({arr}::text[], {raw})")
                }),
                kind: query::ValueKind::Int,
                dir: query::Direction::Asc,
            }
        }
        KeyKind::Checkbox => KeyExpr {
            emit: Box::new(move |_| format!("({raw} = 'true')")),
            kind: query::ValueKind::Bool,
            dir: query::Direction::Desc,
        },
        KeyKind::Text => KeyExpr {
            emit: Box::new(move |_| raw.clone()),
            kind: query::ValueKind::Text,
            dir: query::Direction::Asc,
        },
        KeyKind::Number => KeyExpr {
            emit: Box::new(move |_| raw.clone()),
            kind: query::ValueKind::Number,
            dir: query::Direction::Asc,
        },
    }
}
/// 日期类字段的组 → is_between 闭区间。空值组是 is_empty。
///
/// date 字段给两个 YYYY-MM-DD；dateTime / createdAt / updatedAt 按请求的时区把首末日换成 UTC 时刻，
/// 并把结束收到当天最后一毫秒（is_between 是闭区间）。
pub fn date_group_filter(
    f: &FieldDef,
    gran: Granularity,
    key: Option<&str>,
    tz: Tz,
) -> Result<FilterRule, AppError> {
    use FilterOp::*;
    let field_id = f.id.to_string();
    let Some(key) = key else {
        return Ok(FilterRule {
            field_id,
            op: IsEmpty,
            value: None,
            value2: None,
        });
    };
    let (first, last) = gran
        .span(key)
        .ok_or_else(|| invalid("key", format!("不是合法的桶键：{key}")))?;
    date_range_filter(f, first, last, tz)
}

/// 日期闭区间转换为查询规则，时间字段按请求时区转换为 UTC。
pub fn date_range_filter(
    f: &FieldDef,
    first: NaiveDate,
    last: NaiveDate,
    tz: Tz,
) -> Result<FilterRule, AppError> {
    use FilterOp::IsBetween;
    let to_text = |d: NaiveDate, end: bool| -> Result<String, AppError> {
        if f.value_type() == FieldType::Date {
            return Ok(d.to_string());
        }
        // 当地零点可能不存在或出现两次，和日期筛选使用同一个边界。
        let utc = if end {
            let next = d.succ_opt().ok_or_else(|| invalid("key", "日期超出范围"))?;
            query::local_midnight(next, tz) - Duration::milliseconds(1)
        } else {
            query::local_midnight(d, tz)
        };
        Ok(crate::time::fmt(utc))
    };
    Ok(FilterRule {
        field_id: f.id.to_string(),
        op: IsBetween,
        value: Some(Value::String(to_text(first, false)?)),
        value2: Some(Value::String(to_text(last, true)?)),
    })
}

/// 非日期类字段的组 → 等值筛选。空值组是 is_empty。
pub fn simple_group_filter(f: &FieldDef, kind: KeyKind, key: Option<&str>) -> FilterRule {
    use FilterOp::*;
    let field_id = f.id.to_string();
    match (kind, key) {
        (_, None) => FilterRule {
            field_id,
            op: IsEmpty,
            value: None,
            value2: None,
        },
        (KeyKind::Checkbox, Some("true")) => FilterRule {
            field_id,
            op: IsChecked,
            value: None,
            value2: None,
        },
        (KeyKind::Checkbox, Some(_)) => FilterRule {
            field_id,
            op: IsNotChecked,
            value: None,
            value2: None,
        },
        (KeyKind::Number, Some(s)) => FilterRule {
            field_id,
            op: Eq,
            value: s.parse::<f64>().ok().map(|n| json!(n)),
            value2: None,
        },
        // 多选的「等于某个选项」= 含有它
        (KeyKind::Choice, Some(s)) if f.ty == FieldType::MultiSelect => FilterRule {
            field_id,
            op: Contains,
            value: Some(json!([s])),
            value2: None,
        },
        (_, Some(s)) if matches!(f.ty, FieldType::Link | FieldType::Collaborator) => FilterRule {
            field_id,
            op: Contains,
            value: Some(json!([s])),
            value2: None,
        },
        (_, Some(s)) => FilterRule {
            field_id,
            op: Eq,
            value: Some(Value::String(s.to_string())),
            value2: None,
        },
    }
}

/// SQL 选出的组键文本 → 返回给前端的值。空值是 null。
pub fn group_value(kind: KeyKind, raw: Option<&str>) -> Value {
    let Some(raw) = raw else {
        return Value::Null;
    };
    match kind {
        KeyKind::Number => raw.parse::<f64>().map(|n| json!(n)).unwrap_or(Value::Null),
        KeyKind::Checkbox => Value::Bool(raw == "true"),
        _ => Value::String(raw.to_string()),
    }
}

/// 选中这一组记录的筛选规则（下钻用）：直接 AND 到查询上。
pub fn drill_filter(
    f: &FieldDef,
    kind: KeyKind,
    granularity: Option<Granularity>,
    key: Option<&str>,
    tz: Tz,
) -> Result<FilterRule, AppError> {
    if is_date_like(f.ty) {
        // 日期类不管是哪种粒度都给闭区间：is_between 的语义最不容易出错
        date_group_filter(f, granularity.unwrap_or_default(), key, tz)
    } else {
        Ok(simple_group_filter(f, kind, key))
    }
}

// ───────────── 整条 stats SQL ─────────────

/// 编译好的语句：SQL 文本 + 按顺序的参数。
#[derive(Debug, Clone, Default)]
pub struct Compiled {
    pub sql: String,
    pub params: Vec<Param>,
}

/// 组键顺序 + 聚合的一条查询。group_keys 为空 = 不分组的总计（恰好一行）。
///
/// 每层的输出列：k0 / k1 是原始键的文本，cnt 是组内记录数，a0… 是各汇总（都是文本）。
///
/// q 由调用方建好并先交给 `group_key_sql` 绑过时区参数：占位符编号是全局递增的，
/// 组键表达式里已经写死的 `$n` 必须和这里的参数对得上，所以不能各建各的。
pub fn compile_stats(
    schema: &TableSchema,
    group_keys: &[GroupKeySql],
    aggregates: &[Aggregate],
    filter: Option<&FilterGroup>,
    ctx: &QueryCtx,
    mut q: SelectSql,
) -> Result<Compiled, AppError> {
    let mut from = String::from("mt_data.record r");
    for (i, gk) in group_keys.iter().enumerate() {
        if let Some(l) = &gk.lateral {
            from.push(' ');
            from.push_str(&l.replace(" m0 ON TRUE", &format!(" m{i} ON TRUE")));
        }
    }
    let mut where_sql = format!(
        "r.table_id = {}::uuid AND r.deleted_at IS NULL",
        q.bind(Param::Text(schema.table_id.to_string()))
    );
    if let Some(f) = filter {
        let mut s = String::new();
        compile_filter(schema, f, ctx, &mut q, &mut s)?;
        if !s.trim().is_empty() {
            where_sql.push_str(" AND (");
            where_sql.push_str(&s);
            where_sql.push(')');
        }
    }
    let mut cols = Vec::new();
    let mut group = Vec::new();
    let mut order = Vec::new();
    for (i, gk) in group_keys.iter().enumerate() {
        let raw = gk.raw.replace("m0.", &format!("m{i}."));
        cols.push(format!("CAST({raw} AS text) AS k{i}"));
        group.push(raw.clone());
        let f = schema
            .get(gk.field_id)
            .ok_or_else(|| invalid("groupBy.fieldId", "分组字段不存在"))?;
        if f.ty == FieldType::Button || f.ty == FieldType::Attachment {
            return Err(invalid(
                "groupBy.fieldId",
                format!("{} 没有可分组的值，不能分组", f.name),
            ));
        }
        let k = group_key_expr(gk.kind, &raw, f);
        let e = (k.emit)(&mut q);
        order.push(format!("({e}) IS NULL"));
        order.push(format!(
            "{e} {} NULLS LAST",
            if k.dir == query::Direction::Asc {
                "ASC"
            } else {
                "DESC"
            }
        ));
    }
    cols.push("COUNT(*)::text AS cnt".to_string());
    for (i, a) in aggregates.iter().enumerate() {
        let f = validate_aggregate(schema, a, "aggregates")?;
        cols.push(format!("{} AS a{i}", agg_sql(f, a.func)));
    }
    let group_sql = if group.is_empty() {
        String::new()
    } else {
        format!(" GROUP BY {}", group.join(", "))
    };
    let order_sql = if order.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", order.join(", "))
    };
    Ok(Compiled {
        sql: format!(
            "SELECT {} FROM {from} WHERE {where_sql}{group_sql}{order_sql}",
            cols.join(", ")
        ),
        params: q.params,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{Choice, FieldOptions, NumberFormat};
    use crate::query::{Conj, FilterNode};

    fn id(n: u8) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }

    fn field(n: u8, key: &str, ty: FieldType) -> FieldDef {
        FieldDef {
            id: id(n),
            table_id: Uuid::nil(),
            key: key.into(),
            name: format!("f{n}"),
            ty,
            options: match ty {
                FieldType::SingleSelect | FieldType::MultiSelect => FieldOptions::Select {
                    choices: vec![
                        Choice {
                            id: "aaaa1111".into(),
                            name: "待办".into(),
                            color: None,
                        },
                        Choice {
                            id: "bbbb2222".into(),
                            name: "完成".into(),
                            color: None,
                        },
                    ],
                },
                FieldType::Number => FieldOptions::Number {
                    precision: Some(2),
                    format: Some(NumberFormat::Number),
                    symbol: None,
                    max: None,
                },
                _ => FieldOptions::None,
            },
            is_primary: n == 1,
            is_required: false,
            is_unique: false,
            default_value: None,
            description: None,
            position: n as i64,
            invalidated: false,
            created_at: crate::time::now_ms(),
            updated_at: crate::time::now_ms(),
        }
    }

    fn schema() -> TableSchema {
        TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "aaa", FieldType::SingleLineText),
                field(2, "bbb", FieldType::SingleSelect),
                field(3, "ccc", FieldType::Number),
                field(4, "ddd", FieldType::Checkbox),
                field(5, "eee", FieldType::MultiSelect),
                field(6, "fff", FieldType::DateTime),
                field(7, "ggg", FieldType::CreatedAt),
                field(8, "hhh", FieldType::Date),
            ],
        )
    }

    fn formula_field(n: u8, key: &str, result_type: crate::formula::FormulaType) -> FieldDef {
        let mut f = field(n, key, FieldType::Formula);
        f.options = FieldOptions::Formula {
            source: None,
            sources: Default::default(),
            expression: "{3} * 2".into(),
            result_type,
            display: None,
        };
        f
    }

    fn rollup_field(n: u8, key: &str, agg: crate::field::RollupAgg) -> FieldDef {
        let mut f = field(n, key, FieldType::Rollup);
        f.options = FieldOptions::Rollup {
            link_field_id: id(20),
            target_field_id: id(3),
            agg,
            filter: None,
            display: None,
        };
        f
    }

    #[test]
    fn bucket_keys_and_spans() {
        assert_eq!(
            Granularity::Day.key_of(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()),
            "2026-12-09"
        );
        // 2026-12-09 是周三 → 周一 12-07
        assert_eq!(
            Granularity::Week.key_of(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()),
            "2026-12-07"
        );
        assert_eq!(
            Granularity::Month.key_of(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()),
            "2026-12"
        );
        assert_eq!(
            Granularity::Year.key_of(NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()),
            "2026"
        );
        assert_eq!(
            Granularity::Week.span("2026-12-09").unwrap(),
            (
                NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 13).unwrap()
            )
        );
        assert_eq!(
            Granularity::Month.span("2026-02").unwrap().1,
            NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()
        );
        assert_eq!(Granularity::Month.next_key("2026-12").unwrap(), "2027-01");
        assert_eq!(
            Granularity::Week.next_key("2026-12-28").unwrap(),
            "2027-01-04"
        );
        assert_eq!(Granularity::Year.next_key("2026").unwrap(), "2027");
        assert!(Granularity::Day.span("2026-1-5").is_none());
        assert!(Granularity::Year.span("20261").is_none());
        let buckets = iter_buckets(Granularity::Month, "2026-11", "2027-02").unwrap();
        assert_eq!(buckets, vec!["2026-11", "2026-12", "2027-01", "2027-02"]);
        // 周三到下周一：先规范成桶键
        assert_eq!(
            iter_buckets(Granularity::Week, "2026-12-09", "2026-12-14")
                .unwrap()
                .len(),
            2
        );
        assert!(iter_buckets(Granularity::Day, "2026-12-10", "2026-12-01").is_err());
        assert!(iter_buckets(Granularity::Day, "2026-12-10", "202x-12-01").is_err());
    }

    #[test]
    fn agg_whitelist() {
        assert!(AggFn::Sum.applies_to(FieldType::Number));
        assert!(AggFn::Sum.applies_to(FieldType::AutoNumber));
        assert!(!AggFn::Sum.applies_to(FieldType::SingleLineText));
        assert!(AggFn::Latest.applies_to(FieldType::UpdatedAt));
        assert!(!AggFn::Checked.applies_to(FieldType::Number));
        assert!(AggFn::Count.applies_to(FieldType::MultiSelect));
        assert_eq!(
            serde_json::to_value(AggFn::Unchecked).unwrap(),
            json!("unchecked")
        );
    }

    /// P4-1 的白名单与 SQL 形状；数值由 PostgreSQL 算，固定向量见 mt-db 的 P4-2 与前端 groupStats 的单测。
    #[test]
    fn p4_median_stddev_range_whitelist_and_sql() {
        for f in [AggFn::Median, AggFn::StdDev, AggFn::Range] {
            assert!(f.applies_to(FieldType::Number), "{f:?}");
            assert!(f.applies_to(FieldType::AutoNumber), "{f:?}");
            assert!(!f.applies_to(FieldType::SingleLineText), "{f:?}");
            assert!(!f.applies_to(FieldType::Link), "{f:?}");
            assert!(!f.empty_is_zero(), "{f:?} 空集是 null");
        }
        assert_eq!(
            serde_json::to_value(AggFn::Median).unwrap(),
            json!("median")
        );
        assert_eq!(
            serde_json::to_value(AggFn::StdDev).unwrap(),
            json!("std_dev")
        );
        assert_eq!(serde_json::to_value(AggFn::Range).unwrap(), json!("range"));
        assert_eq!(
            serde_json::from_value::<AggFn>(json!("std_dev")).unwrap(),
            AggFn::StdDev
        );

        // 数字公式、数字汇总按结果类型开放；文本公式、values 汇总、关联不行。
        let mut fields = schema().fields;
        fields.push(formula_field(
            9,
            "ffnum",
            crate::formula::FormulaType::Number,
        ));
        fields.push(formula_field(
            10,
            "fftxt",
            crate::formula::FormulaType::Text,
        ));
        fields.push(rollup_field(11, "rsum", crate::field::RollupAgg::Sum));
        fields.push(rollup_field(12, "rvals", crate::field::RollupAgg::Values));
        fields.push(field(13, "lnk", FieldType::Link));
        let s = TableSchema::new(Uuid::nil(), fields);
        for f in [AggFn::Median, AggFn::StdDev, AggFn::Range] {
            for ok in [3, 9, 11] {
                assert!(f.applies_to_field(&s.fields[ok - 1]), "{f:?} f{ok}");
            }
            for bad in [10, 12, 13] {
                assert!(!f.applies_to_field(&s.fields[bad - 1]), "{f:?} f{bad}");
            }
        }
        let e = validate_aggregate(
            &s,
            &Aggregate {
                field_id: id(13),
                func: AggFn::Median,
            },
            "aggregates",
        )
        .unwrap_err();
        assert_eq!(e.message, "aggregates.fn：median 不能用于 f13 类型的字段");
        assert_eq!(e.details.unwrap()["field"], json!("aggregates.fn"));

        let f = s.get(id(3)).unwrap();
        assert_eq!(
            agg_sql(f, AggFn::Median),
            "(percentile_cont(0.5) WITHIN GROUP (ORDER BY (r.data->>'ccc')::numeric))::text"
        );
        assert_eq!(
            agg_sql(f, AggFn::StdDev),
            "stddev_pop((r.data->>'ccc')::numeric)::text"
        );
        assert_eq!(
            agg_sql(f, AggFn::Range),
            "(MAX((r.data->>'ccc')::numeric) - MIN((r.data->>'ccc')::numeric))::text"
        );
        assert_eq!(parse_agg(AggFn::Median, Some("2.5")), Some(json!(2.5)));
        assert_eq!(
            parse_agg(AggFn::StdDev, Some("1.118033988749895")),
            Some(json!(1.118033988749895))
        );
        assert_eq!(parse_agg(AggFn::Range, Some("0")), Some(json!(0)));
        assert_eq!(parse_agg(AggFn::Median, None), None);
    }

    #[test]
    fn button_cannot_group() {
        let s = TableSchema::new(Uuid::nil(), vec![field(9, "fbtn", FieldType::Button)]);
        let e = validate_group_by(
            &s,
            &GroupBy {
                order: None,
                field_id: id(9),
                granularity: None,
            },
        )
        .unwrap_err();
        assert!(e.message.contains("没有可分组的值"), "{}", e.message);
        assert_eq!(
            e.details
                .as_ref()
                .and_then(|d| d.get("field"))
                .and_then(Value::as_str),
            Some("groupBy.fieldId")
        );
    }

    #[test]
    fn validates_fields_and_ops() {
        let s = schema();
        assert!(
            validate_group_by(
                &s,
                &GroupBy {
                    order: None,
                    field_id: id(2),
                    granularity: None
                }
            )
            .is_ok()
        );
        assert!(
            validate_group_by(
                &s,
                &GroupBy {
                    order: None,
                    field_id: id(3),
                    granularity: Some(Granularity::Month)
                }
            )
            .is_err()
        );
        assert!(
            validate_group_by(
                &s,
                &GroupBy {
                    order: None,
                    field_id: id(6),
                    granularity: Some(Granularity::Month)
                }
            )
            .is_ok()
        );
        let e = validate_aggregate(
            &s,
            &Aggregate {
                field_id: id(1),
                func: AggFn::Sum,
            },
            "aggregates",
        )
        .unwrap_err();
        assert_eq!(e.details.unwrap()["field"], json!("aggregates.fn"));
        assert!(
            validate_aggregate(
                &s,
                &Aggregate {
                    field_id: id(3),
                    func: AggFn::Avg
                },
                "aggregates"
            )
            .is_ok()
        );
    }

    #[test]
    fn stats_sql_shape() {
        let s = schema();
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let ctx = QueryCtx {
            now: crate::time::now_ms(),
            tz,
        };
        // 不分组
        let c = compile_stats(
            &s,
            &[],
            &[Aggregate {
                field_id: id(3),
                func: AggFn::Sum,
            }],
            None,
            &ctx,
            SelectSql::default(),
        )
        .unwrap();
        assert!(c.sql.contains("COUNT(*)::text AS cnt"));
        assert!(
            c.sql
                .contains("COALESCE(SUM((r.data->>'ccc')::numeric), 0)::text AS a0")
        );
        assert!(!c.sql.contains("GROUP BY"));
        // 按多选分组 + 筛选
        let mut q = SelectSql::default();
        let gk = group_key_sql(s.get(id(5)).unwrap(), None, tz, &mut q);
        assert!(gk.lateral.is_some());
        let filter = FilterGroup {
            conj: Conj::And,
            children: vec![FilterNode::Rule(FilterRule {
                field_id: id(1).to_string(),
                op: FilterOp::IsNotEmpty,
                value: None,
                value2: None,
            })],
        };
        let c = compile_stats(&s, &[gk], &[], Some(&filter), &ctx, q).unwrap();
        assert!(c.sql.contains("LEFT JOIN LATERAL"));
        assert!(c.sql.contains("GROUP BY m0.val"));
        assert!(c.sql.contains("array_position($"));
        assert!(c.sql.contains(" IS NOT NULL"));
        // 日期时间按月：时区是绑定参数
        let mut q = SelectSql::default();
        let gk = group_key_sql(s.get(id(6)).unwrap(), Some(Granularity::Month), tz, &mut q);
        let c = compile_stats(&s, std::slice::from_ref(&gk), &[], None, &ctx, q).unwrap();
        // 时区是 $1，表 id 排在它后面：编号必须与绑定顺序一致
        assert!(c.sql.contains("AT TIME ZONE $1"));
        assert!(c.sql.contains("r.table_id = $2::uuid"));
        assert_eq!(c.params.len(), 2);
        assert!(gk.raw.contains("AT TIME ZONE $1"));
        assert!(
            gk.raw.ends_with(
                "to_char(((NULLIF(r.data->>'fff', ''))::timestamptz AT TIME ZONE $1), 'YYYY-MM')"
            ) || gk.raw.contains("'YYYY-MM'")
        );
        // 复选框：已勾选在前
        let f = s.get(id(4)).unwrap();
        let k = group_key_expr(KeyKind::Checkbox, "x", f);
        assert_eq!(k.dir, query::Direction::Desc);
    }

    #[test]
    fn drill_filters() {
        let s = schema();
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let sel = s.get(id(2)).unwrap();
        let r = drill_filter(sel, KeyKind::Choice, None, Some("aaaa1111"), tz).unwrap();
        assert_eq!(
            (r.op, r.value.clone()),
            (FilterOp::Eq, Some(json!("aaaa1111")))
        );
        let r = drill_filter(sel, KeyKind::Choice, None, None, tz).unwrap();
        assert_eq!(r.op, FilterOp::IsEmpty);
        let multi = s.get(id(5)).unwrap();
        assert_eq!(
            drill_filter(multi, KeyKind::Choice, None, Some("bbbb2222"), tz)
                .unwrap()
                .op,
            FilterOp::Contains
        );
        let chk = s.get(id(4)).unwrap();
        assert_eq!(
            drill_filter(chk, KeyKind::Checkbox, None, Some("false"), tz)
                .unwrap()
                .op,
            FilterOp::IsNotChecked
        );
        let num = s.get(id(3)).unwrap();
        assert_eq!(
            drill_filter(num, KeyKind::Number, None, Some("12.5"), tz)
                .unwrap()
                .value,
            Some(json!(12.5))
        );
        // 月桶 → 上海时区下月初 / 月末的 UTC 时刻
        let dt = s.get(id(6)).unwrap();
        let r = drill_filter(
            dt,
            KeyKind::Text,
            Some(Granularity::Month),
            Some("2026-12"),
            tz,
        )
        .unwrap();
        assert_eq!(r.op, FilterOp::IsBetween);
        assert_eq!(r.value, Some(json!("2026-11-30T16:00:00.000Z")));
        assert_eq!(r.value2, Some(json!("2026-12-31T15:59:59.999Z")));
        // 日期字段的月桶就是两个日期
        let d = s.get(id(8)).unwrap();
        let r = drill_filter(
            d,
            KeyKind::Text,
            Some(Granularity::Month),
            Some("2026-12"),
            tz,
        )
        .unwrap();
        assert_eq!(
            (r.value, r.value2),
            (Some(json!("2026-12-01")), Some(json!("2026-12-31")))
        );
    }

    #[test]
    fn values_from_text() {
        assert_eq!(parse_agg(AggFn::Count, Some("12")), Some(json!(12)));
        assert_eq!(parse_agg(AggFn::Avg, Some("12.50")), Some(json!(12.5)));
        assert_eq!(parse_agg(AggFn::Avg, Some("")), None);
        assert_eq!(parse_agg(AggFn::Latest, None), None);
        assert_eq!(
            parse_agg(AggFn::Latest, Some("2026-12-10")),
            Some(json!("2026-12-10"))
        );
        assert_eq!(group_value(KeyKind::Number, Some("3")), json!(3.0));
        assert_eq!(group_value(KeyKind::Checkbox, Some("true")), json!(true));
        assert_eq!(group_value(KeyKind::Text, None), Value::Null);
    }

    /// 前端把分组统一写成数组（GridArea 发的是 [{ fieldId }]）：
    /// 三种写法都要落到同一个 GroupBy，且多于一层要明确报错，不能静默只取第一项。
    #[test]
    fn group_by_accepts_id_object_and_array() {
        let raw = r#""11111111-1111-1111-1111-111111111111""#;
        let as_id: GroupByParam = serde_json::from_str(raw).unwrap();
        let as_obj: GroupByParam =
            serde_json::from_str(r#"{"fieldId":"11111111-1111-1111-1111-111111111111"}"#).unwrap();
        let as_arr: GroupByParam = serde_json::from_str(
            r#"[{"fieldId":"11111111-1111-1111-1111-111111111111","granularity":"month"}]"#,
        )
        .unwrap();
        assert_eq!(as_id, as_obj);
        assert_eq!(as_id.as_ref().unwrap().field_id, as_obj.0.unwrap().field_id);
        assert_eq!(
            as_arr.as_ref().unwrap().granularity,
            Some(Granularity::Month)
        );
        // [] 就是「不分组」
        let empty: GroupByParam = serde_json::from_str("[]").unwrap();
        assert!(empty.as_ref().is_none());
        // 两层：报错，别猜用户要哪层
        let err = serde_json::from_str::<GroupByParam>(
            r#"["11111111-1111-1111-1111-111111111111","22222222-2222-2222-2222-222222222222"]"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("一层"), "{err}");
        // 不是 id 也不是对象
        assert!(serde_json::from_str::<GroupByParam>("5").is_err());
    }
}
