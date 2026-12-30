//! iCalendar（RFC 5545）文本编码：日历视图导出 .ics（差距清单 X1）。纯逻辑，零 IO。
//!
//! 只写 VCALENDAR / VEVENT，属性只用 UID / DTSTAMP / DTSTART / DTEND / SUMMARY：事件只含
//! 已授权的标题和起止，不带备注、附件；一次性静态文件，不生成长期订阅地址。
//!
//! - 全天事件：`DTSTART;VALUE=DATE`，`DTEND;VALUE=DATE` 是排他边界（次日制），mtable 的结束日是
//!   含当天的，所以 +1 天；没有结束日 = 只有一天。次日的年份超出 4 位（9999-12-31 之后）就没有合法的
//!   DATE 写法，这时省略 DTEND。
//! - 带时间的事件：库里存的是 UTC（RFC3339），直接写成 `YYYYMMDDTHHMMSSZ`。
//! - UID = `{recordId}@mtable`，不含时间戳：同一条记录每次导出 UID 相同，跨窗口只出现一次。
//! - CRLF 换行；文本值转义；每行不超过 75 八位组，折行不在 UTF-8 字符中间断开。

use chrono::{DateTime, Datelike, Days, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::AppError,
    events::{Event, MAX_EVENT_SPAN_DAYS},
    export::ExportRequest,
    meta::{View, ViewKind},
    record::TableSchema,
    scope::Scope,
    time,
};

/// 一行最多 75 个八位组（RFC 5545 §3.1 折行）。
pub const MAX_LINE_OCTETS: usize = 75;
/// 超过 [MAX_EVENT_SPAN_DAYS] 天的导出区间按这个跨度切窗口（含首尾），每个窗口单独查一次事件。
pub const WINDOW_DAYS: i64 = MAX_EVENT_SPAN_DAYS;
/// 一次导出最多查多少个窗口（40 × 92 天 ≈ 10 年）；再长要求缩小区间。
pub const MAX_WINDOWS: usize = 40;

/// 建任务那一刻定下来的日历导出参数：区间 + 视图当时用的开始 / 结束 / 标题字段。
/// worker 没有权限策略也不看视图后来的改动，照着这份跑；旧任务没有这一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IcsSpec {
    /// 起止日（YYYY-MM-DD），闭区间。
    pub from: String,
    pub to: String,
    pub start_field_id: Uuid,
    pub end_field_id: Option<Uuid>,
    pub display_field_id: Option<Uuid>,
    pub title_field_ids: Option<Vec<Uuid>>,
    pub title_separator: Option<String>,
}

impl IcsSpec {
    /// 从请求与视图配置定下导出参数：只有日历视图能导出 .ics，区间必须显式给出。
    pub fn from_request(req: &ExportRequest, view: &View) -> Result<Self, AppError> {
        use crate::field::invalid;
        if view.kind != ViewKind::Calendar {
            return Err(invalid("format", "只有日历视图能导出 .ics"));
        }
        let spec = IcsSpec {
            from: req
                .from
                .clone()
                .ok_or_else(|| invalid("from", "导出 .ics 需要指定开始日期"))?,
            to: req
                .to
                .clone()
                .ok_or_else(|| invalid("to", "导出 .ics 需要指定结束日期"))?,
            start_field_id: view
                .config
                .start_field_id
                .ok_or_else(|| invalid("config.startFieldId", "日历视图没有配置开始字段"))?,
            end_field_id: view.config.end_field_id,
            display_field_id: view.config.display_field_id,
            title_field_ids: view.config.title_field_ids.clone(),
            title_separator: view.config.title_separator.clone(),
        };
        spec.range()?;
        Ok(spec)
    }

    /// 标题取哪几个字段（与事件查询同一规则）：指定了就用指定的，否则显示字段，否则主字段。
    pub fn title_ids(&self, schema: &TableSchema) -> Vec<Uuid> {
        match self.title_field_ids.as_deref() {
            Some(ids) if !ids.is_empty() => ids.to_vec(),
            _ => self
                .display_field_id
                .or_else(|| schema.primary().map(|f| f.id))
                .into_iter()
                .collect(),
        }
    }

    /// 请求人看不到开始字段、看不到配置了的结束字段，或一个标题字段都看不到 → 不让导
    /// （明确报错，而不是给一个起止或标题悄悄少了的日历）。
    pub fn check_visible(&self, scope: &Scope, schema: &TableSchema) -> Result<(), AppError> {
        use crate::field::invalid;
        let visible = scope.visible_schema(schema);
        if visible.get(self.start_field_id).is_none() {
            return Err(invalid(
                "format",
                "开始日期字段不在可见范围内，无法导出日历",
            ));
        }
        if let Some(end) = self.end_field_id
            && visible.get(end).is_none()
        {
            return Err(invalid(
                "format",
                "结束日期字段不在可见范围内，无法导出日历",
            ));
        }
        if !self
            .title_ids(&visible)
            .iter()
            .any(|id| visible.get(*id).is_some())
        {
            return Err(invalid("format", "标题字段不在可见范围内，无法导出日历"));
        }
        Ok(())
    }

    /// 严格解析起止日并校验先后、跨度（最多 [MAX_WINDOWS] 个窗口）。
    pub fn range(&self) -> Result<(NaiveDate, NaiveDate), crate::error::AppError> {
        use crate::field::invalid;
        let from = time::parse_date(&self.from)
            .ok_or_else(|| invalid("from", "日期格式应为 YYYY-MM-DD"))?;
        let to =
            time::parse_date(&self.to).ok_or_else(|| invalid("to", "日期格式应为 YYYY-MM-DD"))?;
        if to < from {
            return Err(invalid("to", "不能早于 from"));
        }
        if windows(from, to).len() > MAX_WINDOWS {
            return Err(invalid(
                "to",
                format!(
                    "一次最多导出 {} 天（约 10 年）",
                    MAX_WINDOWS * WINDOW_DAYS as usize
                ),
            ));
        }
        Ok((from, to))
    }
}

/// TEXT 值转义（§3.3.11）：反斜杠、分号、逗号、换行；其余控制字符（制表符除外）直接去掉。
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if (c.is_control() && c != '\t') || c == '\u{7f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// 按 75 八位组折行（§3.1）：续行以一个空格开头；只在字符之间断，不会切坏 UTF-8。
/// 返回值不含结尾的 CRLF。
pub fn fold_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 16);
    let mut used = 0usize;
    for ch in line.chars() {
        let len = ch.len_utf8();
        if used + len > MAX_LINE_OCTETS {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(ch);
        used += len;
    }
    out
}

/// `NAME;PARAM=value:text` 一条属性行（已折行，以 CRLF 结尾）。
fn prop(name: &str, params: &[&str], value: &str) -> String {
    let mut line = String::from(name);
    for p in params {
        line.push(';');
        line.push_str(p);
    }
    line.push(':');
    line.push_str(value);
    let mut folded = fold_line(&line);
    folded.push_str("\r\n");
    folded
}

/// UTC 时刻 → `YYYYMMDDTHHMMSSZ`。
pub fn fmt_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

/// 日期 → `YYYYMMDD`。
pub fn fmt_date(d: NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

/// 导出区间切成跨度不超过 [WINDOW_DAYS] 天（含首尾）的连续窗口。
pub fn windows(from: NaiveDate, to: NaiveDate) -> Vec<(NaiveDate, NaiveDate)> {
    let mut out = Vec::new();
    let mut start = from;
    while start <= to {
        let end = (start + Duration::days(WINDOW_DAYS - 1)).min(to);
        out.push((start, end));
        start = end + Duration::days(1);
    }
    out
}

/// 文件头：版本、来源、日历名。不带 METHOD：这是文件，不是日历间的调度消息。
pub fn calendar_header(name: &str) -> String {
    let mut out = String::from("BEGIN:VCALENDAR\r\n");
    out.push_str("VERSION:2.0\r\n");
    out.push_str("PRODID:-//mtable//Calendar Export//CN\r\n");
    out.push_str("CALSCALE:GREGORIAN\r\n");
    out.push_str(&prop("X-WR-CALNAME", &[], &escape_text(name)));
    out
}

pub const CALENDAR_FOOTER: &str = "END:VCALENDAR\r\n";

/// 事件里的一个时刻：全天日期或 UTC 时刻。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Day(NaiveDate),
    At(DateTime<Utc>),
}

impl When {
    fn parse(raw: &str) -> Option<Self> {
        time::parse_date(raw)
            .map(When::Day)
            .or_else(|| time::parse(raw).map(When::At))
    }
}

/// 排他的次日。RFC 5545 的 DATE 只有 4 位年份：9999-12-31 之后没有合法的写法，返回 None 让调用方省略 DTEND
/// （而不是写出 `+100000101`）。
fn next_day(d: NaiveDate) -> Option<NaiveDate> {
    let next = d.checked_add_days(Days::new(1))?;
    (next.year() <= 9999).then_some(next)
}

/// 本地日 `day` 的零点（tz 时区）换成 UTC；零点不存在（夏令时跳变）就取当天再往后的小时。
fn day_start_utc(day: NaiveDate, tz: Tz) -> DateTime<Utc> {
    for hour in [0, 1, 2] {
        if let chrono::LocalResult::Single(dt) | chrono::LocalResult::Ambiguous(dt, _) =
            tz.from_local_datetime(&day.and_hms_opt(hour, 0, 0).unwrap_or_default())
        {
            return dt.with_timezone(&Utc);
        }
    }
    Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// 一条事件 → VEVENT（UID / DTSTAMP / DTSTART / DTEND / SUMMARY）。
/// 开始值解析不出来（取数层正常不会发生）返回 None：调用方按跳过计数，不写一条没有 DTSTART 的坏事件。
pub fn vevent(ev: &Event, tz: Tz, now: DateTime<Utc>) -> Option<String> {
    let start = When::parse(&ev.start)?;
    let end = ev.end.as_deref().and_then(When::parse);
    let mut out = String::from("BEGIN:VEVENT\r\n");
    out.push_str(&prop("UID", &[], &format!("{}@mtable", ev.record_id)));
    out.push_str(&prop("DTSTAMP", &[], &fmt_utc(now)));
    match (start, end) {
        // 全天：结束是排他的次日；结束日早于开始日（数据填反）按一天处理。
        (When::Day(s), Some(When::Day(e))) => {
            let last = if e < s { s } else { e };
            out.push_str(&prop("DTSTART", &["VALUE=DATE"], &fmt_date(s)));
            if let Some(next) = next_day(last) {
                out.push_str(&prop("DTEND", &["VALUE=DATE"], &fmt_date(next)));
            }
        }
        (When::Day(s), Some(When::At(e))) => {
            let last = e.with_timezone(&tz).date_naive().max(s);
            out.push_str(&prop("DTSTART", &["VALUE=DATE"], &fmt_date(s)));
            if let Some(next) = next_day(last) {
                out.push_str(&prop("DTEND", &["VALUE=DATE"], &fmt_date(next)));
            }
        }
        (When::Day(s), None) => {
            out.push_str(&prop("DTSTART", &["VALUE=DATE"], &fmt_date(s)));
            if let Some(next) = next_day(s) {
                out.push_str(&prop("DTEND", &["VALUE=DATE"], &fmt_date(next)));
            }
        }
        // 带时间：UTC；结束是日期字段时按该日（含）结束，换成次日零点的 UTC；结束不晚于开始就不写。
        (When::At(s), Some(When::Day(e))) => {
            out.push_str(&prop("DTSTART", &[], &fmt_utc(s)));
            if let Some(end) = next_day(e)
                .map(|d| day_start_utc(d, tz))
                .filter(|end| *end > s)
            {
                out.push_str(&prop("DTEND", &[], &fmt_utc(end)));
            }
        }
        (When::At(s), Some(When::At(e))) => {
            out.push_str(&prop("DTSTART", &[], &fmt_utc(s)));
            if e > s {
                out.push_str(&prop("DTEND", &[], &fmt_utc(e)));
            }
        }
        (When::At(s), None) => {
            out.push_str(&prop("DTSTART", &[], &fmt_utc(s)));
        }
    }
    out.push_str(&prop("SUMMARY", &[], &escape_text(&ev.title)));
    out.push_str("END:VEVENT\r\n");
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{ExportFormat, export_file_name};

    fn ev(start: &str, end: Option<&str>, title: &str) -> Event {
        Event {
            record_id: Uuid::parse_str("0198a2b3-c4d5-4678-9abc-def012345678").unwrap(),
            version: 1,
            start: start.into(),
            end: end.map(str::to_owned),
            all_day: !start.contains('T'),
            title: title.into(),
            title_parts: Vec::new(),
        }
    }

    /// 测试里的事件都能解析，直接 unwrap。
    fn v(e: &Event, tz: Tz, now: DateTime<Utc>) -> String {
        vevent(e, tz, now).unwrap()
    }

    /// 测试用的最小 RFC 5545 读取器（独立于上面的编码器）：展开折行、拆属性、反转义 TEXT。
    fn parse_ics(text: &str) -> Vec<(String, Vec<String>, String)> {
        let mut logical: Vec<String> = Vec::new();
        for raw in text.split("\r\n") {
            if raw.is_empty() {
                continue;
            }
            match (raw.starts_with(' '), logical.last_mut()) {
                (true, Some(last)) => last.push_str(&raw[1..]),
                _ => logical.push(raw.to_owned()),
            }
        }
        logical
            .into_iter()
            .map(|l| {
                let (name, value) = l.split_once(':').expect("属性要有冒号");
                let mut parts = name.split(';').map(str::to_owned);
                let name = parts.next().unwrap();
                let mut out = String::new();
                let mut chars = value.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            Some('n') | Some('N') => out.push('\n'),
                            Some(o) => out.push(o),
                            None => {}
                        },
                        o => out.push(o),
                    }
                }
                (name, parts.collect(), out)
            })
            .collect()
    }

    fn value<'a>(props: &'a [(String, Vec<String>, String)], name: &str) -> &'a str {
        &props
            .iter()
            .find(|(n, _, _)| n == name)
            .unwrap_or_else(|| panic!("缺少 {name}"))
            .2
    }

    fn prop_of<'a>(
        props: &'a [(String, Vec<String>, String)],
        name: &str,
    ) -> Option<&'a (String, Vec<String>, String)> {
        props.iter().find(|(n, _, _)| n == name)
    }

    const NOW: DateTime<Utc> = DateTime::<Utc>::UNIX_EPOCH;

    #[test]
    fn x1_1_all_day_end_is_next_day_exclusive() {
        let text = v(&ev("2026-12-31", None, "全天"), Tz::Asia__Shanghai, NOW);
        let p = parse_ics(&text);
        assert_eq!(value(&p, "DTSTART"), "20261231");
        assert_eq!(value(&p, "DTEND"), "20270101");
        assert_eq!(
            prop_of(&p, "DTSTART").unwrap().1,
            vec!["VALUE=DATE".to_string()]
        );
        assert_eq!(
            prop_of(&p, "DTEND").unwrap().1,
            vec!["VALUE=DATE".to_string()]
        );
        // 含结束日的三天事件 → DTEND 是结束日的次日。
        let text = v(&ev("2026-12-29", Some("2026-12-31"), "跨日"), Tz::UTC, NOW);
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20270101");
        // 结束日填反 → 按一天。
        let text = v(&ev("2026-12-31", Some("2026-12-30"), "填反"), Tz::UTC, NOW);
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20270101");
    }

    #[test]
    fn x1_1_shanghai_nine_is_0100z() {
        // 库里存的值：上海 2026-12-31 09:00 = UTC 01:00（field.rs 的 DateTime 规范化）。
        let local = Tz::Asia__Shanghai
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 31)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            )
            .unwrap()
            .with_timezone(&Utc);
        let stored = time::fmt(local);
        assert_eq!(stored, "2026-12-31T01:00:00.000Z");
        let text = v(&ev(&stored, None, "上午九点"), Tz::Asia__Shanghai, NOW);
        let p = parse_ics(&text);
        assert_eq!(value(&p, "DTSTART"), "20261231T010000Z");
        assert!(prop_of(&p, "DTEND").is_none(), "没有结束时间就不写 DTEND");
        // 两小时的带时间事件 → DTEND 也是 UTC。
        let text = v(
            &ev(&stored, Some("2026-12-31T03:00:00.000Z"), "两小时"),
            Tz::Asia__Shanghai,
            NOW,
        );
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20261231T030000Z");
    }

    #[test]
    fn x1_1_text_round_trip_chinese_comma_newline_semicolon_folded() {
        let long = "季度复盘".repeat(60);
        for title in [
            "季度复盘, 总结; 签约\\客户".to_string(),
            "第一行\n第二行；含,逗号".to_string(),
            format!("{long}, 完"),
        ] {
            let text = v(&ev("2026-12-31", None, &title), Tz::UTC, NOW);
            assert!(
                text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'),
                "只能用 CRLF"
            );
            for line in text.split("\r\n") {
                assert!(
                    line.len() <= MAX_LINE_OCTETS,
                    "物理行超过 75 八位组：{line}"
                );
            }
            let p = parse_ics(&text);
            assert_eq!(value(&p, "SUMMARY"), title);
        }
        // 长标题确实被折行（续行以空格开头）。
        let text = v(&ev("2026-12-31", None, &long), Tz::UTC, NOW);
        assert!(text.contains("\r\n "));
    }

    #[test]
    fn x1_1_mixed_end_kinds() {
        // 带时间开始 + 日期结束 → 结束日（上海）次日制零点的 UTC。
        let text = v(
            &ev("2026-12-30T16:00:00.000Z", Some("2026-12-31"), "混合"),
            Tz::Asia__Shanghai,
            NOW,
        );
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20261231T160000Z");
        // 全天开始 + 带时间结束 → 结束时刻所在的本地日 + 1。
        let text = v(
            &ev("2026-12-30", Some("2026-12-31T15:59:59.000Z"), "混合"),
            Tz::Asia__Shanghai,
            NOW,
        );
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20270101");
    }

    #[test]
    fn uid_is_stable_and_lines_are_crlf() {
        let e = ev("2026-12-31", None, "稳定");
        let a = parse_ics(&v(&e, Tz::UTC, NOW));
        let b = parse_ics(&v(&e, Tz::UTC, NOW + Duration::days(3)));
        assert_eq!(value(&a, "UID"), format!("{}@mtable", e.record_id));
        assert_eq!(value(&a, "UID"), value(&b, "UID"));
        assert_eq!(value(&a, "DTSTAMP"), "19700101T000000Z");
        assert_eq!(value(&b, "DTSTAMP"), "19700104T000000Z");
        let cal = calendar_header("日历\"名");
        assert!(cal.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert_eq!(value(&parse_ics(&cal), "X-WR-CALNAME"), "日历\"名");
    }

    #[test]
    fn x1_all_day_end_beyond_year_9999_omits_dtend() {
        // RFC 5545 的 DATE 只有 4 位年份：9999-12-31 的次日写不成合法的 DTEND，就省略，不写 `+100000101` 这种
        for (start, end) in [
            ("9999-12-31", None),
            ("9999-12-31", Some("9999-12-31")),
            ("9999-12-31", Some("9999-12-31T01:00:00.000Z")),
            ("9999-12-31T01:00:00.000Z", Some("9999-12-31")),
        ] {
            let text = v(&ev(start, end, "年末"), Tz::Asia__Shanghai, NOW);
            assert!(text.contains(":99991231"), "{text}");
            assert!(!text.contains("DTEND"), "{text}");
            assert!(!text.contains('+'), "{text}");
        }
        // 前一天照常有次日
        let text = v(&ev("9999-12-30", Some("9999-12-30"), "岁末"), Tz::UTC, NOW);
        assert_eq!(value(&parse_ics(&text), "DTEND"), "99991231");
    }

    #[test]
    fn x1_unparseable_start_is_skipped() {
        // 开始值解析不出来（取数层正常不会发生）：不出 VEVENT，调用方按跳过计数
        assert!(vevent(&ev("不是日期", None, "坏数据"), Tz::UTC, NOW).is_none());
        // 结束值解析不出来只当没有结束
        let text = v(&ev("2026-12-31", Some("不是日期"), "无结束"), Tz::UTC, NOW);
        assert_eq!(value(&parse_ics(&text), "DTEND"), "20270101", "{text}");
        let text = v(
            &ev("2026-12-31T01:00:00.000Z", Some("不是日期"), "无结束"),
            Tz::UTC,
            NOW,
        );
        assert!(prop_of(&parse_ics(&text), "DTEND").is_none(), "{text}");
    }

    #[test]
    fn windows_cover_range_in_order() {
        let d = |y: i32, m: u32, d: u32| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let w = windows(d(2026, 1, 1), d(2026, 12, 31));
        assert_eq!(w.len(), 4);
        assert_eq!(w[0], (d(2026, 1, 1), d(2026, 4, 2)));
        assert_eq!(w[3], (d(2026, 10, 4), d(2026, 12, 31)));
        for (s, e) in &w {
            assert!((*e - *s).num_days() < MAX_EVENT_SPAN_DAYS);
        }
        for pair in w.windows(2) {
            assert_eq!(pair[0].1 + Duration::days(1), pair[1].0);
        }
        assert_eq!(
            windows(d(2026, 12, 31), d(2026, 12, 31)),
            vec![(d(2026, 12, 31), d(2026, 12, 31))]
        );
    }

    #[test]
    fn ics_spec_range_and_limits() {
        let spec = |from: &str, to: &str| IcsSpec {
            from: from.into(),
            to: to.into(),
            start_field_id: Uuid::nil(),
            end_field_id: None,
            display_field_id: None,
            title_field_ids: None,
            title_separator: None,
        };
        let d = |y: i32, m: u32, d: u32| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(
            spec("2026-01-01", "2026-12-31").range().unwrap(),
            (d(2026, 1, 1), d(2026, 12, 31))
        );
        // 40 个窗口 = 3680 天；恰好 10 年（3652 天）还在范围内，再多就拒绝。
        assert!(spec("2026-01-01", "2036-01-01").range().is_ok());
        let err = spec("2026-01-01", "2036-06-01").range().unwrap_err();
        assert!(err.message.contains("3680"), "{}", err.message);
        assert!(err.message.contains("约 10 年"));
        assert!(spec("2026-13-01", "2026-12-31").range().is_err());
        assert!(spec("2026-12-31", "2026-01-01").range().is_err());
    }

    #[test]
    fn export_format_ics() {
        assert_eq!(ExportFormat::parse("ics"), Some(ExportFormat::Ics));
        assert_eq!(ExportFormat::Ics.as_str(), "ics");
        assert_eq!(ExportFormat::Ics.ext(), "ics");
        assert_eq!(
            ExportFormat::Ics.media_type(),
            "text/calendar; charset=utf-8"
        );
        assert_eq!(
            export_file_name("表", "日历", NOW, Tz::Asia__Shanghai, ExportFormat::Ics),
            "表-日历-19700101.ics"
        );
    }

    fn field(n: u8, ty: crate::field::FieldType) -> crate::field::FieldDef {
        crate::field::FieldDef::validate_new(crate::field::NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: format!("f{n}"),
            ty,
            options: None,
            is_required: n == 1,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
    }

    fn view(kind: crate::meta::ViewKind) -> View {
        View {
            id: Uuid::from_u128(7),
            table_id: Uuid::nil(),
            kind,
            name: "日历".into(),
            position: 0,
            config: crate::meta::ViewConfig {
                start_field_id: Some(Uuid::from_u128(2)),
                end_field_id: None,
                display_field_id: Some(Uuid::from_u128(3)),
                ..Default::default()
            },
            visible_roles: None,
            created_at: NOW,
            updated_at: NOW,
            lock: Default::default(),
            config_version: 1,
            share_token: None,
        }
    }

    #[test]
    fn x1_2_request_shape_calendar_only_with_explicit_range() {
        use crate::field::FieldType;
        let mut grid = view(crate::meta::ViewKind::Grid);
        grid.config.start_field_id = None;
        let e = IcsSpec::from_request(&ExportRequest::default(), &grid).unwrap_err();
        assert_eq!(e.code, crate::error::ErrorCode::ValidationFailed);
        assert!(e.message.contains("只有日历视图"), "{}", e.message);

        let cal = view(crate::meta::ViewKind::Calendar);
        let e = IcsSpec::from_request(&ExportRequest::default(), &cal).unwrap_err();
        assert!(e.message.starts_with("from："), "{}", e.message);
        let req: ExportRequest =
            serde_json::from_str(r#"{"format":"ics","from":"2026-12-01"}"#).unwrap();
        let e = IcsSpec::from_request(&req, &cal).unwrap_err();
        assert!(e.message.starts_with("to："), "{}", e.message);
        let req: ExportRequest =
            serde_json::from_str(r#"{"format":"ics","from":"2026-12-01","to":"2026-12-31"}"#)
                .unwrap();
        let spec = IcsSpec::from_request(&req, &cal).unwrap();
        assert_eq!(spec.from, "2026-12-01");
        assert_eq!(spec.start_field_id, Uuid::from_u128(2));
        assert_eq!(spec.display_field_id, Some(Uuid::from_u128(3)));

        // 开始字段或全部标题字段不可见 → 明确拒绝。
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, FieldType::SingleLineText),
                field(2, FieldType::Date),
                field(3, FieldType::SingleLineText),
            ],
        );
        spec.check_visible(&Scope::all(), &schema).unwrap();
        let mut sc = Scope::all();
        sc.hidden.insert(Uuid::from_u128(2));
        let e = spec.check_visible(&sc, &schema).unwrap_err();
        assert!(e.message.contains("开始日期字段"), "{}", e.message);
        sc.hidden.remove(&Uuid::from_u128(2));
        sc.hidden.insert(Uuid::from_u128(3));
        let e = spec.check_visible(&sc, &schema).unwrap_err();
        assert!(e.message.contains("标题字段不在可见范围"), "{}", e.message);
        // 指定了多个标题字段：只要有一个看得见就能导。
        let mut multi = spec.clone();
        multi.title_field_ids = Some(vec![Uuid::from_u128(1), Uuid::from_u128(3)]);
        multi.check_visible(&sc, &schema).unwrap();
    }
}
