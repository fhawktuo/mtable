//! 单行文本的格式（合同 F3）：邮箱 / 网址 / 电话的最终校验规则与前后端共享样本。
//!
//! 输入仍是文本：这里只做校验与裁首尾空白，不改写内容——电话不做数值化，加号与前导零原样保存。
//! 共享样本 `text_format_samples.json` 同时被前端 vitest（`web/src/shared/textFormat.test.ts`）读取，
//! 两侧的规则改动必须让同一组样本在两边同时通过。

use std::sync::LazyLock;

use regex::Regex;

use crate::field::{FieldDef, FieldOptions, FieldType, MAX_SHORT_TEXT_CHARS};

/// 邮箱总长上限（RFC 5321 的路径上限）。
pub const MAX_EMAIL_CHARS: usize = 254;
/// 邮箱 @ 前的上限（RFC 5321）。
pub const MAX_EMAIL_LOCAL_CHARS: usize = 64;
/// 电话原文（含分隔符）的长度上限。
pub const MAX_PHONE_CHARS: usize = 32;
/// 电话号码至少 / 最多包含几位数字。
pub const MIN_PHONE_DIGITS: usize = 3;
pub const MAX_PHONE_DIGITS: usize = 20;

/// 前后端共享的样本（编译期嵌入，不算 IO）。
pub const SAMPLES: &str = include_str!("text_format_samples.json");

/// 单行文本的格式（合同 F3 §1）。`plain` 不校验内容；其余三种在 `normalize_value` 里作最终校验，
/// 并只影响显示（链接、输入模式）。与 F1 的数字格式 `number / currency / …` 用取值区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat {
    /// 普通文本（默认，空选项等同）：不裁空白、不校验内容。
    Plain,
    /// 单个邮箱地址。
    Email,
    /// http / https 绝对网址。
    Url,
    /// 数字与限定分隔符的电话，加号只能在最前。
    Phone,
    Barcode,
    BarcodeEan8,
    BarcodeUpcA,
    Location,
    Markdown,
    Ai,
}

impl TextFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            TextFormat::Plain => "plain",
            TextFormat::Email => "email",
            TextFormat::Url => "url",
            TextFormat::Barcode => "barcode",
            TextFormat::BarcodeEan8 => "barcode_ean8",
            TextFormat::BarcodeUpcA => "barcode_upca",
            TextFormat::Location => "location",
            TextFormat::Markdown => "markdown",
            TextFormat::Ai => "ai",
            TextFormat::Phone => "phone",
        }
    }

    /// 只认这四个取值；数字格式的 `number / currency` 等返回 None，交给数字选项那条路。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "plain" => TextFormat::Plain,
            "email" => TextFormat::Email,
            "url" => TextFormat::Url,
            "barcode" => Self::Barcode,
            "barcode_ean8" => Self::BarcodeEan8,
            "barcode_upca" => Self::BarcodeUpcA,
            "location" => Self::Location,
            "markdown" => Self::Markdown,
            "ai" => Self::Ai,
            "phone" => TextFormat::Phone,
            _ => return None,
        })
    }

    /// 错误与提示里的称呼。
    pub fn label(self) -> &'static str {
        match self {
            TextFormat::Plain => "文本",
            TextFormat::Email => "邮箱",
            TextFormat::Url => "网址",
            TextFormat::Barcode => "EAN-13 条码",
            TextFormat::BarcodeEan8 => "EAN-8 条码",
            TextFormat::BarcodeUpcA => "UPC-A 条码",
            TextFormat::Location => "地理位置",
            TextFormat::Markdown => "富文本",
            TextFormat::Ai => "AI 生成",
            TextFormat::Phone => "电话",
        }
    }
}

/// 字段的文本格式：只有单行文本带 `{"format":…}` 时才是邮箱 / 网址 / 电话，其余一律 plain。
pub fn text_format_of(ty: FieldType, options: &FieldOptions) -> TextFormat {
    match (ty, options) {
        (FieldType::SingleLineText, FieldOptions::Text { format }) => *format,
        _ => TextFormat::Plain,
    }
}

/// 改字段后格式是否「收紧」：单行文本从 plain 或别的格式切到邮箱 / 网址 / 电话。
/// 切回 plain 与格式不变都返回 None——放宽 / 不变不扫旧值、不重写记录（合同 F3）。
pub fn tightened_text_format(current: &FieldDef, next: &FieldDef) -> Option<TextFormat> {
    let from = text_format_of(current.ty, &current.options);
    let to = text_format_of(next.ty, &next.options);
    (to != TextFormat::Plain && to != from).then_some(to)
}

/// 单个邮箱：@ 前是 ASCII atext 与点（点不在首尾、不连续），@ 后是至少两段的域名标签。
/// 首版只认 ASCII：带显示名、尖括号、多个地址、非 ASCII 的本地部分或域名都拒。
static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+)*@[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)+$",
    )
    .expect("邮箱正则可编译")
});

fn check_email(s: &str) -> Result<(), String> {
    let Some((local, _)) = s.rsplit_once('@') else {
        return Err("应是单个邮箱地址，如 name@mail.example.com".into());
    };
    if local.chars().count() > MAX_EMAIL_LOCAL_CHARS {
        return Err(format!("邮箱 @ 前不能超过 {MAX_EMAIL_LOCAL_CHARS} 个字符"));
    }
    if s.chars().count() > MAX_EMAIL_CHARS {
        return Err(format!("邮箱总长不能超过 {MAX_EMAIL_CHARS} 个字符"));
    }
    if !EMAIL_RE.is_match(s) {
        return Err("应是单个邮箱地址，如 name@mail.example.com".into());
    }
    Ok(())
}

/// 原文必须以 http:// 或 https:// 开头且紧跟主机名的首字符：WHATWG 解析会把 `https:///path`
/// 当成主机 path（浏览器也这么跳），这里按用户意图当作缺主机拒掉。
static URL_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?i)https?://[^/\\?#]").expect("网址前缀正则可编译"));

fn check_url(s: &str) -> Result<(), String> {
    if s.chars().any(char::is_whitespace) {
        return Err("网址不能包含空白字符".into());
    }
    if !URL_PREFIX_RE.is_match(s) {
        return Err("只支持 http / https 开头的完整网址（需带主机名）".into());
    }
    let url =
        url::Url::parse(s).map_err(|_| "网址格式不正确，需为 http(s) 绝对网址".to_string())?;
    if url.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err("网址缺少主机名".into());
    }
    Ok(())
}

fn check_phone(s: &str) -> Result<(), String> {
    if s.chars().count() > MAX_PHONE_CHARS {
        return Err(format!("电话不能超过 {MAX_PHONE_CHARS} 个字符"));
    }
    let body = match s.strip_prefix('+') {
        Some(rest) => {
            if !rest.starts_with(|c: char| c.is_ascii_digit()) {
                return Err("加号后应紧跟国家码数字".into());
            }
            rest
        }
        None => s,
    };
    let digits = body.chars().filter(|c| c.is_ascii_digit()).count();
    if !(MIN_PHONE_DIGITS..=MAX_PHONE_DIGITS).contains(&digits) {
        return Err(format!(
            "电话需包含 {MIN_PHONE_DIGITS}–{MAX_PHONE_DIGITS} 位数字"
        ));
    }
    if body
        .chars()
        .any(|c| !(c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')')))
    {
        return Err("电话只能包含数字与空格、-、.、(、) 分隔符，加号只能在最前".into());
    }
    Ok(())
}

/// 最终校验（合同 F3 编码步骤 1）：先拒绝任何控制字符（含换行头、制表符），再裁首尾空白
/// （空格、不换行空格、全角空格等非控制字符的空白）；空白串视为空值（`Ok(None)`，交给必填规则）；
/// 按格式校验，通过时返回裁剪后的原文。
/// 错误原因里不带原值。
pub fn normalize_text_value(format: TextFormat, raw: &str) -> Result<Option<String>, String> {
    if raw.chars().count() > MAX_SHORT_TEXT_CHARS {
        return Err(format!("文本不能超过 {MAX_SHORT_TEXT_CHARS} 个字符"));
    }
    if let Some(c) = raw.chars().find(|c| {
        c.is_control()
            && !(matches!(format, TextFormat::Markdown | TextFormat::Ai)
                && matches!(c, '\n' | '\r' | '\t'))
    }) {
        return Err(format!(
            "{}不能包含控制字符（U+{:04X}）",
            format.label(),
            u32::from(c)
        ));
    }
    let s = trim_edges(raw);
    if s.is_empty() {
        return Ok(None);
    }
    match format {
        TextFormat::Plain | TextFormat::Markdown | TextFormat::Ai => Ok(Some(s.to_string())),
        TextFormat::Barcode | TextFormat::BarcodeEan8 | TextFormat::BarcodeUpcA => {
            let len = match format {
                TextFormat::BarcodeEan8 => 8,
                TextFormat::BarcodeUpcA => 12,
                _ => 13,
            };
            if s.len() != len
                || !s.bytes().all(|b| b.is_ascii_digit())
                || s.bytes()
                    .rev()
                    .enumerate()
                    .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 1 } else { 3 })
                    .sum::<u32>()
                    % 10
                    != 0
            {
                return Err(format!("请输入校验位正确的 {}", format.label()));
            }
            Ok(Some(s.to_owned()))
        }
        TextFormat::Location => {
            let mut parts = s.splitn(3, ',');
            let mut coordinate = |bound: f64| {
                parts
                    .next()
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .is_some_and(|v| v.is_finite() && v.abs() <= bound)
            };
            if !coordinate(90.) || !coordinate(180.) {
                return Err("请输入纬度,经度，纬度范围 ±90，经度范围 ±180".into());
            }
            Ok(Some(s.to_owned()))
        }
        TextFormat::Email => check_email(s).map(|()| Some(s.to_string())),
        TextFormat::Url => check_url(s).map(|()| Some(s.to_string())),
        TextFormat::Phone => check_phone(s).map(|()| Some(s.to_string())),
    }
}

/// 裁首尾空白，连 U+FEFF（BOM / 零宽不换行空格）一起裁：Rust 的 `str::trim` 不认它，JS 的 `trim()` 认，
/// 两端按宽的一边对齐，粘贴带 BOM 的值不会在服务端被拒（共享样本里有这一条）。
fn trim_edges(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::normalize_value;
    use serde_json::Value;

    fn samples() -> Value {
        serde_json::from_str(SAMPLES).expect("共享样本 JSON 可解析")
    }

    fn strings(section: &Value, key: &str) -> Vec<String> {
        section[key]
            .as_array()
            .expect("样本节是数组")
            .iter()
            .map(|v| v.as_str().expect("样本是字符串").to_string())
            .collect()
    }

    /// F3-1：共享样本三套规则（与 web/src/shared/textFormat.test.ts 读同一文件）：
    /// 合法值裁首尾空白后原样保存，非法值被拒且原因不回显原值。
    #[test]
    fn f3_1_shared_samples_pass_and_fail() {
        let all = samples();
        for (format, key) in [
            (TextFormat::Email, "email"),
            (TextFormat::Url, "url"),
            (TextFormat::Phone, "phone"),
        ] {
            let section = &all[key];
            for raw in strings(section, "valid") {
                let saved = normalize_text_value(format, &raw)
                    .unwrap_or_else(|e| panic!("{key} 应通过：{raw:?}（{e}）"))
                    .unwrap_or_else(|| panic!("{key} 不应判为空：{raw:?}"));
                assert_eq!(saved, trim_edges(&raw), "{key} 应只裁首尾空白（含 U+FEFF）");
            }
            for raw in strings(section, "invalid") {
                match normalize_text_value(format, &raw) {
                    Err(err) => {
                        let shown = raw.trim();
                        assert!(!shown.is_empty(), "{key} 样本 {raw:?} 裁完空白应为非空");
                        assert!(!err.contains(shown), "{key} 错误不能回显原值：{err}");
                    }
                    // 只剩空白的输入按空值处理，不算非法
                    Ok(None) if raw.trim().is_empty() => {}
                    other => panic!("{key} 应被拒：{raw:?}（得到 {other:?}）"),
                }
            }
        }
    }

    /// F3-1：普通文本下这些字面内容原样保存（不裁空白、不校验），缺主机、换行头、脚本协议都不拒。
    #[test]
    fn f3_1_plain_keeps_every_literal() {
        for raw in strings(&samples(), "plain") {
            let saved = normalize_value(
                FieldType::SingleLineText,
                &FieldOptions::None,
                Value::String(raw.clone()),
            )
            .expect("普通文本不校验内容")
            .expect("非空串应保存");
            assert_eq!(saved, Value::String(raw));
        }
    }

    #[test]
    fn f3_1_phone_keeps_plus_and_leading_zeros_verbatim() {
        let saved = |s: &str| {
            normalize_text_value(TextFormat::Phone, s)
                .expect("电话应通过")
                .expect("非空")
        };
        assert_eq!(saved("+86 010-12345678"), "+86 010-12345678");
        assert_eq!(saved(" 00123 "), "00123");
        assert_eq!(saved("00123"), "00123");
    }

    #[test]
    fn f3_1_blank_input_is_empty_not_an_error() {
        for format in [TextFormat::Email, TextFormat::Url, TextFormat::Phone] {
            assert_eq!(normalize_text_value(format, "   ").unwrap(), None);
            assert_eq!(normalize_text_value(format, "").unwrap(), None);
            // 制表符是控制字符：即使在首尾也不裁，直接拒（换行头同理）
            assert!(normalize_text_value(format, "   \t").is_err());
            assert!(normalize_text_value(format, "a@b.c\t").is_err());
        }
    }

    /// 首尾的 U+FEFF 与 JS `trim()` 一样被裁掉（粘贴带 BOM 的值不算非法）；夹在中间的仍按规则拒。
    #[test]
    fn f3_1_bom_at_edges_is_trimmed_like_js_trim() {
        for (format, valid) in [
            (TextFormat::Email, "a@b.c"),
            (TextFormat::Url, "https://example.test"),
            (TextFormat::Phone, "00123"),
        ] {
            assert_eq!(
                normalize_text_value(format, &format!("\u{FEFF}{valid}\u{FEFF}")).unwrap(),
                Some(valid.to_string()),
                "{format:?}"
            );
            assert_eq!(normalize_text_value(format, "\u{FEFF}").unwrap(), None);
        }
        assert!(normalize_text_value(TextFormat::Email, "a\u{FEFF}@b.c").is_err());
    }

    #[test]
    fn f3_1_length_limits() {
        let long_local = format!("{}@example.com", "a".repeat(MAX_EMAIL_LOCAL_CHARS + 1));
        assert!(normalize_text_value(TextFormat::Email, &long_local).is_err());
        let long_phone = "1".repeat(MAX_PHONE_DIGITS + 1);
        assert!(normalize_text_value(TextFormat::Phone, &long_phone).is_err());
        let too_long_phone = format!("1{}", " ".repeat(MAX_PHONE_CHARS));
        assert!(normalize_text_value(TextFormat::Phone, &too_long_phone).is_err());
    }

    #[test]
    fn extended_formats_check_coordinates_and_checksum() {
        for v in ["0,0", "-90,180,南极", "31.2,121.5"] {
            assert!(normalize_text_value(TextFormat::Location, v).is_ok());
        }
        for v in ["", "NaN,1", "91,2", "2,181", "2,", "1"] {
            assert!(
                normalize_text_value(TextFormat::Location, v)
                    .ok()
                    .flatten()
                    .is_none()
            );
        }
        assert!(normalize_text_value(TextFormat::Barcode, "0036000291452").is_ok());
        assert!(normalize_text_value(TextFormat::Barcode, "0036000291451").is_err());
        assert!(normalize_text_value(TextFormat::BarcodeEan8, "96385074").is_ok());
        assert!(normalize_text_value(TextFormat::BarcodeEan8, "96385073").is_err());
        assert!(normalize_text_value(TextFormat::BarcodeUpcA, "036000291452").is_ok());
        assert!(normalize_text_value(TextFormat::BarcodeUpcA, "036000291451").is_err());
        assert!(normalize_text_value(TextFormat::Markdown, "**标题**\n正文").is_ok());
    }
    #[test]
    fn f3_1_text_format_parse_and_discriminate_from_number_formats() {
        assert_eq!(TextFormat::parse("email"), Some(TextFormat::Email));
        assert_eq!(TextFormat::parse("plain"), Some(TextFormat::Plain));
        assert_eq!(TextFormat::parse("currency"), None);
        assert_eq!(TextFormat::parse("number"), None);
        assert_eq!(
            text_format_of(
                FieldType::LongText,
                &FieldOptions::Text {
                    format: TextFormat::Email
                }
            ),
            TextFormat::Plain
        );
        assert_eq!(
            text_format_of(FieldType::SingleLineText, &FieldOptions::None),
            TextFormat::Plain
        );
    }
}
