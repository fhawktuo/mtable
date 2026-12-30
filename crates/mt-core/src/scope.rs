//! 字段级 / 行级权限的判定结果（合同 API-M4 §3）。
//!
//! API 根据有效角色加载表策略，测试也可注入 [Policy]。数据库读写入口执行下列检查。
//!
//! - 读：按可见字段裁剪 schema —— 结果里自然没有不可见字段，筛选 / 排序 / 分组再引用它们
//!   就与「字段不存在」是同一种报错；行级条件与用户（或视图）的筛选 AND 在一起。
//! - 写：先查请求体（不可见或只读 → 403 FORBIDDEN），落库仍用完整 schema（不改坏看不见的字段），
//!   回给调用方的记录再抹掉不可见字段。
//! - 按记录 id 的读 / 改 / 删 / 点按钮：记录不满足行级条件 → 404，与不存在不区分。

use std::{collections::BTreeSet, sync::Arc};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::{AppError, ErrorCode},
    query::FilterGroup,
    record::{Record, TableSchema},
    role::Role,
};

/// 一次请求在某张表（或某个 Base）上能看见、能改的范围。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    /// 不可见的字段：读时抹掉，写时拒绝。
    pub hidden: BTreeSet<Uuid>,
    /// 只读的字段：读得到，写时拒绝。
    pub read_only: BTreeSet<Uuid>,
    /// 行级条件（与筛选器同一套 FilterNode），与用户筛选 AND 在一起。
    pub row_filter: Option<FilterGroup>,
    /// 一行都看不见。比 row_filter 更直接，也让「恒假」的契约测试不必依赖任何字段。
    pub no_rows: bool,
    #[serde(default)]
    pub deny_import: bool,
    #[serde(default)]
    pub deny_export: bool,
    #[serde(default)]
    pub user_id: Option<Uuid>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub role: Option<Role>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tables: std::collections::BTreeMap<Uuid, Scope>,
}

impl Scope {
    /// 全部可见、全部可写（无策略时的默认值）。
    pub fn all() -> Self {
        Self::default()
    }

    /// 一行都看不见。
    pub fn nothing() -> Self {
        Self {
            no_rows: true,
            ..Self::default()
        }
    }

    /// 没有任何限制（生产环境的常态，判定点据此走零开销的路径）。
    pub fn is_all(&self) -> bool {
        self.hidden.is_empty()
            && self.read_only.is_empty()
            && self.row_filter.is_none()
            && !self.no_rows
            && self.tables.values().all(Self::is_all)
    }

    pub fn check_import(&self) -> Result<(), AppError> {
        if self.deny_import {
            return Err(AppError::new(ErrorCode::Forbidden, "当前角色不可导入此表"));
        }
        Ok(())
    }
    pub fn check_export(&self) -> Result<(), AppError> {
        if self.deny_export {
            return Err(AppError::new(ErrorCode::Forbidden, "当前角色不可导出此表"));
        }
        Ok(())
    }
    pub fn table(&self, id: Uuid) -> &Self {
        self.tables.get(&id).unwrap_or(self)
    }

    pub fn resolved_filter(
        &self,
        schema: &TableSchema,
        base: Option<&FilterGroup>,
    ) -> Result<Option<FilterGroup>, AppError> {
        let mut result = self.merge_filter(base);
        if let Some(g) = &mut result {
            crate::query::resolve_user(schema, g, self.user_id)?;
        }
        Ok(result)
    }

    pub fn hides(&self, id: Uuid) -> bool {
        self.hidden.contains(&id)
    }

    pub fn freezes(&self, id: Uuid) -> bool {
        self.read_only.contains(&id)
    }

    /// 读用的 schema：去掉不可见字段。
    pub fn visible_schema(&self, schema: &TableSchema) -> TableSchema {
        if self.hidden.is_empty() {
            return schema.clone();
        }
        let mut hidden = self.hidden.clone();
        loop {
            let before = hidden.len();
            for f in &schema.fields {
                if f.ty == crate::field::FieldType::Formula
                    && crate::formula::dependencies(f)
                        .map_or(true, |deps| deps.iter().any(|id| hidden.contains(id)))
                {
                    hidden.insert(f.id);
                }
            }
            if hidden.len() == before {
                break;
            }
        }
        TableSchema::new(
            schema.table_id,
            schema
                .fields
                .iter()
                .filter(|f| !hidden.contains(&f.id))
                .cloned()
                .collect(),
        )
    }

    /// 写之前查请求体（以字段 id 为键）：出现不可见或只读的字段 → 403，
    /// `details.field = "data.<fieldId>"`。批量里由调用方再标上是哪一条。
    pub fn check_write(&self, data: &Value) -> Result<(), AppError> {
        if self.is_all() {
            return Ok(());
        }
        let Some(obj) = data.as_object() else {
            return Ok(());
        };
        for key in obj.keys() {
            let Ok(id) = Uuid::parse_str(key) else {
                continue;
            };
            let reason = if self.hides(id) {
                "这个字段对你不可见，不能写"
            } else if self.freezes(id) {
                "这个字段对你只读"
            } else {
                continue;
            };
            return Err(
                AppError::new(ErrorCode::Forbidden, reason.to_string()).with_details(json!({
                    "field": format!("data.{key}"),
                    "reason": reason,
                })),
            );
        }
        Ok(())
    }

    /// 抹掉一条记录里的不可见字段（`data` 以字段 id 为键）。
    pub fn strip_record(&self, rec: &mut Record) {
        if self.hidden.is_empty() {
            return;
        }
        if let Some(m) = rec.data.as_object_mut() {
            // 不是字段 id 的键（历史上遗留的）不动
            m.retain(|k, _| Uuid::parse_str(k).map_or(true, |id| !self.hides(id)));
        }
        for m in [&mut rec.derived, &mut rec.formula_errors]
            .into_iter()
            .flatten()
        {
            m.retain(|k, _| Uuid::parse_str(k).map_or(true, |id| !self.hides(id)));
        }
    }

    pub fn strip_record_for(&self, rec: &mut Record, schema: &TableSchema) {
        for f in &schema.fields {
            if self.hides(f.id) {
                match f.ty {
                    crate::field::FieldType::CreatedBy => rec.created_by = None,
                    crate::field::FieldType::UpdatedBy => rec.updated_by = None,
                    _ => {}
                }
            }
        }
        self.strip_record(rec);
        if self.hidden.is_empty() {
            return;
        }
        let visible = self.visible_schema(schema);
        for m in [&mut rec.derived, &mut rec.formula_errors]
            .into_iter()
            .flatten()
        {
            m.retain(|k, _| visible.get_str(k).is_some());
        }
    }

    /// 行级条件与用户（或视图）的筛选 AND 在一起。
    pub fn merge_filter(&self, base: Option<&FilterGroup>) -> Option<FilterGroup> {
        FilterGroup::intersect([base.cloned(), self.row_filter.clone()])
    }

    /// 两个范围的交集（合同 API-M11 §2.4：访客范围 = 发布时快照 AND 发布人当前范围）。
    ///
    /// 不可见 / 只读写并集，行级条件 AND，任一方「一行都看不见」就是看不见；`user_id` / `role`
    /// 取**当前**那一份（`b`），快照里的只用来收紧。发布后放宽的权限不会让旧链接多看见东西。
    pub fn intersect(snapshot: &Scope, current: &Scope) -> Scope {
        Scope {
            hidden: snapshot.hidden.union(&current.hidden).cloned().collect(),
            read_only: snapshot
                .read_only
                .union(&current.read_only)
                .cloned()
                .collect(),
            row_filter: FilterGroup::intersect([
                snapshot.row_filter.clone(),
                current.row_filter.clone(),
            ]),
            no_rows: snapshot.no_rows || current.no_rows,
            deny_export: snapshot.deny_export || current.deny_export,
            deny_import: snapshot.deny_import || current.deny_import,
            user_id: current.user_id.or(snapshot.user_id),
            revision: current.revision,
            role: current.role,
            // 两边都出现过的表取交集；只在一边出现的表，另一边用根级范围补位——
            // 快照根级的 no_rows / 隐藏列不能因为快照没单列这张表就丢了（反之亦然）
            tables: snapshot
                .tables
                .keys()
                .chain(current.tables.keys())
                .copied()
                .collect::<BTreeSet<Uuid>>()
                .into_iter()
                .map(|id| {
                    let in_snapshot = snapshot
                        .tables
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| snapshot.clone());
                    let in_current = current
                        .tables
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| current.clone());
                    (id, Scope::intersect(&in_snapshot, &in_current))
                })
                .collect(),
        }
    }
}

/// 问策略「这个人在这个 Base（或这张表）上能看什么」。
///
/// 仪表盘取数只到 Base 这一级（`table_id = None`）：一个组件一张表，策略按 Base 判定。
#[derive(Debug, Clone, Copy)]
pub struct ScopeKey {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// 令牌按上限折算过的角色（editor 封顶）。
    pub role: Option<Role>,
    pub base_id: Uuid,
    pub table_id: Option<Uuid>,
}

/// 策略函数：输入是谁、在哪，输出范围。没有策略（None）就是全部可见可写。
pub type Policy = Arc<dyn Fn(&ScopeKey) -> Scope + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        field::{FieldType, NewField},
        query::{Conj, FilterNode, FilterOp, FilterRule},
    };

    fn field(n: u8) -> crate::field::FieldDef {
        crate::field::FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: format!("f{n}"),
            ty: FieldType::SingleLineText,
            options: None,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
    }

    fn rule(v: &str) -> FilterGroup {
        FilterGroup {
            conj: Conj::And,
            children: vec![FilterNode::Rule(FilterRule {
                field_id: "a".into(),
                op: FilterOp::Eq,
                value: Some(Value::String(v.into())),
                value2: None,
            })],
        }
    }

    #[test]
    fn all_scope_is_the_default_and_costs_nothing() {
        assert!(Scope::all().is_all());
        assert!(!Scope::nothing().is_all());
    }

    #[test]
    fn visible_schema_drops_hidden_fields() {
        let (a, b) = (field(1), field(2));
        let schema = TableSchema::new(Uuid::nil(), vec![a.clone(), b.clone()]);
        let mut s = Scope::all();
        s.hidden.insert(a.id);
        let visible = s.visible_schema(&schema);
        assert_eq!(visible.fields.len(), 1);
        assert_eq!(visible.fields[0].id, b.id);
        assert_eq!(Scope::all().visible_schema(&schema).fields.len(), 2);
    }

    #[test]
    fn writing_hidden_or_read_only_fields_is_forbidden_with_field_path() {
        let (a, b) = (field(1), field(2));
        let mut s = Scope::all();
        s.hidden.insert(a.id);
        s.read_only.insert(b.id);
        let err = s
            .check_write(&json!({ a.id.to_string(): "x" }))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(err.details.unwrap()["field"], format!("data.{}", a.id));
        let err = s
            .check_write(&json!({ b.id.to_string(): "x" }))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert_eq!(err.details.unwrap()["field"], format!("data.{}", b.id));
        // 无关的键（不是字段 id）和全部可见的范围都不拦
        s.check_write(&json!({ "标题": "x" })).unwrap();
        Scope::all()
            .check_write(&json!({ a.id.to_string(): "x" }))
            .unwrap();
    }

    #[test]
    fn merge_filter_ands_row_filter_with_user_filter() {
        let rf = rule("row");
        let base = rule("user");
        let merged = Scope {
            row_filter: Some(rf.clone()),
            ..Scope::default()
        }
        .merge_filter(Some(&base))
        .unwrap();
        assert_eq!(merged.conj, Conj::InternalAnd);
        assert_eq!(merged.children.len(), 2);
        assert_eq!(
            Scope::all().merge_filter(Some(&base)).unwrap(),
            base,
            "没有行级条件时原样返回用户筛选"
        );
        assert!(Scope::all().merge_filter(None).is_none());
    }

    #[test]
    fn strip_record_removes_hidden_keys() {
        let a = field(1);
        let mut s = Scope::all();
        s.hidden.insert(a.id);
        let mut rec = Record {
            id: Uuid::nil(),
            table_id: Uuid::nil(),
            version: 1,
            data: json!({ a.id.to_string(): "secret", "其它": 1 }),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            created_by: None,
            updated_by: None,
            derived: None,
            formula_errors: None,
        };
        s.strip_record(&mut rec);
        assert_eq!(rec.data, json!({ "其它": 1 }));
    }

    #[test]
    fn intersect_only_tightens() {
        let a = field(1);
        let b = field(2);
        let mut snapshot = Scope::all();
        snapshot.hidden.insert(a.id);
        snapshot.row_filter = Some(rule("snapshot"));
        let mut current = Scope::all();
        current.hidden.insert(b.id);
        current.read_only.insert(a.id);
        current.row_filter = Some(rule("current"));
        let both = Scope::intersect(&snapshot, &current);
        assert!(both.hides(a.id) && both.hides(b.id));
        assert!(both.freezes(a.id));
        let merged = both.row_filter.unwrap();
        assert_eq!(merged.children.len(), 2);
        // 一边全部可见时交集等于另一边
        assert_eq!(
            Scope::intersect(&Scope::all(), &current).hidden,
            current.hidden
        );
        // 任一方一行都看不见 → 交集也看不见
        let none = Scope::intersect(&snapshot, &Scope::nothing());
        assert!(none.no_rows);
        // 放宽 current 不会放开快照里的限制
        let relaxed = Scope::intersect(&snapshot, &Scope::all());
        assert!(relaxed.hides(a.id));
        assert!(relaxed.row_filter.is_some());
    }

    #[test]
    fn intersect_keeps_snapshot_only_tables() {
        let a = field(1);
        let t1 = Uuid::from_u128(1);
        let t2 = Uuid::from_u128(2);
        let mut snapshot = Scope::all();
        let mut only_snapshot = Scope::all();
        only_snapshot.hidden.insert(a.id);
        only_snapshot.no_rows = true;
        snapshot.tables.insert(t1, only_snapshot);
        let mut current = Scope::all();
        current.tables.insert(t2, Scope::nothing());
        let both = Scope::intersect(&snapshot, &current);
        // 快照独有的表保留（限制原样），当前独有的表也保留
        assert_eq!(both.tables.len(), 2);
        assert!(both.tables[&t1].no_rows && both.tables[&t1].hides(a.id));
        assert!(both.tables[&t2].no_rows);
    }

    #[test]
    fn intersect_table_only_on_one_side_inherits_other_side_root_limits() {
        let a = field(1);
        let t1 = Uuid::from_u128(1);
        let t2 = Uuid::from_u128(2);
        // 快照根级一行都看不见、隐藏 a，但没有单列表；当前范围只在 t1 上有限制
        let mut snapshot = Scope::all();
        snapshot.no_rows = true;
        snapshot.hidden.insert(a.id);
        let mut current = Scope::all();
        current.tables.insert(t1, Scope::all());
        let both = Scope::intersect(&snapshot, &current);
        // t1 只在当前范围出现 → 继承快照根级限制
        assert!(both.tables[&t1].no_rows);
        assert!(both.tables[&t1].hides(a.id));
        // 反过来：t2 只在快照出现，当前根级隐藏 a → t2 继承当前根级限制
        let mut snapshot = Scope::all();
        snapshot.tables.insert(t2, Scope::all());
        let mut current = Scope::all();
        current.hidden.insert(a.id);
        let both = Scope::intersect(&snapshot, &current);
        assert!(both.tables[&t2].hides(a.id));
        assert!(!both.tables[&t2].no_rows);
    }
}
