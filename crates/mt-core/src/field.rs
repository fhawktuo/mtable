//! 字段：类型、选项、校验与值的规范化（业务说明书 §2.1；接口合同 docs/API-M1.md §1）。
//!
//! 存储细节：记录是「一行一 JSONB」，data 的键是字段的**短键**（key，表内唯一、不可变），
//! 不是对外暴露的 UUID——否则每行要为十几个字段各白付 36 字节的键。对外的 data 一律按字段 id。

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::formula::FormulaType;
use crate::query::Maybe;
use crate::text_format::{TextFormat, normalize_text_value, text_format_of};
use crate::time;

/// 选项与 Base 的调色板键。每色另有一个加 Light 后缀的浅色变体。
pub const PALETTE: &[&str] = &[
    "gray", "brown", "orange", "yellow", "green", "cyan", "blue", "purple", "pink", "red", "teal",
];

pub fn is_palette_key(s: &str) -> bool {
    if let Some(base) = s.strip_suffix("Light") {
        return PALETTE.contains(&base);
    }
    PALETTE.contains(&s)
}

pub const MAX_NAME_CHARS: usize = 255;
/// 单行文本的字符上限。
pub const MAX_SHORT_TEXT_CHARS: usize = 10_000;
/// 多行文本的字符上限（技术方案 D1：更长的内容以后走大字段表，不进 data）。
pub const MAX_LONG_TEXT_CHARS: usize = 20_000;
pub const MAX_CHOICES: usize = 500;
pub const MAX_MULTI_SELECT_ITEMS: usize = 100;
/// 一条记录在单个 link 字段里最多关联的记录数（合同 API-M7 §0.3）。真正的硬顶是 MAX_RECORD_BYTES。
pub const MAX_LINK_ITEMS: usize = 1_000;
/// 按钮字段（说明书 §2.11.4）：按钮文字与二次确认文案的上限。
pub const MAX_BUTTON_LABEL_CHARS: usize = 20;
pub const MAX_BUTTON_CONFIRM_CHARS: usize = 200;
/// 按钮可选的颜色。
pub const BUTTON_COLORS: [&str; 6] = ["blue", "green", "red", "yellow", "purple", "gray"];
/// 一条记录 data 序列化后的字节上限。
pub const MAX_RECORD_BYTES: usize = 256 * 1024;
/// 数字字段的绝对值上限：再大 float64 就没有整数精度了。
pub const MAX_NUMBER_ABS: f64 = 1e15;
/// 数字字段没带 precision 时的默认小数位（合同 API-M1 §1）。
pub const DEFAULT_NUMBER_PRECISION: u8 = 2;
/// 货币符号缺省值与长度上限（合同 F1 §1：非空、不超过 12 个 Unicode 标量、无控制字符）。
pub const DEFAULT_CURRENCY_SYMBOL: &str = "¥";
pub const MAX_CURRENCY_SYMBOL_CHARS: usize = 12;
/// 进度 / 评分没带 max 时的默认上限（合同 F1 §1）。
pub const DEFAULT_PROGRESS_MAX: f64 = 1.0;
pub const DEFAULT_RATING_MAX: f64 = 5.0;

/// 「参数不合法」错误，details 带出错的位置与原因（合同 §0）。
pub fn invalid(field: &str, reason: impl std::fmt::Display) -> AppError {
    let reason = reason.to_string();
    AppError::new(ErrorCode::ValidationFailed, format!("{field}：{reason}"))
        .with_details(serde_json::json!({ "field": field, "reason": reason }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldType {
    SingleLineText,
    LongText,
    Number,
    AutoNumber,
    SingleSelect,
    MultiSelect,
    Collaborator,
    CreatedBy,
    UpdatedBy,
    Checkbox,
    Date,
    DateTime,
    CreatedAt,
    UpdatedAt,
    Button,
    /// 附件（M5）：值是文件清单，每个文件先经 `POST /tables/{id}/files` 登记。
    Attachment,
    /// 关联（M7-A，合同 API-M7 §1）：值是目标记录 uuid 数组；双向时两端各存、
    /// 服务端同事务镜像写（actor=system，不触发自动化）。
    Link,
    /// 汇总（M7-B，合同 API-M7 §2）：读时直算不落库；agg=values 即查找引用 Lookup。
    Rollup,
    /// 条件汇总（M7-C，合同 API-M7 §3）：不建关联跨表聚合，筛选值可取本行字段。
    ConditionalRollup,
    /// 同行公式，读时计算。
    Formula,
}

impl FieldType {
    pub fn is_date(self) -> bool {
        matches!(
            self,
            Self::Date | Self::DateTime | Self::CreatedAt | Self::UpdatedAt
        )
    }

    pub const ALL: &'static [FieldType] = &[
        FieldType::SingleLineText,
        FieldType::LongText,
        FieldType::Number,
        FieldType::AutoNumber,
        FieldType::SingleSelect,
        FieldType::MultiSelect,
        FieldType::Collaborator,
        FieldType::CreatedBy,
        FieldType::UpdatedBy,
        FieldType::Checkbox,
        FieldType::Date,
        FieldType::DateTime,
        FieldType::CreatedAt,
        FieldType::UpdatedAt,
        FieldType::Button,
        FieldType::Attachment,
        FieldType::Link,
        FieldType::Rollup,
        FieldType::ConditionalRollup,
        FieldType::Formula,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FieldType::SingleLineText => "singleLineText",
            FieldType::LongText => "longText",
            FieldType::Number => "number",
            FieldType::AutoNumber => "autoNumber",
            FieldType::SingleSelect => "singleSelect",
            FieldType::MultiSelect => "multiSelect",
            FieldType::Collaborator => "collaborator",
            FieldType::CreatedBy => "createdBy",
            FieldType::UpdatedBy => "updatedBy",
            FieldType::Checkbox => "checkbox",
            FieldType::Date => "date",
            FieldType::DateTime => "dateTime",
            FieldType::CreatedAt => "createdAt",
            FieldType::UpdatedAt => "updatedAt",
            FieldType::Button => "button",
            FieldType::Attachment => "attachment",
            FieldType::Link => "link",
            FieldType::Rollup => "rollup",
            FieldType::ConditionalRollup => "conditionalRollup",
            FieldType::Formula => "formula",
        }
    }

    /// 没有用户可写的值：三种系统写入的字段、按钮（只有配置），加上读时直算的派生字段（M7）。
    pub fn is_read_only(self) -> bool {
        matches!(
            self,
            FieldType::AutoNumber
                | FieldType::CreatedBy
                | FieldType::UpdatedBy
                | FieldType::CreatedAt
                | FieldType::UpdatedAt
                | FieldType::Button
                | FieldType::Rollup
                | FieldType::ConditionalRollup
                | FieldType::Formula
        )
    }

    pub fn is_link(self) -> bool {
        self == FieldType::Link
    }

    /// 读时直算的派生字段（M7）：值不在 data 里，写请求带了要显式报错（合同 API-M7 §2.1）。
    pub fn is_derived(self) -> bool {
        matches!(
            self,
            FieldType::Rollup | FieldType::ConditionalRollup | FieldType::Formula
        )
    }

    pub fn is_file(self) -> bool {
        self == FieldType::Attachment
    }

    /// 表单允许用户提交的字段：可写字段除附件外都可用（关联字段包括在内）。
    pub fn is_form_writable(self) -> bool {
        !self.is_read_only() && !self.is_file() && self != Self::Collaborator
    }

    pub fn is_select(self) -> bool {
        matches!(self, FieldType::SingleSelect | FieldType::MultiSelect)
    }

    /// 主字段承载记录的显示名：当前支持单行文本和自动编号；公式文本尚未实现。
    pub fn can_be_primary(self) -> bool {
        matches!(self, FieldType::SingleLineText | FieldType::AutoNumber)
    }

    /// 值存在记录自身的列上（而不是 data 里）。
    pub fn is_system_column(self) -> bool {
        matches!(
            self,
            FieldType::CreatedAt
                | FieldType::UpdatedAt
                | FieldType::CreatedBy
                | FieldType::UpdatedBy
        )
    }
}

/// 生成 8 位选项 id（小写字母数字）。
pub fn new_choice_id() -> String {
    Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// 生成字段短键：3 位、31 字符表（去掉易混的 0 1 i l o）。约 3 万种，表内靠唯一索引兜底重试。
pub fn new_field_key() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let n = Uuid::new_v4().as_u128();
    (0..3)
        .map(|i| ALPHABET[(n >> (i * 5)) as usize % ALPHABET.len()] as char)
        .collect()
}

fn is_choice_id(s: &str) -> bool {
    s.len() == 8
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// 短键的合法形状（与库上 CHECK 一致）。仓储层分配键时用它自检。
pub fn is_field_key(s: &str) -> bool {
    s.len() == 3
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// 去掉首尾空白并校验长度；空串不合法。
pub fn clean_name(raw: &str, field: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(invalid(field, "不能为空"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(invalid(field, format!("不能超过 {MAX_NAME_CHARS} 个字符")));
    }
    Ok(name.to_string())
}

/// 单选 / 多选的一个选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
}

impl<'de> Deserialize<'de> for Choice {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            // 不传 id 表示新选项，由服务端生成（合同 §1：选项 id 由服务端生成）
            #[serde(default)]
            id: Option<String>,
            name: String,
            #[serde(default)]
            color: Option<String>,
        }
        let raw = Raw::deserialize(d)?;
        let id = match raw.id {
            Some(s) if !s.trim().is_empty() => s,
            _ => new_choice_id(),
        };
        Ok(Choice {
            id,
            name: raw.name,
            color: raw.color.filter(|c| !c.is_empty()),
        })
    }
}

/// 数字显示格式（合同 F1 §1）。只影响显示：存储、输入、排序、公式和统计都用原值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberFormat {
    /// 普通数字（默认）：按 precision 定小数位。
    Number,
    /// 货币：符号 + 金额。
    Currency,
    /// 百分比：显示时 × 100 加 %。
    Percent,
    /// 进度：值 / max。超界只截断图形，数字仍显示真实比例。
    Progress,
    /// 评分：值 / max，max 是 1..=10 的整数。
    Rating,
}

impl NumberFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            NumberFormat::Number => "number",
            NumberFormat::Currency => "currency",
            NumberFormat::Percent => "percent",
            NumberFormat::Progress => "progress",
            NumberFormat::Rating => "rating",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "number" => NumberFormat::Number,
            "currency" => NumberFormat::Currency,
            "percent" => NumberFormat::Percent,
            "progress" => NumberFormat::Progress,
            "rating" => NumberFormat::Rating,
            _ => return None,
        })
    }

    /// 只有货币格式带符号。
    pub fn takes_symbol(self) -> bool {
        self == Self::Currency
    }

    /// 只有进度 / 评分带上限。
    pub fn takes_max(self) -> bool {
        matches!(self, Self::Progress | Self::Rating)
    }
}

/// 数字字段与 `display` 共用的格式参数规则（合同 F1 §1 / §3）：symbol 只属于 currency，
/// max 只属于 progress / rating；缺省补默认值，不合法报到 `{prefix}.symbol` / `{prefix}.max`。
/// 返回规范化后的 (symbol, max)。
fn normalize_format_args(
    prefix: &str,
    format: NumberFormat,
    symbol: Option<String>,
    max: Option<f64>,
) -> Result<(Option<String>, Option<f64>), AppError> {
    if symbol.is_some() && !format.takes_symbol() {
        return Err(invalid(
            &format!("{prefix}.symbol"),
            "只有 currency 格式可以设置符号",
        ));
    }
    let symbol = match symbol {
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err(invalid(
                    &format!("{prefix}.symbol"),
                    "货币符号不能包含控制字符",
                ));
            }
            let raw = raw.trim();
            if raw.is_empty() || raw.chars().count() > MAX_CURRENCY_SYMBOL_CHARS {
                return Err(invalid(
                    &format!("{prefix}.symbol"),
                    format!("货币符号必须是 1–{MAX_CURRENCY_SYMBOL_CHARS} 个字符"),
                ));
            }
            Some(raw.to_string())
        }
        None if format == NumberFormat::Currency => Some(DEFAULT_CURRENCY_SYMBOL.to_string()),
        None => None,
    };
    if max.is_some() && !format.takes_max() {
        return Err(invalid(
            &format!("{prefix}.max"),
            "只有 progress / rating 格式可以设置上限",
        ));
    }
    let max = match format {
        NumberFormat::Progress => {
            let m = max.unwrap_or(DEFAULT_PROGRESS_MAX);
            if !m.is_finite() || m <= 0.0 {
                return Err(invalid(&format!("{prefix}.max"), "进度上限必须是正数"));
            }
            Some(m)
        }
        NumberFormat::Rating => {
            let m = max.unwrap_or(DEFAULT_RATING_MAX);
            if !m.is_finite() || m.fract() != 0.0 || !(1.0..=10.0).contains(&m) {
                return Err(invalid(
                    &format!("{prefix}.max"),
                    "评分上限必须是 1–10 的整数",
                ));
            }
            Some(m)
        }
        _ => None,
    };
    Ok((symbol, max))
}

/// 上限写进 JSON 时整数按整数写（5 而不是 5.0）。
fn json_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        Value::from(n as i64)
    } else {
        serde_json::json!(n)
    }
}

/// 公式 / 汇总 / 条件汇总的数字显示配置（合同 F1 §3）。格式不含 number——不配 display 就是普通数字。
/// 只允许挂在结果为数值的字段上（公式 resultType=number、汇总 agg ∈ sum/avg/min/max），
/// 这条与 symbol / max 的搭配规则由 `normalize_options` 校验。
#[derive(Debug, Clone, PartialEq)]
pub struct NumberDisplay {
    pub format: NumberFormat,
    /// 仅 currency；规范化后必有。
    pub symbol: Option<String>,
    /// 仅 progress / rating；规范化后必有。
    pub max: Option<f64>,
    /// 省略时按普通数字的默认精度显示。
    pub precision: Option<u8>,
}

impl Serialize for NumberDisplay {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut o = serde_json::Map::new();
        o.insert("format".into(), Value::from(self.format.as_str()));
        if let Some(symbol) = &self.symbol {
            o.insert("symbol".into(), Value::from(symbol.as_str()));
        }
        if let Some(max) = self.max {
            o.insert("max".into(), json_number(max));
        }
        if let Some(p) = self.precision {
            o.insert("precision".into(), Value::from(p));
        }
        s.serialize_some(&Value::Object(o))
    }
}

impl<'de> Deserialize<'de> for NumberDisplay {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = Value::deserialize(d)?;
        parse_number_display(&v).map_err(D::Error::custom)
    }
}

/// `display` 的形状：{"format":"currency|percent|progress|rating","symbol":…,"max":…,"precision":0..8}。
/// 这里只认形状与已知键；与字段结果是否匹配、symbol / max 是否搭配在 normalize_options 里报。
fn parse_number_display(v: &Value) -> Result<NumberDisplay, String> {
    const KEYS: &[&str] = &["format", "symbol", "max", "precision"];
    let obj = v.as_object().ok_or("display 必须是对象")?;
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("display 有不认识的键：{}", unknown.join(", ")));
    }
    let format = match obj.get("format") {
        Some(Value::String(s)) => NumberFormat::parse(s)
            .filter(|f| *f != NumberFormat::Number)
            .ok_or_else(|| {
                format!("display.format 必须是 currency|percent|progress|rating 之一，收到 {s}")
            })?,
        _ => return Err("display.format 必须是 currency|percent|progress|rating 之一".into()),
    };
    let symbol = match obj.get("symbol") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("display 的 symbol 必须是字符串".into()),
    };
    let max = match obj.get("max") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().ok_or("display 的 max 必须是数字")?),
    };
    let precision = match obj.get("precision") {
        None | Some(Value::Null) => None,
        Some(p) => Some(
            p.as_u64()
                .filter(|n| *n <= 8)
                .ok_or("display 的 precision 必须是 0–8 的整数")? as u8,
        ),
    };
    Ok(NumberDisplay {
        format,
        symbol,
        max,
        precision,
    })
}

/// `options.format` 认的全部取值：数字字段的五种（合同 F1）加单行文本的四种（合同 F3）。
/// 反序列化读到 `format` 键时按下标查，不在这里分字段类型（`type` 是兄弟键）。
pub const FORMAT_VALUES: &str = "number|currency|percent|progress|rating|plain|email|url|phone";

/// 数字的 options：{"precision":0..8,"format":"currency","symbol":"¥","max":1}（合同 F1 §1）。
/// 这里只认形状，没带的键留空；默认值、格式与参数的搭配、上限范围在 normalize_options 里
/// 报精确的 options.*。
fn parse_number_options(obj: &serde_json::Map<String, Value>) -> Result<FieldOptions, String> {
    const KEYS: &[&str] = &["precision", "format", "symbol", "max"];
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("options 有不认识的键：{}", unknown.join(", ")));
    }
    let precision = match obj.get("precision") {
        None => None,
        Some(p) => Some(
            p.as_u64()
                .filter(|n| *n <= 8)
                .ok_or("precision 必须是 0–8 的整数")? as u8,
        ),
    };
    let format = match obj.get("format") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(
            NumberFormat::parse(s)
                .ok_or_else(|| format!("format 必须是 {FORMAT_VALUES} 之一，收到 {s}"))?,
        ),
        Some(_) => return Err("format 必须是字符串".into()),
    };
    let symbol = match obj.get("symbol") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("symbol 必须是字符串".into()),
    };
    let max = match obj.get("max") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().ok_or("max 必须是数字")?),
    };
    Ok(FieldOptions::Number {
        precision,
        format,
        symbol,
        max,
    })
}

/// 随类型走的选项。序列化形状固定（合同 §1 的 options 列），反序列化时只认这两种键。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum FieldOptions {
    #[default]
    None,
    Select {
        choices: Vec<Choice>,
    },
    /// 单行文本的格式（合同 F3 §1）：邮箱 / 网址 / 电话在 normalize_value 里作最终校验，
    /// 显示成 mailto / tel / 网址链接。plain 与空选项等价，normalize_options 会归一成 None。
    Text {
        format: TextFormat,
    },
    Collaborator {
        multiple: bool,
    },
    /// 数字（合同 F1 §1）。解析后的原始形状里没带的键是 None，`normalize_options` 之后
    /// precision 与 format 必有值，currency 的 symbol、progress / rating 的 max 也补成默认值。
    Number {
        precision: Option<u8>,
        /// 没带时是普通数字。
        format: Option<NumberFormat>,
        /// 仅 currency：货币符号，缺省 ¥。
        symbol: Option<String>,
        /// 仅 progress / rating：上限，缺省 1 / 5。
        max: Option<f64>,
    },
    Formula {
        source: Option<Box<crate::formula::ConditionalSource>>,
        sources: std::collections::BTreeMap<String, crate::formula::ConditionalSource>,
        expression: String,
        result_type: FormulaType,
        /// 结果为数字时的显示配置（合同 F1 §3）。
        display: Option<NumberDisplay>,
    },
    /// 按钮（说明书 §2.11.4）：没有值，只有配置。automationId 指向同一个 Base 的一条自动化。
    Button {
        label: String,
        color: String,
        automation_id: Option<uuid::Uuid>,
        confirm: Option<String>,
    },
    /// 关联（合同 API-M7 §1.1）：指向同 Base 的目标表；双向时 reverseFieldId 互相指，
    /// 由服务端在建字段时回填——请求方给 tableId、multiple 与 bidirectional。
    Link {
        table_id: Uuid,
        /// 每条记录可选多个目标；省略时按旧行为默认为 true。
        multiple: bool,
        bidirectional: bool,
        reverse_field_id: Option<Uuid>,
        /// 关联候选的动态筛选条件。
        filter: Option<Value>,
    },
    /// 汇总 / 查找引用（合同 API-M7 §2）：对 linkFieldId 指到的关联行按 agg 聚合
    /// targetFieldId 的值，读时直算不落库。filter 是作用在目标表行上的 FilterGroup（JSON 原样保存）。
    Rollup {
        link_field_id: Uuid,
        target_field_id: Uuid,
        agg: RollupAgg,
        filter: Option<Value>,
        /// agg 为 sum / avg / min / max 时的显示配置（合同 F1 §3）。
        display: Option<NumberDisplay>,
    },
    /// 条件汇总（合同 API-M7 §2，M7-C）：跨 tableId 表按 agg 聚合 targetFieldId，
    /// 不经过 link——filter 是作用在目标表行上的 FilterGroup（JSON 原样保存），
    /// 值里的 {{<本表字段id>}} 每次读时按本行数据求值替换（财务余额场景）。
    ConditionalRollup {
        table_id: Uuid,
        target_field_id: Uuid,
        agg: RollupAgg,
        filter: Option<Value>,
        /// agg 为 sum / avg / min / max 时的显示配置（合同 F1 §3）。
        display: Option<NumberDisplay>,
    },
}

/// 候选记录的关联字段与当前记录的关联字段指向同一张表时，按关联记录交集筛选。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkFilter {
    pub target_field_id: Uuid,
    pub source_field_id: Uuid,
}

/// 汇总聚合方式（合同 API-M7 §2.1）。values 就是「查找引用」（Lookup）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollupAgg {
    Sum,
    Avg,
    Min,
    Max,
    Count,
    CountFilled,
    CountEmpty,
    CountUnique,
    Values,
}

impl RollupAgg {
    pub fn as_str(self) -> &'static str {
        match self {
            RollupAgg::Sum => "sum",
            RollupAgg::Avg => "avg",
            RollupAgg::Min => "min",
            RollupAgg::Max => "max",
            RollupAgg::Count => "count",
            RollupAgg::CountFilled => "countFilled",
            RollupAgg::CountEmpty => "countEmpty",
            RollupAgg::CountUnique => "countUnique",
            RollupAgg::Values => "values",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "sum" => RollupAgg::Sum,
            "avg" => RollupAgg::Avg,
            "min" => RollupAgg::Min,
            "max" => RollupAgg::Max,
            "count" => RollupAgg::Count,
            "countFilled" => RollupAgg::CountFilled,
            "countEmpty" => RollupAgg::CountEmpty,
            "countUnique" => RollupAgg::CountUnique,
            "values" => RollupAgg::Values,
            _ => return None,
        })
    }

    /// 结果是数值、可以配 display 的聚合（合同 F1 §3）；计数类与查找引用不行。
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            RollupAgg::Sum | RollupAgg::Avg | RollupAgg::Min | RollupAgg::Max
        )
    }

    /// 这个 agg 允许的被汇总字段类型（合同 §2.1：数值聚合限数字类，min/max 也认日期，其余任意原值）。
    pub fn allows(self, ty: FieldType) -> bool {
        match self {
            RollupAgg::Sum | RollupAgg::Avg => {
                matches!(ty, FieldType::Number | FieldType::AutoNumber)
            }
            RollupAgg::Min | RollupAgg::Max => matches!(
                ty,
                FieldType::Number | FieldType::AutoNumber | FieldType::Date | FieldType::DateTime
            ),
            _ => true,
        }
    }
}

impl Serialize for FieldOptions {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            FieldOptions::None => s.serialize_some(&serde_json::json!({})),
            FieldOptions::Select { choices } => {
                s.serialize_some(&serde_json::json!({ "choices": choices }))
            }
            FieldOptions::Text { format } => {
                s.serialize_some(&serde_json::json!({ "format": format.as_str() }))
            }
            FieldOptions::Collaborator { multiple } => {
                s.serialize_some(&serde_json::json!({"multiple":multiple}))
            }
            FieldOptions::Number {
                precision,
                format,
                symbol,
                max,
            } => {
                // 只输出非默认键（合同 F1 §1）：旧 {"precision":0} 往返字节级不变。
                let mut o = serde_json::Map::new();
                if let Some(p) = precision {
                    o.insert("precision".into(), serde_json::json!(p));
                }
                // number 是默认格式，不输出。
                if let Some(format) = format.filter(|f| *f != NumberFormat::Number) {
                    o.insert("format".into(), serde_json::json!(format.as_str()));
                }
                if let Some(symbol) = symbol {
                    o.insert("symbol".into(), serde_json::json!(symbol));
                }
                if let Some(max) = max {
                    o.insert("max".into(), json_number(*max));
                }
                s.serialize_some(&Value::Object(o))
            }
            FieldOptions::Formula {
                source,
                sources,
                expression,
                result_type,
                display,
            } => {
                let mut o = serde_json::json!({
                    "expression": expression, "resultType": result_type
                });
                if !sources.is_empty() {
                    o["sources"] = serde_json::json!(sources);
                }
                if let Some(source) = source {
                    o["source"] = serde_json::json!(source);
                }
                if let Some(display) = display {
                    o["display"] = serde_json::json!(display);
                }
                s.serialize_some(&o)
            }
            FieldOptions::Button {
                label,
                color,
                automation_id,
                confirm,
            } => s.serialize_some(&serde_json::json!({
                "label": label,
                "color": color,
                "automationId": automation_id,
                "confirm": confirm,
            })),
            FieldOptions::Link {
                table_id,
                multiple,
                bidirectional,
                reverse_field_id,
                filter,
            } => s.serialize_some(&serde_json::json!({
                "tableId": table_id,
                "multiple": multiple,
                "bidirectional": bidirectional,
                "reverseFieldId": reverse_field_id,
                "filter": filter,
            })),
            FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                agg,
                filter,
                display,
            } => {
                let mut o = serde_json::json!({
                    "linkFieldId": link_field_id,
                    "targetFieldId": target_field_id,
                    "agg": agg.as_str(),
                    "filter": filter,
                });
                if let Some(display) = display {
                    o["display"] = serde_json::json!(display);
                }
                s.serialize_some(&o)
            }
            FieldOptions::ConditionalRollup {
                table_id,
                target_field_id,
                agg,
                filter,
                display,
            } => {
                let mut o = serde_json::json!({
                    "tableId": table_id,
                    "targetFieldId": target_field_id,
                    "agg": agg.as_str(),
                    "filter": filter,
                });
                if let Some(display) = display {
                    o["display"] = serde_json::json!(display);
                }
                s.serialize_some(&o)
            }
        }
    }
}

/// 逐键读 options，而不是先整体读成 `Value` 再检查：`format` 的取值在读到时就查（见 `FormatValue`），
/// 错误才能经 serde_path_to_error 落在 `options.format`（合同 F3 §1：取值不合法 → `details.field` 为
/// `options.format`）；整体读完再检查只能报到 `options`。这里不知道字段类型（`type` 是兄弟键），
/// 类型相关的判断——单行文本收到数字格式、数字字段收到邮箱——留给 normalize_options。
struct OptionsVisitor;

fn not_an_object<E: serde::de::Error>() -> Result<Value, E> {
    Err(E::custom("options 必须是对象"))
}

impl<'de> serde::de::Visitor<'de> for OptionsVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("对象")
    }

    /// `options: null` 等于没带。
    fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut obj = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if obj.contains_key(&key) {
                return Err(serde::de::Error::custom(format!("duplicate field `{key}`")));
            }
            let value = if key == "format" {
                map.next_value_seed(FormatValue)?
            } else {
                map.next_value::<Value>()?
            };
            obj.insert(key, value);
        }
        Ok(Value::Object(obj))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Value, A::Error> {
        not_an_object()
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Value, E> {
        not_an_object()
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Value, E> {
        not_an_object()
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Value, E> {
        not_an_object()
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Value, E> {
        not_an_object()
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Value, E> {
        not_an_object()
    }

    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Value, E> {
        not_an_object()
    }
}

/// `options.format` 的取值在读到时就查：字符串必须是数字格式或文本格式之一（`FORMAT_VALUES`），
/// `null` 等于没带，其它类型拒。反序列化层不分字段类型，所以 `currency` 能过这里，
/// 由 normalize_options 对单行文本报 `options.format`。
struct FormatValue;

impl<'de> serde::de::DeserializeSeed<'de> for FormatValue {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::Null => Ok(v),
            Value::String(s)
                if NumberFormat::parse(s).is_some() || TextFormat::parse(s).is_some() =>
            {
                Ok(v)
            }
            Value::String(s) => Err(serde::de::Error::custom(format!(
                "format 必须是 {FORMAT_VALUES} 之一，收到 {s}"
            ))),
            _ => Err(serde::de::Error::custom("format 必须是字符串")),
        }
    }
}

impl<'de> Deserialize<'de> for FieldOptions {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = d.deserialize_any(OptionsVisitor)?;
        let obj = match v {
            Value::Null => return Ok(FieldOptions::None),
            Value::Object(m) => m,
            _ => return Err(D::Error::custom("options 必须是对象")),
        };
        if obj.is_empty() {
            return Ok(FieldOptions::None);
        }
        if obj.contains_key("expression") {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct FormulaOptions {
                source: Option<Box<crate::formula::ConditionalSource>>,
                #[serde(default)]
                sources: std::collections::BTreeMap<String, crate::formula::ConditionalSource>,
                expression: String,
                result_type: FormulaType,
                #[serde(default)]
                display: Option<NumberDisplay>,
            }
            let options: FormulaOptions =
                serde_json::from_value(Value::Object(obj)).map_err(D::Error::custom)?;
            return Ok(FieldOptions::Formula {
                expression: options.expression,
                source: options.source,
                sources: options.sources,
                result_type: options.result_type,
                display: options.display,
            });
        }
        if let Some(label) = obj.get("label") {
            return parse_button_options(&obj, label).map_err(D::Error::custom);
        }
        if let Some(table_id) = obj.get("tableId") {
            if obj.contains_key("targetFieldId") {
                return parse_conditional_rollup_options(&obj, table_id).map_err(D::Error::custom);
            }
            return parse_link_options(&obj, table_id).map_err(D::Error::custom);
        }
        // 文本格式的取值（plain / email / url / phone）与数字格式不重叠，先于数字选项识别
        if let Some(format) = obj
            .get("format")
            .and_then(Value::as_str)
            .and_then(TextFormat::parse)
        {
            if obj.len() != 1 {
                return Err(D::Error::custom(
                    r#"options 只支持 {"format":"plain|email|url|phone"}，不带其它键"#,
                ));
            }
            return Ok(FieldOptions::Text { format });
        }
        if obj
            .keys()
            .any(|k| matches!(k.as_str(), "precision" | "format" | "symbol" | "max"))
        {
            return parse_number_options(&obj).map_err(D::Error::custom);
        }
        if let Some(link_field_id) = obj.get("linkFieldId") {
            return parse_rollup_options(&obj, link_field_id).map_err(D::Error::custom);
        }
        if obj.len() == 1
            && let Some(multiple) = obj.get("multiple").and_then(Value::as_bool)
        {
            return Ok(FieldOptions::Collaborator { multiple });
        }
        match obj.get("choices") {
            Some(Value::Array(a)) if obj.len() == 1 => {
                let choices = a
                    .iter()
                    .map(|c| serde_json::from_value::<Choice>(c.clone()))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| D::Error::custom(format!("choices 里有不合法的选项：{e}")))?;
                Ok(FieldOptions::Select { choices })
            }
            _ => Err(D::Error::custom(
                r#"options 只支持 {"choices":[…]}、{"precision":0..8}、数字显示格式的 {"format":…}、文本格式的 {"format":"plain|email|url|phone"}、按钮的 {"label":…}、关联的 {"tableId":…} 或汇总的 {"linkFieldId":…}"#,
            )),
        }
    }
}

/// 按钮的 options：{"label":"…","color":"blue","automationId":"uuid"|null,"confirm":"…"|null}。
/// 长度与取值范围留给 normalize_options（那里能报出精确的 details.field）。
fn parse_button_options(
    obj: &serde_json::Map<String, Value>,
    label: &Value,
) -> Result<FieldOptions, String> {
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !matches!(*k, "label" | "color" | "automationId" | "confirm"))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("options 有不认识的键：{}", unknown.join(", ")));
    }
    let label = label.as_str().ok_or("label 必须是字符串")?.to_string();
    let color = match obj.get("color") {
        None | Some(Value::Null) => "blue".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("color 必须是字符串".into()),
    };
    let automation_id = match obj.get("automationId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(
            s.parse::<uuid::Uuid>()
                .map_err(|_| "automationId 必须是 UUID")?,
        ),
        Some(_) => return Err("automationId 必须是 UUID 或 null".into()),
    };
    let confirm = match obj.get("confirm") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("confirm 必须是字符串".into()),
    };
    Ok(FieldOptions::Button {
        label,
        color,
        automation_id,
        confirm,
    })
}

/// 关联的 options：{"tableId":"uuid","multiple":bool,"bidirectional":bool,"reverseFieldId":"uuid"|null,"filter":null}。
/// 形状在这里认；存在性 / 同 Base / 自表双向这些跨表检查在 mt-db 的事务里做（那里能报精确错误码）。
fn parse_link_options(
    obj: &serde_json::Map<String, Value>,
    table_id: &Value,
) -> Result<FieldOptions, String> {
    const KEYS: &[&str] = &[
        "tableId",
        "multiple",
        "bidirectional",
        "reverseFieldId",
        "filter",
    ];
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("options 有不认识的键：{}", unknown.join(", ")));
    }
    let table_id = table_id
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("tableId 必须是 UUID")?;
    let bidirectional = match obj.get("bidirectional") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("bidirectional 必须是布尔值".into()),
    };
    let multiple = match obj.get("multiple") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("multiple 必须是布尔值".into()),
    };
    let reverse_field_id = match obj.get("reverseFieldId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(
            s.parse::<uuid::Uuid>()
                .map_err(|_| "reverseFieldId 必须是 UUID")?,
        ),
        Some(_) => return Err("reverseFieldId 必须是 UUID 或 null".into()),
    };
    if !bidirectional && reverse_field_id.is_some() {
        return Err("单向关联不能带 reverseFieldId".into());
    }
    let filter = match obj.get("filter") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.clone()),
    };
    Ok(FieldOptions::Link {
        table_id,
        multiple,
        bidirectional,
        reverse_field_id,
        filter,
    })
}

/// 汇总的 options：{"linkFieldId":"uuid","targetFieldId":"uuid","agg":"sum","filter":null,"display":{…}}。
/// 形状在这里认；linkFieldId 是否真是本表 link 字段、被汇总字段类型与 agg 是否匹配、链深，
/// 这些跨表检查在 mt-db 的事务里做（那里能报精确错误码 ROLLUP_*）；display 与 agg 是否匹配
/// 在 normalize_options 里报。
fn parse_rollup_options(
    obj: &serde_json::Map<String, Value>,
    link_field_id: &Value,
) -> Result<FieldOptions, String> {
    const KEYS: &[&str] = &["linkFieldId", "targetFieldId", "agg", "filter", "display"];
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("options 有不认识的键：{}", unknown.join(", ")));
    }
    let link_field_id = link_field_id
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("linkFieldId 必须是 UUID")?;
    let target_field_id = match obj.get("targetFieldId") {
        Some(Value::String(s)) => Uuid::parse_str(s).map_err(|_| "targetFieldId 必须是 UUID")?,
        _ => return Err("targetFieldId 必须是 UUID".into()),
    };
    let agg = match obj.get("agg") {
        Some(Value::String(s)) => RollupAgg::parse(s).ok_or_else(|| {
            format!(
                "agg 必须是 sum|avg|min|max|count|countFilled|countEmpty|countUnique|values 之一，收到 {s}"
            )
        })?,
        _ => return Err("agg 必须是字符串".into()),
    };
    let filter = match obj.get("filter") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.clone()),
    };
    Ok(FieldOptions::Rollup {
        link_field_id,
        target_field_id,
        agg,
        filter,
        display: parse_optional_display(obj)?,
    })
}

/// 条件汇总的 options 形状：{ tableId, targetFieldId, agg, filter?, display? }。
fn parse_conditional_rollup_options(
    obj: &serde_json::Map<String, Value>,
    table_id: &Value,
) -> Result<FieldOptions, String> {
    const KEYS: &[&str] = &["tableId", "targetFieldId", "agg", "filter", "display"];
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("options 有不认识的键：{}", unknown.join(", ")));
    }
    let table_id = table_id
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("tableId 必须是 UUID")?;
    let target_field_id = match obj.get("targetFieldId") {
        Some(Value::String(s)) => Uuid::parse_str(s).map_err(|_| "targetFieldId 必须是 UUID")?,
        _ => return Err("targetFieldId 必须是 UUID".into()),
    };
    let agg = match obj.get("agg") {
        Some(Value::String(s)) => RollupAgg::parse(s).ok_or_else(|| {
            format!(
                "agg 必须是 sum|avg|min|max|count|countFilled|countEmpty|countUnique|values 之一，收到 {s}"
            )
        })?,
        _ => return Err("agg 必须是字符串".into()),
    };
    let filter = match obj.get("filter") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.clone()),
    };
    Ok(FieldOptions::ConditionalRollup {
        table_id,
        target_field_id,
        agg,
        filter,
        display: parse_optional_display(obj)?,
    })
}

/// 汇总 / 条件汇总 options 里的 `display`：省略或 null 表示没有，否则按 NumberDisplay 的形状解析。
fn parse_optional_display(
    obj: &serde_json::Map<String, Value>,
) -> Result<Option<NumberDisplay>, String> {
    match obj.get("display") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => parse_number_display(v).map(Some),
    }
}

/// 字段。既是领域对象也是对外的 JSON 形状（合同 §1 Field）；key 是存储细节，不对外。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDef {
    pub id: Uuid,
    pub table_id: Uuid,
    /// data 里的短键。表内唯一、不可变；已删除字段的键不复用。
    #[serde(default, skip_serializing)]
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    pub options: FieldOptions,
    pub is_primary: bool,
    pub is_required: bool,
    /// 同一张表内非空单元格值唯一；数据库用字段级部分唯一索引兜底并发写入。
    #[serde(default)]
    pub is_unique: bool,
    #[serde(default)]
    pub default_value: Option<Value>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub position: i64,
    /// 读时判定（合同 API-M7 §0.2 D14）：link 的目标表已删时为 true。由 mt-db 组装时填。
    #[serde(default)]
    pub invalidated: bool,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

/// 建字段 / 改字段的入参。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "type")]
    pub ty: Option<FieldType>,
    #[serde(default)]
    pub options: Option<FieldOptions>,
    #[serde(default)]
    pub is_required: Option<bool>,
    #[serde(default)]
    pub is_unique: Option<bool>,
    /// 建字段：没传 = 无；改字段：没传 = 保持，传 null = 清空。
    #[serde(default)]
    pub default_value: Maybe<Value>,
    #[serde(default)]
    pub description: Maybe<String>,
}

impl FieldInput {
    /// 建新字段：name 与 type 必填。
    pub fn into_new(self, table_id: Uuid, position: i64) -> Result<FieldDef, AppError> {
        let name = self.name.ok_or_else(|| invalid("name", "必填"))?;
        let ty = self.ty.ok_or_else(|| invalid("type", "必填"))?;
        let is_unique = self.is_unique.unwrap_or(false);
        let mut field = FieldDef::validate_new(NewField {
            table_id,
            id: crate::new_id(),
            name,
            ty,
            options: self.options,
            is_required: self.is_required.unwrap_or(false),
            default_value: self.default_value.into_opt(),
            description: self.description.into_opt(),
            position,
        })?;
        validate_unique(field.ty, is_unique)?;
        field.is_unique = is_unique;
        Ok(field)
    }

    /// 建表的**主字段**：除 `is_primary` 外与 `into_new` 一样。
    /// 主字段标记只有这里会置 true——新增字段一律是普通字段，补丁也改不了它。
    pub fn into_primary(self, table_id: Uuid, position: i64) -> Result<FieldDef, AppError> {
        let mut f = self.into_new(table_id, position)?;
        if !f.ty.can_be_primary() {
            return Err(invalid(
                "primaryFieldType",
                "主字段只能是单行文本或自动编号",
            ));
        }
        f.is_primary = true;
        Ok(f)
    }

    /// 改字段的形状检查：M1 不支持改 type。
    pub fn for_patch(&self) -> Result<(), AppError> {
        if self.ty.is_some() {
            return Err(invalid("type", "不支持修改字段类型"));
        }
        Ok(())
    }

    /// 改字段：没传的保持原值，传 null 清空。M1 不支持改 type。
    ///
    /// 返回新定义，以及「被删掉的选项 id」——调用方必须把它们从已有记录里摘掉
    /// （合同：改 options 按 id 对齐，消失的选项从记录里移除）。
    pub fn apply(self, current: &FieldDef) -> Result<FieldPatch, AppError> {
        self.for_patch()?;
        let ty = current.ty;
        let name = match self.name {
            Some(n) => clean_name(&n, "name")?,
            None => current.name.clone(),
        };
        let (options, removed_choice_ids) = match self.options {
            Some(mut o) => {
                // PATCH 请求只传用户可配置的 tableId / bidirectional / multiple；
                // reverseFieldId 是服务端维护的关系，不因编辑其它选项而丢失。
                if let (
                    FieldOptions::Link {
                        table_id: next_table,
                        bidirectional: next_bi,
                        reverse_field_id: next_reverse,
                        ..
                    },
                    FieldOptions::Link {
                        table_id: old_table,
                        bidirectional: old_bi,
                        reverse_field_id: old_reverse,
                        ..
                    },
                ) = (&mut o, &current.options)
                    && next_table == old_table
                    && next_bi == old_bi
                    && next_reverse.is_none()
                {
                    *next_reverse = *old_reverse;
                }
                // 数字：逐键合并，切换格式时清掉不相关的键（合同 F1 §2）。
                let o = merge_number_options(&current.options, o);
                let o = normalize_options(ty, Some(o))?;
                let removed = removed_choices(current, &o);
                (o, removed)
            }
            None => (current.options.clone(), Vec::new()),
        };
        let is_required = match self.is_required {
            Some(true) if ty.is_read_only() => {
                return Err(invalid("isRequired", "只读字段不能设为必填"));
            }
            Some(r) => r,
            None => current.is_required,
        };
        let is_unique = self.is_unique.unwrap_or(current.is_unique);
        validate_unique(ty, is_unique)?;
        let default_value = match self.default_value {
            // 没传 defaultValue 就沿用，但要按改完的选项再过一遍：文本格式收紧后旧默认值
            // 不合电话 / 邮箱格式时拒绝改字段（合同 F3 编码步骤 2），被删选项先摘掉再校验。
            Maybe::Skip => {
                let kept = prune_default(current.default_value.clone(), &removed_choice_ids);
                match kept {
                    Some(v) => Some(
                        normalize_value(ty, &options, v)
                            .map_err(|r| invalid("defaultValue", r))?
                            .ok_or_else(|| invalid("defaultValue", "默认值不能是空值"))?,
                    ),
                    None => None,
                }
            }
            Maybe::Set(None) => None,
            Maybe::Set(Some(v)) => Some(
                normalize_value(ty, &options, v)
                    .map_err(|r| invalid("defaultValue", r))?
                    .ok_or_else(|| invalid("defaultValue", "默认值不能是空值"))?,
            ),
        };
        let description = match self.description {
            Maybe::Skip => current.description.clone(),
            Maybe::Set(d) => clean_description(d)?,
        };
        if text_format_of(ty, &options) == TextFormat::Ai
            && (is_required || default_value.is_some() || current.is_primary)
        {
            return Err(invalid("options", "AI 字段不能设为主字段、必填或带默认值"));
        }
        let mut next = current.clone();
        next.name = name;
        next.options = options;
        next.is_required = is_required;
        next.is_unique = is_unique;
        next.default_value = prune_default(default_value, &removed_choice_ids);
        next.description = description;
        next.updated_at = time::now_ms();
        Ok(FieldPatch {
            field: next,
            removed_choice_ids,
        })
    }
}

fn validate_unique(ty: FieldType, unique: bool) -> Result<(), AppError> {
    if unique
        && (ty.is_read_only() || ty.is_file() || ty.is_link() || ty == FieldType::Collaborator)
    {
        return Err(invalid(
            "isUnique",
            "只读、附件、成员和关联字段不能设置唯一值",
        ));
    }
    Ok(())
}

/// 数字 options 的 PATCH 合并（合同 F1 §2）：逐键合并，没带的键保持原值；format 变了就把
/// 与新格式不相关的键（symbol / max）清掉——除非本次显式带了，随后由 normalize_options
/// 补默认值并校验。`{}` 没带任何键，等于不改。其它类型的 options 仍是整体替换。
fn merge_number_options(current: &FieldOptions, patch: FieldOptions) -> FieldOptions {
    let FieldOptions::Number {
        precision: old_precision,
        format: old_format,
        symbol: old_symbol,
        max: old_max,
    } = current
    else {
        return patch;
    };
    match patch {
        FieldOptions::None => current.clone(),
        FieldOptions::Number {
            precision,
            format,
            symbol,
            max,
        } => {
            let format = format.or(*old_format).unwrap_or(NumberFormat::Number);
            let (symbol, max) = if Some(format) == *old_format {
                (symbol.or(old_symbol.clone()), max.or(*old_max))
            } else {
                (symbol, max)
            };
            FieldOptions::Number {
                precision: precision.or(*old_precision),
                format: Some(format),
                symbol,
                max,
            }
        }
        other => other,
    }
}

/// 改字段的结果：新定义 + 被删掉的选项 id。
#[derive(Debug, Clone)]
pub struct FieldPatch {
    pub field: FieldDef,
    pub removed_choice_ids: Vec<String>,
}

/// 旧选项里不在新选项中的那些 id。
fn removed_choices(old: &FieldDef, new: &FieldOptions) -> Vec<String> {
    match (&old.options, new) {
        (FieldOptions::Select { choices: before }, FieldOptions::Select { choices: after }) => {
            before
                .iter()
                .filter(|c| !after.iter().any(|a| a.id == c.id))
                .map(|c| c.id.clone())
                .collect()
        }
        _ => Vec::new(),
    }
}

/// 默认值指向被删选项时把它摘掉（单选：整个清空；多选：只留还在的）。
fn prune_default(default_value: Option<Value>, removed: &[String]) -> Option<Value> {
    if removed.is_empty() {
        return default_value;
    }
    match default_value {
        Some(Value::String(id)) => (!removed.contains(&id)).then_some(Value::String(id)),
        Some(Value::Array(items)) => {
            let kept: Vec<Value> = items
                .into_iter()
                .filter(|v| {
                    !v.as_str()
                        .is_some_and(|id| removed.contains(&id.to_string()))
                })
                .collect();
            (!kept.is_empty()).then_some(Value::Array(kept))
        }
        other => other,
    }
}

/// 建一个新字段所需的全部输入。
#[derive(Debug, Clone)]
pub struct NewField {
    pub table_id: Uuid,
    pub id: Uuid,
    pub name: String,
    pub ty: FieldType,
    pub options: Option<FieldOptions>,
    pub is_required: bool,
    pub default_value: Option<Value>,
    pub description: Option<String>,
    pub position: i64,
}

impl FieldDef {
    pub fn value_type(&self) -> FieldType {
        match &self.options {
            FieldOptions::Formula { result_type, .. } if self.ty == FieldType::Formula => {
                result_type.field_type()
            }
            _ => self.ty,
        }
    }
    /// 校验一个**新**字段的定义，并把选项归一（补 id、去重、类型与选项对齐）。
    pub fn validate_new(n: NewField) -> Result<Self, AppError> {
        let NewField {
            table_id,
            id,
            name,
            ty,
            options,
            is_required,
            default_value,
            description,
            position,
        } = n;
        let options = normalize_options(ty, options)?;
        if is_required && ty.is_read_only() {
            return Err(invalid("isRequired", "只读字段不能设为必填"));
        }
        let default_value = match default_value {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                normalize_value(ty, &options, v)
                    .map_err(|r| invalid("defaultValue", r))?
                    .ok_or_else(|| invalid("defaultValue", "默认值不能是空值"))?,
            ),
        };
        if text_format_of(ty, &options) == TextFormat::Ai
            && (is_required || default_value.is_some())
        {
            return Err(invalid("options", "AI 字段不能设为必填或带默认值"));
        }
        let now = time::now_ms();
        Ok(Self {
            id,
            table_id,
            key: String::new(), // 由仓储层分配（要查库保证表内唯一）
            name: clean_name(&name, "name")?,
            ty,
            options,
            is_primary: false,
            is_required,
            is_unique: false,
            default_value,
            description: clean_description(description)?,
            position,
            invalidated: false,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn form_writable(&self) -> bool {
        self.ty.is_form_writable() && text_format_of(self.ty, &self.options) != TextFormat::Ai
    }
    /// 模型只接收普通原值，不发送成员、文件、关联 ID 或由其他字段计算出的值。
    pub fn model_input(&self) -> bool {
        self.form_writable() && !self.ty.is_link()
    }
    /// 关联字段的 options（is_link 的字段必有）：目标表、是否双向、反向字段。
    pub fn link_options(&self) -> Option<(Uuid, bool, Option<Uuid>)> {
        match &self.options {
            FieldOptions::Link {
                table_id,
                bidirectional,
                reverse_field_id,
                ..
            } => Some((*table_id, *bidirectional, *reverse_field_id)),
            _ => None,
        }
    }

    /// 每条记录是否允许关联多个目标；旧元数据按 true 解析。
    pub fn link_multiple(&self) -> Option<bool> {
        match &self.options {
            FieldOptions::Link { multiple, .. } => Some(*multiple),
            _ => None,
        }
    }

    /// 汇总字段的 options：关联字段、被汇总字段、聚合方式（连带 filter 原样）。
    pub fn rollup_options(&self) -> Option<(Uuid, Uuid, RollupAgg)> {
        match &self.options {
            FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                agg,
                ..
            } => Some((*link_field_id, *target_field_id, *agg)),
            _ => None,
        }
    }

    /// 汇总字段的口径：关联字段、被汇总字段、聚合方式、筛选（不带 display）。
    /// PATCH 时口径不能改，只有显示配置可以（合同 API-M7 §2、F1 §3）。
    pub fn rollup_source(&self) -> Option<(Uuid, Uuid, RollupAgg, Option<Value>)> {
        match &self.options {
            FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                agg,
                filter,
                ..
            } => Some((*link_field_id, *target_field_id, *agg, filter.clone())),
            _ => None,
        }
    }

    /// 条件汇总字段的 options：目标表、被汇总字段、聚合方式（filter 原样带出）。
    pub fn conditional_rollup_options(&self) -> Option<(Uuid, Uuid, RollupAgg, Option<Value>)> {
        match &self.options {
            FieldOptions::ConditionalRollup {
                table_id,
                target_field_id,
                agg,
                filter,
                ..
            } => Some((*table_id, *target_field_id, *agg, filter.clone())),
            _ => None,
        }
    }

    pub fn choices(&self) -> &[Choice] {
        match &self.options {
            FieldOptions::Select { choices } => choices,
            _ => &[],
        }
    }
}

pub fn clean_description(raw: Option<String>) -> Result<Option<String>, AppError> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            if s.chars().count() > 2_000 {
                return Err(invalid("description", "不能超过 2000 个字符"));
            }
            Ok(Some(s.trim().to_string()))
        }
    }
}

/// 选项与类型对齐；不合法就报错。传了与类型无关的 options 也报错，避免静默丢弃。
pub fn normalize_options(
    ty: FieldType,
    options: Option<FieldOptions>,
) -> Result<FieldOptions, AppError> {
    match (ty, options) {
        (t, None) if t.is_select() => Ok(FieldOptions::Select { choices: vec![] }),
        (FieldType::Collaborator, None | Some(FieldOptions::None)) => {
            Ok(FieldOptions::Collaborator { multiple: false })
        }
        (FieldType::Collaborator, Some(o @ FieldOptions::Collaborator { .. })) => Ok(o),
        (_, Some(FieldOptions::Collaborator { .. })) => {
            Err(invalid("options", "只有成员字段支持成员选项"))
        }
        (FieldType::Number, None) => Ok(FieldOptions::Number {
            precision: Some(DEFAULT_NUMBER_PRECISION),
            format: Some(NumberFormat::Number),
            symbol: None,
            max: None,
        }),
        (
            FieldType::Number,
            Some(FieldOptions::Number {
                precision,
                format,
                symbol,
                max,
            }),
        ) => {
            let precision = precision.unwrap_or(DEFAULT_NUMBER_PRECISION);
            if precision > 8 {
                return Err(invalid("options.precision", "必须是 0–8 的整数"));
            }
            // 默认值、格式与参数的搭配、上限范围都在这里定（合同 F1 §1）。
            let format = format.unwrap_or(NumberFormat::Number);
            let (symbol, max) = normalize_format_args("options", format, symbol, max)?;
            Ok(FieldOptions::Number {
                precision: Some(precision),
                format: Some(format),
                symbol,
                max,
            })
        }
        (
            FieldType::Formula,
            Some(FieldOptions::Formula {
                source,
                sources,
                expression,
                result_type,
                display,
            }),
        ) => {
            if expression.trim().is_empty() || expression.len() > 4096 {
                return Err(invalid(
                    "options.expression",
                    "请填写不超过 4096 字节的公式",
                ));
            }
            let display = normalize_display(
                display,
                result_type == FormulaType::Number,
                "结果为数字的公式",
            )?;
            Ok(FieldOptions::Formula {
                source,
                sources,
                expression,
                result_type,
                display,
            })
        }
        (FieldType::Formula, _) => Err(invalid(
            "options.expression",
            "公式字段必须设置公式和结果类型",
        )),
        (t, Some(FieldOptions::Select { mut choices })) if t.is_select() => {
            normalize_choices(&mut choices)?;
            Ok(FieldOptions::Select { choices })
        }
        (FieldType::Attachment, None) => Ok(FieldOptions::None),
        (FieldType::Attachment, Some(_)) => Err(invalid("options", "附件字段没有选项")),
        (FieldType::Button, None) => Err(invalid(
            "options.label",
            format!("按钮字段必须设置按钮文字（1–{MAX_BUTTON_LABEL_CHARS} 个字符）"),
        )),
        (
            FieldType::Button,
            Some(FieldOptions::Button {
                label,
                color,
                automation_id,
                confirm,
            }),
        ) => {
            let label = label.trim().to_string();
            let n = label.chars().count();
            if n == 0 || n > MAX_BUTTON_LABEL_CHARS {
                return Err(invalid(
                    "options.label",
                    format!("按钮文字 1–{MAX_BUTTON_LABEL_CHARS} 个字符"),
                ));
            }
            if !BUTTON_COLORS.contains(&color.as_str()) {
                return Err(invalid(
                    "options.color",
                    format!("只能是 {BUTTON_COLORS:?} 之一"),
                ));
            }
            let confirm = match confirm {
                None => None,
                Some(c) => {
                    let c = c.trim().to_string();
                    if c.chars().count() > MAX_BUTTON_CONFIRM_CHARS {
                        return Err(invalid(
                            "options.confirm",
                            format!("确认文案不能超过 {MAX_BUTTON_CONFIRM_CHARS} 个字符"),
                        ));
                    }
                    (!c.is_empty()).then_some(c)
                }
            };
            Ok(FieldOptions::Button {
                label,
                color,
                automation_id,
                confirm,
            })
        }
        // 关联：形状在 parse_link_options 已认；目标表存在 / 同 Base / 反向互指这些跨表事实
        // 由 mt-db 的事务补验（那边能给出 LINK_TARGET_INVALID 的具体原因）。
        (FieldType::Link, None) => Err(invalid(
            "options.tableId",
            "关联字段必须指向同一数据空间里的一张表",
        )),
        (
            FieldType::Link,
            Some(FieldOptions::Link {
                table_id,
                multiple,
                bidirectional,
                reverse_field_id,
                filter,
            }),
        ) => {
            if let Some(value) = &filter {
                serde_json::from_value::<LinkFilter>(value.clone()).map_err(|_| {
                    invalid("options.filter", "需要 targetFieldId 和 sourceFieldId")
                })?;
            }
            if !bidirectional && reverse_field_id.is_some() {
                return Err(invalid(
                    "options.reverseFieldId",
                    "单向关联不能带 reverseFieldId",
                ));
            }
            // reverseFieldId 只在两种情况出现：服务端建双向字段时回填，或从库里读出来。
            // 请求方自己带这个键（且声称双向）没有意义，目标也不该指向别人家的字段——
            // 「指向的字段确实存在且确实指回来」由 mt-db 的事务查证。
            Ok(FieldOptions::Link {
                table_id,
                multiple,
                bidirectional,
                reverse_field_id,
                filter,
            })
        }
        // 汇总（M7-B）：形状校验在 Deserialize 的 parse_rollup_options；跨表校验在 mt-db 的 prepare_rollup。
        (
            FieldType::Rollup,
            Some(FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                agg,
                filter,
                display,
            }),
        ) => {
            let display =
                normalize_display(display, agg.is_numeric(), "sum / avg / min / max 汇总")?;
            Ok(FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                agg,
                filter,
                display,
            })
        }
        // 条件汇总（M7-C）：形状校验在 parse_conditional_rollup_options；跨表校验在 prepare_conditional_rollup。
        (
            FieldType::ConditionalRollup,
            Some(FieldOptions::ConditionalRollup {
                table_id,
                target_field_id,
                agg,
                filter,
                display,
            }),
        ) => {
            let display =
                normalize_display(display, agg.is_numeric(), "sum / avg / min / max 汇总")?;
            Ok(FieldOptions::ConditionalRollup {
                table_id,
                target_field_id,
                agg,
                filter,
                display,
            })
        }
        // 单行文本格式（合同 F3 §1）：plain 与空选项等价，归一成 None；邮箱 / 网址 / 电话保留。
        (FieldType::SingleLineText, Some(FieldOptions::Text { format })) => Ok(match format {
            TextFormat::Plain => FieldOptions::None,
            format => FieldOptions::Text { format },
        }),
        // 单行文本收到数字格式的取值（如 currency）：反序列化只查取值在不在全表里，类型相关的判断在这里，
        // 按合同报 options.format（合同 F3 §1 取值表）。
        (
            FieldType::SingleLineText,
            Some(FieldOptions::Number {
                format: Some(f), ..
            }),
        ) => Err(invalid(
            "options.format",
            format!(
                "format 必须是 plain / email / url / phone 之一，收到 {}",
                f.as_str()
            ),
        )),
        // 只带 null 值的键（如 {"format":null}）：值为 null 的键等于没带，与数字字段同一规则（合同 F1 §1）。
        (
            FieldType::SingleLineText,
            Some(FieldOptions::Number {
                precision: None,
                format: None,
                symbol: None,
                max: None,
            }),
        ) => Ok(FieldOptions::None),
        (_, Some(FieldOptions::None)) | (_, None) => Ok(FieldOptions::None),
        (t, Some(_)) => Err(invalid(
            "options",
            format!("{} 类型的字段不接受这种 options", t.as_str()),
        )),
    }
}

/// `display` 只允许挂在结果为数值的字段上（合同 F1 §3）：不匹配报 options.display；
/// symbol / max / precision 的规则同数字字段，报 options.display.symbol 等。
fn normalize_display(
    display: Option<NumberDisplay>,
    allowed: bool,
    what: &str,
) -> Result<Option<NumberDisplay>, AppError> {
    let Some(d) = display else {
        return Ok(None);
    };
    if !allowed {
        return Err(invalid(
            "options.display",
            format!("只有{what}可以设置显示格式"),
        ));
    }
    if d.format == NumberFormat::Number {
        return Err(invalid(
            "options.display.format",
            "显示格式必须是 currency|percent|progress|rating 之一",
        ));
    }
    if d.precision.is_some_and(|p| p > 8) {
        return Err(invalid("options.display.precision", "必须是 0–8 的整数"));
    }
    let (symbol, max) = normalize_format_args("options.display", d.format, d.symbol, d.max)?;
    Ok(Some(NumberDisplay {
        format: d.format,
        symbol,
        max,
        precision: d.precision,
    }))
}

fn normalize_choices(choices: &mut [Choice]) -> Result<(), AppError> {
    if choices.len() > MAX_CHOICES {
        return Err(invalid(
            "options.choices",
            format!("选项不能超过 {MAX_CHOICES} 个"),
        ));
    }
    let mut seen = HashSet::new();
    for c in choices.iter_mut() {
        c.name = clean_name(&c.name, "options.choices.name")?;
        if c.name.chars().count() > 100 {
            return Err(invalid("options.choices.name", "选项名不能超过 100 个字符"));
        }
        if !is_choice_id(&c.id) {
            return Err(invalid(
                "options.choices.id",
                "选项 id 必须是 8 位小写字母或数字",
            ));
        }
        if !seen.insert(c.id.clone()) {
            return Err(invalid(
                "options.choices",
                format!("选项 id 重复：{}", c.id),
            ));
        }
        if let Some(color) = &c.color
            && !is_palette_key(color)
        {
            return Err(invalid(
                "options.choices.color",
                format!("不在调色板里：{color}"),
            ));
        }
    }
    Ok(())
}

/// 校验并规范化一个单元格的值。Err(原因) 表示不合法；Ok(None) 表示「空」（存储上就是不带这个键）。
pub fn normalize_value(
    ty: FieldType,
    options: &FieldOptions,
    value: Value,
) -> Result<Option<Value>, String> {
    if value.is_null() {
        return Ok(None);
    }
    match ty {
        FieldType::SingleLineText => match value {
            Value::String(s) => {
                if s.chars().count() > MAX_SHORT_TEXT_CHARS {
                    return Err(format!("文本不能超过 {MAX_SHORT_TEXT_CHARS} 个字符"));
                }
                match text_format_of(ty, options) {
                    // 普通文本沿用旧规则：不裁空白、不校验内容（合同 F3：普通文本仍可保存这类字面内容）
                    TextFormat::Plain => Ok(if s.is_empty() {
                        None
                    } else {
                        Some(Value::String(s))
                    }),
                    // 邮箱 / 网址 / 电话：服务端最终校验，裁首尾空白，原文保存（合同 F3 编码步骤 1）
                    format => normalize_text_value(format, &s).map(|v| v.map(Value::String)),
                }
            }
            _ => Err("应为文本".into()),
        },
        FieldType::LongText => match value {
            Value::String(s) => {
                if s.chars().count() > MAX_LONG_TEXT_CHARS {
                    return Err(format!("文本不能超过 {MAX_LONG_TEXT_CHARS} 个字符"));
                }
                Ok(if s.is_empty() {
                    None
                } else {
                    Some(Value::String(s))
                })
            }
            _ => Err("应为文本".into()),
        },
        FieldType::Number => match value {
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if !f.is_finite() || f.abs() >= MAX_NUMBER_ABS {
                    return Err(format!("数字绝对值不能超过 {MAX_NUMBER_ABS}"));
                }
                Ok(Some(Value::Number(n)))
            }
            _ => Err("应为数字".into()),
        },
        FieldType::SingleSelect => match (&value, options) {
            (Value::String(s), FieldOptions::Select { choices }) => {
                if s.is_empty() {
                    return Ok(None);
                }
                if choices.iter().any(|c| &c.id == s) {
                    Ok(Some(value))
                } else {
                    Err(format!("不是这个字段的选项：{s}"))
                }
            }
            _ => Err("应为选项 id（字符串）".into()),
        },
        FieldType::MultiSelect => match (&value, options) {
            (Value::Array(a), FieldOptions::Select { choices }) => {
                let mut out: Vec<Value> = Vec::new();
                for v in a {
                    let Some(s) = v.as_str() else {
                        return Err("多选的值应为选项 id 数组".into());
                    };
                    if !choices.iter().any(|c| c.id == s) {
                        return Err(format!("不是这个字段的选项：{s}"));
                    }
                    if !out.iter().any(|x| x == v) {
                        out.push(v.clone());
                    }
                }
                if out.len() > MAX_MULTI_SELECT_ITEMS {
                    return Err(format!("最多选 {MAX_MULTI_SELECT_ITEMS} 项"));
                }
                Ok(if out.is_empty() {
                    None
                } else {
                    Some(Value::Array(out))
                })
            }
            _ => Err("应为选项 id 数组".into()),
        },
        FieldType::Checkbox => match value {
            Value::Bool(_) => Ok(Some(value)),
            _ => Err("应为布尔值".into()),
        },
        FieldType::Date => match &value {
            Value::String(s) => time::parse_date(s)
                .map(|_| Some(value))
                .ok_or_else(|| "日期应为 YYYY-MM-DD".into()),
            _ => Err("日期应为 YYYY-MM-DD".into()),
        },
        FieldType::DateTime => match &value {
            Value::String(s) => time::parse(s)
                .map(|dt| Some(Value::String(time::fmt(dt))))
                .ok_or_else(|| "应为 RFC3339 时间，如 2026-12-10T01:30:00.000Z".into()),
            _ => Err("应为 RFC3339 时间字符串".into()),
        },
        FieldType::AutoNumber | FieldType::CreatedAt | FieldType::UpdatedAt => {
            Err("只读字段".into())
        }
        FieldType::Rollup | FieldType::ConditionalRollup | FieldType::Formula => {
            Err("只读字段".into())
        }
        FieldType::Button => Err("按钮字段没有值".into()),
        // 只查形状；每个文件 id 是否属于这张表、有没有挂在别的记录上，写库时再查（mt-db files）。
        FieldType::Attachment => crate::file::normalize_file_list(&value),
        // 关联的值：目标记录 uuid 数组。只查形状（uuid、去重保序、上限）；目标记录是否
        // 存在且同 Base，写库时再查（mt-db links，报 LINK_TARGET_NOT_FOUND）。
        FieldType::CreatedBy | FieldType::UpdatedBy => Err("系统成员字段不可写".into()),
        FieldType::Collaborator => {
            let ids: Vec<Uuid> =
                serde_json::from_value(value).map_err(|_| "成员应为用户 UUID 数组")?;
            let mut seen = std::collections::HashSet::new();
            let ids: Vec<_> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
            if ids.len() > MAX_MULTI_SELECT_ITEMS
                || (ids.len() > 1
                    && !matches!(options, FieldOptions::Collaborator { multiple: true }))
            {
                return Err("成员数量超出字段限制".into());
            }
            Ok((!ids.is_empty()).then(|| serde_json::json!(ids)))
        }
        FieldType::Link => match value {
            Value::Array(a) => {
                let mut out: Vec<Value> = Vec::with_capacity(a.len());
                for v in &a {
                    let Some(s) = v.as_str() else {
                        return Err("关联的值应为记录 uuid 数组".into());
                    };
                    let id = uuid::Uuid::parse_str(s)
                        .map_err(|_| format!("不是合法的记录 uuid：{s}"))?;
                    let v = Value::String(id.to_string());
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
                if out.len() > MAX_LINK_ITEMS {
                    return Err(format!("一条记录最多关联 {MAX_LINK_ITEMS} 条"));
                }
                if matches!(
                    options,
                    FieldOptions::Link {
                        multiple: false,
                        ..
                    }
                ) && out.len() > 1
                {
                    return Err("单条关联字段最多关联 1 条记录".into());
                }
                let bytes = serde_json::to_vec(&out).map_err(|_| "值序列化失败".to_string())?;
                if bytes.len() > MAX_RECORD_BYTES {
                    return Err(format!("值超过单条记录 {MAX_RECORD_BYTES} 字节上限"));
                }
                Ok(if out.is_empty() {
                    None
                } else {
                    Some(Value::Array(out))
                })
            }
            _ => Err("关联的值应为记录 uuid 数组".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    fn opts(v: Value) -> FieldOptions {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn field_type_wire_names_match_contract() {
        for t in FieldType::ALL {
            let s = serde_json::to_string(&t).unwrap();
            assert_eq!(serde_json::from_str::<FieldType>(&s).unwrap(), *t);
        }
        assert_eq!(
            serde_json::to_string(&FieldType::DateTime).unwrap(),
            r#""dateTime""#
        );
        assert!(serde_json::from_str::<FieldType>(r#""richText""#).is_err());
    }

    #[test]
    fn options_shapes() {
        assert_eq!(opts(json!({})), FieldOptions::None);
        assert_eq!(opts(json!(null)), FieldOptions::None);
        assert_eq!(
            opts(json!({"precision": 0})),
            FieldOptions::Number {
                precision: Some(0),
                format: None,
                symbol: None,
                max: None,
            }
        );
        assert!(serde_json::from_value::<FieldOptions>(json!({"precision": 9})).is_err());
        assert!(
            serde_json::from_value::<FieldOptions>(json!({"choices": [], "precision": 1})).is_err()
        );
        let FieldOptions::Select { choices } = opts(
            json!({"choices": [{"name": "已支付", "color": "green"}, {"id": "abcd1234", "name": "未支付"}]}),
        ) else {
            panic!("应为 Select");
        };
        assert_eq!(choices[0].color.as_deref(), Some("green"));
        assert!(
            is_choice_id(&choices[0].id),
            "未传 id 的选项由服务端补 8 位 id"
        );
        assert_eq!(choices[1].id, "abcd1234");
    }

    #[test]
    fn button_options() {
        let id = "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b".parse().unwrap();
        let raw = opts(json!({"label": "  发起审批  ", "automationId": id}));
        assert_eq!(
            raw,
            FieldOptions::Button {
                label: "  发起审批  ".to_string(),
                color: "blue".to_string(),
                automation_id: Some(id),
                confirm: None,
            }
        );
        let clean = normalize_options(FieldType::Button, Some(raw)).unwrap();
        assert_eq!(
            clean,
            FieldOptions::Button {
                label: "发起审批".to_string(),
                color: "blue".to_string(),
                automation_id: Some(id),
                confirm: None
            }
        );
        assert!(normalize_options(FieldType::Button, None).is_err());
        assert!(normalize_options(FieldType::Number, Some(clean)).is_err());
        assert!(
            serde_json::from_value::<FieldOptions>(json!({"label": "x", "colour": "red"})).is_err()
        );
        let wired = serde_json::to_value(FieldOptions::Button {
            label: "删除".into(),
            color: "red".into(),
            automation_id: None,
            confirm: Some("确定？".into()),
        })
        .unwrap();
        assert_eq!(
            wired,
            json!({"label":"删除","color":"red","automationId":null,"confirm":"确定？"})
        );
        assert!(FieldType::Button.is_read_only());
        assert_eq!(
            serde_json::to_string(&FieldType::Button).unwrap(),
            r#""button""#
        );
        assert!(normalize_value(FieldType::Button, &FieldOptions::None, json!("x")).is_err());
    }

    #[test]
    fn palette() {
        assert!(is_palette_key("blue") && is_palette_key("blueLight"));
        assert!(!is_palette_key("Light") && !is_palette_key("neon") && !is_palette_key("#ff0000"));
    }

    #[test]
    fn normalize_values() {
        let sel = FieldOptions::Select {
            choices: vec![
                serde_json::from_value(json!({"id": "a0000001", "name": "甲"})).unwrap(),
                serde_json::from_value(json!({"id": "a0000002", "name": "乙"})).unwrap(),
            ],
        };
        assert_eq!(
            normalize_value(FieldType::SingleLineText, &FieldOptions::None, json!("")).unwrap(),
            None
        );
        assert_eq!(
            normalize_value(FieldType::SingleLineText, &FieldOptions::None, json!(12)).unwrap_err(),
            "应为文本"
        );
        assert_eq!(
            normalize_value(FieldType::Number, &FieldOptions::None, json!(1.5)).unwrap(),
            Some(json!(1.5))
        );
        assert!(normalize_value(FieldType::Number, &FieldOptions::None, json!("12")).is_err());
        assert!(normalize_value(FieldType::Number, &FieldOptions::None, json!(1e20)).is_err());
        assert_eq!(
            normalize_value(FieldType::SingleSelect, &sel, json!("a0000001")).unwrap(),
            Some(json!("a0000001"))
        );
        assert!(normalize_value(FieldType::SingleSelect, &sel, json!("zzzzzzzz")).is_err());
        assert_eq!(
            normalize_value(
                FieldType::MultiSelect,
                &sel,
                json!(["a0000002", "a0000001", "a0000002"])
            )
            .unwrap(),
            Some(json!(["a0000002", "a0000001"]))
        );
        assert_eq!(
            normalize_value(FieldType::MultiSelect, &sel, json!([])).unwrap(),
            None
        );
        assert_eq!(
            normalize_value(
                FieldType::DateTime,
                &FieldOptions::None,
                json!("2026-12-10T09:30:00+08:00")
            )
            .unwrap(),
            Some(json!("2026-12-10T01:30:00.000Z"))
        );
        assert!(normalize_value(FieldType::Date, &FieldOptions::None, json!("2026-1-5")).is_err());
        assert!(
            normalize_value(
                FieldType::Date,
                &FieldOptions::None,
                json!("2026-01-05T00:00:00Z")
            )
            .is_err()
        );
        assert_eq!(
            normalize_value(FieldType::Checkbox, &FieldOptions::None, json!(true)).unwrap(),
            Some(json!(true))
        );
        // 显示格式不改变存储值（合同 F1 §1）：百分比不 ×100，零 / 负数照存，评分 / 进度超界照存。
        for (o, v) in [
            (json!({"format": "percent", "precision": 1}), json!(0.125)),
            (json!({"format": "currency", "symbol": "¥"}), json!(0)),
            (json!({"format": "currency", "symbol": "¥"}), json!(-1.5)),
            (json!({"format": "progress"}), json!(1.2)),
            (json!({"format": "rating", "max": 5}), json!(12)),
        ] {
            let o = normalize_options(FieldType::Number, Some(opts(o))).unwrap();
            assert_eq!(
                normalize_value(FieldType::Number, &o, v.clone()).unwrap(),
                Some(v)
            );
        }
    }

    #[test]
    fn keys_and_ids() {
        for _ in 0..200 {
            assert!(is_field_key(&new_field_key()));
            assert!(is_choice_id(&new_choice_id()));
        }
    }

    #[test]
    fn field_input_patch_merges_and_reports_removed_choices() {
        let current = FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::nil(),
            name: "状态".into(),
            ty: FieldType::SingleSelect,
            options: Some(FieldOptions::Select {
                choices: vec![
                    Choice {
                        id: "aaaaaaaa".into(),
                        name: "待办".into(),
                        color: None,
                    },
                    Choice {
                        id: "bbbbbbbb".into(),
                        name: "完成".into(),
                        color: None,
                    },
                ],
            }),
            is_required: false,
            default_value: Some(json!("aaaaaaaa")),
            description: Some("旧说明".into()),
            position: 1024,
        })
        .unwrap();

        // 改选项（按 id 对齐）+ 清空说明：没传的 name 保持不变。
        let patch: FieldInput = from_value(json!({
            "options": {"choices": [{"id": "bbbbbbbb", "name": "已完成"}]},
            "description": null
        }))
        .unwrap();
        let out = patch.apply(&current).unwrap();
        assert_eq!(out.removed_choice_ids, vec!["aaaaaaaa".to_string()]);
        assert_eq!(out.field.name, "状态");
        assert!(out.field.description.is_none(), "null = 清空");
        assert!(
            out.field.default_value.is_none(),
            "默认值指向被删选项时要一起清掉"
        );
        assert_eq!(out.field.choices()[0].name, "已完成");

        // 空 PATCH 什么都不变（含默认值与说明）。
        let none: FieldInput = from_value(json!({})).unwrap();
        let out = none.apply(&out.field).unwrap();
        assert!(out.removed_choice_ids.is_empty());
        assert!(out.field.description.is_none());

        // 传了 type 就拒绝。
        let bad: FieldInput = from_value(json!({"type": "number"})).unwrap();
        assert_eq!(
            bad.apply(&current).unwrap_err().code,
            ErrorCode::ValidationFailed
        );
    }

    #[test]
    fn link_options_parse_rules() {
        let tgt = "018f0000-0000-7000-8000-000000000001";
        let o = opts(json!({ "tableId": tgt, "bidirectional": true }));
        assert!(matches!(
            o,
            FieldOptions::Link {
                bidirectional: true,
                reverse_field_id: None,
                ..
            }
        ));
        // 单向不能带 reverseFieldId。
        let e = serde_json::from_value::<FieldOptions>(json!({
            "tableId": tgt,
            "bidirectional": false,
            "reverseFieldId": "018f0000-0000-7000-8000-000000000002"
        }))
        .unwrap_err();
        assert!(e.to_string().contains("单向"), "{e}");
        // 未知键拒绝。
        let e = serde_json::from_value::<FieldOptions>(json!({ "tableId": tgt, "foo": 1 }))
            .unwrap_err();
        assert!(e.to_string().contains("不认识"), "{e}");
        // tableId 必须是 UUID。
        assert!(serde_json::from_value::<FieldOptions>(json!({ "tableId": "abc" })).is_err());
    }

    #[test]
    fn link_normalize_options_rules() {
        // 没给 options 不能建 link 字段。
        let e = normalize_options(FieldType::Link, None).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        // 双向且没带 reverseFieldId → 合法：反向字段由服务端在建字段事务里回填（合同 §1.2）。
        let o = opts(
            json!({ "tableId": "018f0000-0000-7000-8000-000000000001", "bidirectional": true }),
        );
        assert!(normalize_options(FieldType::Link, Some(o)).is_ok());
        // 单向合法。
        let o = opts(json!({ "tableId": "018f0000-0000-7000-8000-000000000001" }));
        assert!(normalize_options(FieldType::Link, Some(o)).is_ok());
        // 汇总字段：None 在这一层放行（与 link 一致），「必须给 linkFieldId」由 mt-db 的 prepare_rollup 拦。
        assert!(normalize_options(FieldType::Rollup, None).is_ok());
        let nil = Uuid::nil();
        let o = FieldOptions::Rollup {
            link_field_id: nil,
            target_field_id: nil,
            agg: RollupAgg::Sum,
            filter: None,
            display: None,
        };
        assert!(normalize_options(FieldType::Rollup, Some(o.clone())).is_ok());
        // agg 白名单在反序列化层拦；normalize_options 只认已解析的变体。
        assert!(
            serde_json::from_value::<FieldOptions>(json!({
                "linkFieldId": Uuid::nil(),
                "targetFieldId": Uuid::nil(),
                "agg": "median"
            }))
            .is_err()
        );
        // 条件汇总（M7-C）：options=None 合法放行（跨表校验在 mt-db 的 prepare_conditional_rollup）。
        assert!(matches!(
            normalize_options(FieldType::ConditionalRollup, None).unwrap(),
            FieldOptions::None
        ));
    }

    #[test]
    fn link_value_dedup_keep_order() {
        let o = FieldOptions::Link {
            table_id: Uuid::nil(),
            multiple: true,
            bidirectional: false,
            reverse_field_id: None,
            filter: None,
        };
        let v = normalize_value(
            FieldType::Link,
            &o,
            json!([
                "018f0000-0000-7000-8000-000000000002",
                "018f0000-0000-7000-8000-000000000001",
                "018f0000-0000-7000-8000-000000000002"
            ]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            v,
            json!([
                "018f0000-0000-7000-8000-000000000002",
                "018f0000-0000-7000-8000-000000000001"
            ])
        );
        // 空数组 = 清除。
        assert!(
            normalize_value(FieldType::Link, &o, json!([]))
                .unwrap()
                .is_none()
        );
        // 非字符串元素拒绝。
        assert!(
            normalize_value(FieldType::Link, &o, json!([42]))
                .unwrap_err()
                .contains("uuid 数组")
        );
        // 派生字段写值拒绝（normalize_value 兜底；写路径另有 READONLY_FIELD 显式报错）。
        let e = normalize_value(FieldType::Rollup, &FieldOptions::None, json!(1)).unwrap_err();
        assert_eq!(e, "只读字段");
    }

    #[test]
    fn single_link_rejects_multiple_targets() {
        let options = FieldOptions::Link {
            table_id: Uuid::nil(),
            multiple: false,
            bidirectional: false,
            reverse_field_id: None,
            filter: None,
        };
        let one = "018f0000-0000-7000-8000-000000000001";
        let two = "018f0000-0000-7000-8000-000000000002";
        assert!(normalize_value(FieldType::Link, &options, json!([one, one])).is_ok());
        assert!(normalize_value(FieldType::Link, &options, json!([one, two])).is_err());
    }

    #[test]
    fn rollup_agg_allows_by_type() {
        assert!(RollupAgg::Sum.allows(FieldType::Number));
        assert!(RollupAgg::Sum.allows(FieldType::AutoNumber));
        assert!(!RollupAgg::Sum.allows(FieldType::SingleLineText));
        assert!(RollupAgg::Min.allows(FieldType::Date));
        assert!(!RollupAgg::Max.allows(FieldType::SingleSelect));
        assert!(RollupAgg::Count.allows(FieldType::SingleLineText));
        assert!(RollupAgg::Values.allows(FieldType::Checkbox));
        // 序列化形状：camelCase 键 + agg 字符串；没配 display 就不输出这个键（旧载荷不变）。
        let o = FieldOptions::Rollup {
            link_field_id: Uuid::nil(),
            target_field_id: Uuid::nil(),
            agg: RollupAgg::CountFilled,
            filter: None,
            display: None,
        };
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(v["agg"], "countFilled");
        assert!(v.get("display").is_none(), "{v}");
        assert_eq!(
            v["linkFieldId"],
            json!("00000000-0000-0000-0000-000000000000")
        );
        // 往返。
        let back: FieldOptions = serde_json::from_value(v).unwrap();
        assert_eq!(back, o);
    }

    // ───────────── F1 数字显示格式（合同 F1 §1–§3）─────────────

    fn number(
        precision: u8,
        format: NumberFormat,
        symbol: Option<&str>,
        max: Option<f64>,
    ) -> FieldOptions {
        FieldOptions::Number {
            precision: Some(precision),
            format: Some(format),
            symbol: symbol.map(str::to_string),
            max,
        }
    }

    /// 数字 options 规范化后的线上形状。
    fn wire_number(v: Value) -> Value {
        let o = normalize_options(FieldType::Number, Some(opts(v))).unwrap();
        serde_json::to_value(&o).unwrap()
    }

    /// 校验错误定位到的键：必须是 options.* 下的具体键（合同 F1 §1）。
    fn invalid_field(e: AppError) -> String {
        assert_eq!(e.code, ErrorCode::ValidationFailed, "{e:?}");
        let field = e
            .details
            .as_ref()
            .and_then(|d| d["field"].as_str())
            .unwrap_or_else(|| panic!("缺 details.field：{e:?}"));
        assert!(
            e.message.starts_with(field),
            "message 也要指到同一个键：{field} / {}",
            e.message
        );
        field.to_string()
    }

    /// 按 options 原文规范化数字字段，失败时返回错误定位到的键。
    fn number_invalid_field(v: Value) -> String {
        invalid_field(normalize_options(FieldType::Number, Some(opts(v))).unwrap_err())
    }

    #[test]
    fn number_format_wire_shape_and_round_trip() {
        // 旧 {"precision":0} 往返字节级不变（F1-1）；没带 options 默认 2 位。
        let plain =
            normalize_options(FieldType::Number, Some(opts(json!({"precision": 0})))).unwrap();
        assert_eq!(serde_json::to_string(&plain).unwrap(), r#"{"precision":0}"#);
        let default = normalize_options(FieldType::Number, None).unwrap();
        assert_eq!(default, number(2, NumberFormat::Number, None, None));
        assert_eq!(
            serde_json::to_value(&default).unwrap(),
            json!({"precision": 2})
        );
        // 显式 format: number 与不写一样；值为 null 的键等于没带。
        assert_eq!(
            wire_number(json!({"precision": 2, "format": "number", "symbol": null, "max": null})),
            json!({"precision": 2})
        );

        // currency 输出 format + symbol，符号首尾空白去掉；缺省 ¥。
        assert_eq!(
            wire_number(json!({"format": "currency", "symbol": " ¥ ", "precision": 2})),
            json!({"precision": 2, "format": "currency", "symbol": "¥"})
        );
        assert_eq!(
            normalize_options(FieldType::Number, Some(opts(json!({"format": "currency"}))))
                .unwrap(),
            number(
                2,
                NumberFormat::Currency,
                Some(DEFAULT_CURRENCY_SYMBOL),
                None
            )
        );
        // percent 只多 format。
        let percent = wire_number(json!({"format": "percent"}));
        assert_eq!(percent, json!({"precision": 2, "format": "percent"}));
        // progress / rating 输出 format + max：缺省 1 / 5，整数上限按整数输出，小数上限照写。
        assert_eq!(
            wire_number(json!({"format": "progress", "precision": 0})),
            json!({"precision": 0, "format": "progress", "max": 1})
        );
        let rating = wire_number(json!({"format": "rating", "max": 10}));
        assert_eq!(
            rating,
            json!({"precision": 2, "format": "rating", "max": 10})
        );
        let half = wire_number(json!({"format": "progress", "max": 0.5}));
        assert_eq!(half["max"], json!(0.5));

        // 往返：线上形状解析 + 规范化后还是同一个值。
        for v in [
            json!({"precision": 0}),
            json!({"format": "currency", "symbol": "$"}),
            percent,
            rating,
            half,
        ] {
            let once = normalize_options(FieldType::Number, Some(opts(v.clone()))).unwrap();
            let twice = normalize_options(
                FieldType::Number,
                Some(serde_json::from_value(serde_json::to_value(&once).unwrap()).unwrap()),
            )
            .unwrap();
            assert_eq!(once, twice, "{v}");
        }

        // 形状错误在反序列化层拦：未知键、未知格式、类型不对、precision 越界。
        for bad in [
            json!({"precision": 9}),
            json!({"precision": "2"}),
            json!({"precision": null}),
            json!({"format": "scientific"}),
            json!({"format": 3}),
            json!({"symbol": 5}),
            json!({"max": "1"}),
            json!({"format": "percent", "foo": 1}),
            json!({"format": "percent", "choices": []}),
        ] {
            assert!(
                serde_json::from_value::<FieldOptions>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn number_format_invalid_args_point_at_options_keys() {
        // 错配 symbol：非 currency 格式带了符号。
        for v in [
            json!({"symbol": "¥"}),
            json!({"format": "percent", "symbol": "¥"}),
            json!({"format": "progress", "symbol": "$"}),
        ] {
            assert_eq!(number_invalid_field(v.clone()), "options.symbol", "{v}");
        }
        // 错配 max：非 progress / rating 带了上限。
        for v in [
            json!({"max": 1}),
            json!({"format": "percent", "max": 1}),
            json!({"format": "currency", "symbol": "¥", "max": 1}),
        ] {
            assert_eq!(number_invalid_field(v.clone()), "options.max", "{v}");
        }
        // 进度上限必须是正数。
        for v in [
            json!({"format": "progress", "max": 0}),
            json!({"format": "progress", "max": -1}),
        ] {
            assert_eq!(number_invalid_field(v.clone()), "options.max", "{v}");
        }
        // 评分上限必须是 1..=10 的整数。
        for v in [
            json!({"format": "rating", "max": 2.5}),
            json!({"format": "rating", "max": 0}),
            json!({"format": "rating", "max": 11}),
            json!({"format": "rating", "max": -5}),
        ] {
            assert_eq!(number_invalid_field(v.clone()), "options.max", "{v}");
        }
        // NaN / 无穷在 JSON 里写不出来，直接构造。
        for max in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for format in [NumberFormat::Progress, NumberFormat::Rating] {
                let o = FieldOptions::Number {
                    precision: Some(2),
                    format: Some(format),
                    symbol: None,
                    max: Some(max),
                };
                assert_eq!(
                    invalid_field(normalize_options(FieldType::Number, Some(o)).unwrap_err()),
                    "options.max",
                    "{format:?} {max}"
                );
            }
        }
        // 货币符号：非空、不超过 12 个 Unicode 标量（不是字节）、无控制字符。
        for symbol in [
            "".to_string(),
            "   ".to_string(),
            "👍".repeat(13),
            "US\u{7F}$".to_string(),
            "¥\n".to_string(),
        ] {
            let e = normalize_options(
                FieldType::Number,
                Some(opts(json!({"format": "currency", "symbol": symbol}))),
            )
            .unwrap_err();
            assert_eq!(invalid_field(e), "options.symbol", "{symbol:?}");
        }
        assert_eq!(
            wire_number(json!({"format": "currency", "symbol": "👍".repeat(12)})),
            json!({"precision": 2, "format": "currency", "symbol": "👍".repeat(12)})
        );
    }

    fn number_field(options: Value) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::nil(),
            name: "金额".into(),
            ty: FieldType::Number,
            options: Some(opts(options)),
            is_required: false,
            default_value: None,
            description: None,
            position: 1024,
        })
        .unwrap()
    }

    /// 对数字字段发 `options` PATCH，返回新字段的 options 线上形状。
    fn patch_number(current: &FieldDef, options: Value) -> Result<Value, AppError> {
        let patch: FieldInput = from_value(json!({"options": options})).unwrap();
        patch
            .apply(current)
            .map(|out| serde_json::to_value(&out.field.options).unwrap())
    }

    #[test]
    fn number_format_patch_merges_and_cleans_unrelated_keys() {
        let currency = number_field(json!({"format": "currency", "symbol": "$", "precision": 0}));
        let usd = json!({"precision": 0, "format": "currency", "symbol": "$"});
        assert_eq!(serde_json::to_value(&currency.options).unwrap(), usd);
        // 只改 precision：格式与符号保持；`{}` 没带任何键等于不改（合同 F1 §2）。
        assert_eq!(
            patch_number(&currency, json!({"precision": 3})).unwrap(),
            json!({"precision": 3, "format": "currency", "symbol": "$"})
        );
        assert_eq!(patch_number(&currency, json!({})).unwrap(), usd);
        // currency → percent：没带的 symbol 被清掉，precision 保持。
        let percent = number_field(json!({"format": "percent", "precision": 0}));
        assert_eq!(
            patch_number(&currency, json!({"format": "percent"})).unwrap(),
            json!({"precision": 0, "format": "percent"})
        );
        // 切格式时显式带了不相关的键：报错，不悄悄丢掉。
        assert_eq!(
            invalid_field(
                patch_number(&currency, json!({"format": "percent", "symbol": "$"})).unwrap_err()
            ),
            "options.symbol"
        );
        // percent → currency 没带 symbol：取默认 ¥；同一格式下只改 symbol，其余保持。
        let yen = patch_number(&percent, json!({"format": "currency"})).unwrap();
        assert_eq!(
            yen,
            json!({"precision": 0, "format": "currency", "symbol": "¥"})
        );
        assert_eq!(
            patch_number(&number_field(yen), json!({"symbol": "$"})).unwrap(),
            usd
        );
        // progress → rating：上限不跟着走，取评分默认 5；rating → percent：max 清掉。
        let progress = number_field(json!({"format": "progress", "max": 100, "precision": 0}));
        let rating = patch_number(&progress, json!({"format": "rating"})).unwrap();
        assert_eq!(
            rating,
            json!({"precision": 0, "format": "rating", "max": 5})
        );
        assert_eq!(
            patch_number(&number_field(rating), json!({"format": "percent"})).unwrap(),
            json!({"precision": 0, "format": "percent"})
        );
        // 显式带的上限跨格式保留并重新校验：进度上限 100 切评分就超过 10。
        assert_eq!(
            invalid_field(
                patch_number(&progress, json!({"format": "rating", "max": 100})).unwrap_err()
            ),
            "options.max"
        );
        // 改回普通数字：symbol 清掉，回到旧形状。
        assert_eq!(
            patch_number(&currency, json!({"format": "number"})).unwrap(),
            json!({"precision": 0})
        );
    }

    #[test]
    fn display_follows_formula_result_type_and_rollup_agg() {
        // 建一个 resultType=number 的公式字段 options，display 可带可不带。
        let formula = |display: Option<Value>| {
            let mut v = json!({"expression": "{a} * 2", "resultType": "number"});
            if let Some(d) = display {
                v["display"] = d;
            }
            normalize_options(FieldType::Formula, Some(opts(v)))
        };
        let percent = formula(Some(json!({"format": "percent", "precision": 1}))).unwrap();
        assert!(matches!(
            &percent,
            FieldOptions::Formula {
                display: Some(NumberDisplay {
                    format: NumberFormat::Percent,
                    symbol: None,
                    max: None,
                    precision: Some(1),
                }),
                ..
            }
        ));
        // 线上形状：只在存在时输出 display；旧公式载荷不变；带上 display 也能原样往返。
        assert_eq!(
            serde_json::to_value(&percent).unwrap(),
            json!({
                "expression": "{a} * 2",
                "resultType": "number",
                "display": {"format": "percent", "precision": 1}
            })
        );
        let back: FieldOptions =
            serde_json::from_value(serde_json::to_value(&percent).unwrap()).unwrap();
        assert_eq!(back, percent);
        let legacy = formula(None).unwrap();
        assert_eq!(
            serde_json::to_value(&legacy).unwrap(),
            json!({"expression": "{a} * 2", "resultType": "number"})
        );
        // currency / progress / rating 的默认值同数字字段。
        for (display, wired) in [
            (
                json!({"format": "currency"}),
                json!({"format": "currency", "symbol": "¥"}),
            ),
            (
                json!({"format": "progress"}),
                json!({"format": "progress", "max": 1}),
            ),
            (
                json!({"format": "rating"}),
                json!({"format": "rating", "max": 5}),
            ),
        ] {
            assert_eq!(
                serde_json::to_value(formula(Some(display.clone())).unwrap()).unwrap()["display"],
                wired,
                "{display}"
            );
        }
        // 文本 / 布尔 / 日期结果的公式不能带 display，定位 options.display。
        for result_type in ["text", "boolean", "date"] {
            let e = normalize_options(
                FieldType::Formula,
                Some(opts(json!({
                    "expression": "{a}",
                    "resultType": result_type,
                    "display": {"format": "percent"}
                }))),
            )
            .unwrap_err();
            assert_eq!(
                invalid_field(e),
                "options.display",
                "resultType={result_type}"
            );
        }

        // 汇总 / 条件汇总：sum / avg / min / max 可以带，计数类与查找引用不行。
        let nil = Uuid::nil();
        let usd = json!({"format": "currency", "symbol": "$"});
        for (agg, ok) in [
            ("sum", true),
            ("avg", true),
            ("min", true),
            ("max", true),
            ("count", false),
            ("countFilled", false),
            ("countEmpty", false),
            ("countUnique", false),
            ("values", false),
        ] {
            let outs = [
                normalize_options(
                    FieldType::Rollup,
                    Some(opts(json!({
                        "linkFieldId": nil, "targetFieldId": nil, "agg": agg, "display": usd
                    }))),
                ),
                normalize_options(
                    FieldType::ConditionalRollup,
                    Some(opts(json!({
                        "tableId": nil, "targetFieldId": nil, "agg": agg, "display": usd
                    }))),
                ),
            ];
            for out in outs {
                match out {
                    Ok(o) => {
                        assert!(ok, "agg={agg} 不该允许 display");
                        let wired = serde_json::to_value(&o).unwrap();
                        assert_eq!(wired["display"], usd, "agg={agg}");
                        let back: FieldOptions = serde_json::from_value(wired).unwrap();
                        assert_eq!(back, o, "agg={agg}");
                    }
                    Err(e) => {
                        assert!(!ok, "agg={agg} 应该允许 display：{e}");
                        assert_eq!(invalid_field(e), "options.display", "agg={agg}");
                    }
                }
            }
        }
        // 没带（或 null）display 的汇总不输出这个键。
        for v in [
            json!({"linkFieldId": nil, "targetFieldId": nil, "agg": "sum"}),
            json!({"linkFieldId": nil, "targetFieldId": nil, "agg": "sum", "display": null}),
        ] {
            let o = normalize_options(FieldType::Rollup, Some(opts(v.clone()))).unwrap();
            assert!(
                serde_json::to_value(&o).unwrap().get("display").is_none(),
                "{v}"
            );
        }

        // display 内部的搭配与范围错误定位到 options.display.<键>。
        for (display, key) in [
            (
                json!({"format": "currency", "max": 1}),
                "options.display.max",
            ),
            (
                json!({"format": "percent", "symbol": "¥"}),
                "options.display.symbol",
            ),
            (
                json!({"format": "rating", "max": 11}),
                "options.display.max",
            ),
            (
                json!({"format": "rating", "max": 2.5}),
                "options.display.max",
            ),
            (
                json!({"format": "progress", "max": 0}),
                "options.display.max",
            ),
            (
                json!({"format": "currency", "symbol": ""}),
                "options.display.symbol",
            ),
        ] {
            let e = formula(Some(display.clone())).unwrap_err();
            assert_eq!(invalid_field(e), key, "{display}");
        }
        // 形状错误在反序列化层拦：number 不是显示格式、缺 format、未知键、不是对象、precision 越界；
        // 公式和汇总用的是同一套 display 形状检查。
        for bad in [
            json!({"format": "number"}),
            json!({"symbol": "¥"}),
            json!({"format": "percent", "foo": 1}),
            json!("percent"),
            json!({"format": "percent", "precision": 9}),
        ] {
            assert!(
                serde_json::from_value::<NumberDisplay>(bad.clone()).is_err(),
                "{bad}"
            );
            // 公式和汇总用的是同一套 display 形状检查。
            let formula_options =
                json!({"expression": "{a} * 2", "resultType": "number", "display": bad});
            assert!(
                serde_json::from_value::<FieldOptions>(formula_options).is_err(),
                "{bad}"
            );
            let rollup = json!({
                "linkFieldId": nil, "targetFieldId": nil, "agg": "sum", "display": bad
            });
            assert!(
                serde_json::from_value::<FieldOptions>(rollup).is_err(),
                "{bad}"
            );
        }
    }

    // ───────────── F3 单行文本格式：邮箱 / 网址 / 电话（合同 F3 §1）─────────────

    fn text_field(options: Value) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::nil(),
            name: "联系方式".into(),
            ty: FieldType::SingleLineText,
            options: Some(opts(options)),
            is_required: false,
            default_value: None,
            description: None,
            position: 1024,
        })
        .unwrap()
    }

    fn wire_text(ty: FieldType, options: Value) -> Value {
        serde_json::to_value(normalize_options(ty, Some(opts(options))).unwrap()).unwrap()
    }

    #[test]
    fn text_format_wire_shape_and_normalizes_plain_to_none() {
        // 空选项与 {"format":"plain"} 等价（合同 F3 §1：空选项沿用 plain）。
        assert_eq!(wire_text(FieldType::SingleLineText, json!({})), json!({}));
        assert_eq!(
            wire_text(FieldType::SingleLineText, json!({"format": "plain"})),
            json!({})
        );
        for (format, name) in [
            (TextFormat::Email, "email"),
            (TextFormat::Url, "url"),
            (TextFormat::Phone, "phone"),
        ] {
            let wired = json!({ "format": name });
            assert_eq!(wire_text(FieldType::SingleLineText, wired.clone()), wired);
            assert_eq!(opts(wired.clone()), FieldOptions::Text { format }, "往返");
        }
        // 文本格式与 F1 的数字格式按取值区分：数字字段照旧走数字选项。
        assert_eq!(
            opts(json!({"format": "currency"})),
            FieldOptions::Number {
                precision: None,
                format: Some(NumberFormat::Currency),
                symbol: None,
                max: None,
            }
        );
        // 文本格式只能单独出现；数字格式的键混进来按数字选项报错。
        assert!(
            serde_json::from_value::<FieldOptions>(json!({"format": "email", "precision": 2}))
                .is_err()
        );
        assert!(serde_json::from_value::<FieldOptions>(json!({"format": "richtext"})).is_err());
    }

    #[test]
    fn text_format_only_accepted_on_single_line_text() {
        for ty in [
            FieldType::LongText,
            FieldType::Number,
            FieldType::SingleSelect,
        ] {
            assert_eq!(
                invalid_field(
                    normalize_options(ty, Some(opts(json!({"format": "email"})))).unwrap_err()
                ),
                "options"
            );
        }
        // 反过来：数字格式挂到单行文本也被拒。
        assert_eq!(
            invalid_field(
                normalize_options(
                    FieldType::SingleLineText,
                    Some(opts(json!({"format": "percent"})))
                )
                .unwrap_err()
            ),
            "options.format"
        );
        // 值为 null 的键等于没带（与数字字段同一规则）：{"format":null} 就是普通文本。
        assert_eq!(
            normalize_options(
                FieldType::SingleLineText,
                Some(opts(json!({ "format": null })))
            )
            .unwrap(),
            FieldOptions::None
        );
    }

    /// F3 合同取值表：format 取值不合法报 options.format——不认识的字符串、非字符串都在读到这个键时就拒，
    /// 错误路径才能落在 options.format（mt-api 的 serde_path_to_error；接口测试 f3_2 核对 details.field）。
    #[test]
    fn text_format_invalid_format_values_are_rejected_at_the_format_key() {
        for (options, expected) in [
            (
                json!({ "format": "mailto" }),
                "format 必须是 number|currency|percent|progress|rating|plain|email|url|phone 之一，收到 mailto",
            ),
            (json!({ "format": "EMAIL" }), "收到 EMAIL"),
            (json!({ "format": 1 }), "format 必须是字符串"),
            (json!({ "format": true }), "format 必须是字符串"),
            (json!({ "format": {} }), "format 必须是字符串"),
            (json!({ "format": [] }), "format 必须是字符串"),
        ] {
            let e = serde_json::from_value::<FieldOptions>(options.clone())
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default();
            assert!(
                e.contains(expected),
                "{options} 应被拒并说明 {expected:?}：{e}"
            );
        }
        // 数字格式名对数字字段照常可用；null 等于没带；其它形状的报错不变。
        assert!(
            serde_json::from_value::<FieldOptions>(json!({ "format": "currency", "symbol": "¥" }))
                .is_ok()
        );
        assert!(serde_json::from_value::<FieldOptions>(json!({ "format": null })).is_ok());
        assert_eq!(
            serde_json::from_value::<FieldOptions>(json!("x"))
                .err()
                .map(|e| e.to_string()),
            Some("options 必须是对象".into())
        );
        assert_eq!(
            serde_json::from_value::<FieldOptions>(json!([1]))
                .err()
                .map(|e| e.to_string()),
            Some("options 必须是对象".into())
        );
    }

    #[test]
    fn text_format_patch_switches_and_plain_relaxes_without_rewriting() {
        let plain = text_field(json!({}));
        assert_eq!(plain.options, FieldOptions::None);
        let phone = patch_text(&plain, json!({"format": "phone"})).unwrap();
        assert_eq!(phone, json!({"format": "phone"}));
        let phone_field = text_field(phone);
        // email → url 直接切；切回 plain（{} 或 {"format":"plain"}）只是放宽校验，不动记录。
        assert_eq!(
            patch_text(
                &text_field(json!({"format": "email"})),
                json!({"format": "url"})
            )
            .unwrap(),
            json!({"format": "url"})
        );
        assert_eq!(patch_text(&phone_field, json!({})).unwrap(), json!({}));
        assert_eq!(
            patch_text(&phone_field, json!({"format": "plain"})).unwrap(),
            json!({})
        );
        // 没传 options 的 PATCH 不动格式；数字格式挂上去按合同报 options.format；
        // {"format":null} 等于没带（与数字字段同一规则），等于切回 plain。
        let patch: FieldInput = from_value(json!({"name": "电话"})).unwrap();
        assert_eq!(
            patch.apply(&phone_field).unwrap().field.options,
            phone_field.options
        );
        assert_eq!(
            invalid_field(patch_text(&phone_field, json!({"format": "number"})).unwrap_err()),
            "options.format"
        );
        assert_eq!(
            patch_text(&phone_field, json!({ "format": null })).unwrap(),
            json!({})
        );
    }

    /// 对文本字段发 `options` PATCH，返回新字段的 options 线上形状。
    fn patch_text(current: &FieldDef, options: Value) -> Result<Value, AppError> {
        let patch: FieldInput = from_value(json!({"options": options})).unwrap();
        patch
            .apply(current)
            .map(|out| serde_json::to_value(&out.field.options).unwrap())
    }

    #[test]
    fn text_format_values_are_validated_and_trimmed_but_never_rewritten() {
        let email = FieldOptions::Text {
            format: TextFormat::Email,
        };
        let phone = FieldOptions::Text {
            format: TextFormat::Phone,
        };
        let saved =
            |o: &FieldOptions, v: Value| normalize_value(FieldType::SingleLineText, o, v).unwrap();
        // 裁首尾空白后原样保存：加号、前导零、点号一个不动。
        assert_eq!(
            saved(&email, json!("  a+b@example.test ")),
            Some(json!("a+b@example.test"))
        );
        assert_eq!(
            saved(&phone, json!(" +86 010-12345678 ")),
            Some(json!("+86 010-12345678"))
        );
        assert_eq!(saved(&phone, json!("00123")), Some(json!("00123")));
        // 空白串与 null 都是空值。
        assert_eq!(saved(&phone, json!("   ")), None);
        assert_eq!(saved(&phone, Value::Null), None);
        // 非法值拒绝，原因里不带原值。
        let err = normalize_value(FieldType::SingleLineText, &phone, json!("abc")).unwrap_err();
        assert!(err.contains("电话") && !err.contains("abc"), "{err}");
        assert!(normalize_value(FieldType::SingleLineText, &email, json!("a@b.c, d@e.f")).is_err());
        assert!(normalize_value(FieldType::SingleLineText, &email, json!("\na@b.c")).is_err());
        assert!(normalize_value(FieldType::SingleLineText, &email, json!(123)).is_err());
        // 普通文本：同一批字面内容照旧保存（不裁空白）。
        assert_eq!(
            saved(&FieldOptions::None, json!("  javascript:alert(1)  ")),
            Some(json!("  javascript:alert(1)  "))
        );
        // 长度上限仍是单行文本的 10_000。
        let long = "1".repeat(MAX_SHORT_TEXT_CHARS + 1);
        assert!(normalize_value(FieldType::SingleLineText, &phone, json!(long)).is_err());
    }

    #[test]
    fn text_format_default_value_follows_the_format() {
        // 默认值走同一条校验：不合规报 defaultValue，合规的裁空白后保存。
        let bad: FieldInput =
            from_value(json!({"options": {"format": "email"}, "defaultValue": "not-an-email"}))
                .unwrap();
        assert_eq!(
            invalid_field(bad.apply(&text_field(json!({}))).unwrap_err()),
            "defaultValue"
        );
        let good: FieldInput =
            from_value(json!({"options": {"format": "phone"}, "defaultValue": " 00123 "})).unwrap();
        let next = good.apply(&text_field(json!({}))).unwrap().field;
        assert_eq!(next.default_value, Some(json!("00123")));
        // 已有默认值在收紧格式时同样要过：旧默认值不合电话格式就拒绝改字段。
        let current = FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::nil(),
            name: "联系方式".into(),
            ty: FieldType::SingleLineText,
            options: None,
            is_required: false,
            default_value: Some(json!("call me")),
            description: None,
            position: 1024,
        })
        .unwrap();
        assert_eq!(
            invalid_field(patch_text(&current, json!({"format": "phone"})).unwrap_err()),
            "defaultValue"
        );
    }
}
