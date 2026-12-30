//! 时间约定：对外一律 RFC3339 UTC、毫秒精度（2026-12-10T01:30:00.000Z）；库里的时间戳同样截到毫秒。
//!
//! 为什么统一毫秒：created_at / updated_at 是可以筛选、排序的字段，参数与库值同精度时
//! 「等于某个时间」才能精确命中，也不必在 SQL 里做 date_trunc。

use chrono::{DateTime, SecondsFormat, SubsecRound, Utc};
use serde::{Deserialize, Deserializer, Serializer};

/// 当前时间，截到毫秒。所有写库的时间戳都从这里取。
pub fn now_ms() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(3)
}

/// RFC3339 UTC，毫秒 3 位，Z 结尾。
pub fn fmt(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 严格的 YYYY-MM-DD：必须 4-2-2 位。chrono 的 parse_from_str 对位数宽容（"2026-1-5" 也认），这里不允许。
pub fn parse_date(s: &str) -> Option<chrono::NaiveDate> {
    let b = s.as_bytes();
    let shape_ok = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    if !shape_ok {
        return None;
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// 解析 RFC3339（任意偏移、任意精度）并换成 UTC。
pub fn parse(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// 解析 IANA 时区名；没给或空串用默认值。查询串与请求体里的 timeZone 都走这里。
pub fn parse_tz(
    s: Option<&str>,
    default_tz: chrono_tz::Tz,
) -> Result<chrono_tz::Tz, crate::error::AppError> {
    match s {
        None | Some("") => Ok(default_tz),
        Some(s) => s
            .parse()
            .map_err(|_| crate::field::invalid("timeZone", format!("不认识的时区：{s}"))),
    }
}

/// serde 用：序列化成毫秒 RFC3339；反序列化接受任意精度 / 时区偏移的 RFC3339。
pub mod ts_ms {
    use super::*;
    use serde::de::Error;

    pub fn serialize<S: Serializer>(dt: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::fmt(*dt))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let s = String::deserialize(d)?;
        super::parse(&s).ok_or_else(|| D::Error::custom(format!("不是合法的 RFC3339 时间：{s}")))
    }
}

/// serde 用：可空的时间。有值 → 毫秒 RFC3339；没有 → null（键保留，前端不用区分「没有键」）。
pub mod ts_opt {
    use super::*;
    use serde::de::Error;

    pub fn serialize<S: Serializer>(dt: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
        match dt {
            Some(dt) => s.serialize_str(&super::fmt(*dt)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
        let raw: Option<String> = Option::deserialize(d)?;
        raw.map(|s| {
            super::parse(&s)
                .ok_or_else(|| D::Error::custom(format!("不是合法的 RFC3339 时间：{s}")))
        })
        .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_roundtrip() {
        let now = now_ms();
        let s = fmt(now);
        assert_eq!(s.len(), 24, "{s}");
        assert!(s.ends_with('Z'));
        assert_eq!(parse(&s), Some(now));
        assert_eq!(
            parse("2026-12-10T09:30:00+08:00").map(fmt).unwrap(),
            "2026-12-10T01:30:00.000Z"
        );
        assert!(parse("2026-12-10").is_none());
        assert_eq!(
            parse_date("2026-12-10").map(|d| d.to_string()),
            Some("2026-12-10".into())
        );
        for bad in [
            "2026-1-5",
            "2026-12-10T00:00:00Z",
            "2026-02-30",
            "26-12-10",
            "20261210",
        ] {
            assert!(parse_date(bad).is_none(), "{bad}");
        }
    }
}
