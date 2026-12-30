//! 聚合公式：指标卡用一个表达式组合多个字段的汇总值，例如 `SUM({a}) / SUM({b}) * 100`、`ROUND(AVG({a}) - AVG({b}), 2)`。
//!
//! 语法复用行级公式（[crate::formula]）的 tokenizer、优先级与标量函数，只是换了一种方言（[Dialect::Aggregate]）：
//! 字段只能出现在 SUM / AVG / MIN / MAX / COUNT / DISTINCT 的括号里（`COUNT()` 不带字段 = 记录数），
//! 结果必须是数字（比较与逻辑运算只能写在 IF 的条件里）。
//! 求值分两步：mt-db 先把每个汇总项各算一列，再由 [AggFormula::evaluate] 把汇总值代回表达式。

use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppError;
use crate::field::invalid;
use crate::formula::{Dialect, EvalCtx, Expr, eval, parse_with};
use crate::record::TableSchema;
use crate::stats::{AggFn, Aggregate};

/// 一条聚合公式里最多引用多少个不同的汇总项（字段 + 函数的组合，按首次出现去重）。
pub const MAX_FORMULA_AGGREGATES: usize = 10;

/// 解析后的聚合公式。
#[derive(Debug, Clone, PartialEq)]
pub struct AggFormula {
    /// 用户写的原始表达式；保存与展示都用它。
    source: String,
    ast: Expr,
    /// 按首次出现顺序去重后的汇总项，与 [Self::evaluate] 的 `values` 一一对应。
    aggregates: Vec<Aggregate>,
    /// 表达式里是否用了 `COUNT()`（记录数）。
    counts_rows: bool,
}

/// 聚合公式里能包住字段的汇总函数名（大写）对应的汇总项。
pub(crate) fn aggregate_fn(name: &str) -> Option<AggFn> {
    Some(match name {
        "SUM" => AggFn::Sum,
        "AVG" => AggFn::Avg,
        "MIN" => AggFn::Min,
        "MAX" => AggFn::Max,
        "COUNT" => AggFn::Count,
        "DISTINCT" => AggFn::Distinct,
        _ => return None,
    })
}

fn is_comparison(op: &str) -> bool {
    matches!(op, "=" | "!=" | "<" | "<=" | ">" | ">=")
}

impl AggFormula {
    /// 解析并检查形状；错误文案直接给用户看。
    pub fn parse(source: &str) -> Result<Self, String> {
        let source = source.trim();
        if source.is_empty() {
            return Err("公式不能为空".into());
        }
        let ast = parse_with(Dialect::Aggregate, source)?;
        let mut shape = Shape::default();
        shape.check_number(&ast)?;
        if shape.aggregates.is_empty() && !shape.counts_rows {
            return Err("公式里至少要有一个汇总项，如 SUM([字段])".into());
        }
        Ok(Self {
            source: source.to_string(),
            ast,
            aggregates: shape.aggregates,
            counts_rows: shape.counts_rows,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// 需要算一列的汇总项；`COUNT()` 不在其中（记录数由调用方直接给）。
    pub fn aggregates(&self) -> &[Aggregate] {
        &self.aggregates
    }

    pub fn counts_rows(&self) -> bool {
        self.counts_rows
    }
}

/// 走语法树时顺带收集的东西：需要算一列的汇总项，以及是否用了 COUNT()。
#[derive(Default)]
struct Shape {
    aggregates: Vec<Aggregate>,
    counts_rows: bool,
}

impl Shape {
    /// 数字位置：算术、数字常量、汇总项、ROUND / ABS / IF。
    fn check_number(&mut self, e: &Expr) -> Result<(), String> {
        match e {
            Expr::Literal(Value::Number(_) | Value::Null) => Ok(()),
            Expr::Literal(_) => Err("公式里只能用数字常量".into()),
            // 汇总函数的参数在 Call 分支单独处理，走到这里的都是裸字段。
            Expr::Field(_) => Err("字段只能写在汇总函数里，如 SUM([字段])".into()),
            Expr::Unary(_, a) => self.check_number(a),
            Expr::Binary(op, a, b) => {
                if is_comparison(op) {
                    return Err("公式的结果必须是数字，比较只能写在 IF 的条件里".into());
                }
                self.check_number(a)?;
                self.check_number(b)
            }
            Expr::Call(name, args) => {
                if let Some(func) = aggregate_fn(name) {
                    return self.collect_aggregate(name, func, args);
                }
                match name.as_str() {
                    "IF" => {
                        self.check_condition(&args[0])?;
                        self.check_number(&args[1])?;
                        self.check_number(&args[2])
                    }
                    "ROUND" => {
                        self.check_number(&args[0])?;
                        if args.len() == 2 {
                            self.check_number(&args[1])
                        } else {
                            Ok(())
                        }
                    }
                    "ABS" => self.check_number(&args[0]),
                    "AND" | "OR" | "NOT" => {
                        Err("公式的结果必须是数字，AND / OR / NOT 只能写在 IF 的条件里".into())
                    }
                    _ => Err(format!("未知函数 {name}")),
                }
            }
        }
    }

    /// 条件位置（IF 的第一个参数）：比较、AND / OR / NOT；比较的两边仍是数字表达式。
    fn check_condition(&mut self, e: &Expr) -> Result<(), String> {
        match e {
            Expr::Literal(Value::Bool(_)) => Ok(()),
            Expr::Binary(op, a, b) if is_comparison(op) => {
                self.check_number(a)?;
                self.check_number(b)
            }
            Expr::Call(name, args) if matches!(name.as_str(), "AND" | "OR") => {
                for a in args {
                    self.check_condition(a)?;
                }
                Ok(())
            }
            Expr::Call(name, args) if name == "NOT" => self.check_condition(&args[0]),
            _ => Err("IF 的条件需要比较或逻辑运算，如 SUM([字段]) > 0".into()),
        }
    }

    /// `FN([字段])` 收集汇总项；只有 COUNT 允许不带队字段。
    fn collect_aggregate(&mut self, name: &str, func: AggFn, args: &[Expr]) -> Result<(), String> {
        let field = match args {
            [Expr::Field(id)] => Some(*id),
            [] if name == "COUNT" => None,
            _ => return Err(format!("{name} 里只能放一个字段，写成 {name}([字段])")),
        };
        let Some(field_id) = field else {
            self.counts_rows = true;
            return Ok(());
        };
        let agg = Aggregate { field_id, func };
        if !self.aggregates.contains(&agg) {
            if self.aggregates.len() >= MAX_FORMULA_AGGREGATES {
                return Err(format!(
                    "公式里最多引用 {MAX_FORMULA_AGGREGATES} 个不同的汇总项"
                ));
            }
            self.aggregates.push(agg);
        }
        Ok(())
    }
}

impl AggFormula {
    /// 把汇总值代回表达式求值：`values[i]` 对应 [Self::aggregates] 的第 i 项（None = 没有值），
    /// `row_count` 供 `COUNT()` 使用。汇总值为空会像行级公式一样传播成空；除零等算不出来的情况也返回 None。
    pub fn evaluate(&self, values: &[Option<Value>], row_count: i64) -> Option<Value> {
        let substituted = self.substitute(&self.ast, values, row_count);
        // 语法已保证没有裸字段；lookup 永远不会被调用。
        let mut lookup =
            |_: Uuid| -> Result<Value, String> { Err("字段只能写在汇总函数里".into()) };
        // 聚合方言没有 TODAY()，这里的时钟实际用不上
        let ctx = EvalCtx::new(chrono::Utc::now(), chrono_tz::Tz::UTC);
        match eval(&substituted, &mut lookup, &ctx) {
            Ok(v) if v.is_number() => Some(v),
            _ => None,
        }
    }

    fn substitute(&self, e: &Expr, values: &[Option<Value>], row_count: i64) -> Expr {
        match e {
            Expr::Literal(v) => Expr::Literal(v.clone()),
            Expr::Field(_) => Expr::Literal(Value::Null),
            Expr::Unary(op, a) => Expr::Unary(*op, Box::new(self.substitute(a, values, row_count))),
            Expr::Binary(op, a, b) => Expr::Binary(
                op.clone(),
                Box::new(self.substitute(a, values, row_count)),
                Box::new(self.substitute(b, values, row_count)),
            ),
            Expr::Call(name, args) => {
                if let Some(func) = aggregate_fn(name) {
                    return match args.first() {
                        None => Expr::Literal(json!(row_count)),
                        Some(Expr::Field(field_id)) => {
                            let agg = Aggregate {
                                field_id: *field_id,
                                func,
                            };
                            let value = self
                                .aggregates
                                .iter()
                                .position(|a| *a == agg)
                                .and_then(|i| values.get(i))
                                .cloned()
                                .flatten();
                            Expr::Literal(value.unwrap_or(Value::Null))
                        }
                        Some(_) => Expr::Literal(Value::Null),
                    };
                }
                Expr::Call(
                    name.clone(),
                    args.iter()
                        .map(|a| self.substitute(a, values, row_count))
                        .collect(),
                )
            }
        }
    }

    /// 按源表 schema 校验每个汇总项。出错时 details.field 固定为 `source.aggregate.expr`，消息里指明是哪一项。
    pub fn validate(&self, schema: &TableSchema) -> Result<(), AppError> {
        for a in &self.aggregates {
            let term = format!("{}([{}])", a.func.as_str().to_uppercase(), a.field_id);
            let Some(f) = schema.get(a.field_id) else {
                return Err(invalid(
                    "source.aggregate.expr",
                    format!("{term} 引用的字段不属于这张表"),
                ));
            };
            if !a.func.applies_to_field(f) {
                return Err(invalid(
                    "source.aggregate.expr",
                    format!("{} 不能用于 {} 类型的字段 {}", term, f.ty.as_str(), f.name),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::field::{FieldDef, FieldOptions, FieldType, NewField};

    fn id(n: u8) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }
    fn r(n: u8) -> String {
        format!("{{{}}}", id(n))
    }
    fn n(v: f64) -> Option<Value> {
        Some(json!(v))
    }
    fn sum(n: u8) -> Aggregate {
        Aggregate {
            field_id: id(n),
            func: AggFn::Sum,
        }
    }

    fn field(n: u8, ty: FieldType) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: id(100),
            id: id(n),
            name: format!("字段{n}"),
            ty,
            options: Some(FieldOptions::None),
            is_required: false,
            default_value: None,
            description: None,
            position: n as i64,
        })
        .unwrap()
    }

    #[test]
    fn collects_aggregates_in_order_and_dedups() {
        let f = AggFormula::parse(&format!(
            "ROUND(SUM({}) / SUM({}) * 100, 2) + SUM({}) - COUNT() + IF(COUNT() > 0, AVG({}), 0)",
            r(1),
            r(2),
            r(1),
            r(2)
        ))
        .unwrap();
        assert_eq!(
            f.aggregates(),
            &[
                sum(1),
                sum(2),
                Aggregate {
                    field_id: id(2),
                    func: AggFn::Avg,
                }
            ]
        );
        assert!(f.counts_rows());

        let f = AggFormula::parse("COUNT()").unwrap();
        assert!(f.aggregates().is_empty());
        assert!(f.counts_rows());

        let f = AggFormula::parse(&format!("DISTINCT({}) / COUNT({})", r(3), r(4))).unwrap();
        assert_eq!(
            f.aggregates(),
            &[
                Aggregate {
                    field_id: id(3),
                    func: AggFn::Distinct,
                },
                Aggregate {
                    field_id: id(4),
                    func: AggFn::Count,
                },
            ]
        );
        assert!(!f.counts_rows());
    }

    #[test]
    fn rejects_misplaced_fields_and_non_numeric_results() {
        let many: Vec<String> = (1..=11).map(|i| format!("SUM({})", r(i))).collect();
        for (source, expected) in [
            (format!("{} + 1", r(1)), "字段只能写在汇总函数里"),
            ("SUM(1)".to_string(), "SUM 里只能放一个字段"),
            (format!("SUM(SUM({}))", r(1)), "SUM 里只能放一个字段"),
            (format!("AVG({} + 1)", r(1)), "AVG 里只能放一个字段"),
            (format!("SUM({}) > 1", r(1)), "公式的结果必须是数字"),
            (
                format!("AND(SUM({}) > 1, COUNT() > 0)", r(1)),
                "公式的结果必须是数字",
            ),
            (
                format!("IF(SUM({}), 1, 2)", r(1)),
                "IF 的条件需要比较或逻辑运算",
            ),
            ("1 + 2".to_string(), "至少要有一个汇总项"),
            ("   ".to_string(), "公式不能为空"),
            (format!("TODAY() + SUM({})", r(1)), "未知函数 TODAY"),
            (format!("\"文本\" + SUM({})", r(1)), "公式里只能用数字常量"),
            (many.join(" + "), "最多引用 10 个"),
        ] {
            let err = AggFormula::parse(&source).unwrap_err();
            assert!(err.contains(expected), "{source}: {err}");
        }
    }

    #[test]
    fn evaluates_with_null_propagation() {
        let f = AggFormula::parse(&format!("SUM({}) / SUM({})", r(1), r(2))).unwrap();
        assert_eq!(f.evaluate(&[n(10.0), n(4.0)], 0), Some(json!(2.5)));
        assert_eq!(f.evaluate(&[n(10.0), n(0.0)], 0), None, "除零 → 空");
        assert_eq!(f.evaluate(&[n(10.0), None], 0), None, "汇总值为空 → 空");

        let f = AggFormula::parse(&format!(
            "IF(SUM({}) > 0, SUM({}) / COUNT(), 0)",
            r(1),
            r(1)
        ))
        .unwrap();
        assert_eq!(f.evaluate(&[n(8.0)], 4), Some(json!(2.0)));
        assert_eq!(f.evaluate(&[None], 4), Some(json!(0)), "条件为空走 else");

        let f = AggFormula::parse("COUNT() * 2").unwrap();
        assert_eq!(f.evaluate(&[], 3), Some(json!(6.0)));

        let f = AggFormula::parse(&format!("ROUND(SUM({}) * 0.333, 2) + ABS(-1)", r(1))).unwrap();
        assert_eq!(f.evaluate(&[n(1.0)], 0), Some(json!(1.33)));

        let f = AggFormula::parse(&format!("-SUM({})", r(1))).unwrap();
        assert_eq!(f.evaluate(&[n(5.0)], 0), Some(json!(-5.0)));
    }

    #[test]
    fn validate_points_at_the_offending_term() {
        let schema = TableSchema::new(
            id(100),
            vec![
                field(1, FieldType::Number),
                field(2, FieldType::SingleLineText),
            ],
        );
        let ok = AggFormula::parse(&format!("SUM({}) - COUNT({})", r(1), r(2))).unwrap();
        ok.validate(&schema).unwrap();

        let bad = AggFormula::parse(&format!("SUM({}) + SUM({})", r(1), r(2))).unwrap();
        let e = bad.validate(&schema).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        assert_eq!(e.details.unwrap()["field"], "source.aggregate.expr");
        assert!(e.message.contains("SUM(["), "{}", e.message);

        let missing = AggFormula::parse(&format!("SUM({})", r(9))).unwrap();
        let e = missing.validate(&schema).unwrap_err();
        assert!(e.message.contains("不属于这张表"), "{}", e.message);
    }
}
