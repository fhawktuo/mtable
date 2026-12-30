//! 记录：写入的校验与规范化、对外的解码（业务说明书 §2.3；接口合同 docs/API-M1.md §1、§2.5）。
//!
//! 对外的 data 以**字段 id** 为键；落库的 data 以**字段短键**为键（见 field.rs）。两个方向的翻译都在这里。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::{FieldDef, FieldType, MAX_RECORD_BYTES, invalid, normalize_value};
use crate::time;

/// 一张表此刻的字段清单（未删除、按 position 排序）。校验、查询编译、解码都以它为输入。
#[derive(Debug, Clone, Default)]
pub struct TableSchema {
    pub table_id: Uuid,
    pub fields: Vec<FieldDef>,
    index: HashMap<Uuid, usize>,
}

impl TableSchema {
    pub fn new(table_id: Uuid, mut fields: Vec<FieldDef>) -> Self {
        fields.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
        let index = fields.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        Self {
            table_id,
            fields,
            index,
        }
    }

    pub fn get(&self, id: Uuid) -> Option<&FieldDef> {
        self.index.get(&id).map(|&i| &self.fields[i])
    }

    pub fn get_str(&self, id: &str) -> Option<&FieldDef> {
        Uuid::parse_str(id).ok().and_then(|id| self.get(id))
    }

    /// 将公式转换为其计算结果类型，供已经补入公式值的 SQL 及保存前校验共用。
    pub fn query_schema(&self) -> Self {
        let mut schema = self.clone();
        for field in &mut schema.fields {
            field.ty = field.value_type();
        }
        schema
    }

    pub fn primary(&self) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.is_primary)
    }

    /// 自动编号字段（每张表最多一个）。
    pub fn auto_number(&self) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.ty == FieldType::AutoNumber)
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// 记录对外的形状（合同 §1 Record）。data 以字段 id 为键，**包含全部未删除字段**，空值为 null。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: Uuid,
    pub table_id: Uuid,
    pub version: i32,
    pub data: Value,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    /// 派生值（合同 API-M7 §2.2 D8）：顶层对象、键=rollup 字段短键，**不混进 data**。
    /// 读路径现算填上；没有 rollup 字段时整个键省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula_errors: Option<serde_json::Map<String, Value>>,
}

/// 校验一次写入（patch 以字段 id 为键），返回可落库的 data（以短键为键）。
///
/// - existing = None 是新增：先铺上各字段的 defaultValue；Some 是修改：在旧值上合并。
/// - 不认识的字段 id → VALIDATION_FAILED；只读字段静默忽略；null / 空串 / 空数组 = 清空。
/// - 自动编号的值由仓储层在事务里取号后再写入，这里不管。
pub fn normalize_write(
    schema: &TableSchema,
    patch: &Value,
    existing: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, AppError> {
    let obj = patch
        .as_object()
        .ok_or_else(|| invalid("data", "必须是对象（键为字段 id）"))?;
    let mut out: Map<String, Value> = match existing {
        Some(m) => m.clone(),
        None => {
            let mut m = Map::new();
            for f in &schema.fields {
                if let Some(d) = &f.default_value {
                    m.insert(f.key.clone(), d.clone());
                }
            }
            m
        }
    };
    for (field_id, v) in obj {
        let Some(f) = schema.get_str(field_id) else {
            return Err(AppError::new(
                ErrorCode::ValidationFailed,
                format!("字段不存在：{field_id}"),
            )
            .with_details(serde_json::json!({
                "field": format!("data.{field_id}"),
                "reason": "unknown_field",
            })));
        };
        if crate::text_format::text_format_of(f.ty, &f.options)
            == crate::text_format::TextFormat::Ai
            || f.ty.is_derived()
            || matches!(f.ty, FieldType::CreatedBy | FieldType::UpdatedBy)
        {
            // 合同 API-M7 §2.1 D7：派生列写错值要让用户看见，不能像系统列那样静默吞掉。
            return Err(AppError::new(
                ErrorCode::ReadonlyField,
                format!("字段 {} 只读，不能写入", f.name),
            )
            .with_details(serde_json::json!({
                "field": format!("data.{field_id}"),
                "reason": "readonly_field",
            })));
        }
        if f.ty.is_read_only() {
            continue;
        }
        match normalize_value(f.ty, &f.options, v.clone()) {
            Ok(Some(v)) => {
                out.insert(f.key.clone(), v);
            }
            Ok(None) => {
                out.remove(&f.key);
            }
            Err(reason) => return Err(invalid(&format!("data.{field_id}"), reason)),
        }
    }
    check_required(schema, &out)?;
    check_size(&out)?;
    Ok(out)
}

fn is_empty_value(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        Some(_) => false,
    }
}

/// 必填字段不能为空 → REQUIRED_NULL_VALUES。details.fieldIds 列出全部为空的必填字段；
/// details.field 指到第一个（批量写入时仓储层会在前面标上条目序号）。
pub fn check_required(schema: &TableSchema, keyed: &Map<String, Value>) -> Result<(), AppError> {
    let missing: Vec<String> = schema
        .fields
        .iter()
        .filter(|f| f.is_required && is_empty_value(keyed.get(&f.key)))
        .map(|f| f.id.to_string())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        let field = format!("data.{}", missing[0]);
        Err(
            AppError::new(ErrorCode::RequiredNullValues, "必填字段不能为空")
                .with_details(serde_json::json!({ "fieldIds": missing, "field": field })),
        )
    }
}

pub fn check_size(keyed: &Map<String, Value>) -> Result<(), AppError> {
    let bytes = serde_json::to_vec(keyed).unwrap_or_default().len();
    if bytes > MAX_RECORD_BYTES {
        Err(invalid(
            "data",
            format!("记录过大：{bytes} 字节，上限 {MAX_RECORD_BYTES} 字节"),
        ))
    } else {
        Ok(())
    }
}

/// 落库的 data（短键）+ 记录自身时间 → 对外的 data（字段 id）。每个未删除字段都会出现，空值为 null。
pub fn decode_data(
    schema: &TableSchema,
    keyed: &Map<String, Value>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> Value {
    let mut out = Map::with_capacity(schema.fields.len());
    for f in &schema.fields {
        let v = match f.ty {
            FieldType::CreatedAt => Value::String(time::fmt(created_at)),
            FieldType::UpdatedAt => Value::String(time::fmt(updated_at)),
            FieldType::Formula | FieldType::Rollup | FieldType::ConditionalRollup => Value::Null,
            FieldType::Link if f.invalidated => Value::Array(Vec::new()),
            _ => keyed.get(&f.key).cloned().unwrap_or(Value::Null),
        };
        out.insert(f.id.to_string(), v);
    }
    Value::Object(out)
}

#[allow(clippy::too_many_arguments)] // 纯粹是把一行记录的各列装配成对外形状
pub fn decode_record(
    schema: &TableSchema,
    id: Uuid,
    version: i32,
    keyed: &Map<String, Value>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    created_by: Option<Uuid>,
    updated_by: Option<Uuid>,
) -> Record {
    let mut data = decode_data(schema, keyed, created_at, updated_at);
    for field in &schema.fields {
        let value = match field.ty {
            FieldType::CreatedBy => serde_json::json!(created_by),
            FieldType::UpdatedBy => serde_json::json!(updated_by),
            FieldType::Collaborator if !keyed.contains_key(&field.key) => serde_json::json!([]),
            _ => continue,
        };
        data[field.id.to_string()] = value;
    }
    Record {
        id,
        table_id: schema.table_id,
        version,
        data,
        created_at,
        updated_at,
        created_by,
        updated_by,
        derived: None,
        formula_errors: None,
    }
}

/// 改一条记录：data 的键是字段 id，只改出现的键。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchRecord {
    pub data: Value,
}

pub const MAX_BULK_ITEMS: usize = 1000;

/// 批量写入（合同 §2.5）：整个请求一个事务，三类合计不超过 1000 条。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkRequest {
    #[serde(default)]
    pub inserts: Vec<BulkInsert>,
    #[serde(default)]
    pub updates: Vec<BulkUpdate>,
    #[serde(default)]
    pub deletes: Vec<BulkDelete>,
}

impl BulkRequest {
    /// 返回 (inserts, updates, deletes) 各自的条数。
    pub fn check_size(&self) -> Result<(), AppError> {
        let total = self.inserts.len() + self.updates.len() + self.deletes.len();
        if total > MAX_BULK_ITEMS {
            return Err(invalid(
                "bulk",
                format!("三类合计不能超过 {MAX_BULK_ITEMS} 条，当前 {total} 条"),
            ));
        }
        let mut record_ids = HashSet::with_capacity(self.updates.len() + self.deletes.len());
        for (i, update) in self.updates.iter().enumerate() {
            if !record_ids.insert(update.id) {
                return Err(invalid(
                    &format!("updates[{i}].id"),
                    "同一记录在一个批量请求中只能出现一次",
                ));
            }
        }
        for (i, delete) in self.deletes.iter().enumerate() {
            if !record_ids.insert(delete.id) {
                return Err(invalid(
                    &format!("deletes[{i}].id"),
                    "同一记录在一个批量请求中只能出现一次",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkInsert {
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkUpdate {
    pub id: Uuid,
    #[serde(default)]
    pub expected_version: Option<i32>,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BulkDelete {
    pub id: Uuid,
    #[serde(default)]
    pub expected_version: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkResult {
    pub inserted: Vec<Record>,
    pub updated: Vec<Record>,
    pub deleted: Vec<String>,
}

/// 校验 expectedVersion 查询参数的文本（合同：可省略；给了必须是正整数）。
pub fn parse_expected_version(raw: Option<&str>) -> Result<Option<i32>, AppError> {
    match raw {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<i32>()
            .ok()
            .filter(|v| *v >= 1)
            .map(Some)
            .ok_or_else(|| invalid("expectedVersion", "必须是正整数")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::FieldOptions;
    use serde_json::json;

    fn field(
        n: u8,
        key: &str,
        name: &str,
        ty: FieldType,
        required: bool,
        default: Option<Value>,
    ) -> FieldDef {
        let choices = (ty == FieldType::SingleSelect).then(|| FieldOptions::Select {
            choices: vec![crate::field::Choice {
                id: "a1b2c3d4".to_string(),
                name: "甲".to_string(),
                color: None,
            }],
        });
        FieldDef::validate_new(crate::field::NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: name.to_string(),
            ty,
            options: choices,
            is_required: required,
            default_value: default,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
        .tap_key(key)
    }

    trait TapKey {
        fn tap_key(self, key: &str) -> Self;
    }
    impl TapKey for FieldDef {
        fn tap_key(mut self, key: &str) -> Self {
            self.key = key.to_string();
            self
        }
    }

    fn schema() -> TableSchema {
        TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "tit", "标题", FieldType::SingleLineText, true, None),
                field(2, "amt", "金额", FieldType::Number, false, Some(json!(0))),
                field(3, "sta", "状态", FieldType::SingleSelect, false, None),
                field(4, "seq", "编号", FieldType::AutoNumber, false, None),
                field(5, "cre", "创建时间", FieldType::CreatedAt, false, None),
            ],
        )
    }

    #[test]
    fn insert_applies_defaults_and_rejects_unknown() {
        let s = schema();
        // 不是该字段选项的值被拒
        let err = normalize_write(
            &s,
            &json!({"00000000-0000-0000-0000-000000000003": "zz"}),
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        let err = normalize_write(
            &s,
            &json!({"00000000-0000-0000-0000-000000000001": "买菜", "nope": 1}),
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert_eq!(err.details.unwrap()["field"], "data.nope");

        let out = normalize_write(
            &s,
            &json!({"00000000-0000-0000-0000-000000000001": "买菜"}),
            None,
        )
        .unwrap();
        assert_eq!(out["tit"], "买菜");
        assert_eq!(out["amt"], 0, "没给值的字段用默认值");
        assert!(!out.contains_key("sta"));
    }

    #[test]
    fn required_and_read_only_and_clear() {
        let s = schema();
        let err = normalize_write(&s, &json!({}), None).unwrap_err();
        assert_eq!(err.code, ErrorCode::RequiredNullValues);
        assert_eq!(
            err.details.unwrap()["fieldIds"],
            json!(["00000000-0000-0000-0000-000000000001"])
        );

        let existing = Map::from_iter([
            ("tit".to_string(), json!("旧")),
            ("sta".to_string(), json!("a1b2c3d4")),
            ("amt".to_string(), json!(5)),
        ]);
        // 只读字段的传入被忽略；null 清空；必填字段被清空 → 报错
        let out = normalize_write(&s, &json!({"00000000-0000-0000-0000-000000000004": 999, "00000000-0000-0000-0000-000000000002": null, "00000000-0000-0000-0000-000000000003": "a1b2c3d4"}), Some(&existing)).unwrap();
        assert!(!out.contains_key("seq"));
        assert!(!out.contains_key("amt"));
        assert_eq!(out["sta"], "a1b2c3d4");
        let err = normalize_write(
            &s,
            &json!({"00000000-0000-0000-0000-000000000001": ""}),
            Some(&existing),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::RequiredNullValues);
    }

    #[test]
    fn decode_exposes_every_field_by_id() {
        let s = schema();
        let keyed = Map::from_iter([
            ("tit".to_string(), json!("x")),
            ("gone".to_string(), json!("已删字段的残留值")),
        ]);
        let rec = decode_record(
            &s,
            Uuid::nil(),
            3,
            &keyed,
            time::now_ms(),
            time::now_ms(),
            None,
            Some(Uuid::max()),
        );
        let ids: Vec<&String> = rec.data.as_object().unwrap().keys().collect();
        assert_eq!(ids.len(), 5, "全部未删除字段都出现，残留键不外泄");
        assert_eq!(
            rec.data["00000000-0000-0000-0000-000000000002"],
            Value::Null
        );
        assert!(
            rec.data["00000000-0000-0000-0000-000000000005"]
                .as_str()
                .unwrap()
                .ends_with("Z")
        );
        assert_eq!(rec.version, 3);
        assert_eq!(rec.updated_by, Some(Uuid::max()));
        let json = serde_json::to_value(&rec).unwrap();
        assert!(
            json.get("updatedAt").is_some() && json.get("updated_at").is_none(),
            "对外是 camelCase"
        );
    }
}
