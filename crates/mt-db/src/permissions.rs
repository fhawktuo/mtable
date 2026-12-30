//! 表的角色策略。数据库保留动态条件，每次执行只解析当前用户的副本。
use crate::{
    audit,
    error::{db_error, not_found},
    tables,
};
use mt_core::{
    AppError, ErrorCode,
    field::invalid,
    query::{FilterGroup, FilterNode, QueryCtx, SelectSql, compile_filter, resolve_user},
    record::TableSchema,
    role::Role,
    scope::Scope,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum RowMode {
    All,
    None,
    Filter,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub table_id: Uuid,
    pub role: Role,
    pub revision: i64,
    pub hidden_field_ids: BTreeSet<Uuid>,
    pub read_only_field_ids: BTreeSet<Uuid>,
    pub row_mode: RowMode,
    pub filter: Option<FilterGroup>,
    #[serde(default = "enabled")]
    pub allow_import: bool,
    #[serde(default = "enabled")]
    pub allow_export: bool,
}

fn enabled() -> bool {
    true
}
fn check_group(g: &FilterGroup, scope: &Scope, schema: &TableSchema) -> Result<(), AppError> {
    if g.children.is_empty() {
        return Err(invalid("filter", "请添加有效的行条件"));
    }
    for node in &g.children {
        match node {
            FilterNode::Group(child) => check_group(child, scope, schema)?,
            FilterNode::Rule(r) => {
                if !schema
                    .get_str(&r.field_id)
                    .is_some_and(|f| !scope.hides(f.id) && !f.ty.is_derived())
                {
                    return Err(invalid("filter", "行条件只能引用可见的非计算字段"));
                }
            }
        }
    }
    Ok(())
}

impl Policy {
    pub fn scope(&self, user: Uuid, schema: &TableSchema) -> Result<Scope, AppError> {
        if self.role == Role::Owner || self.table_id != schema.table_id {
            return Err(invalid("role", "不能设置此策略"));
        }
        if !self.hidden_field_ids.is_disjoint(&self.read_only_field_ids)
            || self
                .hidden_field_ids
                .union(&self.read_only_field_ids)
                .any(|id| schema.get(*id).is_none())
        {
            return Err(invalid(
                "hiddenFieldIds",
                "字段不存在或同时设置了隐藏和只读",
            ));
        }
        if self.filter.is_some() != (self.row_mode == RowMode::Filter) {
            return Err(invalid("rowMode", "行范围与条件不一致"));
        }
        let mut sc = Scope {
            user_id: Some(user),
            revision: self.revision,
            deny_import: !self.allow_import,
            deny_export: !self.allow_export,
            hidden: self.hidden_field_ids.clone(),
            read_only: self.read_only_field_ids.clone(),
            no_rows: self.row_mode == RowMode::None,
            ..Scope::all()
        };
        if let Some(mut g) = self.filter.clone() {
            check_group(&g, &sc, schema)?;
            resolve_user(schema, &mut g, Some(user))?;
            compile_filter(
                schema,
                &g,
                &QueryCtx {
                    now: mt_core::time::now_ms(),
                    tz: chrono_tz::UTC,
                },
                &mut SelectSql::default(),
                &mut String::new(),
            )?;
            sc.row_filter = Some(g);
        }
        let visible = sc.visible_schema(schema);
        sc.hidden.extend(
            schema
                .fields
                .iter()
                .filter(|f| visible.get(f.id).is_none())
                .map(|f| f.id),
        );
        Ok(sc)
    }
}

fn parse((table, role, revision, v): (Uuid, String, i64, Value)) -> Result<Policy, AppError> {
    let invalid = || AppError::new(ErrorCode::Forbidden, "权限配置无法读取");
    let p: Policy = serde_json::from_value(v).map_err(|_| invalid())?;
    if p.table_id != table || p.role.as_str() != role || p.revision != revision {
        return Err(invalid());
    }
    Ok(p)
}

pub async fn list(pool: &PgPool, base: Uuid, role: Option<Role>) -> Result<Vec<Policy>, AppError> {
    sqlx::query_as(
        "SELECT p.table_id,p.role,p.revision,p.rules FROM mt_meta.table_policy p
         JOIN mt_meta.table_def t ON t.id=p.table_id WHERE t.base_id=$1 AND t.deleted_at IS NULL
         AND ($2::text IS NULL OR p.role=$2) ORDER BY p.table_id,p.role",
    )
    .bind(base)
    .bind(role.map(Role::as_str))
    .fetch_all(pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(parse)
    .collect()
}

pub async fn for_table(
    pool: &PgPool,
    user: Uuid,
    role: Role,
    table: Uuid,
) -> Result<Scope, AppError> {
    let mut sc = Scope {
        user_id: Some(user),
        ..Scope::all()
    };
    if role != Role::Owner
        && let Some(v) = sqlx::query_as(
            "SELECT table_id,role,revision,rules FROM mt_meta.table_policy WHERE table_id=$1 AND role=$2",
        )
        .bind(table)
        .bind(role.as_str())
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
    {
        sc = parse(v)?.scope(user, &tables::load_schema(pool, table).await?)?;
    }
    sc.role = Some(role);
    Ok(sc)
}

pub(crate) async fn linked_access(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: Uuid,
    ctx: &crate::capture::WriteCtx,
) -> Result<Option<(TableSchema, Scope, chrono_tz::Tz)>, AppError> {
    let Some((scope, tz)) = &ctx.access else {
        return Ok(None);
    };
    let Some(role) = scope.role.filter(|r| *r != Role::Owner) else {
        return Ok(None);
    };
    let row=sqlx::query_as("SELECT table_id,role,revision,rules FROM mt_meta.table_policy WHERE table_id=$1 AND role=$2")
        .bind(table).bind(role.as_str()).fetch_optional(&mut **tx).await.map_err(db_error)?;
    let Some(row) = row else { return Ok(None) };
    let schema = tables::load_schema_tx(tx, table).await?;
    let sc = parse(row)?.scope(ctx.actor.user_id, &schema)?;
    Ok(Some((schema, sc, *tz)))
}

pub async fn save(
    pool: &PgPool,
    base: Uuid,
    user: Uuid,
    mut policy: Policy,
) -> Result<Policy, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let table = policy.table_id;
    sqlx::query(
        "SELECT id FROM mt_meta.table_def
         WHERE id=$1 AND base_id=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(table)
    .bind(base)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    sqlx::query("SELECT id FROM mt_meta.field WHERE table_id=$1 AND deleted_at IS NULL FOR SHARE")
        .bind(table)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    policy.scope(user, &tables::load_schema_tx(&mut tx, table).await?)?;
    let prev = sqlx::query_as::<_, (i64, Value)>(
        "SELECT revision,rules FROM mt_meta.table_policy WHERE table_id=$1 AND role=$2 FOR UPDATE",
    )
    .bind(table)
    .bind(policy.role.as_str())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if prev.as_ref().map_or(0, |v| v.0) != policy.revision {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "权限已被修改，请重新加载",
        ));
    }
    policy.revision += 1;
    let rules = serde_json::json!(policy);
    sqlx::query(
        "INSERT INTO mt_meta.table_policy(table_id,role,revision,rules,updated_by)
         VALUES($1,$2,$3,$4,$5) ON CONFLICT(table_id,role) DO UPDATE
         SET revision=excluded.revision,rules=excluded.rules,updated_by=excluded.updated_by,updated_at=now()",
    )
    .bind(table)
    .bind(policy.role.as_str())
    .bind(policy.revision)
    .bind(&rules)
    .bind(user)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    audit::log(
        &mut tx,
        audit::entry("permission.update", "table")
            .base(Some(base))
            .of(Some(table))
            .by(user)
            .before(prev.map_or(Value::Null, |v| v.1))
            .after(rules),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(policy)
}

/// 延迟任务或旧下载不能沿用已撤销的范围。
pub async fn verify(pool: &PgPool, table: Uuid, user: Uuid, scope: &Scope) -> Result<(), AppError> {
    let deny = || AppError::new(ErrorCode::Forbidden, "数据权限已变化，请重新提交任务");
    let member = crate::members::member_get(pool, crate::DEFAULT_WORKSPACE_ID, user)
        .await?
        .ok_or_else(deny)?;
    let role = scope.role.unwrap_or(member.role);
    if member.role < role || (scope.user_id.is_some() && scope.user_id != Some(user)) {
        return Err(deny());
    }
    let current = for_table(pool, user, role, table).await?;
    if current.revision != scope.revision || (scope.role.is_none() && !current.is_all()) {
        return Err(deny());
    }
    Ok(())
}

/// 管理结构、共享和外发配置需要该空间内所有表的完整访问权。
pub async fn require_full(pool: &PgPool, role: Role, base: Option<Uuid>) -> Result<(), AppError> {
    require_full_in(pool, role, base).await
}

pub(crate) async fn require_full_in<'a>(
    pool: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
    role: Role,
    base: Option<Uuid>,
) -> Result<(), AppError> {
    if role == Role::Owner {
        return Ok(());
    }
    let restricted=sqlx::query_scalar::<_,bool>(
    r#"SELECT EXISTS(SELECT 1 FROM mt_meta.table_policy p JOIN mt_meta.table_def t ON t.id=p.table_id
    WHERE p.role=$1 AND ($2::uuid IS NULL OR t.base_id=$2)
    AND NOT (p.rules @> '{"rowMode":"all","hiddenFieldIds":[],"readOnlyFieldIds":[]}'::jsonb
     AND p.rules->'hiddenFieldIds'='[]'::jsonb AND p.rules->'readOnlyFieldIds'='[]'::jsonb))"#)
    .bind(role.as_str()).bind(base).fetch_one(pool).await.map_err(db_error)?;
    if restricted {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "操作需要完整的数据访问权限",
        ));
    }
    Ok(())
}

/// 自动化和外发任务会使用整表内容，发送前重新读取执行者的身份。
pub async fn check_executor(pool: &PgPool, base: Uuid, user: Uuid) -> Result<(), AppError> {
    let member = crate::members::member_get(pool, crate::DEFAULT_WORKSPACE_ID, user)
        .await?
        .filter(|m| m.role >= Role::Editor)
        .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "执行人已无编辑权限"))?;
    require_full(pool, member.role, Some(base)).await
}

pub fn management_target(kind: &str, sub: Option<&str>, write: bool) -> Option<ManagementTarget> {
    let sql = match kind {
        "bases"
            if (write
                && matches!(
                    sub,
                    None | Some("tables" | "automations" | "import-plans" | "dashboards")
                ))
                || matches!(sub, Some("permissions" | "llm-calls")) =>
        {
            "SELECT $1::uuid"
        }
        "tables"
            if (write && matches!(sub, None | Some("fields" | "views")))
                || sub == Some("webhooks") =>
        {
            "SELECT base_id FROM mt_meta.table_def WHERE id=$1"
        }
        "fields" => {
            "SELECT t.base_id FROM mt_meta.field f JOIN mt_meta.table_def t ON f.table_id=t.id WHERE f.id=$1"
        }
        "views" if write && matches!(sub, None | Some("share" | "public-links")) => {
            "SELECT t.base_id FROM mt_meta.view_def v JOIN mt_meta.table_def t ON v.table_id=t.id WHERE v.id=$1"
        }
        "records" if sub == Some("public-links") => {
            "SELECT t.base_id FROM mt_data.record r JOIN mt_meta.table_def t ON t.id=r.table_id WHERE r.id=$1"
        }
        "dashboards" if sub == Some("public-links") => {
            "SELECT base_id FROM mt_meta.dashboard WHERE id=$1"
        }
        "public-links" if write => {
            "SELECT coalesce(t.base_id,d.base_id) FROM mt_meta.public_share s LEFT JOIN mt_meta.view_def v ON v.id=s.view_ref LEFT JOIN mt_data.record r ON r.id=s.record_ref LEFT JOIN mt_meta.table_def t ON t.id=coalesce(v.table_id,r.table_id) LEFT JOIN mt_meta.dashboard d ON d.id=s.dashboard_ref WHERE s.id=$1"
        }
        "webhooks" => {
            "SELECT t.base_id FROM mt_meta.webhook w JOIN mt_meta.table_def t ON w.table_id=t.id WHERE w.id=$1"
        }
        "automations" => "SELECT base_id FROM mt_meta.automation WHERE id=$1",
        "import-plans" => "SELECT base_id FROM mt_meta.import_plan WHERE id=$1",
        "import-plan-runs" => {
            "SELECT p.base_id FROM mt_meta.import_plan_run r JOIN mt_meta.import_plan p ON r.plan_id=p.id WHERE r.id=$1"
        }
        "dashboards" if write && matches!(sub, None | Some("widgets" | "filters" | "layout")) => {
            "SELECT base_id FROM mt_meta.dashboard WHERE id=$1"
        }
        "widgets" if write && sub.is_none() => {
            "SELECT d.base_id FROM mt_meta.dashboard_widget w JOIN mt_meta.dashboard d ON w.dashboard_id=d.id WHERE w.id=$1"
        }
        "filters" if write && sub.is_none() => {
            "SELECT d.base_id FROM mt_meta.dashboard_filter f JOIN mt_meta.dashboard d ON f.dashboard_id=d.id WHERE f.id=$1"
        }
        _ => return None,
    };
    Some(ManagementTarget(sql))
}
pub struct ManagementTarget(&'static str);
impl ManagementTarget {
    pub async fn check(&self, pool: &PgPool, role: Role, id: Uuid) -> Result<(), AppError> {
        let base = sqlx::query_scalar::<_, Uuid>(self.0)
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(db_error)?;
        if let Some(base) = base {
            require_full(pool, role, Some(base)).await?
        }
        Ok(())
    }
}
