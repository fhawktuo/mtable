//! 同行公式。字段引用使用 {字段 UUID}，解析后仅执行白名单运算与函数。
//! 聚合公式（agg_formula.rs）复用这里的 tokenizer、优先级与标量函数，只换一种方言（[Dialect]）。
//! 能用哪些函数、每种方言各接几个实参，只写在 [FUNCTIONS] 一张表里：解析器的白名单校验与单测都从它取。

use std::collections::{HashMap, HashSet};
use std::fmt::Display;

use chrono::{DateTime, Datelike, Days, Duration, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppError;
use crate::error::ErrorCode;
use crate::field::{FieldDef, FieldOptions, FieldType, invalid};
use crate::record::{Record, TableSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FormulaType {
    Number,
    Text,
    Boolean,
    Date,
}

impl FormulaType {
    pub fn field_type(self) -> FieldType {
        match self {
            Self::Number => FieldType::Number,
            Self::Text => FieldType::SingleLineText,
            Self::Boolean => FieldType::Checkbox,
            Self::Date => FieldType::Date,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Literal(Value),
    Field(Uuid),
    Unary(char, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    Value(Value),
    Field(Uuid),
    Name(String),
    Op(String),
    LParen,
    RParen,
    Comma,
    End,
}

/// 公式的两种方言：行级公式可以直接引用字段；聚合公式的字段只能出现在汇总函数里，
/// 也不接受文本 / 日期函数（结果必须是数字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    Row,
    Aggregate,
}

/// 函数分类：字段抽屉的函数参考按它分组展示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    Logical,
    Math,
    Text,
    Date,
    Null,
}

/// 一个函数：哪种方言能用（`None` = 不开放）、实参个数的范围（含两端）、分类与示例。
/// 示例用界面上的显示名写法（`[金额]`），前端函数参考（web/src/features/field/formulaFunctions.ts）与它保持一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FnDef {
    pub name: &'static str,
    pub category: Category,
    /// 行级公式的实参个数范围。
    pub row: Option<(usize, usize)>,
    /// 聚合公式的实参个数范围。MIN / MAX 在聚合方言里是汇总函数，参数形态由 agg_formula.rs 在语法树上检查。
    pub aggregate: Option<(usize, usize)>,
    pub example: &'static str,
}

impl FnDef {
    /// 这种方言下的实参个数范围；None 表示这种方言不开放。
    pub fn arity(self, dialect: Dialect) -> Option<(usize, usize)> {
        match dialect {
            Dialect::Row => self.row,
            Dialect::Aggregate => self.aggregate,
        }
    }
}

const fn def(
    name: &'static str,
    category: Category,
    row: Option<(usize, usize)>,
    aggregate: Option<(usize, usize)>,
    example: &'static str,
) -> FnDef {
    FnDef {
        name,
        category,
        row,
        aggregate,
        example,
    }
}

/// 函数注册表。行级公式能用的（`row` 为 Some）共 31 个：原有 9 个 + 6 个日期 + 16 个字符串 / 数学 / 空值函数。
pub(crate) static FUNCTIONS: &[FnDef] = &[
    def("COUNTIF", Category::Math, Some((0, 1)), None, "COUNTIF()"),
    def("SUMIF", Category::Math, Some((0, 1)), None, "SUMIF()"),
    def(
        "AVERAGEIF",
        Category::Math,
        Some((0, 1)),
        None,
        "AVERAGEIF()",
    ),
    // 逻辑
    def(
        "IF",
        Category::Logical,
        Some((3, 3)),
        Some((3, 3)),
        "IF([金额] > 1000, \"大额\", \"小额\")",
    ),
    def(
        "NOT",
        Category::Logical,
        Some((1, 1)),
        Some((1, 1)),
        "NOT([已完成])",
    ),
    def(
        "AND",
        Category::Logical,
        Some((1, 32)),
        Some((1, 32)),
        "AND([状态] = \"进行中\", [截止日] < TODAY())",
    ),
    def(
        "OR",
        Category::Logical,
        Some((1, 32)),
        Some((1, 32)),
        "OR([负责人] = \"甲\", [负责人] = \"乙\")",
    ),
    // 数学
    def(
        "ROUND",
        Category::Math,
        Some((1, 2)),
        Some((1, 2)),
        "ROUND([金额] * 0.13, 2)",
    ),
    def(
        "ABS",
        Category::Math,
        Some((1, 1)),
        Some((1, 1)),
        "ABS([差额])",
    ),
    def(
        "MIN",
        Category::Math,
        Some((1, 32)),
        Some((0, 1)),
        "MIN([语文], [数学])",
    ),
    def(
        "MAX",
        Category::Math,
        Some((1, 32)),
        Some((0, 1)),
        "MAX([语文], [数学])",
    ),
    def("FLOOR", Category::Math, Some((1, 1)), None, "FLOOR([均价])"),
    def(
        "CEILING",
        Category::Math,
        Some((1, 1)),
        None,
        "CEILING([均价])",
    ),
    def("MOD", Category::Math, Some((2, 2)), None, "MOD([序号], 7)"),
    def(
        "POWER",
        Category::Math,
        Some((2, 2)),
        None,
        "POWER([边长], 2)",
    ),
    // 只在聚合公式里有的汇总函数
    def("SUM", Category::Math, None, Some((0, 1)), "SUM([金额])"),
    def("AVG", Category::Math, None, Some((0, 1)), "AVG([金额])"),
    def("COUNT", Category::Math, None, Some((0, 1)), "COUNT([金额])"),
    def(
        "DISTINCT",
        Category::Math,
        None,
        Some((0, 1)),
        "DISTINCT([城市])",
    ),
    // 字符串
    def(
        "CONCAT",
        Category::Text,
        Some((1, 32)),
        None,
        "CONCAT([姓], [名])",
    ),
    def("LEN", Category::Text, Some((1, 1)), None, "LEN([标题])"),
    def(
        "LEFT",
        Category::Text,
        Some((2, 2)),
        None,
        "LEFT([编码], 3)",
    ),
    def(
        "RIGHT",
        Category::Text,
        Some((2, 2)),
        None,
        "RIGHT([编码], 4)",
    ),
    def(
        "CONTAINS",
        Category::Text,
        Some((2, 2)),
        None,
        "CONTAINS([标题], \"紧急\")",
    ),
    def("UPPER", Category::Text, Some((1, 1)), None, "UPPER([编码])"),
    def("LOWER", Category::Text, Some((1, 1)), None, "LOWER([邮箱])"),
    def("TRIM", Category::Text, Some((1, 1)), None, "TRIM([姓名])"),
    def(
        "SUBSTITUTE",
        Category::Text,
        Some((3, 3)),
        None,
        "SUBSTITUTE([电话], \"-\", \"\")",
    ),
    // 日期
    def("TODAY", Category::Date, Some((0, 0)), None, "TODAY()"),
    def(
        "DAYS",
        Category::Date,
        Some((2, 2)),
        None,
        "DAYS(TODAY(), [截止日])",
    ),
    def("YEAR", Category::Date, Some((1, 1)), None, "YEAR([签约日])"),
    def(
        "MONTH",
        Category::Date,
        Some((1, 1)),
        None,
        "MONTH([签约日])",
    ),
    def("DAY", Category::Date, Some((1, 1)), None, "DAY([签约日])"),
    def(
        "WEEKDAY",
        Category::Date,
        Some((1, 1)),
        None,
        "WEEKDAY([签约日])",
    ),
    def(
        "EOMONTH",
        Category::Date,
        Some((2, 2)),
        None,
        "EOMONTH([起租日], 1)",
    ),
    def(
        "DATEADD",
        Category::Date,
        Some((3, 3)),
        None,
        "DATEADD([起租日], 1, \"year\")",
    ),
    // 空值
    def(
        "ISBLANK",
        Category::Null,
        Some((1, 1)),
        None,
        "ISBLANK([备注])",
    ),
    def(
        "COALESCE",
        Category::Null,
        Some((1, 32)),
        None,
        "COALESCE([手机], [电话], \"未填\")",
    ),
];

/// 按名称（大写）查函数表。
pub(crate) fn function(name: &str) -> Option<&'static FnDef> {
    FUNCTIONS.iter().find(|f| f.name == name)
}

fn unknown_function(name: &str, dialect: Dialect) -> String {
    if dialect == Dialect::Aggregate {
        let supported: Vec<&str> = FUNCTIONS
            .iter()
            .filter(|f| f.aggregate.is_some())
            .map(|f| f.name)
            .collect();
        format!("未知函数 {name}：聚合公式支持 {}", supported.join(" / "))
    } else {
        format!("未知函数 {name}")
    }
}

pub(crate) fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    if source.len() > 4096 {
        return Err("公式不能超过 4096 字节".into());
    }
    let mut chars = source.char_indices().peekable();
    let mut tokens = Vec::new();
    while let Some((start, c)) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let token = match c {
            '{' => {
                let end = chars
                    .find(|(_, ch)| *ch == '}')
                    .map(|(i, _)| i)
                    .ok_or("字段引用缺少 }")?;
                let id = Uuid::parse_str(&source[start + 1..end])
                    .map_err(|_| "字段引用必须使用 UUID")?;
                Token::Field(id)
            }
            '"' => {
                let mut escaped = false;
                let mut end = None;
                for (i, ch) in chars.by_ref() {
                    if ch == '"' && !escaped {
                        end = Some(i + 1);
                        break;
                    }
                    escaped = ch == '\\' && !escaped;
                }
                let end = end.ok_or("文本缺少结束引号")?;
                let v = serde_json::from_str::<String>(&source[start..end])
                    .map_err(|_| "文本转义不合法")?;
                Token::Value(json!(v))
            }
            '(' => Token::LParen,
            ')' => Token::RParen,
            ',' => Token::Comma,
            '+' | '-' | '*' | '/' | '=' | '!' | '<' | '>' => {
                let mut op = c.to_string();
                if matches!(c, '!' | '<' | '>') && chars.peek().is_some_and(|(_, n)| *n == '=') {
                    chars.next();
                    op.push('=');
                }
                if op == "!" {
                    return Err("请使用 != 比较".into());
                }
                Token::Op(op)
            }
            '0'..='9' | '.' => {
                while chars
                    .peek()
                    .is_some_and(|(_, ch)| ch.is_ascii_digit() || *ch == '.')
                {
                    chars.next();
                }
                let end = chars.peek().map_or(source.len(), |(i, _)| *i);
                let n = serde_json::from_str::<Value>(&source[start..end])
                    .map_err(|_| "数字格式不正确")?;
                if !n.is_number() {
                    return Err("数字格式不正确".into());
                }
                Token::Value(n)
            }
            _ if c.is_ascii_alphabetic() || c == '_' => {
                while chars
                    .peek()
                    .is_some_and(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
                {
                    chars.next();
                }
                let end = chars.peek().map_or(source.len(), |(i, _)| *i);
                Token::Name(source[start..end].to_ascii_uppercase())
            }
            _ => return Err(format!("不支持的字符 {c}")),
        };
        tokens.push(token);
        if tokens.len() > 256 {
            return Err("公式过于复杂".into());
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    dialect: Dialect,
}
impl Parser {
    fn take(&mut self) -> Token {
        let t = self.tokens.get(self.pos).cloned().unwrap_or(Token::End);
        self.pos += 1;
        t
    }
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::End)
    }
    fn expr(&mut self, min: u8, depth: usize) -> Result<Expr, String> {
        if depth > 32 {
            return Err("公式嵌套过深".into());
        }
        let mut lhs = match self.take() {
            Token::Value(v) => Expr::Literal(v),
            Token::Field(id) => Expr::Field(id),
            Token::Op(op) if op == "-" || op == "+" => {
                let ch = op.chars().next().unwrap_or('+');
                Expr::Unary(ch, Box::new(self.expr(4, depth + 1)?))
            }
            Token::LParen => {
                let e = self.expr(0, depth + 1)?;
                if self.take() != Token::RParen {
                    return Err("缺少右括号".into());
                }
                e
            }
            Token::Name(n) if n == "TRUE" || n == "FALSE" || n == "NULL" => {
                Expr::Literal(match n.as_str() {
                    "TRUE" => json!(true),
                    "FALSE" => json!(false),
                    _ => Value::Null,
                })
            }
            Token::Name(n) => {
                if self.take() != Token::LParen {
                    return Err(format!("未知名称 {n}"));
                }
                let mut args = Vec::new();
                if self.peek() != &Token::RParen {
                    loop {
                        args.push(self.expr(0, depth + 1)?);
                        if self.peek() != &Token::Comma {
                            break;
                        }
                        self.take();
                    }
                }
                if self.take() != Token::RParen {
                    return Err("函数缺少右括号".into());
                }
                // 白名单与实参个数都只认函数表：不在表里、或这种方言不开放 → 未知函数。
                let arity = function(&n)
                    .and_then(|f| f.arity(self.dialect))
                    .ok_or_else(|| unknown_function(&n, self.dialect))?;
                if !(arity.0..=arity.1).contains(&args.len()) {
                    return Err(format!("{n} 的参数数量不正确"));
                }
                Expr::Call(n, args)
            }
            _ => return Err("此处需要值或字段".into()),
        };
        while let Token::Op(op) = self.peek() {
            let precedence = match op.as_str() {
                "=" | "!=" | "<" | "<=" | ">" | ">=" => 1,
                "+" | "-" => 2,
                "*" | "/" => 3,
                _ => break,
            };
            if precedence < min {
                break;
            }
            let Token::Op(op) = self.take() else {
                unreachable!()
            };
            let rhs = self.expr(precedence + 1, depth + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }
}

fn parse(source: &str) -> Result<Expr, String> {
    parse_with(Dialect::Row, source)
}

/// 按方言解析一条公式：词法与优先级相同，只是聚合方言对函数与字段引用的位置有额外限制。
pub(crate) fn parse_with(dialect: Dialect, source: &str) -> Result<Expr, String> {
    let mut p = Parser {
        tokens: tokenize(source)?,
        pos: 0,
        dialect,
    };
    let e = p.expr(0, 0)?;
    if p.peek() != &Token::End {
        return Err("公式末尾有多余内容".into());
    }
    Ok(e)
}

fn refs(expr: &Expr, out: &mut HashSet<Uuid>) {
    match expr {
        Expr::Field(id) => {
            out.insert(*id);
        }
        Expr::Unary(_, a) => refs(a, out),
        Expr::Binary(_, a, b) => {
            refs(a, out);
            refs(b, out);
        }
        Expr::Call(_, args) => {
            for arg in args {
                refs(arg, out);
            }
        }
        Expr::Literal(_) => {}
    }
}

/// 求值用的时钟与时区：`TODAY()` 取 today；带时间的日期值按 tz 换算到本地日。
#[derive(Debug, Clone, Copy)]
pub(crate) struct EvalCtx {
    pub today: NaiveDate,
    pub tz: Tz,
}

impl EvalCtx {
    /// 「现在」在 tz 那一天，就是 TODAY() 的值。
    pub fn new(now: DateTime<Utc>, tz: Tz) -> Self {
        Self {
            today: now.with_timezone(&tz).date_naive(),
            tz,
        }
    }
}

fn number(v: &Value) -> Result<f64, String> {
    v.as_f64().ok_or_else(|| "需要数字".into())
}
fn num(n: f64) -> Result<Value, String> {
    if !n.is_finite() || n.abs() >= crate::field::MAX_NUMBER_ABS {
        return Err("数字超出范围".into());
    }
    Ok(json!(n))
}
/// 整数实参（月份偏移、截取长度）：非整数 → 错误。
fn integer(v: &Value) -> Result<i64, String> {
    let n = number(v)?;
    if n.fract() != 0.0 || n.abs() >= crate::field::MAX_NUMBER_ABS {
        return Err("需要整数".into());
    }
    Ok(n as i64)
}
/// 日期函数的入参：`YYYY-MM-DD` 就是那一天（日历日）；带时间的 RFC3339（dateTime / createdAt 字段的值形态，
/// 如 2026-12-10T01:30:00.000Z）按请求时区换算到本地日。数值、布尔等其它类型不是日期（仓库里没有数值时间戳这种值）。
fn date(v: &Value, tz: Tz) -> Result<NaiveDate, String> {
    let s = v.as_str().ok_or("需要日期")?;
    if let Some(d) = crate::time::parse_date(s) {
        return Ok(d);
    }
    crate::time::parse(s)
        .map(|dt| dt.with_timezone(&tz).date_naive())
        .ok_or_else(|| "日期格式不正确".into())
}
/// 按月偏移；目标日不存在时落在当月最后一天（1 月 31 日 + 1 月 = 02-29，闰日 + 12 月 = 次年 02-28）。
fn add_months(d: NaiveDate, n: i64) -> Result<NaiveDate, String> {
    let months = u32::try_from(n.unsigned_abs()).map_err(|_| "偏移量超出范围".to_string())?;
    let months = chrono::Months::new(months);
    let out = if n >= 0 {
        d.checked_add_months(months)
    } else {
        d.checked_sub_months(months)
    };
    out.ok_or_else(|| "日期超出范围".into())
}
/// d 所在月份的最后一天。
fn month_end(d: NaiveDate) -> Result<NaiveDate, String> {
    NaiveDate::from_ymd_opt(d.year(), d.month(), 1)
        .and_then(|first| first.checked_add_months(chrono::Months::new(1)))
        .and_then(|next| next.checked_sub_days(Days::new(1)))
        .ok_or_else(|| "日期超出范围".into())
}
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
        _ => v.to_string(),
    }
}
fn truth(v: &Value) -> Result<bool, String> {
    v.as_bool().ok_or_else(|| "需要布尔值".into())
}
/// ISBLANK / COALESCE 的「空」：null 或空串。0 与 false 是有效值。
fn is_blank(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}

/// 公式文本结果的字符上限：CONCAT 最多 32 个参数、每个参数最长是一个多行文本字段（MAX_LONG_TEXT_CHARS），
/// SUBSTITUTE 替换前按「原长度 + 出现次数 ×（新串长度 − 被替换串长度）」预估（替换是精确换算，等量替换不误报），
/// 超过就拒绝，不让「一位换两万位」把一页记录撑爆。
pub(crate) const MAX_TEXT_RESULT_CHARS: usize = 32 * crate::field::MAX_LONG_TEXT_CHARS;

fn substitute(s: &str, old: &str, new: &str) -> Result<Value, String> {
    if old.is_empty() {
        return Err("SUBSTITUTE 的查找内容不能为空".into());
    }
    let count = s.matches(old).count();
    let unchanged = s.chars().count() - count * old.chars().count();
    let estimate = unchanged.saturating_add(count.saturating_mul(new.chars().count()));
    if estimate > MAX_TEXT_RESULT_CHARS {
        return Err(format!("替换结果超过 {MAX_TEXT_RESULT_CHARS} 个字符"));
    }
    Ok(json!(s.replace(old, new)))
}

/// 字符串函数（实参已去过空）。
fn text_fn(name: &str, vals: &[Value]) -> Result<Value, String> {
    let arg = |i: usize| vals[i].as_str().ok_or_else(|| format!("{name} 需要文本值"));
    let s = arg(0)?;
    match name {
        "LEN" => Ok(json!(s.chars().count())),
        "LEFT" => {
            let n =
                usize::try_from(integer(&vals[1])?).map_err(|_| "截取长度不能为负".to_string())?;
            Ok(json!(s.chars().take(n).collect::<String>()))
        }
        "RIGHT" => {
            let n =
                usize::try_from(integer(&vals[1])?).map_err(|_| "截取长度不能为负".to_string())?;
            let skip = s.chars().count().saturating_sub(n);
            Ok(json!(s.chars().skip(skip).collect::<String>()))
        }
        "CONTAINS" => Ok(json!(s.contains(arg(1)?))),
        "UPPER" => Ok(json!(s.to_uppercase())),
        "LOWER" => Ok(json!(s.to_lowercase())),
        "TRIM" => Ok(json!(s.trim())),
        "SUBSTITUTE" => substitute(s, arg(1)?, arg(2)?),
        _ => Err("未知函数".into()),
    }
}

/// 数学函数（实参已去过空）。
fn math_fn(name: &str, vals: &[Value]) -> Result<Value, String> {
    match name {
        "ABS" => num(number(&vals[0])?.abs()),
        "ROUND" => {
            let digits = if vals.len() == 2 {
                number(&vals[1])?
            } else {
                0.0
            };
            if digits.fract() != 0.0 || !(-8.0..=8.0).contains(&digits) {
                return Err("小数位数需为 -8 到 8 的整数".into());
            }
            let scale = 10f64.powi(digits as i32);
            num((number(&vals[0])? * scale).round() / scale)
        }
        "MIN" | "MAX" => {
            let mut best = number(&vals[0])?;
            for v in &vals[1..] {
                let n = number(v)?;
                best = if name == "MIN" {
                    best.min(n)
                } else {
                    best.max(n)
                };
            }
            num(best)
        }
        "FLOOR" => num(number(&vals[0])?.floor()),
        "CEILING" => num(number(&vals[0])?.ceil()),
        "MOD" => {
            let (x, y) = (number(&vals[0])?, number(&vals[1])?);
            if y == 0.0 {
                return Err("除数不能为零".into());
            }
            // 按向下取整的商求余，结果符号跟除数：MOD(-3, 2) = 1。
            // Rust 的 % 是向零取整的余数（符号跟被除数），两者只差一个 |y|。
            let mut r = x % y;
            if r != 0.0 && (r < 0.0) != (y < 0.0) {
                r += y;
            }
            num(r)
        }
        "POWER" => {
            let (x, y) = (number(&vals[0])?, number(&vals[1])?);
            // 负数开偶次根（POWER(-1, 0.5)）没有实数解；0 的负数次幂是无穷。都进单元格错误。
            if x < 0.0 && y.fract() != 0.0 {
                return Err("负数不能开非整数次幂".into());
            }
            let p = x.powf(y);
            if !p.is_finite() {
                return Err("数字超出范围".into());
            }
            num(p)
        }
        _ => Err("未知函数".into()),
    }
}

/// 日期函数（实参已去过空）。返回值：整数或 `YYYY-MM-DD`（与 TODAY() 同形）。
fn date_fn(name: &str, vals: &[Value], tz: Tz) -> Result<Value, String> {
    match name {
        "DAYS" => Ok(json!(
            (date(&vals[0], tz)? - date(&vals[1], tz)?).num_days()
        )),
        "YEAR" => Ok(json!(date(&vals[0], tz)?.year())),
        "MONTH" => Ok(json!(date(&vals[0], tz)?.month())),
        "DAY" => Ok(json!(date(&vals[0], tz)?.day())),
        "WEEKDAY" => Ok(json!(date(&vals[0], tz)?.weekday().number_from_monday())),
        "EOMONTH" => {
            let d = add_months(date(&vals[0], tz)?, integer(&vals[1])?)?;
            month_end(d).map(|d| json!(d.to_string()))
        }
        "DATEADD" => {
            let d = date(&vals[0], tz)?;
            let n = integer(&vals[1])?;
            let unit = vals[2]
                .as_str()
                .ok_or("DATEADD 的单位需为 day / week / month / year")?;
            let out = match unit.to_ascii_lowercase().as_str() {
                "day" => Duration::try_days(n).and_then(|dur| d.checked_add_signed(dur)),
                "week" => n
                    .checked_mul(7)
                    .and_then(Duration::try_days)
                    .and_then(|dur| d.checked_add_signed(dur)),
                "month" => Some(add_months(d, n)?),
                "year" => n.checked_mul(12).and_then(|m| add_months(d, m).ok()),
                _ => return Err("DATEADD 的单位只能是 day / week / month / year".into()),
            }
            .ok_or("日期超出范围")?;
            Ok(json!(out.to_string()))
        }
        _ => Err("未知函数".into()),
    }
}

fn call(
    name: &str,
    args: &[Expr],
    lookup: &mut impl FnMut(Uuid) -> Result<Value, String>,
    ctx: &EvalCtx,
) -> Result<Value, String> {
    // 惰性求值与空值函数要排在通用空值传播和「先把所有实参求值」之前：
    // IF 只算命中的分支；COALESCE 遇到首个非空就返回，后面的 1/0 不能被求值；ISBLANK 对 null 给出真假而不是 null。
    match name {
        "IF" => {
            let cond = eval(&args[0], lookup, ctx)?;
            return eval(
                &args[if !cond.is_null() && truth(&cond)? {
                    1
                } else {
                    2
                }],
                lookup,
                ctx,
            );
        }
        "COALESCE" => {
            for a in args {
                let v = eval(a, lookup, ctx)?;
                if !is_blank(&v) {
                    return Ok(v);
                }
            }
            return Ok(Value::Null);
        }
        "ISBLANK" => {
            let v = eval(&args[0], lookup, ctx)?;
            return Ok(json!(is_blank(&v)));
        }
        _ => {}
    }
    if name == "TODAY" {
        return Ok(json!(ctx.today.to_string()));
    }
    let vals = args
        .iter()
        .map(|a| eval(a, lookup, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    if name == "CONCAT" {
        return Ok(json!(vals.iter().map(text).collect::<String>()));
    }
    if vals.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    match name {
        "NOT" => Ok(json!(!truth(&vals[0])?)),
        "AND" | "OR" => {
            let bs = vals.iter().map(truth).collect::<Result<Vec<_>, _>>()?;
            Ok(json!(if name == "AND" {
                bs.iter().all(|b| *b)
            } else {
                bs.iter().any(|b| *b)
            }))
        }
        "ABS" | "ROUND" | "MIN" | "MAX" | "FLOOR" | "CEILING" | "MOD" | "POWER" => {
            math_fn(name, &vals)
        }
        "LEN" | "LEFT" | "RIGHT" | "CONTAINS" | "UPPER" | "LOWER" | "TRIM" | "SUBSTITUTE" => {
            text_fn(name, &vals)
        }
        "DAYS" | "YEAR" | "MONTH" | "DAY" | "WEEKDAY" | "EOMONTH" | "DATEADD" => {
            date_fn(name, &vals, ctx.tz)
        }
        _ => Err("未知函数".into()),
    }
}

/// 求值。`lookup` 按字段 UUID 取本行的值；一个单元格失败返回 Err，由 [attach_at] 记进 formulaErrors。
pub(crate) fn eval(
    e: &Expr,
    lookup: &mut impl FnMut(Uuid) -> Result<Value, String>,
    ctx: &EvalCtx,
) -> Result<Value, String> {
    match e {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Field(id) => lookup(*id),
        Expr::Unary(op, a) => {
            let v = eval(a, lookup, ctx)?;
            if v.is_null() {
                return Ok(v);
            }
            let n = number(&v)?;
            num(if *op == '-' { -n } else { n })
        }
        Expr::Binary(op, a, b) => {
            let a = eval(a, lookup, ctx)?;
            let b = eval(b, lookup, ctx)?;
            if a.is_null() || b.is_null() {
                return Ok(Value::Null);
            }
            if matches!(op.as_str(), "+" | "-" | "*" | "/") {
                let (a, b) = (number(&a)?, number(&b)?);
                return num(match op.as_str() {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ if b == 0.0 => return Err("除数不能为零".into()),
                    _ => a / b,
                });
            }
            let order = if a.is_number() && b.is_number() {
                number(&a)?.partial_cmp(&number(&b)?)
            } else if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
                Some(a.cmp(b))
            } else if let (Some(a), Some(b)) = (a.as_bool(), b.as_bool()) {
                Some(a.cmp(&b))
            } else {
                return Err("比较的值类型不同".into());
            }
            .ok_or("无法比较")?;
            use std::cmp::Ordering::*;
            Ok(json!(match op.as_str() {
                "=" => order == Equal,
                "!=" => order != Equal,
                "<" => order == Less,
                "<=" => order != Greater,
                ">" => order == Greater,
                _ => order != Less,
            }))
        }
        Expr::Call(name, args) => call(name, args, lookup, ctx),
    }
}

fn typed(v: Value, ty: FormulaType) -> Result<Value, String> {
    if v.is_null() {
        return Ok(v);
    }
    let valid = match ty {
        FormulaType::Number => v.is_number(),
        FormulaType::Text => v.is_string(),
        FormulaType::Boolean => v.is_boolean(),
        FormulaType::Date => v
            .as_str()
            .is_some_and(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()),
    };
    if valid {
        Ok(v)
    } else {
        Err("结果与设置的类型不一致".into())
    }
}

fn expression(f: &FieldDef) -> Option<(&str, FormulaType)> {
    match &f.options {
        FieldOptions::Formula {
            expression,
            result_type,
            ..
        } => Some((expression, *result_type)),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConditionalSource {
    pub table_id: Uuid,
    pub target_field_id: Uuid,
    pub filter: Option<crate::query::FilterGroup>,
}
fn visit_calls(
    ast: &mut Expr,
    action: &mut impl FnMut(&str, Option<&str>) -> Result<Option<Value>, String>,
) -> Result<(), String> {
    match ast {
        Expr::Unary(_, a) => visit_calls(a, action)?,
        Expr::Binary(_, a, b) => {
            visit_calls(a, action)?;
            visit_calls(b, action)?;
        }
        Expr::Call(name, args) if matches!(name.as_str(), "COUNTIF" | "SUMIF" | "AVERAGEIF") => {
            let source = match args.first() {
                None => None,
                Some(Expr::Literal(Value::String(key))) if !key.is_empty() => Some(key.as_str()),
                _ => return Err("条件聚合参数须为双引号括起的来源名称".into()),
            };
            if let Some(v) = action(name, source)? {
                *ast = Expr::Literal(v);
            }
        }
        Expr::Call(_, args) => {
            for arg in args {
                visit_calls(arg, action)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn conditional_key(id: Uuid, name: &str, source: Option<&str>) -> String {
    source.map_or_else(
        || format!("{id}:{name}"),
        |source| format!("{id}:{name}:{source}"),
    )
}

pub fn conditionals(field: &FieldDef) -> Result<Vec<(String, FieldDef)>, String> {
    use crate::field::RollupAgg;
    let FieldOptions::Formula {
        source,
        sources,
        expression,
        ..
    } = &field.options
    else {
        return Ok(vec![]);
    };
    if sources.len() > 8
        || sources
            .keys()
            .any(|name| name.trim() != name || name.is_empty() || name.chars().count() > 40)
    {
        return Err("最多可设置 8 组条件聚合来源，名称须为 1–40 个字符且首尾无空白".into());
    }
    let mut calls = std::collections::BTreeMap::new();
    visit_calls(&mut parse(expression)?, &mut |name, key| {
        let source = match key {
            Some(key) => sources
                .get(key)
                .ok_or_else(|| format!("条件聚合来源「{key}」不存在"))?,
            None => source
                .as_deref()
                .ok_or("条件聚合需要选择默认来源表和字段")?,
        };
        let agg = match name {
            "SUMIF" => RollupAgg::Sum,
            "AVERAGEIF" => RollupAgg::Avg,
            _ => RollupAgg::Count,
        };
        let mut f = field.clone();
        f.ty = FieldType::ConditionalRollup;
        f.options = FieldOptions::ConditionalRollup {
            table_id: source.table_id,
            target_field_id: source.target_field_id,
            agg,
            filter: source.filter.as_ref().map(|g| json!(g)),
            display: None,
        };
        calls.insert(conditional_key(field.id, name, key), f);
        Ok(None)
    })?;
    Ok(calls.into_iter().collect())
}
pub fn dependencies(field: &FieldDef) -> Result<HashSet<Uuid>, String> {
    let (source, _) = expression(field).ok_or("公式配置缺失")?;
    let mut out = HashSet::new();
    refs(&parse(source)?, &mut out);
    for (_, conditional) in conditionals(field)? {
        let (_, _, _, filter) = conditional
            .conditional_rollup_options()
            .ok_or("无效条件来源")?;
        let text = json!(filter).to_string();
        for part in text.split("{{").skip(1) {
            let (id, _) = part.split_once("}}").ok_or("本行引用缺少结束标记")?;
            if id.trim() != "recordId" {
                out.insert(Uuid::parse_str(id.trim()).map_err(|_| "无效本行引用")?);
            }
        }
    }
    Ok(out)
}

/// 表达式写错时的 422（码见 [ErrorCode]）；details 与 [invalid] 同形，field 固定为 options.expression。
fn formula_error(code: ErrorCode, reason: impl Display) -> AppError {
    let reason = reason.to_string();
    AppError::new(code, format!("options.expression：{reason}"))
        .with_details(serde_json::json!({ "field": "options.expression", "reason": reason }))
}

/// 校验引用存在、类型可用，且修改后不会产生循环。
/// 表达式本身写错（语法、未知函数、实参个数、引用了不能用于公式的字段）→ FORMULA_PARSE_ERROR；
/// 循环引用 → FORMULA_CYCLE；引用的字段不存在 → FORMULA_REF_UNKNOWN。三者都是 422。
pub fn validate(schema: &TableSchema, field: &FieldDef) -> Result<(), AppError> {
    fn walk(
        id: Uuid,
        schema: &TableSchema,
        candidate: &FieldDef,
        visiting: &mut HashSet<Uuid>,
        done: &mut HashSet<Uuid>,
    ) -> Result<(), AppError> {
        if visiting.len() >= 32 {
            return Err(formula_error(
                ErrorCode::FormulaParseError,
                "公式引用层级不能超过 32 层",
            ));
        }
        if done.contains(&id) {
            return Ok(());
        }
        if !visiting.insert(id) {
            return Err(formula_error(
                ErrorCode::FormulaCycle,
                "公式字段存在循环引用",
            ));
        }
        let f = if id == candidate.id {
            candidate
        } else {
            schema
                .get(id)
                .ok_or_else(|| formula_error(ErrorCode::FormulaRefUnknown, "引用的字段不存在"))?
        };
        if matches!(
            f.ty,
            FieldType::Link | FieldType::Attachment | FieldType::Button
        ) {
            return Err(formula_error(
                ErrorCode::FormulaParseError,
                format!("不能引用字段 {}", f.name),
            ));
        }
        if f.ty == FieldType::Formula {
            let (source, _) =
                expression(f).ok_or_else(|| invalid("options.expression", "公式配置缺失"))?;
            let ast = parse(source).map_err(|e| formula_error(ErrorCode::FormulaParseError, e))?;
            let mut dependencies = HashSet::new();
            refs(&ast, &mut dependencies);
            for dep in dependencies {
                walk(dep, schema, candidate, visiting, done)?;
            }
        }
        visiting.remove(&id);
        done.insert(id);
        Ok(())
    }
    conditionals(field).map_err(|e| formula_error(ErrorCode::FormulaParseError, e))?;
    let dependencies =
        dependencies(field).map_err(|e| formula_error(ErrorCode::FormulaParseError, e))?;
    for dep in dependencies {
        walk(dep, schema, field, &mut HashSet::new(), &mut HashSet::new())?;
    }
    Ok(())
}

/// 汇总计算完成后，在每行内递归求值。错误单独返回，避免污染统计的数值。
/// 时钟取当前时间；同一次请求里要和筛选物化、统计派生共用同一个 today 时用 [attach_at]。
pub fn attach(schema: &TableSchema, records: &mut [Record], tz: Tz) {
    attach_at(schema, records, tz, crate::time::now_ms());
}

/// 同 [attach]，「现在」由调用方给：同一次请求里的各页 attach、筛选物化与统计派生共用同一个 today
/// （跨过午夜时不会前后页算法不一样）；单测也用它注入固定时钟。
pub fn attach_at(schema: &TableSchema, records: &mut [Record], tz: Tz, now: DateTime<Utc>) {
    let formulas: HashMap<Uuid, (Expr, FormulaType)> = schema
        .fields
        .iter()
        .filter(|f| f.ty == FieldType::Formula)
        .filter_map(|f| expression(f).and_then(|(s, ty)| parse(s).ok().map(|e| (f.id, (e, ty)))))
        .collect();
    if formulas.is_empty() {
        return;
    }
    let ctx = EvalCtx::new(now, tz);
    fn field_value(
        id: Uuid,
        record: &Record,
        schema: &TableSchema,
        formulas: &HashMap<Uuid, (Expr, FormulaType)>,
        cache: &mut HashMap<Uuid, Result<Value, String>>,
        visiting: &mut HashSet<Uuid>,
        ctx: &EvalCtx,
    ) -> Result<Value, String> {
        if let Some(v) = cache.get(&id) {
            return v.clone();
        }
        if schema.get(id).is_none() {
            return Err("引用的字段不存在".into());
        }
        let Some((ast, ty)) = formulas.get(&id) else {
            let key = id.to_string();
            let value = record
                .derived
                .as_ref()
                .and_then(|d| d.get(&key))
                .or_else(|| record.data.get(&key))
                .cloned()
                .unwrap_or(Value::Null);
            let field = schema.get(id).ok_or("引用的字段不存在")?;
            let label = |v: &Value| {
                v.as_str()
                    .and_then(|id| field.choices().iter().find(|c| c.id == id))
                    .map_or_else(|| v.clone(), |c| json!(c.name))
            };
            return Ok(match field.ty {
                FieldType::SingleSelect => label(&value),
                FieldType::MultiSelect => match value {
                    Value::Array(items) => Value::Array(items.iter().map(label).collect()),
                    other => other,
                },
                _ => value,
            });
        };
        if !visiting.insert(id) {
            return Err("循环引用".into());
        }
        let mut bound;
        let ast = if record.derived.is_some() {
            bound = ast.clone();
            visit_calls(&mut bound, &mut |name, source| {
                Ok(record
                    .derived
                    .as_ref()
                    .and_then(|m| m.get(&conditional_key(id, name, source)))
                    .cloned())
            })?;
            &bound
        } else {
            ast
        };
        let result = eval(
            ast,
            &mut |dep| field_value(dep, record, schema, formulas, cache, visiting, ctx),
            ctx,
        )
        .and_then(|v| typed(v, *ty));
        visiting.remove(&id);
        cache.insert(id, result.clone());
        result
    }
    for record in records {
        let mut cache = HashMap::new();
        for id in formulas.keys() {
            let _ = field_value(
                *id,
                record,
                schema,
                &formulas,
                &mut cache,
                &mut HashSet::new(),
                &ctx,
            );
        }
        let mut errors = serde_json::Map::new();
        let derived = record.derived.get_or_insert_with(Default::default);
        for (id, result) in cache {
            match result {
                Ok(v) => {
                    derived.insert(id.to_string(), v);
                }
                Err(e) => {
                    derived.insert(id.to_string(), Value::Null);
                    errors.insert(id.to_string(), json!(e));
                }
            }
        }
        record.formula_errors = (!errors.is_empty()).then_some(errors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::NewField;
    use crate::scope::Scope;

    /// 固定时钟：2026-12-17 02:00 UTC（上海 10:00）。
    fn fixed_now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-17T02:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }
    fn field(n: u128, ty: FieldType, options: FieldOptions) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: id(100),
            id: id(n),
            name: format!("字段{n}"),
            ty,
            options: Some(options),
            is_required: false,
            default_value: None,
            description: None,
            position: n as i64,
        })
        .unwrap()
    }
    fn formula(n: u128, source: String, result_type: FormulaType) -> FieldDef {
        field(
            n,
            FieldType::Formula,
            FieldOptions::Formula {
                source: None,
                sources: Default::default(),
                expression: source,
                result_type,
                display: None,
            },
        )
    }
    fn reference(n: u128) -> String {
        format!("{{{}}}", id(n))
    }
    fn shanghai() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }
    fn ctx(tz: Tz) -> EvalCtx {
        EvalCtx::new(fixed_now(), tz)
    }
    /// 没有字段引用的表达式。
    fn run(source: &str) -> Result<Value, String> {
        let mut lookup = |u: Uuid| -> Result<Value, String> { Err(format!("未知字段 {u}")) };
        eval(&parse(source)?, &mut lookup, &ctx(Tz::UTC))
    }
    /// 字段 {1}、{2} 取 values 里的值。
    fn run_fields(source: &str, values: &[Value], tz: Tz) -> Result<Value, String> {
        let mut lookup = |u: Uuid| {
            let i = match u {
                x if x == id(1) => 0,
                x if x == id(2) => 1,
                _ => return Err(format!("未知字段 {u}")),
            };
            Ok(values.get(i).cloned().unwrap_or(Value::Null))
        };
        eval(&parse(source)?, &mut lookup, &ctx(tz))
    }
    fn record_with(schema: &TableSchema, created_at: DateTime<Utc>) -> Record {
        crate::record::decode_record(
            schema,
            id(200),
            1,
            &serde_json::Map::new(),
            created_at,
            created_at,
            None,
            None,
        )
    }

    // ───────────── 既有行为 ─────────────

    #[test]
    fn arithmetic_conditions_and_dates() {
        let mut lookup = |u| {
            if u == id(1) {
                Ok(json!(12))
            } else {
                Err("未知字段".into())
            }
        };
        let source = format!(
            "IF({} > 10, ROUND({} * 2.5, 1), 1 / 0)",
            reference(1),
            reference(1)
        );
        assert_eq!(
            eval(&parse(&source).unwrap(), &mut lookup, &ctx(Tz::UTC)).unwrap(),
            json!(30.0)
        );
        assert_eq!(
            run("DAYS(TODAY(), \"2026-12-15\")").unwrap(),
            json!(2),
            "固定时钟的 today 是 2026-12-17"
        );
        assert_eq!(run("CONCAT(\"a\", \"b\")").unwrap(), json!("ab"));
        assert!(run("1 / 0").is_err());
        assert!(parse("UNKNOWN(1)").is_err());
        assert!(parse("1 +").is_err());
        assert!(parse(&"(".repeat(80)).is_err());
        // IF 惰性：没走到的分支不算
        assert_eq!(run("IF(1 > 2, 1 / 0, 7)").unwrap(), json!(7));
    }

    #[test]
    fn nested_formulas_validate_compute_and_hide_with_dependencies() {
        let number = field(
            1,
            FieldType::Number,
            FieldOptions::Number {
                precision: Some(2),
                format: Some(crate::field::NumberFormat::Number),
                symbol: None,
                max: None,
            },
        );
        let amount = formula(2, format!("{} * 3", reference(1)), FormulaType::Number);
        let total = formula(3, format!("{} + 1", reference(2)), FormulaType::Number);
        let schema = TableSchema::new(id(100), vec![number, amount.clone(), total.clone()]);
        validate(&schema, &amount).unwrap();
        validate(&schema, &total).unwrap();
        let cycle = formula(2, reference(3), FormulaType::Number);
        assert_eq!(
            validate(&schema, &cycle).unwrap_err().code,
            ErrorCode::FormulaCycle
        );
        assert_eq!(
            validate(&schema, &formula(4, reference(99), FormulaType::Number))
                .unwrap_err()
                .code,
            ErrorCode::FormulaRefUnknown
        );
        let mut record = record_with(&schema, Utc::now());
        record.data[id(1).to_string()] = json!(4);
        attach(&schema, std::slice::from_mut(&mut record), Tz::UTC);
        assert_eq!(
            record.derived.as_ref().unwrap()[&id(2).to_string()],
            json!(12.0)
        );
        assert_eq!(
            record.derived.as_ref().unwrap()[&id(3).to_string()],
            json!(13.0)
        );
        let mut scope = Scope::all();
        scope.hidden.insert(id(1));
        assert!(scope.visible_schema(&schema).fields.is_empty());
    }

    #[test]
    fn errors_are_separate_from_values() {
        let f = formula(1, "1 / 0".into(), FormulaType::Number);
        let schema = TableSchema::new(id(100), vec![f]);
        let mut record = record_with(&schema, Utc::now());
        attach(&schema, std::slice::from_mut(&mut record), Tz::UTC);
        assert_eq!(
            record.derived.as_ref().unwrap()[&id(1).to_string()],
            Value::Null
        );
        assert!(
            record
                .formula_errors
                .as_ref()
                .unwrap()
                .contains_key(&id(1).to_string())
        );
    }

    // ───────────── 函数注册表 ─────────────

    #[test]
    fn registry_lists_every_row_function_with_category() {
        let rows: Vec<&str> = FUNCTIONS
            .iter()
            .filter(|f| f.row.is_some())
            .map(|f| f.name)
            .collect();
        // 原有 9 个 + 6 个日期 + 16 个字符串 / 数学 / 空值
        let expected = [
            "IF",
            "NOT",
            "AND",
            "OR",
            "ROUND",
            "ABS",
            "DAYS",
            "TODAY",
            "CONCAT",
            "YEAR",
            "MONTH",
            "DAY",
            "WEEKDAY",
            "EOMONTH",
            "DATEADD",
            "LEN",
            "LEFT",
            "RIGHT",
            "CONTAINS",
            "UPPER",
            "LOWER",
            "TRIM",
            "SUBSTITUTE",
            "MIN",
            "MAX",
            "FLOOR",
            "CEILING",
            "MOD",
            "POWER",
            "ISBLANK",
            "COALESCE",
            "SUMIF",
            "COUNTIF",
            "AVERAGEIF",
        ];
        assert_eq!(rows.len(), expected.len(), "{rows:?}");
        for name in expected {
            assert!(rows.contains(&name), "缺少 {name}");
        }
        assert_eq!(
            FUNCTIONS.len(),
            rows.len() + 4,
            "另有 SUM / AVG / COUNT / DISTINCT 四个聚合专用"
        );
        let category = |name: &str| function(name).unwrap().category;
        for name in ["IF", "NOT", "AND", "OR"] {
            assert_eq!(category(name), Category::Logical, "{name}");
        }
        for name in [
            "ROUND", "ABS", "MIN", "MAX", "FLOOR", "CEILING", "MOD", "POWER", "SUM", "AVG",
            "COUNT", "DISTINCT",
        ] {
            assert_eq!(category(name), Category::Math, "{name}");
        }
        for name in [
            "CONCAT",
            "LEN",
            "LEFT",
            "RIGHT",
            "CONTAINS",
            "UPPER",
            "LOWER",
            "TRIM",
            "SUBSTITUTE",
        ] {
            assert_eq!(category(name), Category::Text, "{name}");
        }
        for name in [
            "TODAY", "DAYS", "YEAR", "MONTH", "DAY", "WEEKDAY", "EOMONTH", "DATEADD",
        ] {
            assert_eq!(category(name), Category::Date, "{name}");
        }
        for name in ["ISBLANK", "COALESCE"] {
            assert_eq!(category(name), Category::Null, "{name}");
        }
    }

    #[test]
    fn registry_examples_parse_in_their_dialect() {
        // 示例里的 [名称] 换成 {uuid} 后应当能被对应方言的解析器接受
        fn stored(example: &str, n: &mut u128) -> String {
            let mut out = String::new();
            let mut rest = example;
            while let Some(a) = rest.find('[') {
                let b = a + rest[a..].find(']').unwrap();
                *n += 1;
                out.push_str(&rest[..a]);
                out.push_str(&reference(*n));
                rest = &rest[b + 1..];
            }
            out.push_str(rest);
            out
        }
        let mut n = 0;
        for f in FUNCTIONS {
            let example = stored(f.example, &mut n);
            let dialect = if f.row.is_some() {
                Dialect::Row
            } else {
                Dialect::Aggregate
            };
            parse_with(dialect, &example)
                .unwrap_or_else(|e| panic!("{} 的示例 {example}: {e}", f.name));
            if f.aggregate.is_some() && f.row.is_none() {
                crate::agg_formula::AggFormula::parse(&example)
                    .unwrap_or_else(|e| panic!("{} 的示例 {example}: {e}", f.name));
            }
        }
    }

    #[test]
    fn parser_only_accepts_registry_functions_and_arities() {
        for (source, expected) in [
            ("LEFT(\"a\")", "LEFT 的参数数量不正确"),
            ("TODAY(1)", "TODAY 的参数数量不正确"),
            ("MIN()", "MIN 的参数数量不正确"),
            ("COALESCE()", "COALESCE 的参数数量不正确"),
            ("SUBSTITUTE(\"a\", \"b\")", "SUBSTITUTE 的参数数量不正确"),
            ("FOO(1)", "未知函数 FOO"),
            ("SUM(1)", "未知函数 SUM"),
        ] {
            assert_eq!(parse(source).unwrap_err(), expected, "{source}");
        }
        // 变长函数的上限 32
        let many: Vec<String> = (1..=32).map(|i| i.to_string()).collect();
        assert!(parse(&format!("MIN({})", many.join(", "))).is_ok());
        let too_many: Vec<String> = (1..=33).map(|i| i.to_string()).collect();
        assert!(parse(&format!("MIN({})", too_many.join(", "))).is_err());
        // 聚合方言：新函数不开放；MIN / MAX 仍是只接一个字段的汇总函数
        for source in [
            "YEAR(1)",
            "LEN(\"a\")",
            "ISBLANK(1)",
            "COALESCE(1, 2)",
            "TODAY()",
        ] {
            let err = parse_with(Dialect::Aggregate, source).unwrap_err();
            assert!(err.starts_with("未知函数"), "{source}: {err}");
        }
        assert!(parse_with(Dialect::Aggregate, "MIN()").is_ok());
        assert!(parse_with(Dialect::Aggregate, "MIN(1, 2)").is_err());
        assert_eq!(
            crate::agg_formula::AggFormula::parse("MIN()").unwrap_err(),
            "MIN 里只能放一个字段，写成 MIN([字段])"
        );
        // 聚合方言的未知函数提示列出全部可用函数
        let err = parse_with(Dialect::Aggregate, "TODAY()").unwrap_err();
        for name in [
            "SUM", "AVG", "MIN", "MAX", "COUNT", "DISTINCT", "ROUND", "ABS", "IF", "AND", "OR",
            "NOT",
        ] {
            assert!(err.contains(name), "{name}: {err}");
        }
    }

    #[test]
    fn save_errors_use_formula_codes() {
        let number = field(
            1,
            FieldType::Number,
            FieldOptions::Number {
                precision: Some(2),
                format: Some(crate::field::NumberFormat::Number),
                symbol: None,
                max: None,
            },
        );
        let link = field(2, FieldType::Link, FieldOptions::None);
        let schema = TableSchema::new(id(100), vec![number, link]);
        for (source, code) in [
            ("FOO(1)".to_string(), ErrorCode::FormulaParseError),
            (
                format!("LEFT({}, 1, 2)", reference(1)),
                ErrorCode::FormulaParseError,
            ),
            ("1 +".to_string(), ErrorCode::FormulaParseError),
            (reference(2), ErrorCode::FormulaParseError),
            (reference(99), ErrorCode::FormulaRefUnknown),
        ] {
            let e =
                validate(&schema, &formula(3, source.clone(), FormulaType::Number)).unwrap_err();
            assert_eq!(e.code, code, "{source}: {}", e.message);
            assert_eq!(
                e.details.unwrap()["field"],
                "options.expression",
                "{source}"
            );
        }
        // 引用自己也是循环
        let e = validate(&schema, &formula(3, reference(3), FormulaType::Number)).unwrap_err();
        assert_eq!(e.code, ErrorCode::FormulaCycle);
    }

    // ───────────── P1-1 日期函数逐个 ─────────────

    #[test]
    fn p1_1_date_functions_on_leap_day() {
        for (source, expected) in [
            ("YEAR(\"2024-02-29\")", json!(2024)),
            ("MONTH(\"2024-02-29\")", json!(2)),
            ("DAY(\"2024-02-29\")", json!(29)),
            ("WEEKDAY(\"2024-02-29\")", json!(4)),
            ("EOMONTH(\"2024-03-01\", -1)", json!("2024-02-29")),
            ("EOMONTH(\"2024-01-15\", 1)", json!("2024-02-29")),
            ("EOMONTH(\"2024-01-31\", 0)", json!("2024-01-31")),
            ("DATEADD(\"2024-01-31\", 1, \"month\")", json!("2024-02-29")),
            ("DATEADD(\"2024-02-29\", 1, \"year\")", json!("2025-02-28")),
            (
                "DATEADD(\"2024-03-31\", -1, \"month\")",
                json!("2024-02-29"),
            ),
            ("DATEADD(\"2024-02-28\", 1, \"day\")", json!("2024-02-29")),
            ("DATEADD(\"2024-02-28\", -1, \"week\")", json!("2024-02-21")),
            ("DATEADD(\"2023-02-28\", 1, \"year\")", json!("2024-02-28")),
            ("DATEADD(\"2024-12-31\", 1, \"day\")", json!("2025-01-01")),
            ("EOMONTH(\"2024-02-29\", -12)", json!("2023-02-28")),
            ("DATEADD(\"2024-01-31\", 1, \"MONTH\")", json!("2024-02-29")),
        ] {
            assert_eq!(run(source).unwrap(), expected, "{source}");
        }
        // 周一 = 1 … 周日 = 7
        for (day, weekday) in [("2026-02-16", 1), ("2026-02-17", 2), ("2026-02-22", 7)] {
            assert_eq!(
                run(&format!("WEEKDAY(\"{day}\")")).unwrap(),
                json!(weekday),
                "{day}"
            );
        }
    }

    // ───────────── P1-2 边界 ─────────────

    #[test]
    fn p1_2_date_time_values_follow_request_timezone() {
        // 同一瞬间 2026-12-31T16:30:00Z：上海已是 2027 年，UTC 还是 2026 年
        let instant = json!("2026-12-31T16:30:00.000Z");
        let year = format!("YEAR({})", reference(1));
        assert_eq!(
            run_fields(&year, std::slice::from_ref(&instant), shanghai()).unwrap(),
            json!(2027)
        );
        assert_eq!(
            run_fields(&year, std::slice::from_ref(&instant), Tz::UTC).unwrap(),
            json!(2026)
        );
        // 带偏移的写法是同一瞬间，结果相同；不带时间的日期就是日历日，不随时区变
        assert_eq!(
            run_fields(&year, &[json!("2027-01-01T00:30:00+08:00")], Tz::UTC).unwrap(),
            json!(2026)
        );
        let day = format!("DAY({})", reference(1));
        assert_eq!(
            run_fields(&day, &[json!("2026-12-31")], shanghai()).unwrap(),
            json!(31)
        );
        assert_eq!(
            run_fields(&day, &[json!("2026-12-31")], Tz::UTC).unwrap(),
            json!(31)
        );
        // DAYS 的日期入参同样按时区换算（a - b）：上海看是 2027-01-01 减 01-03 得 -2；UTC 看是 2026-12-31 减 01-03 得 -3
        let days = format!("DAYS({}, \"2027-01-03\")", reference(1));
        assert_eq!(
            run_fields(&days, std::slice::from_ref(&instant), shanghai()).unwrap(),
            json!(-2)
        );
        assert_eq!(
            run_fields(&days, std::slice::from_ref(&instant), Tz::UTC).unwrap(),
            json!(-3)
        );
    }

    #[test]
    fn p1_2_cross_year_same_month_is_not_this_month() {
        // 固定时钟的 today 是 2026-12-17；去年同月（2025-12-03）不算本月
        let source = format!(
            "AND(YEAR({0}) = YEAR(TODAY()), MONTH({0}) = MONTH(TODAY()))",
            reference(1)
        );
        for (value, expected) in [
            (json!("2025-12-03"), json!(false)),
            (json!("2026-12-03"), json!(true)),
            (json!("2026-11-03"), json!(false)),
        ] {
            assert_eq!(
                run_fields(&source, std::slice::from_ref(&value), Tz::UTC).unwrap(),
                expected,
                "{value}"
            );
        }
        // today 取请求时区的那一天：UTC 2026-12-31T16:30 在上海是 2027-01-01
        let now = DateTime::parse_from_rfc3339("2026-12-31T16:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ast = parse(&source).unwrap();
        let value = json!("2027-01-05");
        let mut lookup = |u: Uuid| {
            assert_eq!(u, id(1));
            Ok(value.clone())
        };
        assert_eq!(
            eval(&ast, &mut lookup, &EvalCtx::new(now, shanghai())).unwrap(),
            json!(true)
        );
        assert_eq!(
            eval(&ast, &mut lookup, &EvalCtx::new(now, Tz::UTC)).unwrap(),
            json!(false)
        );
    }

    #[test]
    fn p1_2_invalid_unit_null_and_bad_arguments() {
        // 非法单位 / 非整数偏移 / 超范围 → 错误
        for source in [
            "DATEADD(\"2024-01-31\", 1, \"fortnight\")",
            "DATEADD(\"2024-01-31\", 1.5, \"month\")",
            "EOMONTH(\"2024-01-31\", 0.5)",
            "DATEADD(\"2024-01-31\", 99999999999, \"year\")",
        ] {
            assert!(run(source).is_err(), "{source}");
        }
        // 空值 → null（字面量 NULL 与空字段一样）
        let null = Value::Null;
        for source in [
            "YEAR(NULL)".to_string(),
            "EOMONTH(\"2024-01-31\", NULL)".to_string(),
            "DATEADD(NULL, 1, \"month\")".to_string(),
            "DATEADD(\"2024-01-31\", 1, NULL)".to_string(),
            format!("WEEKDAY({})", reference(1)),
            format!("DAYS({}, TODAY())", reference(1)),
        ] {
            assert_eq!(
                run_fields(&source, std::slice::from_ref(&null), Tz::UTC).unwrap(),
                Value::Null,
                "{source}"
            );
        }
        // 错误参数 → 错误：不是日期的类型、日期格式不对
        for source in [
            "YEAR(20240229)",
            "YEAR(TRUE)",
            "YEAR(\"2024-2-9\")",
            "YEAR(\"去年\")",
            "YEAR(\"\")",
            "DATEADD(\"2024-01-31\", 1, 3)",
        ] {
            assert!(run(source).is_err(), "{source}");
        }
        // 一格失败不影响其它公式列
        let ok = formula(1, "YEAR(\"2024-02-29\")".into(), FormulaType::Number);
        let bad = formula(2, "YEAR(\"去年\")".into(), FormulaType::Number);
        let schema = TableSchema::new(id(100), vec![ok, bad]);
        let mut records = vec![record_with(&schema, fixed_now())];
        attach_at(&schema, &mut records, Tz::UTC, fixed_now());
        let derived = records[0].derived.as_ref().unwrap();
        assert_eq!(derived[&id(1).to_string()], json!(2024));
        assert_eq!(derived[&id(2).to_string()], Value::Null);
        assert_eq!(records[0].formula_errors.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn attach_at_uses_injected_clock_and_timezone() {
        // dateTime 字段与创建时间的值形态（RFC3339）按请求时区落到本地日；TODAY() 用注入的时钟
        let dt = field(1, FieldType::DateTime, FieldOptions::None);
        let created = field(2, FieldType::CreatedAt, FieldOptions::None);
        let year = formula(3, format!("YEAR({})", reference(1)), FormulaType::Number);
        let created_year = formula(4, format!("YEAR({})", reference(2)), FormulaType::Number);
        let today = formula(5, "TODAY()".into(), FormulaType::Date);
        let schema = TableSchema::new(id(100), vec![dt, created, year, created_year, today]);
        let instant = DateTime::parse_from_rfc3339("2026-12-31T16:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut records = vec![record_with(&schema, instant)];
        records[0].data[id(1).to_string()] = json!("2026-12-31T16:30:00.000Z");
        let derived = |r: &Record, n: u128| r.derived.as_ref().unwrap()[&id(n).to_string()].clone();
        attach_at(&schema, &mut records, shanghai(), fixed_now());
        assert_eq!(derived(&records[0], 3), json!(2027));
        assert_eq!(derived(&records[0], 4), json!(2027));
        assert_eq!(derived(&records[0], 5), json!("2026-12-17"));
        attach_at(&schema, &mut records, Tz::UTC, fixed_now());
        assert_eq!(derived(&records[0], 3), json!(2026));
        assert_eq!(derived(&records[0], 4), json!(2026));
        assert_eq!(derived(&records[0], 5), json!("2026-12-17"));
    }

    // ───────────── P2-1 字符串 ─────────────

    #[test]
    fn p2_1_text_vectors() {
        for (source, expected) in [
            ("LEN(\"甲🙂\")", json!(2)),
            ("LEN(\"\")", json!(0)),
            ("LEFT(\"甲🙂\", 1)", json!("甲")),
            ("RIGHT(\"甲🙂\", 1)", json!("🙂")),
            ("CONTAINS(\"甲乙\", \"甲\")", json!(true)),
            ("CONTAINS(\"甲乙\", \"丙\")", json!(false)),
            ("CONTAINS(\"Ab\", \"ab\")", json!(false)),
            ("CONTAINS(\"Ab\", \"Ab\")", json!(true)),
            ("UPPER(\"Ab\")", json!("AB")),
            ("LOWER(\"Ab\")", json!("ab")),
            ("TRIM(\"\\t甲 乙\\t\")", json!("甲 乙")),
            ("TRIM(\"  甲  \")", json!("甲")),
            ("SUBSTITUTE(\"aba\", \"a\", \"x\")", json!("xbx")),
            ("SUBSTITUTE(\"aba\", \"a\", \"\")", json!("b")),
            ("SUBSTITUTE(\"aaaa\", \"aa\", \"b\")", json!("bb")),
            ("LEFT(\"abc\", 0)", json!("")),
            ("CONCAT(\"a\", NULL)", json!("a")),
        ] {
            assert_eq!(run(source).unwrap(), expected, "{source}");
        }
    }

    #[test]
    fn p2_1_negative_length_and_expanding_replacement_are_rejected() {
        for source in [
            "LEFT(\"abc\", -1)",
            "RIGHT(\"abc\", -1)",
            "LEFT(\"abc\", 1.5)",
            "RIGHT(\"abc\", \"1\")",
            "SUBSTITUTE(\"abc\", \"\", \"x\")",
        ] {
            assert!(run(source).is_err(), "{source}");
        }
        // 超过总长返回原文；空值传播
        assert_eq!(run("LEFT(\"ab\", 10)").unwrap(), json!("ab"));
        assert_eq!(run("RIGHT(\"ab\", 10)").unwrap(), json!("ab"));
        assert_eq!(run("LEN(NULL)").unwrap(), Value::Null);
        let null = Value::Null;
        let upper = format!("UPPER({})", reference(1));
        assert_eq!(
            run_fields(&upper, std::slice::from_ref(&null), Tz::UTC).unwrap(),
            Value::Null
        );
        // 扩大替换：1000 个 a 各换成 20000 个 b，结果长 2000 万字符，超过上限 → 拒绝
        let source = format!("SUBSTITUTE({}, \"a\", {})", reference(1), reference(2));
        let s = json!("a".repeat(1000));
        let long = json!("b".repeat(crate::field::MAX_LONG_TEXT_CHARS));
        assert!(run_fields(&source, &[s.clone(), long], Tz::UTC).is_err());
        // 不扩大的替换照常；结果正好等于上限也不拒，多一个字符就拒（结果长 = 原长 + 出现次数 ×（新长 − 被换长））
        let wide = json!("b".repeat(600));
        let out = run_fields(&source, &[s.clone(), wide], Tz::UTC).unwrap();
        assert_eq!(out.as_str().map(str::len), Some(600_000));
        let edge_len = (MAX_TEXT_RESULT_CHARS - 1000) / 1000 + 1;
        let edge = json!("b".repeat(edge_len));
        assert!(run_fields(&source, &[s.clone(), edge], Tz::UTC).is_ok());
        let over = json!("b".repeat(edge_len + 1));
        assert!(run_fields(&source, &[s, over], Tz::UTC).is_err());
    }

    #[test]
    fn p2_1_len_is_strict_and_substitute_estimate_counts_replaced_chars() {
        // LEN 只接文本：数字、布尔、数组不是文本，不悄悄字符串化（null 在分发前已短路）
        for source in ["LEN(123)", "LEN(1.5)", "LEN(true)"] {
            assert_eq!(run(source).unwrap_err(), "LEN 需要文本值", "{source}");
        }
        let arr = Value::Array(vec![json!(1), json!(2)]);
        assert_eq!(
            run_fields(&format!("LEN({})", reference(1)), &[arr], Tz::UTC).unwrap_err(),
            "LEN 需要文本值"
        );
        // 等量替换：34 万个 a 把 a 换成 a，长度没涨，不误报超上限
        let same = format!("SUBSTITUTE({}, \"a\", \"a\")", reference(1));
        let s = json!("a".repeat(340_000));
        assert!(run_fields(&same, &[s.clone(), s.clone()], Tz::UTC).is_ok());
        // 缩小替换照常：把 a 换成空串
        let shrink = run_fields(
            &format!("SUBSTITUTE({}, \"a\", \"\")", reference(1)),
            &[s.clone(), json!("")],
            Tz::UTC,
        )
        .unwrap();
        assert_eq!(shrink, json!(""));
        // 真实扩大替换超限仍拒：34 万个 a 各换成 100 个字符，结果 3400 万字符
        let expanding = format!("SUBSTITUTE({}, \"a\", {})", reference(1), reference(2));
        let long = json!("b".repeat(100));
        assert!(run_fields(&expanding, &[s, long], Tz::UTC).is_err());
    }

    // ───────────── P2-2 数学 ─────────────

    #[test]
    fn p2_2_math_vectors() {
        // 结果统一经 num()，都是浮点形态（与既有公式的 30.0 一致）
        for (source, expected) in [
            ("MIN(-2, 3)", json!(-2.0)),
            ("MAX(-2, 3)", json!(3.0)),
            ("MIN(5)", json!(5.0)),
            ("MAX(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)", json!(10.0)),
            ("FLOOR(-1.2)", json!(-2.0)),
            ("CEILING(-1.2)", json!(-1.0)),
            ("FLOOR(2)", json!(2.0)),
            ("MOD(-3, 2)", json!(1.0)),
            ("MOD(3, 2)", json!(1.0)),
            ("MOD(-3, -2)", json!(-1.0)),
            ("MOD(5.5, 2)", json!(1.5)),
            ("POWER(2, 3)", json!(8.0)),
            ("POWER(-2, 3)", json!(-8.0)),
            ("POWER(4, 0.5)", json!(2.0)),
        ] {
            assert_eq!(run(source).unwrap(), expected, "{source}");
        }
        // 负数开偶次根、非有限结果、除零、类型不对 → 单元格错误
        for source in [
            "POWER(-1, 0.5)",
            "POWER(0, -1)",
            "POWER(10, 1000)",
            "MOD(3, 0)",
            "POWER(2, \"3\")",
        ] {
            assert!(run(source).is_err(), "{source}");
        }
        // 空值照常传播成 null
        for source in ["MOD(3, NULL)", "FLOOR(NULL)", "MIN(NULL, 1)"] {
            assert_eq!(run(source).unwrap(), Value::Null, "{source}");
        }
    }

    // ───────────── P2-3 空值 ─────────────

    #[test]
    fn p2_3_blank_and_coalesce() {
        assert_eq!(run("ISBLANK(NULL)").unwrap(), json!(true));
        assert_eq!(run("ISBLANK(\"\")").unwrap(), json!(true));
        assert_eq!(run("ISBLANK(0)").unwrap(), json!(false));
        assert_eq!(run("ISBLANK(FALSE)").unwrap(), json!(false));
        assert_eq!(run("ISBLANK(\" \")").unwrap(), json!(false));
        // 惰性：遇到 0 就返回，后面的 1/0 不会被求值；空值不传播成 null
        assert_eq!(run("COALESCE(NULL, \"\", 0, 1 / 0)").unwrap(), json!(0));
        assert_eq!(run("COALESCE(NULL, \"\", FALSE)").unwrap(), json!(false));
        assert_eq!(run("COALESCE(NULL, \"\")").unwrap(), Value::Null);
        let null = Value::Null;
        let blank = format!("COALESCE({}, \"无\")", reference(1));
        assert_eq!(
            run_fields(&blank, std::slice::from_ref(&null), Tz::UTC).unwrap(),
            json!("无")
        );
        let two = format!("COALESCE({}, {})", reference(1), reference(2));
        assert_eq!(
            run_fields(&two, &[Value::Null, json!(7)], Tz::UTC).unwrap(),
            json!(7)
        );
        // 引用了取不到值的字段，但排在非空值后面：不求值，所以不报错
        let ast = parse(&format!("COALESCE(1, {})", reference(9))).unwrap();
        let mut failing =
            |_: Uuid| -> Result<Value, String> { Err("引用的字段不存在".into()) };
        assert_eq!(eval(&ast, &mut failing, &ctx(Tz::UTC)).unwrap(), json!(1));
        // 排在前面的错误照常进单元格错误
        assert!(run("COALESCE(1 / 0, 0)").is_err());
    }
}
