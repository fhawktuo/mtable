//! `is_within` 的「未来 / 过去 N 天」（设计 09 #q1）：`{"kind":"next_days","n":3}` / `{"kind":"past_days","n":3}`。
//!
//! 与旧的 11 个桶名（`DateBucket`）并存，都按请求方时区划日界、返回 `[起, 止)` 两个 UTC 时刻：
//! - next_days：[明天零点, 今天 + n + 1 天零点)
//! - past_days：[今天 − n 天零点, 今天零点)
//!
//! 两者默认都不含今天。自然日不一定是 24 小时（夏令时），所以边界一律取本地零点，不能用 n × 24h。
//! 仪表盘的相对区间（`dashboard_filter`，有 includeToday 语义）与自动化「恰好提前 N 天」（RelativeDate）
//! 是另外两套合同，不走这里。

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::Value;

use crate::query::{DateBucket, add_days, local_midnight, sub_days};

/// n 的上限（与仪表盘相对区间 count 的上限一致）。
pub const MAX_DAYS: u32 = 1000;

/// 共享样本：与前端 vitest（web/src/shared/within.test.ts）读同一文件，两侧的区间计算必须同时通过。
pub const SAMPLES: &str = include_str!("within_samples.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaysKind {
    /// 未来 N 天：[明天零点, 今天 + n + 1 天零点)
    Next,
    /// 过去 N 天：[今天 − n 天零点, 今天零点)
    Past,
}

impl DaysKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "next_days" => Some(Self::Next),
            "past_days" => Some(Self::Past),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Next => "next_days",
            Self::Past => "past_days",
        }
    }
}

/// 未来 / 过去 N 天：n 是 1..=[`MAX_DAYS`] 的整数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaysRange {
    pub kind: DaysKind,
    pub n: u32,
}

impl DaysRange {
    /// n 不在 1..=MAX_DAYS 时说明原因。
    pub fn new(kind: DaysKind, n: u32) -> Result<Self, String> {
        if n == 0 {
            return Err(format!(
                "n 至少为 1：{} 不含今天，n 为 0 就是空区间",
                match kind {
                    DaysKind::Next => "未来 N 天",
                    DaysKind::Past => "过去 N 天",
                }
            ));
        }
        if n > MAX_DAYS {
            return Err(format!("n 不能超过 {MAX_DAYS}"));
        }
        Ok(Self { kind, n })
    }

    /// [起, 止) 两个 UTC 时刻，按 given 时区划日界。
    pub fn range(self, now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
        let today = now.with_timezone(&tz).date_naive();
        let n = u64::from(self.n);
        let (start, end) = match self.kind {
            DaysKind::Next => (add_days(today, 1), add_days(today, n + 1)),
            DaysKind::Past => (sub_days(today, n), today),
        };
        (local_midnight(start, tz), local_midnight(end, tz))
    }
}

/// `is_within` 的取值：桶名或 N 天对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithinValue {
    Bucket(DateBucket),
    Days(DaysRange),
}

/// 解析失败的落点：`field` 拼在 `filter.is_within.` 后面做 `details.field`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithinError {
    pub field: &'static str,
    pub reason: String,
}

fn err(field: &'static str, reason: impl Into<String>) -> WithinError {
    WithinError {
        field,
        reason: reason.into(),
    }
}

const BUCKET_NAMES: &str = "today / yesterday / tomorrow / this_week / last_week / next_week / this_month / last_month / next_month / this_year / last_year";
const KIND_HELP: &str = "kind 应为 next_days（未来 N 天）或 past_days（过去 N 天）";
const N_HELP: &str = "n 应为 1–1000 的整数（天数）";

impl WithinValue {
    /// 从 JSON 值解析：字符串 = 桶名；对象 = `{kind, n}`（多余的键忽略；值为 null 的键等于没带）。
    pub fn from_value(v: &Value) -> Result<Self, WithinError> {
        match v {
            Value::String(_) => serde_json::from_value::<DateBucket>(v.clone())
                .map(Self::Bucket)
                .map_err(|_| {
                    err(
                        "value",
                        format!("区间名不认识：可用 {BUCKET_NAMES}，或 {{\"kind\":\"next_days\"|\"past_days\",\"n\":1–1000}}"),
                    )
                }),
            Value::Object(m) => {
                let kind = match m.get("kind") {
                    None | Some(Value::Null) => return Err(err("value.kind", format!("缺少 kind；{KIND_HELP}"))),
                    Some(Value::String(s)) => {
                        DaysKind::parse(s).ok_or_else(|| err("value.kind", KIND_HELP))?
                    }
                    Some(_) => return Err(err("value.kind", KIND_HELP)),
                };
                let n = match m.get("n") {
                    None | Some(Value::Null) => return Err(err("value.n", format!("缺少 n；{N_HELP}"))),
                    Some(Value::Number(num)) => match num.as_u64() {
                        // 负数、小数不是整数天数
                        None => return Err(err("value.n", N_HELP)),
                        // 放得下 u64 但放不下 u32 的由 new() 报上限
                        Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
                    },
                    Some(_) => return Err(err("value.n", N_HELP)),
                };
                DaysRange::new(kind, n)
                    .map(Self::Days)
                    .map_err(|reason| err("value.n", reason))
            }
            _ => Err(err(
                "value",
                "应为区间名（如 today）或 {\"kind\":\"next_days\",\"n\":3} 对象",
            )),
        }
    }

    /// [起, 止) 两个 UTC 时刻，按 given 时区划日界。
    pub fn range(self, now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
        match self {
            Self::Bucket(b) => b.range(now, tz),
            Self::Days(d) => d.range(now, tz),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time;

    /// 样本里的一条：now / timeZone / value → [start, end)，外加命中与不命中的值。
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RangeCase {
        name: String,
        now: String,
        time_zone: String,
        value: Value,
        start: String,
        end: String,
        #[serde(default)]
        start_date: Option<String>,
        #[serde(default)]
        end_date: Option<String>,
        #[serde(default)]
        hits: Vec<Option<String>>,
        #[serde(default)]
        misses: Vec<Option<String>>,
    }

    #[derive(serde::Deserialize)]
    struct InvalidCase {
        name: String,
        value: Value,
        field: String,
    }

    #[derive(serde::Deserialize)]
    struct Samples {
        ranges: Vec<RangeCase>,
        invalid: Vec<InvalidCase>,
    }

    fn samples() -> Samples {
        serde_json::from_str(SAMPLES).expect("样本 JSON 合法")
    }

    /// 一条值（日期 / 时间戳 / null）是否落在区间里：日期列按日比（本地日的零点到次日零点），
    /// 时间戳按时刻比。这正是 query.rs 里 date_rule / ts_rule 两条 SQL 的语义。
    fn hits(value: Option<&str>, start: DateTime<Utc>, end: DateTime<Utc>, tz: Tz) -> bool {
        let Some(v) = value else {
            return false;
        };
        match time::parse_date(v) {
            Some(day) => {
                let from = local_midnight(day, tz);
                let to = local_midnight(add_days(day, 1), tz);
                from >= start && to <= end
            }
            None => match time::parse(v) {
                Some(t) => t >= start && t < end,
                None => panic!("样本里的值既不是日期也不是时间戳：{v}"),
            },
        }
    }

    /// Q1-1：服务端与前端读同一份样本——区间端点、起止本地日、命中 / 不命中。
    #[test]
    fn q1_1_shared_samples_ranges_and_hits() {
        let s = samples();
        assert!(s.ranges.len() >= 14, "样本被删少了");
        for c in &s.ranges {
            let now = time::parse(&c.now).expect("now 是 UTC 时间戳");
            let tz: Tz = c.time_zone.parse().expect("时区名合法");
            let v =
                WithinValue::from_value(&c.value).unwrap_or_else(|e| panic!("{}：{e:?}", c.name));
            let (start, end) = v.range(now, tz);
            assert_eq!(time::fmt(start), c.start, "{}：起点", c.name);
            assert_eq!(time::fmt(end), c.end, "{}：终点", c.name);
            assert!(start < end, "{}：区间非空", c.name);
            // 给人看的起止日：起点所在的本地日、终点前一毫秒所在的本地日
            if let (Some(sd), Some(ed)) = (&c.start_date, &c.end_date) {
                assert_eq!(
                    start.with_timezone(&tz).date_naive().to_string(),
                    *sd,
                    "{}：startDate",
                    c.name
                );
                assert_eq!(
                    (end - chrono::Duration::milliseconds(1))
                        .with_timezone(&tz)
                        .date_naive()
                        .to_string(),
                    *ed,
                    "{}：endDate",
                    c.name
                );
            }
            for h in &c.hits {
                assert!(
                    hits(h.as_deref(), start, end, tz),
                    "{}：应命中 {h:?}",
                    c.name
                );
            }
            for m in &c.misses {
                assert!(
                    !hits(m.as_deref(), start, end, tz),
                    "{}：不该命中 {m:?}",
                    c.name
                );
            }
        }
    }

    /// Q1-2：输入校验——0 / 负数 / 小数 / 超上限 / 缺键 / 类型不对，落点都在 value 路径上。
    #[test]
    fn q1_2_shared_samples_invalid_values() {
        let s = samples();
        assert!(s.invalid.len() >= 16, "样本被删少了");
        for c in &s.invalid {
            let e = WithinValue::from_value(&c.value)
                .map(|v| panic!("{}：应被拒，却解析成 {v:?}", c.name))
                .unwrap_err();
            assert_eq!(e.field, c.field, "{}：落点", c.name);
            assert!(!e.reason.is_empty(), "{}：要带原因", c.name);
            // 原值不回显（与 F3 的口径一致）：只查字符串值，数字 3 之类没法查
            if let Value::String(raw) = &c.value {
                assert!(
                    !e.reason.contains(raw.as_str()),
                    "{}：原因不该回显原值",
                    c.name
                );
            }
        }
    }

    /// 自然日不是 24 小时：纽约春令时周末未来 2 天 = 47 小时、冬令时 = 49 小时；
    /// 若按 n × 24h 算会差一小时。
    #[test]
    fn dst_days_are_not_24_hours() {
        let now = time::parse("2026-03-06T17:00:00.000Z").unwrap();
        let (a, b) = DaysRange::new(DaysKind::Next, 2)
            .unwrap()
            .range(now, Tz::America__New_York);
        assert_eq!((b - a).num_hours(), 47);
        let now = time::parse("2026-10-31T15:00:00.000Z").unwrap();
        let (a, b) = DaysRange::new(DaysKind::Next, 2)
            .unwrap()
            .range(now, Tz::America__New_York);
        assert_eq!((b - a).num_hours(), 49);
    }

    /// 默认不含今天；n = 1 是最近的一天；now 在一天里的任何时刻都不影响结果。
    #[test]
    fn days_exclude_today_whatever_the_time_of_day() {
        let tz = Tz::Asia__Shanghai;
        let morning = time::parse("2026-12-30T00:00:00.000Z").unwrap();
        let night = time::parse("2026-12-30T15:59:59.999Z").unwrap();
        let next = DaysRange::new(DaysKind::Next, 1).unwrap();
        let past = DaysRange::new(DaysKind::Past, 1).unwrap();
        assert_eq!(next.range(morning, tz), next.range(night, tz));
        assert_eq!(past.range(morning, tz), past.range(night, tz));
        let (a, b) = next.range(night, tz);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2026-12-30T16:00:00.000Z".into(),
                "2026-12-31T16:00:00.000Z".into()
            )
        );
        let (a, b) = past.range(night, tz);
        assert_eq!(
            (time::fmt(a), time::fmt(b)),
            (
                "2026-12-28T16:00:00.000Z".into(),
                "2026-12-29T16:00:00.000Z".into()
            )
        );
    }

    /// 审查尾项：零点不存在 / 出现两次的时区，本地零点与服务端前端两边同一口径——
    /// 圣地亚哥 2026-09-06 00:00 不存在（直接跳到 01:00），按切换前偏移解释落在切换瞬间；
    /// 哈瓦那 2026-11-01 00:00 出现两次（01:00 -04 拨回 00:00 -05），取早的一次（夏令时的那次）；
    /// 特罗尔站 2026-10-25 的回拨是 2 小时（03:00 +02 → 01:00 +00），零点本身只出现一次、落在前一天 22:00Z，
    /// 前端 zonedWallClockToMs 要有 2 小时的步长才能把 01:30 这种折叠中的时间取到早的那次。
    #[test]
    fn local_midnight_handles_gap_and_ambiguous_midnights() {
        use crate::query::local_midnight;
        let day = |y: i32, m: u32, d: u32| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let santiago: Tz = "America/Santiago".parse().unwrap();
        assert_eq!(
            time::fmt(local_midnight(day(2026, 9, 6), santiago)),
            "2026-09-06T04:00:00.000Z",
            "不存在的零点 = 切换瞬间（当地 01:00，-03）"
        );
        assert_eq!(
            time::fmt(local_midnight(day(2026, 4, 5), santiago)),
            "2026-04-05T04:00:00.000Z",
            "夏令时结束那天（00:00 -03 拨回 23:00 -04）零点只出现一次，是冬令时的那次"
        );
        assert_eq!(
            time::fmt(local_midnight(day(2026, 4, 6), santiago)),
            "2026-04-06T04:00:00.000Z",
            "冬令时零点照常（-04）"
        );
        use chrono::TimeZone;
        let havana: Tz = "America/Havana".parse().unwrap();
        let wall = day(2026, 11, 1).and_hms_opt(0, 0, 0).unwrap();
        let early = havana.from_local_datetime(&wall).earliest().unwrap();
        let late = havana.from_local_datetime(&wall).latest().unwrap();
        assert_ne!(
            early, late,
            "这个零点要真的出现两次，earliest() 分支才算被覆盖"
        );
        assert_eq!(
            (early.with_timezone(&Utc), late.with_timezone(&Utc)),
            (
                "2026-11-01T04:00:00Z".parse::<DateTime<Utc>>().unwrap(),
                "2026-11-01T05:00:00Z".parse::<DateTime<Utc>>().unwrap(),
            )
        );
        assert_eq!(
            time::fmt(local_midnight(day(2026, 11, 1), havana)),
            "2026-11-01T04:00:00.000Z",
            "出现两次的零点取早的一次（-04）"
        );
        let troll: Tz = "Antarctica/Troll".parse().unwrap();
        assert_eq!(
            time::fmt(local_midnight(day(2026, 10, 25), troll)),
            "2026-10-24T22:00:00.000Z",
            "+02 的零点在前一天 22:00Z；回拨 2 小时折叠的是 01:00–03:00，不含零点"
        );
    }

    #[test]
    fn limits_and_parsing() {
        assert!(DaysRange::new(DaysKind::Next, 1).is_ok());
        assert!(DaysRange::new(DaysKind::Next, MAX_DAYS).is_ok());
        assert!(DaysRange::new(DaysKind::Next, 0).is_err());
        assert!(DaysRange::new(DaysKind::Past, MAX_DAYS + 1).is_err());
        // 多余的键忽略；旧的字符串桶照旧
        let v = WithinValue::from_value(
            &serde_json::json!({"kind": "past_days", "n": 7, "note": "多余"}),
        )
        .unwrap();
        assert_eq!(
            v,
            WithinValue::Days(DaysRange {
                kind: DaysKind::Past,
                n: 7
            })
        );
        assert_eq!(
            WithinValue::from_value(&serde_json::json!("next_month")).unwrap(),
            WithinValue::Bucket(DateBucket::NextMonth)
        );
    }
}
