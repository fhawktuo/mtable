//! 仪表盘筛选的配置与日期区间。查看者的临时值独立于保存的默认值。
use std::collections::BTreeMap;

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::invalid;
use crate::query::DateBucket;
use crate::stats::Granularity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterKind {
    Date,
    Select,
    TimeGrain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum AppliesTo {
    #[default]
    All,
    Some {
        #[serde(rename = "widgetIds")]
        widget_ids: Vec<Uuid>,
    },
}

impl AppliesTo {
    pub fn includes(&self, id: Uuid) -> bool {
        match self {
            Self::All => true,
            Self::Some { widget_ids } => widget_ids.contains(&id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFilter {
    pub id: Uuid,
    pub dashboard_id: Uuid,
    pub label: String,
    pub kind: FilterKind,
    pub bindings: BTreeMap<Uuid, Uuid>,
    pub value: Option<Value>,
    pub options: Option<Vec<Value>>,
    pub applies_to: AppliesTo,
    pub parent_id: Option<Uuid>,
    pub required: bool,
    pub position: i64,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterInput {
    pub label: String,
    pub kind: FilterKind,
    #[serde(default)]
    pub bindings: BTreeMap<Uuid, Uuid>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub options: Option<Vec<Value>>,
    #[serde(default)]
    pub applies_to: AppliesTo,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterPatch {
    pub label: Option<String>,
    pub kind: Option<FilterKind>,
    pub bindings: Option<BTreeMap<Uuid, Uuid>>,
    #[serde(default)]
    pub value: crate::query::Maybe<Value>,
    #[serde(default)]
    pub options: crate::query::Maybe<Vec<Value>>,
    pub applies_to: Option<AppliesTo>,
    #[serde(default)]
    pub parent_id: crate::query::Maybe<Uuid>,
    pub required: Option<bool>,
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Last,
    Next,
    This,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Unit {
    Day,
    Week,
    WeekCalendar,
    Month,
    MonthCalendar,
    Year,
    YearCalendar,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Anchor {
    #[default]
    Today,
    LastDateInData,
    FirstDateInData,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum DateValue {
    Preset {
        preset: DateBucket,
        /// 按周期翻页的偏移量：本期 0、上期 -1。只有自然周期预设（本周 / 上周 / 本月 / …）可用。
        #[serde(default)]
        offset: Option<i32>,
    },
    Range {
        from: NaiveDate,
        to: NaiveDate,
    },
    Relative {
        direction: Direction,
        count: u32,
        unit: Unit,
        #[serde(default)]
        anchor: Anchor,
        #[serde(default, rename = "includeToday")]
        include_today: bool,
        /// 按周期翻页的偏移量：只有「本 + 自然周 / 自然月 / 自然年」可用。
        #[serde(default)]
        offset: Option<i32>,
    },
}

/// 翻页偏移量的绝对值上限（约十年）。
pub const MAX_PERIOD_OFFSET: i32 = 120;

impl DateValue {
    /// 请求里带的翻页偏移量；Range 不带。
    fn raw_offset(&self) -> Option<i32> {
        match self {
            DateValue::Preset { offset, .. } | DateValue::Relative { offset, .. } => *offset,
            DateValue::Range { .. } => None,
        }
    }

    /// 可翻页的自然周期：(单位, 预设自带的基准偏移，上月为 -1)。非周期值返回 None。
    fn period(&self) -> Option<(Unit, i32)> {
        match self {
            DateValue::Preset { preset, .. } => match preset {
                DateBucket::ThisWeek => Some((Unit::Week, 0)),
                DateBucket::LastWeek => Some((Unit::Week, -1)),
                DateBucket::NextWeek => Some((Unit::Week, 1)),
                DateBucket::ThisMonth => Some((Unit::Month, 0)),
                DateBucket::LastMonth => Some((Unit::Month, -1)),
                DateBucket::NextMonth => Some((Unit::Month, 1)),
                DateBucket::ThisYear => Some((Unit::Year, 0)),
                DateBucket::LastYear => Some((Unit::Year, -1)),
                _ => None,
            },
            DateValue::Relative {
                direction: Direction::This,
                unit,
                ..
            } if matches!(unit, Unit::Week | Unit::Month | Unit::Year) => Some((*unit, 0)),
            DateValue::Relative { .. } | DateValue::Range { .. } => None,
        }
    }

    /// 翻页后的整周期偏移 (单位, 基准 + offset)。没翻页返回 None；
    /// 超出上限或翻的不是自然周期 → VALIDATION_FAILED。
    fn period_shift(&self) -> Result<Option<(Unit, i32)>, AppError> {
        let offset = self.raw_offset().unwrap_or(0);
        if offset == 0 {
            return Ok(None);
        }
        if offset.unsigned_abs() > MAX_PERIOD_OFFSET as u32 {
            return Err(invalid(
                "value",
                format!("周期偏移不能超过 ±{MAX_PERIOD_OFFSET}"),
            ));
        }
        let (unit, base) = self
            .period()
            .ok_or_else(|| invalid("value", "只有本周 / 本月 / 本年这类自然周期可以按周期翻页"))?;
        Ok(Some((unit, base + offset)))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectValue {
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrainValue {
    pub grain: Granularity,
}

pub fn validate_value(kind: FilterKind, value: Option<&Value>) -> Result<(), AppError> {
    let Some(v) = value.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let bad = || invalid("value", "筛选值格式不正确");
    match kind {
        FilterKind::Date => {
            let date: DateValue = serde_json::from_value(v.clone()).map_err(|_| bad())?;
            date.period_shift()?;
            match date {
                DateValue::Range { from, to } if from > to => return Err(bad()),
                DateValue::Relative {
                    direction, count, ..
                } if count == 0 || count > 1000 || (direction == Direction::This && count != 1) => {
                    return Err(bad());
                }
                _ => {}
            }
        }
        FilterKind::Select => {
            let v: SelectValue = serde_json::from_value(v.clone()).map_err(|_| bad())?;
            if v.values.len() > 500 || v.values.iter().any(|s| s.is_empty() || s.len() > 100) {
                return Err(bad());
            }
        }
        FilterKind::TimeGrain => {
            serde_json::from_value::<GrainValue>(v.clone()).map_err(|_| bad())?;
        }
    }
    Ok(())
}

/// 配置了选项时，查看态只接受其中的值。选项字段可以多选。
pub fn value_allowed(kind: FilterKind, options: Option<&[Value]>, value: &Value) -> bool {
    let Some(options) = options else { return true };
    if value.is_null() {
        return true;
    }
    // 翻页只改查看者的会话值：比较时忽略 offset，否则翻到上月的值会被判成「不在选项里」。
    let plain = |v: &Value| {
        let mut v = v.clone();
        if let Some(obj) = v.as_object_mut() {
            obj.remove("offset");
        }
        v
    };
    if kind == FilterKind::Select {
        return value["values"].as_array().is_some_and(|values| {
            values.iter().all(|id| {
                options.iter().any(|option| {
                    option["values"]
                        .as_array()
                        .is_some_and(|ids| ids.contains(id))
                })
            })
        });
    }
    let plain_value = plain(value);
    options.iter().any(|option| plain(option) == plain_value)
}

pub fn validate_options(
    kind: FilterKind,
    options: Option<&[Value]>,
    value: Option<&Value>,
) -> Result<(), AppError> {
    let Some(options) = options else {
        return Ok(());
    };
    let bad = || invalid("options", "筛选选项格式不正确或默认值不在选项中");
    if options.is_empty() || options.len() > 500 {
        return Err(bad());
    }
    for (i, option) in options.iter().enumerate() {
        if option.is_null() || options[..i].contains(option) {
            return Err(bad());
        }
        validate_value(kind, Some(option)).map_err(|_| bad())?;
        if kind == FilterKind::Select
            && !option["values"]
                .as_array()
                .is_some_and(|ids| ids.len() == 1)
        {
            return Err(bad());
        }
    }
    if value.is_some_and(|v| !value_allowed(kind, Some(options), v)) {
        return Err(bad());
    }
    Ok(())
}

pub fn binding_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::FilterBindingInvalid, message)
}

pub fn parent_error() -> AppError {
    AppError::new(
        ErrorCode::FilterParentUnsupported,
        "级联限同仪表盘共享绑定表的选项控件，最多三级，不可循环，删除前须解除子控件绑定",
    )
}

fn shift(d: NaiveDate, n: i32, unit: Unit) -> Option<NaiveDate> {
    let amount = n.unsigned_abs();
    let days = match unit {
        Unit::Day => Some(amount),
        Unit::Week | Unit::WeekCalendar => amount.checked_mul(7),
        _ => None,
    };
    if let Some(days) = days {
        return if n < 0 {
            d.checked_sub_days(Days::new(u64::from(days)))
        } else {
            d.checked_add_days(Days::new(u64::from(days)))
        };
    }
    let months = match unit {
        Unit::Month | Unit::MonthCalendar => amount,
        Unit::Year | Unit::YearCalendar => amount.checked_mul(12)?,
        _ => return None,
    };
    if n < 0 {
        d.checked_sub_months(Months::new(months))
    } else {
        d.checked_add_months(Months::new(months))
    }
}

fn floor(d: NaiveDate, unit: Unit) -> Option<NaiveDate> {
    match unit {
        Unit::Week => d.checked_sub_days(Days::new(u64::from(d.weekday().num_days_from_monday()))),
        Unit::Month | Unit::MonthCalendar => d.with_day(1),
        Unit::Year | Unit::YearCalendar => NaiveDate::from_ymd_opt(d.year(), 1, 1),
        _ => Some(d),
    }
}

/// 返回闭区间，锚点为请求时区中的自然日。
pub fn date_range(
    value: &DateValue,
    anchor: NaiveDate,
    now: chrono::DateTime<chrono::Utc>,
    tz: chrono_tz::Tz,
) -> Result<(NaiveDate, NaiveDate), AppError> {
    let bad = || invalid("value", "日期范围超出支持范围");
    let prev = |d: NaiveDate| d.checked_sub_days(Days::new(1)).ok_or_else(bad);
    // 按周期翻页：先对齐到锚点所在的自然周期，再整体平移若干个周期
    if let Some((unit, by)) = value.period_shift()? {
        let first = shift(floor(anchor, unit).ok_or_else(bad)?, by, unit).ok_or_else(bad)?;
        let end = shift(first, 1, unit).ok_or_else(bad)?;
        return Ok((first, prev(end)?));
    }
    match *value {
        DateValue::Preset { preset, .. } => {
            let (start, end) = preset.range(now, tz);
            Ok((
                start.with_timezone(&tz).date_naive(),
                prev(end.with_timezone(&tz).date_naive())?,
            ))
        }
        DateValue::Range { from, to } => Ok((from, to)),
        DateValue::Relative {
            direction,
            count,
            unit,
            include_today,
            ..
        } => {
            let n = i32::try_from(count).map_err(|_| bad())?;
            if direction == Direction::This {
                let first = floor(anchor, unit).ok_or_else(bad)?;
                return Ok((first, prev(shift(first, 1, unit).ok_or_else(bad)?)?));
            }
            let start = if direction == Direction::Last {
                shift(anchor, -n, unit).ok_or_else(bad)?
            } else {
                anchor
            };
            let end = if direction == Direction::Last {
                if include_today { anchor } else { prev(anchor)? }
            } else {
                prev(shift(anchor, n, unit).ok_or_else(bad)?)?
            };
            Ok((start, end))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn relative_and_quarter() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 3, 31, 12, 0, 0).unwrap();
        let d = now.date_naive();
        let v: DateValue = serde_json::from_str(
            r#"{"direction":"last","count":1,"unit":"month","includeToday":true}"#,
        )
        .unwrap();
        assert_eq!(
            date_range(&v, d, now, chrono_tz::UTC)
                .unwrap()
                .0
                .to_string(),
            "2026-02-28"
        );
        assert_eq!(Granularity::Quarter.key_of(d), "2026-Q1");
        assert_eq!(Granularity::Quarter.span("2026-Q1").unwrap().1, d);
        assert_eq!(Granularity::Quarter.next_key("2026-Q4").unwrap(), "2027-Q1");
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(
            validate_value(
                FilterKind::Date,
                Some(&serde_json::json!({"direction":"this","count":2,"unit":"day"}))
            )
            .is_err()
        );
        assert!(
            validate_value(
                FilterKind::Date,
                Some(&serde_json::json!({"from":"2026-02-01","to":"2026-01-01"}))
            )
            .is_err()
        );
    }

    /// 以 anchor 当天为基准解析 JSON 日期值，返回闭区间字符串。
    fn window(value: &str, ymd: (i32, u32, u32)) -> (String, String) {
        let now = chrono::Utc
            .with_ymd_and_hms(ymd.0, ymd.1, ymd.2, 12, 0, 0)
            .unwrap();
        let v: DateValue = serde_json::from_str(value).unwrap();
        let (a, b) = date_range(&v, now.date_naive(), now, chrono_tz::UTC).unwrap();
        (a.to_string(), b.to_string())
    }

    #[test]
    fn period_offset_steps_whole_periods() {
        // 2026-01-15 是周四；上上月与「上月再往前翻一页」等价
        assert_eq!(
            window(r#"{"preset":"this_month","offset":-2}"#, (2026, 1, 15)),
            ("2025-11-01".into(), "2025-11-30".into())
        );
        assert_eq!(
            window(r#"{"preset":"last_month","offset":-1}"#, (2026, 1, 15)),
            window(r#"{"preset":"this_month","offset":-2}"#, (2026, 1, 15))
        );
        assert_eq!(
            window(r#"{"preset":"this_month"}"#, (2026, 1, 15)),
            window(r#"{"preset":"this_month","offset":0}"#, (2026, 1, 15))
        );
        // 闰年二月
        assert_eq!(
            window(r#"{"preset":"this_month","offset":-1}"#, (2024, 3, 10)),
            ("2024-02-01".into(), "2024-02-29".into())
        );
        // 周一到周日；往前一周跨月
        assert_eq!(
            window(r#"{"preset":"this_week","offset":-1}"#, (2026, 1, 15)),
            ("2026-01-05".into(), "2026-01-11".into())
        );
        assert_eq!(
            window(r#"{"preset":"this_week","offset":1}"#, (2026, 1, 15)),
            ("2026-01-19".into(), "2026-01-25".into())
        );
        // 年
        assert_eq!(
            window(r#"{"preset":"this_year","offset":-1}"#, (2026, 1, 15)),
            ("2025-01-01".into(), "2025-12-31".into())
        );
        // 相对时间「本 + 自然月」同样可翻页
        assert_eq!(
            window(
                r#"{"direction":"this","count":1,"unit":"month","offset":-1}"#,
                (2026, 1, 15)
            ),
            ("2025-12-01".into(), "2025-12-31".into())
        );
    }

    #[test]
    fn rejects_offset_on_non_period_values() {
        for v in [
            serde_json::json!({"preset":"today","offset":1}),
            serde_json::json!({"direction":"last","count":30,"unit":"day","offset":-1}),
            serde_json::json!({"direction":"this","count":1,"unit":"weekCalendar","offset":1}),
            serde_json::json!({"preset":"this_month","offset":121}),
            serde_json::json!({"preset":"this_month","offset":-121}),
        ] {
            assert!(validate_value(FilterKind::Date, Some(&v)).is_err(), "{v}");
        }
        // offset 0 等于不翻页，任何值都可以带
        assert!(
            validate_value(
                FilterKind::Date,
                Some(&serde_json::json!({"direction":"last","count":30,"unit":"day","offset":0}))
            )
            .is_ok()
        );
        assert!(
            validate_value(
                FilterKind::Date,
                Some(&serde_json::json!({"preset":"this_month","offset":120}))
            )
            .is_ok()
        );
    }

    #[test]
    fn value_allowed_ignores_offset() {
        let options = vec![
            serde_json::json!({"preset":"this_month"}),
            serde_json::json!({"preset":"this_year"}),
        ];
        // 翻到上上月的「本月」仍在选项里；带偏移的「上月」不在
        assert!(value_allowed(
            FilterKind::Date,
            Some(&options),
            &serde_json::json!({"preset":"this_month","offset":-3})
        ));
        assert!(!value_allowed(
            FilterKind::Date,
            Some(&options),
            &serde_json::json!({"preset":"last_month","offset":-3})
        ));
    }
}
