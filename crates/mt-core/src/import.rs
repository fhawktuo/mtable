//! 导入（合同 docs/API-M5.md §1、§1.4）：把 CSV / TSV / XLSX 读成一行行文本、推断每一列像什么类型、
//! 按映射把文本转成单元格的值。纯逻辑零 IO：文件字节由调用方给，写库见 mt-db 的 imports.rs。
//!
//! 导出的文件再导回同一张表，值必须一致——所以这里的转换规则和 export.rs 的写出是一对。

use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

use calamine::{Data, Reader, Xlsx};
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::{Choice, FieldDef, FieldOptions, FieldType, PALETTE, invalid, new_choice_id};
use crate::time;

/// 导入的上限（合同 §0.3），都能用环境变量调。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportLimits {
    /// 单个文件最大多少字节（默认 50 MB）
    pub max_bytes: i64,
    /// 一个文件最多多少行数据（默认 50 万）
    pub max_rows: i64,
    /// 全部目标合计不超过这么多行就同步导（默认 1 万）
    pub sync_rows: i64,
    /// 源文件在盘上留多少小时（默认 24）
    pub temp_hours: i64,
}

pub const DEFAULT_MAX_BYTES: i64 = 50 * 1024 * 1024;
pub const DEFAULT_MAX_ROWS: i64 = 500_000;
pub const DEFAULT_SYNC_ROWS: i64 = 10_000;
pub const DEFAULT_TEMP_HOURS: i64 = 24;

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            max_rows: DEFAULT_MAX_ROWS,
            sync_rows: DEFAULT_SYNC_ROWS,
            temp_hours: DEFAULT_TEMP_HOURS,
        }
    }
}

impl ImportLimits {
    /// 环境变量：MT_IMPORT_MAX_MB（按 MB）、MT_IMPORT_MAX_ROWS、MT_IMPORT_SYNC_ROWS、MT_IMPORT_TEMP_HOURS。
    /// 没设或空 = 默认；不是正整数 → 配置错误。
    pub fn from_env() -> Result<Self, AppError> {
        Ok(Self {
            max_bytes: positive_env("MT_IMPORT_MAX_MB", DEFAULT_MAX_BYTES / 1024 / 1024)?
                * 1024
                * 1024,
            max_rows: positive_env("MT_IMPORT_MAX_ROWS", DEFAULT_MAX_ROWS)?,
            sync_rows: positive_env("MT_IMPORT_SYNC_ROWS", DEFAULT_SYNC_ROWS)?,
            temp_hours: positive_env("MT_IMPORT_TEMP_HOURS", DEFAULT_TEMP_HOURS)?,
        })
    }
}

fn positive_env(key: &str, default: i64) -> Result<i64, AppError> {
    let raw = std::env::var(key).unwrap_or_default();
    if raw.trim().is_empty() {
        return Ok(default);
    }
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            AppError::new(ErrorCode::ConfigInvalid, format!("{key} 必须是正整数"))
                .with_details(serde_json::json!({ "key": key, "value": raw }))
        })
}

/// 分析结果里每列给几个样例
pub const MAX_SAMPLE: usize = 5;
/// 类型推断只看每列前多少个非空值
pub const INFER_ROWS: usize = 200;
/// 不同值不超过这么多、行数够多，才建议单选
const MAX_DISTINCT: usize = 30;
const MIN_SELECT_ROWS: i64 = 20;
/// 建议的单选选项最多列多少个
pub const MAX_CHOICES: usize = 50;
/// 异步导入每块多少行一个事务
pub const IMPORT_CHUNK_ROWS: i64 = 1000;
/// 结果里最多列多少条错误
pub const MAX_ERRORS: usize = 100;

// ───────────── 文件：认格式、编码、分隔符 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceFormat {
    Json,
    Jsonl,
    Csv,
    Xlsx,
}

/// 一个源文件长什么样（分析结果的一部分，提交时照着再读一遍）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    pub format: SourceFormat,
    pub encoding: String,
    /// CSV 的分隔符；XLSX 没有这个概念
    pub delimiter: Option<String>,
}

/// 认文件：XLSX 看魔数，其余当文本（UTF-8 优先，不是合法 UTF-8 就按 GB18030），分隔符按前 10 条记录的列数一致性推断。
pub fn detect(bytes: &[u8], file_name: &str) -> Result<SourceInfo, AppError> {
    if bytes.is_empty() {
        return Err(invalid("file", "文件是空的"));
    }
    let ext = file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_zip = bytes.len() >= 4 && &bytes[..4] == b"PK\x03\x04";
    match ext.as_str() {
        "json" | "jsonl" | "ndjson" => {
            return Ok(SourceInfo {
                format: if ext == "json" {
                    SourceFormat::Json
                } else {
                    SourceFormat::Jsonl
                },
                encoding: "UTF-8".into(),
                delimiter: None,
            });
        }
        "xls" | "xlsb" | "ods" => {
            return Err(invalid(
                "file",
                "只支持 CSV / TSV / XLSX；老的 Excel 文件请另存为 .xlsx",
            ));
        }
        "xlsx" if !is_zip => {
            return Err(invalid("file", "这不是一个 XLSX 文件（打不开）"));
        }
        _ => {}
    }
    if ext == "xlsx" || is_zip {
        return Ok(SourceInfo {
            format: SourceFormat::Xlsx,
            encoding: "utf-8".into(),
            delimiter: None,
        });
    }
    let encoding = if std::str::from_utf8(strip_bom(bytes)).is_ok() {
        "utf-8"
    } else {
        "gb18030"
    };
    let text = decode_text(bytes)?;
    Ok(SourceInfo {
        format: SourceFormat::Csv,
        encoding: encoding.into(),
        delimiter: Some(detect_delimiter(&text).to_string()),
    })
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes)
}

/// 文本文件解成字符串（带不带 BOM 都行）。
pub fn decode_text(bytes: &[u8]) -> Result<String, AppError> {
    let body = strip_bom(bytes);
    if let Ok(s) = std::str::from_utf8(body) {
        return Ok(s.to_string());
    }
    let (cow, _) = encoding_rs::GB18030.decode_without_bom_handling(body);
    Ok(cow.into_owned())
}

/// 只看引号外的分隔符，跨行引号也延续到下一行。优先选表头中存在且列数稳定的候选。
fn detect_delimiter(text: &str) -> char {
    let candidates = [',', '\t', ';'];
    let mut records = Vec::with_capacity(10);
    let mut counts = [0usize; 3];
    let mut quoted = false;
    let mut nonempty = false;
    for c in text.chars().chain(['\n']) {
        if c == '\n' && !quoted {
            if nonempty {
                records.push(counts);
                if records.len() == 10 {
                    break;
                }
            }
            counts = [0; 3];
            nonempty = false;
            continue;
        }
        nonempty |= !c.is_whitespace();
        if c == '"' {
            // 双引号转义会连续切换两次，不改变状态。
            quoted = !quoted;
        } else if !quoted && let Some(i) = candidates.iter().position(|&d| d == c) {
            counts[i] += 1;
        }
    }
    let Some(header) = records.first() else {
        return ',';
    };
    (0..candidates.len())
        .filter(|&i| header[i] > 0)
        .max_by_key(|&i| {
            (
                records.iter().filter(|r| r[i] == header[i]).count(),
                header[i],
                std::cmp::Reverse(i),
            )
        })
        .map_or(',', |i| candidates[i])
}

// ───────────── 读 sheet ─────────────

/// 一个 sheet 的一行：line 是文件里的行号（表头是第 1 行），cells 是这一行的原始文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line: usize,
    /// 保留原始空白。None 表示空格子，类型确定后再按需裁剪。
    pub cells: Vec<Option<String>>,
}

/// 一行行的迭代（借用打开的文件）。
pub struct SheetRows<'a> {
    rows: std::slice::Iter<'a, (usize, Vec<Option<String>>)>,
}

impl Iterator for SheetRows<'_> {
    type Item = Result<Row, AppError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.rows.next().map(|(line, cells)| {
            Ok(Row {
                line: *line,
                cells: cells.clone(),
            })
        })
    }
}

/// 自己切 CSV / TSV（RFC 4180）：返回 (行号, 每格原文)。行号从 1 起、是这一行第一个字符所在的行，空行也占号；
/// 引号里的换行不切断记录，双写的引号是一个引号。没用 csv 这个 crate 是因为它的 position() 报的是读缓冲的位置，行号会窜。
fn split_records(text: &str, delim: char) -> Vec<(usize, Vec<String>)> {
    let mut out: Vec<(usize, Vec<String>)> = Vec::new();
    let mut chars = text.chars().peekable();
    let mut line = 1usize;
    let mut row_line = 1usize;
    let mut cells: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_quotes = false;
    let mut started = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cell.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                if c == '\n' {
                    line += 1;
                }
                cell.push(c);
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => {
                in_quotes = true;
                started = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                push_row(&mut out, row_line, &mut cells, &mut cell, started);
                line += 1;
                row_line = line;
                started = false;
            }
            c if c == delim => {
                cells.push(std::mem::take(&mut cell));
                started = true;
            }
            _ => {
                cell.push(c);
                started = true;
            }
        }
    }
    push_row(&mut out, row_line, &mut cells, &mut cell, started);
    out
}

/// 一行读完：没有任何内容的行（只有换行）不收；其它把最后一格补上。
fn push_row(
    out: &mut Vec<(usize, Vec<String>)>,
    line: usize,
    cells: &mut Vec<String>,
    cell: &mut String,
    started: bool,
) {
    if !started {
        return;
    }
    cells.push(std::mem::take(cell));
    out.push((line, std::mem::take(cells)));
}

fn cell(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// 一个 sheet 读出来的全部行。
struct SheetData {
    /// 行号从 1 起（表头在第 1 行）；整行都空的行已经去掉
    rows: Vec<(usize, Vec<Option<String>>)>,
}

/// 打开的源文件：列出 sheet、逐个读行。
pub struct Opened {
    info: SourceInfo,
    sheets: Vec<(String, SheetData)>,
}

impl Opened {
    /// (sheet 下标, 名字)。CSV / TSV 永远只有一个 sheet，名字取文件名去掉后缀。
    pub fn names(&self) -> Vec<(usize, String)> {
        self.sheets
            .iter()
            .enumerate()
            .map(|(i, (n, _))| (i, n.clone()))
            .collect()
    }

    pub fn rows(&self, sheet: usize) -> Result<SheetRows<'_>, AppError> {
        let (_, s) = self
            .sheets
            .get(sheet)
            .ok_or_else(|| invalid("sheet", format!("没有第 {} 个 sheet", sheet + 1)))?;
        Ok(SheetRows {
            rows: s.rows.iter(),
        })
    }

    pub fn info(&self) -> &SourceInfo {
        &self.info
    }
}

// 直接反序列化成 Value 会静默覆盖同名键。先逐层校验，再把对象展开为可映射的列。
struct ImportValue(Value);

impl<'de> serde::Deserialize<'de> for ImportValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, Visitor};
        struct Cell;
        impl<'de> Visitor<'de> for Cell {
            type Value = ImportValue;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("对象或标量，不支持数组单元格")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key.is_empty() || key.trim() != key || out.contains_key(&key) {
                        return Err(A::Error::custom("字段名为空、首尾有空格或重复"));
                    }
                    let v = map.next_value::<ImportValue>()?.0;
                    out.insert(key, v);
                    if out.len() > 500 {
                        return Err(A::Error::custom("JSON 最多 500 列"));
                    }
                }
                Ok(ImportValue(Value::Object(out)))
            }
            fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
                Ok(ImportValue(Value::Null))
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ImportValue(v.into()))
            }
            fn visit_bool<E: Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(ImportValue(v.into()))
            }
            fn visit_i64<E: Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(ImportValue(v.into()))
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(ImportValue(v.into()))
            }
            fn visit_f64<E: Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(ImportValue(v.into()))
            }
        }
        d.deserialize_any(Cell)
    }
}

fn flatten_json(
    input: serde_json::Map<String, Value>,
    prefix: &str,
    out: &mut serde_json::Map<String, Value>,
) -> Result<(), AppError> {
    for (k, v) in input {
        let path = if prefix.is_empty() {
            k
        } else {
            format!("{prefix}.{k}")
        };
        if let Value::Object(child) = v {
            flatten_json(child, &path, out)?;
        } else if out.insert(path, v).is_some() || out.len() > 500 {
            return Err(invalid("file", "JSON 展开后字段名冲突或超过 500 列"));
        }
    }
    Ok(())
}

/// 整个读进来（XLSX 解析一次，之后可以反复读各个 sheet；CSV 也先读成行）。
/// 行数超过上限 → IMPORT_TOO_LARGE；一个字段都解析不出来 → VALIDATION_FAILED。
pub fn open(bytes: &[u8], file_name: &str, max_rows: i64) -> Result<Opened, AppError> {
    open_with_delimiter(bytes, file_name, max_rows, None)
}

/// 可选的 CSV 分隔符来自上传向导或已保存的分析结果，读回时必须沿用。
pub fn open_with_delimiter(
    bytes: &[u8],
    file_name: &str,
    max_rows: i64,
    delimiter: Option<&str>,
) -> Result<Opened, AppError> {
    let mut info = detect(bytes, file_name)?;
    if let Some(d) = delimiter {
        if info.format != SourceFormat::Csv || !matches!(d, "," | "\t" | ";") {
            return Err(invalid(
                "delimiter",
                "仅 CSV / TSV 文本支持指定逗号、制表符或分号",
            ));
        }
        info.delimiter = Some(d.into());
    }
    let mut sheets: Vec<(String, SheetData)> = Vec::new();
    match info.format {
        SourceFormat::Json | SourceFormat::Jsonl => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| invalid("file", "JSON 文件需要 UTF-8 编码"))?
                .trim_start_matches('\u{feff}');
            let mut objects = Vec::new();
            let mut headers = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut add = |line: usize, ImportValue(v): ImportValue| -> Result<(), AppError> {
                if objects.len() as i64 >= max_rows {
                    return Err(too_large_rows(max_rows));
                }
                let Value::Object(obj) = v else {
                    return Err(invalid("file", format!("第 {line} 行需要对象")));
                };
                let mut flat = serde_json::Map::new();
                flatten_json(obj, "", &mut flat)?;
                for k in flat.keys() {
                    if seen.insert(k.clone()) {
                        headers.push(k.clone());
                    }
                }
                if headers.len() > 500 || headers.len() * (objects.len() + 1) > 5_000_000 {
                    return Err(invalid("file", "JSON 最多 500 列、500 万个单元格"));
                }
                objects.push((line, flat));
                Ok(())
            };
            if info.format == SourceFormat::Json {
                let values: Vec<ImportValue> = serde_json::from_str(text)
                    .map_err(|e| invalid("file", format!("JSON 对象数组解析失败：{e}")))?;
                for (i, v) in values.into_iter().enumerate() {
                    add(i + 1, v)?;
                }
            } else {
                for (i, line) in text
                    .lines()
                    .enumerate()
                    .filter(|(_, s)| !s.trim().is_empty())
                {
                    add(
                        i + 1,
                        serde_json::from_str(line).map_err(|e| {
                            invalid("file", format!("第 {} 行 JSON 无效：{e}", i + 1))
                        })?,
                    )?;
                }
            }
            if headers.is_empty() {
                return Err(invalid("file", "JSON 没有可导入字段"));
            }
            let mut rows = vec![(0, headers.iter().cloned().map(Some).collect())];
            for (line, mut obj) in objects {
                rows.push((
                    line,
                    headers
                        .iter()
                        .map(|h| match obj.remove(h) {
                            None | Some(Value::Null) => None,
                            Some(Value::String(s)) => Some(s),
                            Some(v) => Some(v.to_string()),
                        })
                        .collect(),
                ));
            }
            sheets.push((
                file_name.rsplit_once('.').map_or(file_name, |x| x.0).into(),
                SheetData { rows },
            ));
        }
        SourceFormat::Xlsx => {
            let mut wb = Xlsx::new(Cursor::new(bytes))
                .map_err(|e| invalid("file", format!("XLSX 打不开：{e}")))?;
            for (name, range) in wb.worksheets() {
                // 用到区域左上角在第几行，行号要算上它（前面空着的行也算行）
                let first = range.start().map(|c| c.0).unwrap_or(0) as usize;
                let mut rows = Vec::new();
                for (i, r) in range.rows().enumerate() {
                    let cells: Vec<Option<String>> = r.iter().map(xlsx_cell).collect();
                    if cells.iter().all(Option::is_none)
                        || (rows.is_empty() && cells.iter().flatten().all(|s| s.trim().is_empty()))
                    {
                        continue;
                    }
                    rows.push((first + i + 1, cells));
                    if i as i64 > max_rows {
                        return Err(too_large_rows(max_rows));
                    }
                }
                sheets.push((name, SheetData { rows }));
            }
        }
        SourceFormat::Csv => {
            let text = decode_text(bytes)?;
            let delimiter = info
                .delimiter
                .as_deref()
                .and_then(|d| d.chars().next())
                .unwrap_or(',');
            let mut rows = Vec::new();
            let mut count = 0i64;
            for (line, raw) in split_records(&text, delimiter) {
                let cells: Vec<Option<String>> = raw.iter().map(|s| cell(s)).collect();
                if cells.iter().all(Option::is_none)
                    || (rows.is_empty() && cells.iter().flatten().all(|s| s.trim().is_empty()))
                {
                    continue;
                }
                rows.push((line, cells));
                count += 1;
                if count > max_rows.saturating_add(1) {
                    return Err(too_large_rows(max_rows));
                }
            }
            let stem = file_name
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(file_name)
                .to_string();
            sheets.push((stem, SheetData { rows }));
        }
    }
    if sheets.iter().all(|(_, s)| s.rows.is_empty()) {
        return Err(invalid("file", "文件里没有内容"));
    }
    Ok(Opened { info, sheets })
}

/// 文件太大（按字节）。接口层读 multipart 时就拦，这里兜底。
pub fn too_large_bytes(limit: i64) -> AppError {
    AppError::new(
        ErrorCode::ImportTooLarge,
        format!("文件超过上限 {} MB", limit / 1_000_000),
    )
    .with_details(serde_json::json!({ "bytes": null, "limit": limit, "kind": "bytes" }))
}

fn too_large_rows(limit: i64) -> AppError {
    AppError::new(
        ErrorCode::ImportTooLarge,
        format!("行数超过上限 {limit} 行"),
    )
    .with_details(serde_json::json!({ "rows": null, "limit": limit, "kind": "rows" }))
}

/// 电子表格用 _x000D_ 表示回车，字面量 _x000D_ 会写成 _x005F_x000D_。
/// 只扫描输入一次，避免把已经还原的字面量再解释成换行。
fn xlsx_text(s: &str) -> Option<String> {
    if !s.contains("_x") {
        return cell(s);
    }
    static ESCAPE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"_x(000[DdAa9]|005[Ff])_").unwrap());
    Some(
        ESCAPE
            .replace_all(s, |m: &regex::Captures<'_>| match &m[1] {
                "000D" | "000d" => "\r",
                "000A" | "000a" => "\n",
                "0009" => "\t",
                _ => "_",
            })
            .into_owned(),
    )
}

fn xlsx_cell(d: &Data) -> Option<String> {
    match d {
        Data::Empty => None,
        Data::Int(i) => Some(i.to_string()),
        Data::Float(f) => Some(fmt_float(*f)),
        Data::String(s) => xlsx_text(s),
        Data::DateTimeIso(s) | Data::DurationIso(s) => cell(s),
        Data::Bool(b) => Some(b.to_string()),
        Data::DateTime(edt) => {
            // calamine 保存了工作簿的 1900/1904 日期系统，不能取出序列数后猜原点。
            if !edt.is_datetime()
                || !edt.as_f64().is_finite()
                || !(0.0..2_958_466.0).contains(&edt.as_f64())
            {
                return Some(fmt_float(edt.as_f64()));
            }
            edt.as_datetime().map(|dt| {
                if dt.time() == NaiveTime::MIN {
                    dt.date().to_string()
                } else {
                    dt.format("%Y-%m-%d %H:%M:%S%.f").to_string()
                }
            })
        }
        Data::Error(e) => Some(e.to_string()),
    }
}

/// XLSX 的数值格写成文本：整数不带 .0，其余按最短能还原的写法。
fn fmt_float(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        (f as i64).to_string()
    } else {
        f.to_string()
    }
}

/// Excel 的日期序列数（起点 1899-12-30，这样 61 正好是 1900-03-01，与 Excel 的显示一致）→ 不带时区的时间。
pub fn excel_serial(n: f64) -> Option<NaiveDateTime> {
    if !n.is_finite() || !(1.0..2_958_465.0).contains(&n) {
        return None;
    }
    let days = n.floor() as i64;
    let date = NaiveDate::from_ymd_opt(1899, 12, 30)? + Duration::days(days);
    let secs = ((n - days as f64) * 86_400.0).round().clamp(0.0, 86_399.0) as u32;
    let time = NaiveTime::from_num_seconds_from_midnight_opt(secs, 0)?;
    Some(date.and_time(time))
}

// ───────────── 表头 ─────────────

/// 表头重名变成「名字 (2)」「名字 (3)」；空的叫「列 N」。
pub fn clean_headers(raw: &[Option<String>]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    raw.iter()
        .enumerate()
        .map(|(i, c)| {
            let base = c
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("列 {}", i + 1));
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                base
            } else {
                format!("{base} ({n})")
            }
        })
        .collect()
}

// ───────────── 分析：每列像什么类型 ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnAnalysis {
    pub index: usize,
    pub name: String,
    pub suggested_type: FieldType,
    /// 建议是数字时的小数位（0 – 8）
    pub suggested_precision: Option<u8>,
    pub sample: Vec<String>,
    /// 不同值的个数；超过 30 记 31
    pub distinct: i64,
    /// 建议是单选时，按出现次数排序的选项名（最多 50 个）
    pub suggested_choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetAnalysis {
    pub index: usize,
    pub name: String,
    /// 数据行数（不含表头）
    pub rows: i64,
    pub columns: Vec<ColumnAnalysis>,
}

#[derive(Default)]
struct ColState {
    seen: usize,
    number_ok: bool,
    checkbox_ok: bool,
    date_ok: bool,
    datetime_ok: bool,
    max_decimals: u32,
    sample: Vec<String>,
    /// 名字 → (出现次数, 第一次出现的序号)
    distinct: HashMap<String, (usize, usize)>,
    overflow: bool,
}

/// 边读边统计：类型只看每列前 200 个非空值，不同值最多数到 31。
#[derive(Default)]
pub struct Analyzer {
    cols: Vec<ColState>,
    pub rows: i64,
}

impl Analyzer {
    pub fn new(width: usize) -> Self {
        Self {
            cols: (0..width)
                .map(|_| ColState {
                    number_ok: true,
                    checkbox_ok: true,
                    date_ok: true,
                    datetime_ok: true,
                    ..ColState::default()
                })
                .collect(),
            rows: 0,
        }
    }

    pub fn push(&mut self, row: &[Option<String>], first_seen: usize) {
        for (i, raw) in row.iter().enumerate().take(self.cols.len()) {
            let Some(raw) = raw else { continue };
            let c = &mut self.cols[i];
            if c.sample.len() < MAX_SAMPLE {
                c.sample.push(raw.clone());
            }
            // 类型和选项名仍按裁去空白后的内容推断，样本和原值不变。
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            if !c.overflow {
                match c.distinct.get_mut(raw) {
                    Some((n, _)) => *n += 1,
                    None => {
                        if c.distinct.len() > MAX_DISTINCT {
                            c.overflow = true;
                        } else {
                            c.distinct.insert(raw.to_owned(), (1, first_seen));
                        }
                    }
                }
            }
            if c.seen < INFER_ROWS {
                c.seen += 1;
                if let Some((f, decimals)) = parse_number(raw) {
                    if f.is_finite() {
                        c.max_decimals = c.max_decimals.max(decimals);
                    } else {
                        c.number_ok = false;
                    }
                } else {
                    c.number_ok = false;
                }
                c.checkbox_ok &= parse_checkbox(raw).is_some();
                c.date_ok &= parse_date(raw).is_some();
                c.datetime_ok &= parse_datetime(raw, Tz::UTC).is_some();
            }
        }
        self.rows += 1;
    }

    pub fn finish(self, index: usize, names: Vec<String>) -> SheetAnalysis {
        let columns = self
            .cols
            .into_iter()
            .zip(names)
            .enumerate()
            .map(|(i, (c, name))| {
                let distinct = if c.overflow {
                    (MAX_DISTINCT + 1) as i64
                } else {
                    c.distinct.len() as i64
                };
                // 行够多、不同值不多，而且确实有重复（整列全不一样更像标题 / 编号，当文本）
                let selectable = !c.overflow
                    && self.rows >= MIN_SELECT_ROWS
                    && (c.distinct.len() as i64) < self.rows;
                let (suggested_type, suggested_precision, suggested_choices) = if c.seen == 0 {
                    (FieldType::SingleLineText, None, Vec::new())
                } else if c.number_ok {
                    (
                        FieldType::Number,
                        Some(c.max_decimals.min(8) as u8),
                        Vec::new(),
                    )
                } else if c.checkbox_ok {
                    (FieldType::Checkbox, None, Vec::new())
                } else if c.date_ok {
                    (FieldType::Date, None, Vec::new())
                } else if c.datetime_ok {
                    (FieldType::DateTime, None, Vec::new())
                } else if selectable {
                    let mut counted: Vec<(String, usize, usize)> = c
                        .distinct
                        .into_iter()
                        .map(|(name, (n, first))| (name, n, first))
                        .collect();
                    counted.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
                    let choices = counted
                        .into_iter()
                        .take(MAX_CHOICES)
                        .map(|(name, _, _)| name)
                        .collect();
                    (FieldType::SingleSelect, None, choices)
                } else {
                    (FieldType::SingleLineText, None, Vec::new())
                };
                ColumnAnalysis {
                    index: i,
                    name,
                    suggested_type,
                    suggested_precision,
                    sample: c.sample,
                    distinct,
                    suggested_choices,
                }
            })
            .collect();
        SheetAnalysis {
            index,
            name: String::new(),
            rows: self.rows,
            columns,
        }
    }
}

/// 一个 sheet 分析一遍：表头 = 第一个非空行，之后每行都过一遍统计。
pub fn analyze_sheet(
    rows: impl Iterator<Item = Result<Row, AppError>>,
    index: usize,
) -> Result<SheetAnalysis, AppError> {
    let mut iter = rows;
    let header = match iter.next() {
        None => {
            return Ok(SheetAnalysis {
                index,
                name: String::new(),
                rows: 0,
                columns: Vec::new(),
            });
        }
        Some(Err(e)) => return Err(e),
        Some(Ok(row)) => row,
    };
    if header.cells.iter().all(Option::is_none) {
        return Err(invalid("file", "表头是空的"));
    }
    let names = clean_headers(&header.cells);
    let mut an = Analyzer::new(names.len());
    for (n, row) in iter.enumerate() {
        an.push(&row?.cells, n);
    }
    let sheet = an.finish(index, names);
    if sheet.columns.is_empty() {
        return Err(invalid("file", "一个字段都解析不出来"));
    }
    Ok(sheet)
}

// ───────────── 文本 → 值 ─────────────

/// 去掉首尾空白、千分位的逗号、货币符号；剩下的不是数字 → None。
/// 小数点后最多记到 8 位。
pub fn parse_number(raw: &str) -> Option<(f64, u32)> {
    let mut s = raw
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '\u{a0}' | '\u{2009}' | '\u{202f}')
        })
        .trim_matches(|c: char| matches!(c, '¥' | '￥' | '$' | '€' | '£' | '₩'))
        .to_string();
    if let Some(rest) = s.strip_prefix('-') {
        s = format!("-{}", rest);
    }
    let negative = s.starts_with('-');
    let body = s.trim_start_matches(['-', '+']);
    // 千分位：整数部分是 1,234,567 这种（首组 1 – 3 位、其余正好三位），小数部分不动
    let mut split = body.splitn(2, '.');
    let int_part = split.next().unwrap_or("");
    let frac = split.next();
    let grouped = int_part.contains(',') && {
        let mut groups = int_part.split(',');
        let head = groups.next().unwrap_or("");
        !head.is_empty()
            && head.len() <= 3
            && head.chars().all(|c| c.is_ascii_digit())
            && groups.all(|g| g.len() == 3 && g.chars().all(|c| c.is_ascii_digit()))
    };
    let plain: String = if grouped {
        let digits: String = int_part.chars().filter(|c| *c != ',').collect();
        match frac {
            Some(f) if !f.is_empty() => format!("{digits}.{f}"),
            _ => digits,
        }
    } else {
        body.to_string()
    };
    let plain = if negative { format!("-{plain}") } else { plain };
    // 百分号不自动换算（20% 就是文本），避免和人的直觉打架
    if plain.is_empty() || !plain.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let f = plain.parse::<f64>().ok()?;
    if !f.is_finite() {
        return None;
    }
    let decimals = plain
        .split_once('.')
        .map(|(_, d)| d.chars().filter(|c| c.is_ascii_digit()).count() as u32)
        .unwrap_or(0)
        .min(8);
    Some((f, decimals))
}

pub fn parse_checkbox(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "是" | "✓" | "√" => Some(true),
        "false" | "0" | "否" | "✗" | "×" => Some(false),
        _ => None,
    }
}

/// YYYY-MM-DD / YYYY/M/D / YYYY.M.D → 日历上存在的日期。
pub fn parse_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    let (y, rest) = s.split_once(['-', '/', '.'])?;
    let (m, d) = rest.split_once(['-', '/', '.'])?;
    NaiveDate::from_ymd_opt(
        y.parse().ok()?,
        m.trim_start_matches('0').parse().ok()?,
        d.trim_start_matches('0').parse().ok()?,
    )
}

/// 没有时区的时间：YYYY-MM-DD HH:mm[:ss]（分隔也认 / 和 .）→ 按给定时区当本地时间。
fn parse_naive_datetime(raw: &str, tz: Tz) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = raw.trim();
    let (date, clock) = s.split_once(' ')?;
    let time_part = if clock.contains(':') {
        clock
    } else {
        return None;
    };
    let (h, rest) = time_part.split_once(':')?;
    let (m, sec) = match rest.split_once(':') {
        Some((m, s)) => (m, s),
        None => (rest, "0"),
    };
    let date = parse_date(date)?;
    let (sec, nanos) = match sec.split_once('.') {
        Some((s, fraction))
            if !fraction.is_empty()
                && fraction.len() <= 9
                && fraction.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (
                s,
                fraction.parse::<u32>().ok()? * 10u32.pow(9 - fraction.len() as u32),
            )
        }
        _ => (sec, 0),
    };
    let naive = date.and_time(NaiveTime::from_hms_nano_opt(
        h.parse().ok()?,
        m.parse().ok()?,
        sec.parse().ok()?,
        nanos,
    )?);
    tz.from_local_datetime(&naive)
        .single()
        .map(|d| d.naive_utc().and_utc())
}

/// 能当时间读的：ISO（带 Z 或偏移）、YYYY-MM-DD HH:mm[:ss]（按时区）。
pub fn parse_datetime(raw: &str, tz: Tz) -> Option<chrono::DateTime<chrono::Utc>> {
    time::parse(raw).or_else(|| parse_naive_datetime(raw, tz))
}

/// 转换要用的上下文。
#[derive(Debug, Clone, Copy)]
pub struct ConvertCtx {
    /// 解析没有时区的时间、Excel 日期时用
    pub time_zone: Tz,
    /// 这个 sheet 来自 XLSX：纯数字可以按 Excel 日期序列数读
    pub excel_dates: bool,
    /// 单选 / 多选遇到没有的选项：true = 自动新建，false = 记错误
    pub new_choices: bool,
}

/// 一格转出来的：字段的键、值（None = 空）、这一格新建的选项。
#[derive(Debug, Clone)]
pub struct Converted {
    pub key: String,
    pub value: Option<Value>,
    pub new_choices: Vec<Choice>,
}

pub fn convert(field: &FieldDef, raw: Option<&str>, ctx: &ConvertCtx) -> Result<Converted, String> {
    let mut out = Converted {
        key: field.key.clone(),
        value: None,
        new_choices: Vec::new(),
    };
    let raw = match field.ty {
        FieldType::SingleLineText | FieldType::LongText => raw,
        _ => raw.map(str::trim),
    };
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(out);
    };
    out.value = Some(match field.ty {
        FieldType::Collaborator => Value::Array(raw.split([',','，',';']).map(|s|uuid::Uuid::parse_str(s.trim()).map(|id|Value::String(id.to_string())).map_err(|_|"请填写成员 UUID".to_string())).collect::<Result<Vec<_>,_>>()?),
        FieldType::CreatedBy|FieldType::UpdatedBy=>return Err("系统成员字段不能导入".into()),
        FieldType::SingleLineText | FieldType::LongText => Value::String(raw.to_string()),
        FieldType::Number => serde_json::Number::from_f64(
            parse_number(raw)
                .ok_or_else(|| format!("不是数字：{raw}"))?
                .0,
        )
        .map(Value::Number)
        .ok_or_else(|| format!("不是数字：{raw}"))?,
        FieldType::Checkbox => Value::Bool(
            parse_checkbox(raw).ok_or_else(|| format!("不是勾选（true / false）：{raw}"))?,
        ),
        FieldType::Date => match parse_date(raw) {
            Some(d) => Value::String(d.format("%Y-%m-%d").to_string()),
            None if ctx.excel_dates => match excel_serial(
                parse_number(raw)
                    .ok_or_else(|| format!("不是日期：{raw}"))?
                    .0,
            ) {
                Some(dt) => Value::String(dt.date().format("%Y-%m-%d").to_string()),
                None => return Err(format!("不是日期：{raw}")),
            },
            None if looks_like_date(raw) => return Err(format!("日历上没有这一天：{raw}")),
            None => return Err(format!("不是日期（YYYY-MM-DD）：{raw}")),
        },
        FieldType::DateTime => Value::String(match time::parse(raw) {
            Some(dt) => time::fmt(dt),
            None => match parse_naive_datetime(raw, ctx.time_zone) {
                Some(dt) => time::fmt(dt),
                None if ctx.excel_dates && parse_date(raw).is_some() => {
                    let dt = parse_naive_datetime(&format!("{raw} 00:00:00"),ctx.time_zone)
                        .ok_or_else(|| format!("不是时间：{raw}"))?;
                    time::fmt(dt)
                }
                None if ctx.excel_dates => {
                    let n = parse_number(raw)
                        .ok_or_else(|| format!("不是时间：{raw}"))?
                        .0;
                    let naive = excel_serial(n).ok_or_else(|| format!("不是时间：{raw}"))?;
                    let dt = ctx
                        .time_zone
                        .from_local_datetime(&naive)
                        .single()
                        .ok_or_else(|| {
                            format!("这个时间在 {tz} 不存在：{raw}", tz = ctx.time_zone.name())
                        })?;
                    time::fmt(dt.naive_utc().and_utc())
                }
                None => return Err(format!("不是时间：{raw}")),
            },
        }),
        FieldType::SingleSelect => {
            let (id, created) = choose(field, raw, ctx)?;
            out.new_choices = created;
            Value::String(id)
        }
        FieldType::MultiSelect => {
            // 旧文件的单个标签可能本身含逗号。带歧义的组合由导出端写成 JSON 数组。
            let encoded = if raw.starts_with('[') {
                serde_json::from_str::<Vec<String>>(raw).ok()
            } else {
                None
            };
            let names = if field.choices().iter().any(|c| c.name == raw) {
                vec![raw]
            } else if let Some(values) = &encoded {
                values.iter().map(String::as_str).collect()
            } else {
                raw.split([',', '，', '、', '|']).collect()
            };
            let mut seen = std::collections::HashSet::new();
            let mut ids = Vec::new();
            for name in names.into_iter().map(str::trim) {
                if name.is_empty() || !seen.insert(name) {
                    continue;
                }
                let (id, created) = choose(field, name, ctx)?;
                out.new_choices.extend(created);
                ids.push(Value::String(id));
            }
            if ids.is_empty() {
                return Ok(out);
            }
            Value::Array(ids)
        }
        FieldType::AutoNumber
        | FieldType::CreatedAt
        | FieldType::UpdatedAt
        | FieldType::Button
        | FieldType::Attachment
        // 关联要按 uuid 链到已有记录，导入的表格里没有；派生字段读时直算没有值。
        | FieldType::Link
        | FieldType::Rollup
        | FieldType::ConditionalRollup
        | FieldType::Formula => return Err("这个类型的字段不能导入".into()),
    });
    Ok(out)
}

fn looks_like_date(raw: &str) -> bool {
    let s = raw.trim();
    s.len() >= 8
        && s.chars().next().is_some_and(|c| c.is_ascii_digit())
        && s.contains(['-', '/', '.'])
        && !s.contains(' ')
}

/// 按名字找选项；没有的话看要不要新建。返回 (选项 id, 新建的选项)。
fn choose(field: &FieldDef, name: &str, ctx: &ConvertCtx) -> Result<(String, Vec<Choice>), String> {
    if let Some(c) = field.choices().iter().find(|c| c.name == name) {
        return Ok((c.id.clone(), Vec::new()));
    }
    if !ctx.new_choices {
        return Err(format!("没有这个选项：{name}"));
    }
    let i = field.choices().len();
    let base = PALETTE[i % PALETTE.len()];
    let color = if i / PALETTE.len() % 2 == 1 {
        format!("{base}Light")
    } else {
        base.to_string()
    };
    let choice = Choice {
        id: new_choice_id(),
        name: name.to_string(),
        color: Some(color),
    };
    Ok((choice.id.clone(), vec![choice]))
}

/// 把这一格新建的选项并进字段（之后的行才认得它们；写完这一块由仓储层落库）。
pub fn apply_new_choices(field: &mut FieldDef, created: Vec<Choice>) {
    if created.is_empty() {
        return;
    }
    if let FieldOptions::Select { choices } = &mut field.options {
        for c in created {
            if !choices.iter().any(|x| x.id == c.id) {
                choices.push(c);
            }
        }
    }
}

// ───────────── 提交的入参 ─────────────

/// 出错的行：跳过，还是一行都不写（只在同步时生效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OnError {
    #[default]
    Skip,
    Abort,
}

/// 映射里「新建一个字段」。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewFieldSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default)]
    pub options: Option<FieldOptions>,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub is_required: bool,
}

/// 映射到已有字段。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldRef {
    pub field_id: Uuid,
}

/// 「新建一个字段」在映射里的样子：{newField: {…}}。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewFieldRef {
    pub new_field: NewFieldSpec,
}

/// 这一列对到哪：已有字段 {fieldId} / 新建字段 {newField: {…}} / 跳过（to 为 null）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum MappingTo {
    Field(FieldRef),
    New(NewFieldRef),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mapping {
    pub column: usize,
    pub to: Option<MappingTo>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTableName {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub sheet: usize,
    /// 有值 = 追加到已有表（newTable 忽略）
    pub table_id: Option<Uuid>,
    pub new_table: Option<NewTableName>,
    /// 没提到的列 = 跳过
    #[serde(default)]
    pub mapping: Vec<Mapping>,
}

/// POST /imports/{id}/commit 的请求体。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitRequest {
    #[serde(default)]
    pub on_error: OnError,
    #[serde(default = "yes")]
    pub new_choices: bool,
    /// 关联名称没有匹配时，是否在目标表自动新增记录。
    #[serde(default)]
    pub new_linked_records: bool,
    pub time_zone: Option<String>,
    pub targets: Vec<Target>,
}

fn yes() -> bool {
    true
}

/// 这一列导到哪个字段（校验过、建完表之后定下来的）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanColumn {
    pub column: usize,
    pub column_name: String,
    pub field_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTarget {
    pub sheet: usize,
    pub table_id: Uuid,
    pub name: String,
    /// 这次导入新建的表
    pub created: bool,
    pub columns: Vec<PlanColumn>,
    /// 这次导入新建的字段数
    pub created_fields: i64,
}

/// 校验过、表和字段都建好之后的导入计划（存进任务行，worker 照着跑）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    pub targets: Vec<PlanTarget>,
    pub on_error: OnError,
    pub new_choices: bool,
    #[serde(default)]
    pub new_linked_records: bool,
    pub time_zone: String,
    /// 全部目标合计多少行
    pub total_rows: i64,
    /// 有权限策略时，保存提交者在相关表上的范围，供后台导入查找关联记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<BTreeMap<Uuid, crate::scope::Scope>>,
}

/// 映射不成立 → 422 IMPORT_INVALID，details 带原因码和 sheet（合同 §1.2）。
pub fn import_invalid(reason: &str, sheet: usize, message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ImportInvalid, message).with_details(serde_json::json!({
        "reason": reason,
        "sheet": sheet,
    }))
}

/// 导入时可以新建的字段类型。关联字段需要先配置目标表。
pub fn is_importable(ty: FieldType) -> bool {
    !ty.is_read_only() && !ty.is_file() && !ty.is_link()
}

/// 已有字段可以接收关联名称；新建关联字段仍需先配置目标表。
pub fn is_mappable(ty: FieldType) -> bool {
    is_importable(ty) || ty.is_link()
}

// ───────────── 结果 ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowError {
    pub sheet: usize,
    /// 文件里的行号（表头算第 1 行）
    pub row: usize,
    pub column: String,
    pub reason: String,
    pub raw: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableResult {
    pub table_id: Uuid,
    pub name: String,
    pub inserted: i64,
    pub skipped: i64,
    /// 遇错中止时，当前表之前已成功写入但随事务回滚的行数。
    #[serde(default)]
    pub rolled_back: i64,
    pub created_fields: i64,
    pub created_choices: i64,
    #[serde(default)]
    pub created_linked_records: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub tables: Vec<TableResult>,
    /// 最多 100 条
    pub errors: Vec<RowError>,
    pub errors_truncated: bool,
    /// 同步导入、onError = abort、有错：出错的表整表回滚，已完成的其他表保留
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool,
}

impl ImportResult {
    pub fn push_error(&mut self, e: RowError) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(e);
        } else {
            self.errors_truncated = true;
        }
    }

    /// 通知正文用：「流水：导入 1230 行，跳过 4 行；客户：导入 10 行，跳过 0 行」
    pub fn summary(&self) -> String {
        self.tables
            .iter()
            .map(|t| format!("{}：导入 {} 行，跳过 {} 行", t.name, t.inserted, t.skipped))
            .collect::<Vec<_>>()
            .join("；")
    }

    pub fn inserted(&self) -> i64 {
        self.tables.iter().map(|t| t.inserted).sum()
    }
}

// ───────────── 测试 ─────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn info(bytes: &[u8], name: &str) -> SourceInfo {
        detect(bytes, name).unwrap()
    }

    #[test]
    fn detects_format_encoding_and_delimiter() {
        let utf8 = "a,b\n1,2\n".as_bytes();
        let i = info(utf8, "x.csv");
        assert_eq!(i.format, SourceFormat::Csv);
        assert_eq!(i.encoding, "utf-8");
        assert_eq!(i.delimiter.as_deref(), Some(","));

        let bom = [b"\xEF\xBB\xBF".as_slice(), "a;b".as_bytes()].concat();
        let i = info(&bom, "x.csv");
        assert_eq!(i.encoding, "utf-8");
        assert_eq!(i.delimiter.as_deref(), Some(";"));

        // 「姓名」的 GB18030 编码，不是合法 UTF-8
        let gb: &[u8] = &[0xD0, 0xD5, 0xC3, 0xFB, 0x2C, 0x31];
        let i = info(gb, "x.csv");
        assert_eq!(i.encoding, "gb18030");
        assert_eq!(decode_text(gb).unwrap(), "姓名,1");

        let tsv = "a\tb\n1\t2\n".as_bytes();
        assert_eq!(info(tsv, "x.tsv").delimiter.as_deref(), Some("\t"));

        assert_eq!(info(b"PK\x03\x04junk", "x.xlsx").format, SourceFormat::Xlsx);
        assert!(detect(b"", "x.csv").is_err());
        assert!(detect(b"a,b", "x.xls").is_err());
        assert!(detect(b"not a zip", "x.xlsx").is_err());
    }

    #[test]
    fn headers_are_deduped_and_named() {
        let raw = vec![
            Some("日期".to_string()),
            None,
            Some(" 日期 ".to_string()),
            Some("金额".to_string()),
            None,
        ];
        assert_eq!(
            clean_headers(&raw),
            ["日期", "列 2", "日期 (2)", "金额", "列 5"]
        );
    }

    fn cols(text: &str) -> Vec<ColumnAnalysis> {
        let opened = open(text.as_bytes(), "t.csv", 1_000_000).unwrap();
        analyze_sheet(opened.rows(0).unwrap(), 0).unwrap().columns
    }

    fn rows_csv(cols: &[&str], rows: usize, value: impl Fn(usize, usize) -> String) -> String {
        let mut s = String::new();
        s.push_str(&cols.join(","));
        s.push('\n');
        for r in 0..rows {
            let line: Vec<String> = (0..cols.len()).map(|c| value(r, c)).collect();
            s.push_str(&line.join(","));
            s.push('\n');
        }
        s
    }

    #[test]
    fn infers_types() {
        let text = rows_csv(
            &["日期", "金额", "时间", "勾", "状态", "备注", "空的"],
            25,
            |r, c| match c {
                0 => "2026/1/5".to_string(),
                1 => "\"1,234.50\"".to_string(),
                2 => "2026-01-02 03:04".to_string(),
                3 => {
                    if r % 2 == 0 {
                        "是".to_string()
                    } else {
                        "否".to_string()
                    }
                }
                4 => ["已支付", "待付", "已退"][r % 3].to_string(),
                5 => format!("备注 {r}"),
                _ => String::new(),
            },
        );
        let c = cols(&text);
        let ty = |i: usize| c[i].suggested_type;
        assert_eq!(ty(0), FieldType::Date);
        assert_eq!(ty(1), FieldType::Number);
        assert_eq!(c[1].suggested_precision, Some(2));
        assert_eq!(ty(2), FieldType::DateTime);
        assert_eq!(ty(3), FieldType::Checkbox);
        assert_eq!(ty(4), FieldType::SingleSelect);
        assert_eq!(c[4].suggested_choices, ["已支付", "待付", "已退"]);
        assert_eq!(c[4].distinct, 3);
        // 25 行 25 个不同值：整列没有重复，更像标题 / 编号 → 当文本（不是单选）
        assert_eq!(ty(5), FieldType::SingleLineText);
        assert_eq!(c[5].distinct, 25);
        assert_eq!(ty(6), FieldType::SingleLineText);
        assert_eq!(c[6].sample, Vec::<String>::new());
    }

    #[test]
    fn select_needs_enough_rows() {
        // 只有 5 行：不同值再少也只当文本
        let text = rows_csv(&["状态"], 5, |r, _| ["a", "b"][r % 2].to_string());
        let c = cols(&text);
        assert_eq!(c[0].suggested_type, FieldType::SingleLineText);
    }

    #[test]
    fn parses_values() {
        assert_eq!(parse_number(" ¥1,234.50 "), Some((1234.5, 2)));
        assert_eq!(parse_number("-3"), Some((-3.0, 0)));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number("20%"), None);
        assert_eq!(parse_checkbox("✓"), Some(true));
        assert_eq!(parse_checkbox("FALSE"), Some(false));
        assert_eq!(parse_checkbox("yes"), None);
        assert_eq!(parse_date("2026.2.3"), NaiveDate::from_ymd_opt(2026, 2, 3));
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("2026/13/1"), None);
        let sh = chrono_tz::Tz::Asia__Shanghai;
        let dt = parse_datetime("2026-01-02 03:04", sh).unwrap();
        assert_eq!(time::fmt(dt), "2026-01-01T19:04:00.000Z");
        assert_eq!(
            parse_datetime("2026-01-02T03:04:05.000Z", sh).map(time::fmt),
            Some("2026-01-02T03:04:05.000Z".to_string())
        );
        assert!(parse_datetime("2026-01-02", sh).is_none());
        assert_eq!(
            excel_serial(1.5).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()),
            Some("1899-12-31 12:00:00".to_string())
        );
        assert_eq!(
            excel_serial(61.0).map(|d| d.date().to_string()),
            Some("1900-03-01".to_string())
        );
        assert!(excel_serial(0.0).is_none() && excel_serial(f64::NAN).is_none());
    }

    fn field(ty: FieldType, options: Option<FieldOptions>) -> FieldDef {
        let now = time::now_ms();
        FieldDef {
            id: Uuid::nil(),
            table_id: Uuid::nil(),
            key: "abc".into(),
            name: "f".into(),
            ty,
            options: options.unwrap_or(FieldOptions::None),
            is_primary: false,
            is_required: false,
            is_unique: false,
            default_value: None,
            description: None,
            position: 1,
            invalidated: false,
            created_at: now,
            updated_at: now,
        }
    }

    fn select(names: &[&str]) -> FieldOptions {
        FieldOptions::Select {
            choices: names
                .iter()
                .enumerate()
                .map(|(i, n)| Choice {
                    id: format!("id{i}0000"),
                    name: n.to_string(),
                    color: None,
                })
                .collect(),
        }
    }

    #[test]
    fn csv_export_keeps_columns_and_ambiguous_multiselect_labels() {
        let field = field(
            FieldType::MultiSelect,
            Some(select(&["a,b", "甲|乙", "甲", "乙", "甲, 乙", "[\"a,b\"]"])),
        );
        let ctx = ConvertCtx {
            time_zone: chrono_tz::Tz::Asia__Shanghai,
            excel_dates: false,
            new_choices: true,
        };
        assert_eq!(
            convert(&field, Some("a,b"), &ctx).unwrap().value,
            Some(json!(["id00000"]))
        );
        let duplicate = convert(&field, Some("新标签,新标签"), &ctx).unwrap();
        assert_eq!(duplicate.new_choices.len(), 1);
        assert_eq!(duplicate.value, Some(json!([duplicate.new_choices[0].id])));
        for ids in [
            json!(["id00000"]),
            json!(["id00000", "id10000"]),
            json!(["id20000", "id30000"]),
        ] {
            let mut csv = crate::export::CsvWriter::new();
            csv.header(&["标题".into(), "内容".into()]);
            csv.line(&["测试".into(), "a;b;c;d".into()]);
            csv.line(&[
                "\"双引号\"\n;;;\t".into(),
                crate::export::cell(&field, &ids).text(),
            ]);
            let file = open(&csv.take(), "x.csv", 10).unwrap();
            assert_eq!(file.info().delimiter.as_deref(), Some(","));
            let rows = file
                .rows(0)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert!(rows.iter().all(|r| r.cells.len() == 2));
            assert_eq!(rows[1].cells[1].as_deref(), Some("a;b;c;d"));
            let result = convert(&field, rows[2].cells[1].as_deref(), &ctx).unwrap();
            assert_eq!(result.value, Some(ids));
            assert!(result.new_choices.is_empty());
        }
        assert_eq!(detect_delimiter("标题;内容\n测试;a,b,c,d\n"), ';');
        assert_eq!(detect_delimiter("标题\t内容\n测试\t\"a,\n;,;b\"\n"), '\t');
        assert_eq!(detect_delimiter("单列\n测试;a;b;c"), ',');
        assert!(open_with_delimiter(b"a,b", "x.csv", 10, Some("|")).is_err());
    }

    #[test]
    fn converts_cells() {
        let ctx = ConvertCtx {
            time_zone: chrono_tz::Tz::Asia__Shanghai,
            excel_dates: false,
            new_choices: true,
        };
        let text = field(FieldType::SingleLineText, None);
        assert_eq!(
            convert(&text, Some(" 甲 "), &ctx).unwrap().value,
            Some(json!(" 甲 "))
        );
        assert_eq!(convert(&text, None, &ctx).unwrap().value, None);

        let num = field(FieldType::Number, None);
        assert_eq!(
            convert(&num, Some("¥1,234.50"), &ctx).unwrap().value,
            Some(json!(1234.5))
        );
        assert!(
            convert(&num, Some("abc"), &ctx)
                .unwrap_err()
                .contains("不是数字")
        );

        let chk = field(FieldType::Checkbox, None);
        assert_eq!(
            convert(&chk, Some("是"), &ctx).unwrap().value,
            Some(json!(true))
        );
        assert!(convert(&chk, Some("maybe"), &ctx).is_err());

        let date = field(FieldType::Date, None);
        assert_eq!(
            convert(&date, Some("2026/2/3"), &ctx).unwrap().value,
            Some(json!("2026-02-03"))
        );
        assert_eq!(
            convert(&date, Some("2026-02-30"), &ctx).unwrap_err(),
            "日历上没有这一天：2026-02-30"
        );
        assert_eq!(
            convert(&date, Some("abc"), &ctx).unwrap_err(),
            "不是日期（YYYY-MM-DD）：abc"
        );

        let dt = field(FieldType::DateTime, None);
        assert_eq!(
            convert(&dt, Some("2026-01-02 03:04"), &ctx).unwrap().value,
            Some(json!("2026-01-01T19:04:00.000Z"))
        );

        let sel = field(FieldType::SingleSelect, Some(select(&["已支付"])));
        let hit = convert(&sel, Some("已支付"), &ctx).unwrap();
        assert_eq!(hit.value, Some(json!("id00000")));
        assert!(hit.new_choices.is_empty());
        let miss = convert(&sel, Some(" 待付 "), &ctx).unwrap();
        assert_eq!(
            miss.value
                .as_ref()
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap()
                .len(),
            8
        );
        assert_eq!(miss.new_choices.len(), 1);
        assert_eq!(miss.new_choices[0].name, "待付");
        assert_eq!(miss.new_choices[0].color.as_deref(), Some("brown"));
        let strict = ConvertCtx {
            new_choices: false,
            ..ctx
        };
        assert_eq!(
            convert(&sel, Some("待付"), &strict).unwrap_err(),
            "没有这个选项：待付"
        );

        let multi = field(FieldType::MultiSelect, Some(select(&["已支付", "已报销"])));
        assert_eq!(
            convert(&multi, Some("已报销, 已支付、 已报销"), &ctx)
                .unwrap()
                .value,
            Some(json!(["id10000", "id00000"]))
        );

        let ro = field(FieldType::AutoNumber, None);
        assert!(convert(&ro, Some("1"), &ctx).is_err());
    }

    #[test]
    fn native_excel_dates_respect_both_workbook_epochs_and_midnight() {
        use calamine::{ExcelDateTime, ExcelDateTimeType};
        let ctx = ConvertCtx {
            time_zone: chrono_tz::Asia::Shanghai,
            excel_dates: true,
            new_choices: false,
        };
        let as_day = field(FieldType::Date, None);
        let as_instant = field(FieldType::DateTime, None);
        let date = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        for (mac, epoch) in [(true, (1904, 1, 1)), (false, (1899, 12, 30))] {
            let serial = (date - NaiveDate::from_ymd_opt(epoch.0, epoch.1, epoch.2).unwrap())
                .num_days() as f64;
            let cell = |n| {
                xlsx_cell(&Data::DateTime(ExcelDateTime::new(
                    n,
                    ExcelDateTimeType::DateTime,
                    mac,
                )))
                .unwrap()
            };
            let day = cell(serial);
            assert_eq!(day, "2026-12-29");
            assert_eq!(
                convert(&as_day, Some(&day), &ctx).unwrap().value,
                Some(json!("2026-12-29"))
            );
            assert_eq!(
                convert(&as_instant, Some(&day), &ctx).unwrap().value,
                Some(json!("2026-12-28T16:00:00.000Z"))
            );
            let stamp = cell(serial + 58355.125 / 86400.0);
            assert_eq!(
                convert(&as_instant, Some(&stamp), &ctx).unwrap().value,
                Some(json!("2026-12-29T08:12:35.125Z"))
            );
        }
    }

    #[test]
    fn excel_dates_and_numbers_from_xlsx() {
        let ctx = ConvertCtx {
            time_zone: chrono_tz::Tz::Asia__Shanghai,
            excel_dates: true,
            new_choices: true,
        };
        let date = field(FieldType::Date, None);
        assert_eq!(
            convert(&date, Some("45000"), &ctx).unwrap().value,
            Some(json!("2023-03-15"))
        );
        let dt = field(FieldType::DateTime, None);
        assert_eq!(
            convert(&dt, Some("45000.5"), &ctx).unwrap().value,
            Some(json!("2023-03-15T04:00:00.000Z"))
        );
        assert_eq!(fmt_float(12.0), "12");
        assert_eq!(fmt_float(12.5), "12.5");
    }

    fn apply(
        field: &mut FieldDef,
        raw: Option<&str>,
        ctx: &ConvertCtx,
    ) -> Result<Option<Value>, String> {
        let c = convert(field, raw, ctx)?;
        apply_new_choices(field, c.new_choices);
        Ok(c.value)
    }

    #[test]
    fn new_choices_accumulate() {
        let ctx = ConvertCtx {
            time_zone: chrono_tz::Tz::Asia__Shanghai,
            excel_dates: false,
            new_choices: true,
        };
        let mut sel = field(FieldType::SingleSelect, Some(select(&[])));
        let a = apply(&mut sel, Some("甲"), &ctx).unwrap().unwrap();
        let again = apply(&mut sel, Some("甲"), &ctx).unwrap().unwrap();
        assert_eq!(a, again);
        assert_eq!(sel.choices().len(), 1);
        assert_eq!(sel.choices()[0].color.as_deref(), Some("gray"));
        assert!(!is_importable(FieldType::CreatedAt));
        assert!(is_importable(FieldType::MultiSelect));
    }

    #[test]
    fn json_and_jsonl_use_the_same_sheet_contract() {
        let a = open(
            br#"[{"name":"a","n":0},{"name":"b","flag":false}]"#,
            "a.json",
            2,
        )
        .unwrap();
        let b = open(
            br#"{"name":"a","n":0}
{"name":"b","flag":false}"#,
            "b.jsonl",
            2,
        )
        .unwrap();
        assert_eq!(a.sheets[0].1.rows, b.sheets[0].1.rows);
        assert!(open(br#"[{"a":1},{"a":2}]"#, "a.json", 1).is_err());
        let nested = open(br#"[{"account":{"name":"a"}}]"#, "n.json", 1).unwrap();
        assert_eq!(
            nested.sheets[0].1.rows[0].1[0].as_deref(),
            Some("account.name")
        );
        assert!(open(br#"{"n":1,"n":2}"#, "a.jsonl", 1).is_err());
        assert!(open(br#"[{"a":{"b":1},"a.b":2}]"#, "a.json", 1).is_err());
        assert!(open(br#"{"n":[1]}"#, "a.jsonl", 1).is_err());
    }

    #[test]
    fn csv_and_xlsx_preserve_text_and_literal_escapes() {
        use crate::export::{Cell, ExportFormat, SheetWriter};
        let values = [
            "  两端  ",
            "\t下一行缩进\n  正文\n",
            "第一行\r\n第二行\n\r末行\r",
            "_x000D_ _x000a_ _x0009_ _x005F_ _x0041_",
            "_x000D_\r\n_x005F_x000D_",
            "   ",
            "引号\"与逗号,\r\n\t_x000D_",
        ];
        for (format, name) in [
            (ExportFormat::Csv, "测试.csv"),
            (ExportFormat::Xlsx, "测试.xlsx"),
        ] {
            let mut writer = SheetWriter::new(
                format,
                "文本",
                &[" 标题 ".into(), "备注".into(), "数值".into()],
            )
            .unwrap();
            for text in values {
                writer
                    .line(&[
                        Cell::Text(text.into()),
                        Cell::Text(text.into()),
                        Cell::Text(" 12 ".into()),
                    ])
                    .unwrap();
            }
            let mut bytes = writer.take();
            bytes.extend(writer.finish().unwrap());
            let opened = open(&bytes, name, 100).unwrap();
            let summary = analyze_sheet(opened.rows(0).unwrap(), 0).unwrap();
            assert_eq!(summary.columns[0].name, "标题");
            assert_eq!(summary.columns[0].sample[0], values[0]);
            assert_eq!(summary.columns[2].suggested_type, FieldType::Number);
            let rows = opened
                .rows(0)
                .unwrap()
                .skip(1)
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(rows.len(), values.len());
            let ctx = ConvertCtx {
                time_zone: Tz::UTC,
                excel_dates: format == ExportFormat::Xlsx,
                new_choices: false,
            };
            let number = field(FieldType::Number, None);
            for (row, expected) in rows.iter().zip(values) {
                for (col, ty) in [FieldType::SingleLineText, FieldType::LongText]
                    .into_iter()
                    .enumerate()
                {
                    let raw = row.cells[col].as_deref();
                    assert_eq!(raw, Some(expected), "{name}");
                    assert_eq!(
                        convert(&field(ty, None), raw, &ctx).unwrap().value,
                        Some(json!(expected))
                    );
                }
                assert_eq!(
                    convert(&number, row.cells[2].as_deref(), &ctx)
                        .unwrap()
                        .value,
                    Some(json!(12.0))
                );
            }
            assert_eq!(convert(&number, Some("  "), &ctx).unwrap().value, None);
        }
    }

    #[test]
    fn reads_csv_with_quotes_and_blank_lines() {
        let text = "标题,金额\r\n\"甲, 乙\",1\r\n\r\n丙,2\r\n";
        let opened = open(text.as_bytes(), "流水.csv", 1000).unwrap();
        assert_eq!(opened.names(), [(0, "流水".to_string())]);
        let rows: Vec<Row> = opened.rows(0).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[1].cells,
            [Some("甲, 乙".to_string()), Some("1".to_string())]
        );
        // 行号是文件里的行号（表头第 1 行，空行也占号）
        assert_eq!(rows[0].line, 1);
        assert_eq!(rows[1].line, 2);
        assert_eq!(rows[2].line, 4);
        let sheet = analyze_sheet(opened.rows(0).unwrap(), 0).unwrap();
        assert_eq!(sheet.rows, 2);
        assert_eq!(sheet.columns[0].name, "标题");
        assert!(open("".as_bytes(), "x.csv", 1).is_err());
        assert!(open("a,b\n".as_bytes(), "x.csv", 1).is_ok());
    }

    #[test]
    fn row_cap_applies_to_data_rows() {
        let text = rows_csv(&["a"], 5, |r, _| r.to_string());
        assert_eq!(
            open(text.as_bytes(), "t.csv", 4).err().map(|e| e.code),
            Some(ErrorCode::ImportTooLarge)
        );
        assert!(open(text.as_bytes(), "t.csv", 5).is_ok());
    }

    #[test]
    fn mapping_shapes() {
        let spec: Result<NewFieldSpec, _> =
            serde_json::from_value(json!({ "name": "日期", "type": "date" }));
        assert!(spec.is_ok(), "NewFieldSpec: {:?}", spec.err());
        let fref: Result<FieldRef, _> =
            serde_json::from_value(json!({ "fieldId": "01936d6d-7a11-7000-8000-000000000002" }));
        assert!(fref.is_ok(), "FieldRef: {:?}", fref.err());
        for m in [
            json!({ "column": 0, "to": { "newField": { "name": "日期", "type": "date" } } }),
            json!({ "column": 1, "to": { "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } } }),
            json!({ "column": 2, "to": { "fieldId": "01936d6d-7a11-7000-8000-000000000002" } }),
            json!({ "column": 3, "to": null }),
            json!({ "column": 4 }),
        ] {
            let parsed: Result<Mapping, _> = serde_json::from_value(m.clone());
            assert!(parsed.is_ok(), "{m}: {:?}", parsed.err());
        }
        let req: CommitRequest = serde_json::from_value(json!({
            "targets": [
                { "sheet": 0, "tableId": null, "newTable": { "name": "流水" }, "mapping": [
                    { "column": 0, "to": { "newField": { "name": "日期", "type": "date" } } },
                    { "column": 1, "to": { "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } } },
                    { "column": 2, "to": { "fieldId": "01936d6d-7a11-7000-8000-000000000002" } },
                    { "column": 3, "to": null },
                    { "column": 4 }
                ]}
            ]
        }))
        .unwrap();
        assert_eq!(req.on_error, OnError::Skip);
        assert!(req.new_choices);
        assert!(req.time_zone.is_none());
        let Target { mapping, .. } = &req.targets[0];
        assert_eq!(mapping.len(), 5);
        assert!(matches!(&mapping[1].to, Some(MappingTo::New(n)) if n.new_field.is_primary));
        assert!(matches!(
            &mapping[2].to,
            Some(MappingTo::Field(FieldRef { .. }))
        ));
        assert!(mapping[3].to.is_none() && mapping[4].to.is_none());
        assert!(
            serde_json::from_value::<CommitRequest>(json!({ "targets": [], "onError": "ignore" }))
                .is_err()
        );
        assert!(
            serde_json::from_value::<Mapping>(
                json!({ "column": 0, "to": { "fieldId": "x", "extra": 1 } })
            )
            .is_err()
        );
        let plan = serde_json::to_value(ImportResult {
            aborted: false,
            ..ImportResult::default()
        })
        .unwrap();
        assert!(plan.get("aborted").is_none());
    }

    #[test]
    fn limits_from_env() {
        assert_eq!(ImportLimits::default().max_bytes, DEFAULT_MAX_BYTES);
        // 没设 = 默认（测试进程里可能被别的用例设过，只断言能解析出来）
        if let Ok(l) = ImportLimits::from_env() {
            assert!(l.max_rows > 0 && l.sync_rows > 0 && l.temp_hours > 0 && l.max_bytes > 0);
        }
    }
}
