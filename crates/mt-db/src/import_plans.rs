//! 导入方案、运行快照与事务性写入。
use mt_core::error::{AppError, ErrorCode};
use mt_core::record::{Record, TableSchema, normalize_write};
use mt_core::scope::Scope;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use uuid::Uuid;

use crate::{
    Pools,
    capture::{WriteCtx, set_write_context},
    error::{db_error, not_found},
};

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub draft: Value,
    pub published: Option<Value>,
    pub version: i32,
    pub revision: i64,
    pub migrated_automation_id: Option<Uuid>,
}

const PLAN_COLS: &str =
    "id, base_id, name, draft, published, version, revision, migrated_automation_id";

pub async fn list(pool: &PgPool, base: Uuid) -> Result<Vec<Plan>, AppError> {
    sqlx::query_as(&format!("SELECT {PLAN_COLS} FROM mt_meta.import_plan WHERE base_id = $1 AND deleted_at IS NULL ORDER BY updated_at DESC"))
        .bind(base).fetch_all(pool).await.map_err(db_error)
}
pub async fn get(pool: &PgPool, id: Uuid) -> Result<Plan, AppError> {
    sqlx::query_as(&format!(
        "SELECT {PLAN_COLS} FROM mt_meta.import_plan WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("方案"))
}

/// 将旧方案转换为未发布的自动化。锁定旧方案以避免重复迁移。
pub async fn migrate_automation(
    pool: &PgPool,
    id: Uuid,
    user: Uuid,
    revision: i64,
    input: mt_core::automation::AutomationInput,
    allow_private: bool,
) -> Result<mt_core::automation::Automation, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let row: Option<(Uuid, i64, Option<Uuid>)> = sqlx::query_as(
        "SELECT base_id,revision,migrated_automation_id FROM mt_meta.import_plan
         WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let (base, actual, existing) = row.ok_or_else(|| not_found("方案"))?;
    if let Some(existing) = existing
        && let Ok(a) = crate::automations::get(pool, existing).await
    {
        return Ok(a);
    }
    if actual != revision {
        return Err(conflict());
    }
    let a = crate::automations::create(pool, base, user, input, allow_private).await?;
    sqlx::query("UPDATE mt_meta.import_plan SET migrated_automation_id=$2 WHERE id=$1")
        .bind(id)
        .bind(a.id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(a)
}
pub async fn create(
    pool: &PgPool,
    base: Uuid,
    user: Uuid,
    name: &str,
    draft: Value,
) -> Result<Plan, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let plan: Plan = sqlx::query_as(&format!("INSERT INTO mt_meta.import_plan (id,base_id,created_by,name,draft) VALUES ($1,$2,$3,$4,$5) RETURNING {PLAN_COLS}"))
        .bind(mt_core::new_id()).bind(base).bind(user).bind(name).bind(draft)
        .fetch_one(&mut *tx).await.map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::CREATE,
            crate::audit::target::IMPORT_PLAN,
        )
        .base(Some(base))
        .of(Some(plan.id))
        .named(name),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(plan)
}
fn conflict() -> AppError {
    AppError::new(ErrorCode::WriteConflict, "方案或记录已变化，请刷新后重试")
}
pub async fn save(
    pool: &PgPool,
    id: Uuid,
    revision: i64,
    name: &str,
    draft: Value,
) -> Result<Plan, AppError> {
    sqlx::query_as(&format!("UPDATE mt_meta.import_plan SET name=$3,draft=$4,revision=revision+1,updated_at=now() WHERE id=$1 AND revision=$2 AND deleted_at IS NULL RETURNING {PLAN_COLS}"))
        .bind(id).bind(revision).bind(name).bind(draft).fetch_optional(pool).await.map_err(db_error)?.ok_or_else(conflict)
}
pub async fn publish(pool: &PgPool, id: Uuid, revision: i64) -> Result<Plan, AppError> {
    sqlx::query_as(&format!("UPDATE mt_meta.import_plan SET published=draft,version=version+1,revision=revision+1,updated_at=now() WHERE id=$1 AND revision=$2 AND deleted_at IS NULL RETURNING {PLAN_COLS}"))
        .bind(id).bind(revision).fetch_optional(pool).await.map_err(db_error)?.ok_or_else(conflict)
}
pub async fn remove(pool: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let plan: Option<(Option<Uuid>, String)> = sqlx::query_as(
        "SELECT base_id, name FROM mt_meta.import_plan WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let n = sqlx::query(
        "UPDATE mt_meta.import_plan SET deleted_at=now() WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n == 0 {
        return Err(not_found("方案"));
    }
    if let Some((base_id, name)) = plan {
        crate::audit::log(
            &mut tx,
            crate::audit::entry(
                crate::audit::action::DELETE,
                crate::audit::target::IMPORT_PLAN,
            )
            .base(base_id)
            .of(Some(id))
            .named(name),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)
}
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ModelConnection {
    pub id: Uuid,
    pub name: String,
    pub endpoint: String,
    pub model: String,
}
pub async fn models(pool: &PgPool) -> Result<Vec<ModelConnection>, AppError> {
    sqlx::query_as("SELECT id,name,endpoint,model FROM mt_meta.model_connection ORDER BY name")
        .fetch_all(pool)
        .await
        .map_err(db_error)
}
pub async fn model(pool: &PgPool, id: Uuid) -> Result<(ModelConnection, Vec<u8>), AppError> {
    let (name, endpoint, model, secret): (String, String, String, Vec<u8>) = sqlx::query_as(
        "SELECT name,endpoint,model,secret FROM mt_meta.model_connection WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("模型连接"))?;
    Ok((
        ModelConnection {
            id,
            name,
            endpoint,
            model,
        },
        secret,
    ))
}
pub async fn save_model(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    endpoint: &str,
    model: &str,
    secret: Option<Vec<u8>>,
) -> Result<ModelConnection, AppError> {
    if let Some(secret) = secret {
        sqlx::query_as("INSERT INTO mt_meta.model_connection(id,name,endpoint,model,secret) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(id) DO UPDATE SET name=EXCLUDED.name,endpoint=EXCLUDED.endpoint,model=EXCLUDED.model,
            secret=EXCLUDED.secret,updated_at=now() RETURNING id,name,endpoint,model")
            .bind(id).bind(name).bind(endpoint).bind(model).bind(secret).fetch_one(pool).await.map_err(db_error)
    } else {
        sqlx::query_as(
            "UPDATE mt_meta.model_connection SET name=$2,endpoint=$3,model=$4,updated_at=now()
            WHERE id=$1 RETURNING id,name,endpoint,model",
        )
        .bind(id)
        .bind(name)
        .bind(endpoint)
        .bind(model)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("模型连接"))
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: Uuid,
    pub plan_id: Uuid,
    pub plan_version: i32,
    pub config: Value,
    pub file_name: String,
    pub sheet_name: String,
    pub requested_by: Uuid,
    pub status: String,
    pub error: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub lease_until: Option<chrono::DateTime<chrono::Utc>>,
}
const RUN_COLS: &str = "id,plan_id,plan_version,config,file_name,sheet_name,requested_by,status,error,created_at,updated_at,lease_until";
pub async fn run(pool: &PgPool, id: Uuid) -> Result<Run, AppError> {
    sqlx::query_as(&format!(
        "SELECT {RUN_COLS} FROM mt_meta.import_plan_run WHERE id=$1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("运行"))
}
pub async fn runs(pool: &PgPool, plan: Uuid, user: Uuid) -> Result<Vec<Run>, AppError> {
    sqlx::query_as(&format!("SELECT {RUN_COLS} FROM mt_meta.import_plan_run WHERE plan_id=$1 AND requested_by=$2 ORDER BY created_at DESC LIMIT 100"))
        .bind(plan).bind(user).fetch_all(pool).await.map_err(db_error)
}
pub async fn create_run(
    pool: &PgPool,
    plan: &Plan,
    user: Uuid,
    upload: &crate::jobs::Row,
    sheet: &str,
    source: Vec<(i64, Value)>,
    config: Value,
) -> Result<Run, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    crate::imports::consume_source_tx(&mut tx, upload.id, plan.base_id, user).await?;
    let id = mt_core::new_id();
    sqlx::query("INSERT INTO mt_meta.import_plan_run(id,plan_id,plan_version,config,file_name,sheet_name,requested_by,status) VALUES($1,$2,$3,$4,$5,$6,$7,'processing')")
        .bind(id).bind(plan.id).bind(plan.version).bind(config).bind(&upload.file_name).bind(sheet).bind(user)
        .execute(&mut *tx).await.map_err(db_error)?;
    for chunk in source.chunks(500) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO mt_meta.import_plan_row(run_id,row_number,source) ",
        );
        q.push_values(chunk, |mut b, (n, v)| {
            b.push_bind(id).push_bind(*n).push_bind(v);
        });
        q.build().execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    run(pool, id).await
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    pub row_number: i64,
    pub source: Value,
    pub result: Option<Value>,
}
pub async fn rows(
    pool: &PgPool,
    id: Uuid,
    after: i64,
    limit: i64,
) -> Result<Vec<RunRow>, AppError> {
    sqlx::query_as("SELECT row_number,source,result FROM mt_meta.import_plan_row WHERE run_id=$1 AND row_number>$2 ORDER BY row_number LIMIT $3")
        .bind(id).bind(after).bind(limit).fetch_all(pool).await.map_err(db_error)
}
/// 按处理状态分页，行号作为稳定游标。
pub async fn rows_filtered(
    pool: &PgPool,
    id: Uuid,
    after: i64,
    limit: i64,
    status: Option<&str>,
) -> Result<Vec<RunRow>, AppError> {
    sqlx::query_as("SELECT row_number,source,result FROM mt_meta.import_plan_row
        WHERE run_id=$1 AND row_number>$2 AND ($4::text IS NULL OR COALESCE(result->>'status','pending')=$4)
        ORDER BY row_number LIMIT $3")
        .bind(id).bind(after).bind(limit).bind(status).fetch_all(pool).await.map_err(db_error)
}
pub async fn next_row(
    pool: &PgPool,
    id: Uuid,
    writing: bool,
    after: i64,
) -> Result<Option<RunRow>, AppError> {
    let predicate = if writing {
        "result->>'status' = 'ready'"
    } else {
        "result IS NULL"
    };
    sqlx::query_as(&format!("SELECT row_number,source,result FROM mt_meta.import_plan_row WHERE run_id=$1 AND row_number>$2 AND {predicate} ORDER BY row_number LIMIT 1"))
        .bind(id).bind(after).fetch_optional(pool).await.map_err(db_error)
}
pub async fn set_row(pool: &PgPool, id: Uuid, line: i64, result: Value) -> Result<(), AppError> {
    sqlx::query("UPDATE mt_meta.import_plan_row SET result=$3 WHERE run_id=$1 AND row_number=$2")
        .bind(id)
        .bind(line)
        .bind(result)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}
pub async fn transition(
    pool: &PgPool,
    id: Uuid,
    from: &str,
    to: &str,
    error: Option<&str>,
) -> Result<(), AppError> {
    let n = sqlx::query("UPDATE mt_meta.import_plan_run SET status=$3,error=$4,lease_token=NULL,lease_until=NULL,updated_at=now() WHERE id=$1 AND status=$2")
        .bind(id).bind(from).bind(to).bind(error).execute(pool).await.map_err(db_error)?.rows_affected();
    if n == 0 {
        return Err(conflict());
    }
    Ok(())
}
pub async fn claim(pool: &PgPool, id: Uuid, status: &str, token: Uuid) -> Result<bool, AppError> {
    let n = sqlx::query("UPDATE mt_meta.import_plan_run SET lease_token=$3,lease_until=now()+interval '120 seconds',updated_at=now()
        WHERE id=$1 AND status=$2 AND (lease_until IS NULL OR lease_until<now())")
        .bind(id).bind(status).bind(token).execute(pool).await.map_err(db_error)?.rows_affected();
    Ok(n == 1)
}
pub async fn renew(pool: &PgPool, id: Uuid, token: Uuid) -> Result<bool, AppError> {
    let n = sqlx::query("UPDATE mt_meta.import_plan_run SET lease_until=now()+interval '120 seconds',updated_at=now() WHERE id=$1 AND lease_token=$2")
        .bind(id).bind(token).execute(pool).await.map_err(db_error)?.rows_affected();
    Ok(n == 1)
}
pub async fn counts(pool: &PgPool, id: Uuid) -> Result<Value, AppError> {
    let counts: Vec<(String,i64)> = sqlx::query_as("SELECT COALESCE(result->>'status','pending'),count(*) FROM mt_meta.import_plan_row WHERE run_id=$1 GROUP BY 1")
        .bind(id).fetch_all(pool).await.map_err(db_error)?;
    Ok(serde_json::json!(
        counts
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
    ))
}
pub async fn edit_review(
    pool: &PgPool,
    id: Uuid,
    line: i64,
    result: Value,
) -> Result<(), AppError> {
    let n = sqlx::query(
        "UPDATE mt_meta.import_plan_row r SET result=$3
        FROM (SELECT id FROM mt_meta.import_plan_run WHERE id=$1 AND status='review' FOR UPDATE) j
        WHERE r.run_id=j.id AND r.row_number=$2 AND r.result->>'status' IN ('ready','review','skip')
          AND NOT EXISTS (SELECT 1 FROM mt_data.import_plan_applied a
                          WHERE a.run_id=r.run_id AND a.row_number=r.row_number)",
    )
    .bind(id)
    .bind(line)
    .bind(result)
    .execute(pool)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n == 0 {
        return Err(conflict());
    }
    Ok(())
}

/// 条件组之间是 OR，组内为 AND。文本匹配忽略首尾空格及大小写。
fn match_query<'a>(
    schema: &'a TableSchema,
    groups: &[Vec<Uuid>],
    patch: &Value,
) -> Result<Option<QueryBuilder<'a, Postgres>>, AppError> {
    if groups.is_empty() {
        return Ok(None);
    }
    let mut q =
        QueryBuilder::new("SELECT id FROM mt_data.record WHERE deleted_at IS NULL AND table_id=");
    q.push_bind(schema.table_id).push(" AND (");
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            q.push(" OR ");
        }
        q.push("(");
        for (j, id) in group.iter().enumerate() {
            if j > 0 {
                q.push(" AND ");
            }
            let f = schema.get(*id).ok_or_else(|| not_found("匹配字段"))?;
            let v = patch
                .get(id.to_string())
                .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
                .ok_or_else(|| AppError::new(ErrorCode::ValidationFailed, "匹配字段为空"))?;
            if let Some(s) = v.as_str() {
                q.push("lower(btrim(data ->> ")
                    .push_bind(f.key.clone())
                    .push(")) = lower(btrim(")
                    .push_bind(s.to_string())
                    .push("::text))");
            } else {
                q.push("data -> ")
                    .push_bind(f.key.clone())
                    .push(" = ")
                    .push_bind(v.clone())
                    .push("::jsonb");
            }
        }
        q.push(")");
    }
    q.push(") ORDER BY id LIMIT 3");
    Ok(Some(q))
}
pub async fn matches(
    pools: &Pools,
    schema: &TableSchema,
    groups: &[Vec<Uuid>],
    patch: &Value,
    scope: &Scope,
    tz: chrono_tz::Tz,
) -> Result<Vec<Record>, AppError> {
    for id in groups.iter().flatten() {
        if scope.hides(*id) {
            return Err(AppError::new(ErrorCode::Forbidden, "匹配字段不可见"));
        }
    }
    let Some(mut q) = match_query(schema, groups, patch)? else {
        return Ok(Vec::new());
    };
    let ids: Vec<Uuid> = q
        .build_query_scalar()
        .fetch_all(&pools.data)
        .await
        .map_err(db_error)?;
    let mut out = Vec::new();
    for id in ids {
        // 有不可见匹配时只报告冲突，不暴露其内容。
        let r = crate::records::get_in(&pools.data, schema, id, scope, tz)
            .await
            .map_err(|_| AppError::new(ErrorCode::Forbidden, "匹配结果无法在当前权限内安全处理"))?;
        out.push(r);
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedMatch {
    pub id: Uuid,
    pub version: i32,
}

pub struct Apply<'a> {
    pub run_id: Uuid,
    pub line: i64,
    pub schema: &'a TableSchema,
    pub groups: &'a [Vec<Uuid>],
    pub data: &'a Value,
    pub match_data: &'a Value,
    pub expected: Option<&'a ExpectedMatch>,
    pub scope: &'a Scope,
    pub ctx: WriteCtx,
    pub link_apply: Option<crate::imports::PlanLinkApply<'a>>,
}
pub async fn apply(pools: &Pools, a: Apply<'_>, tz: chrono_tz::Tz) -> Result<Uuid, AppError> {
    a.scope.check_write(a.data)?;
    for id in a.groups.iter().flatten() {
        if a.scope.hides(*id) {
            return Err(AppError::new(ErrorCode::Forbidden, "匹配字段不可见"));
        }
    }
    let mut tx = pools.data.begin().await.map_err(db_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('mtable.plan:' || $1::text,0))")
        .bind(a.schema.table_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let already: Option<Uuid> = sqlx::query_scalar(
        "SELECT record_id FROM mt_data.import_plan_applied WHERE run_id=$1 AND row_number=$2",
    )
    .bind(a.run_id)
    .bind(a.line)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(id) = already {
        return Ok(id);
    }
    // 字段 ID 和类型不可变。按锁内最新结构重新匹配、校验和写入，忽略改名、说明和排序。
    let schema = crate::tables::lock_write_schema(&mut tx, a.schema.table_id).await?;
    let ids: Vec<Uuid> = if let Some(mut q) = match_query(&schema, a.groups, a.match_data)? {
        q.build_query_scalar()
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?
    } else {
        Vec::new()
    };
    match a.expected {
        Some(e) if ids.as_slice() != [e.id] => return Err(conflict()),
        None if !ids.is_empty() => return Err(conflict()),
        _ => {}
    }
    set_write_context(&mut tx, &a.ctx).await?;
    let mut data = a.data.clone();
    let links = a.link_apply.filter(|links| {
        // 旧版核对行没有摘要。涉及关联的行需重新核对，普通行沿用原来的写入流程。
        links.signature.is_some()
            || data.as_object().is_some_and(|m| {
                m.keys()
                    .any(|key| schema.get_str(key).is_some_and(|f| f.ty.is_link()))
            })
    });
    let mut before = None;
    if let Some(e) = a.expected {
        if links.is_some() {
            // 删除上级会原地摘链，记录版本可能不变。锁住匹配行再核对上级。
            before = Some(crate::records::lock_update_data(&mut tx, &schema, e.id, a.scope).await?);
        }
        if !crate::records::row_in_scope(&mut *tx, &schema, e.id, a.scope, tz).await? {
            return Err(not_found("记录"));
        }
    }
    if let Some(input) = links {
        crate::imports::PlanLinks::new(&schema, &data, before.as_ref())?
            .apply(pools, &mut tx, input, &mut data, &a.ctx, tz)
            .await?;
    }
    let rec = if let Some(e) = a.expected {
        crate::records::update_tx(&mut tx, &schema, &a.ctx, e.id, Some(e.version), &data).await?
    } else {
        let keyed = normalize_write(&schema, &data, None)?;
        crate::records::insert_tx(&mut tx, &schema, &a.ctx, keyed).await?
    };
    ledger(&mut tx, a.run_id, a.line, rec.id).await?;
    crate::links::check_dirty_tx(&mut tx, Some((a.scope, tz))).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(rec.id)
}

async fn ledger(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    line: i64,
    record: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO mt_data.import_plan_applied(run_id,row_number,record_id) VALUES($1,$2,$3)",
    )
    .bind(run)
    .bind(line)
    .bind(record)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub async fn release(pool: &PgPool, id: Uuid, token: Uuid, error: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE mt_meta.import_plan_run SET lease_token=NULL,lease_until=NULL,error=$3,updated_at=now() WHERE id=$1 AND lease_token=$2")
        .bind(id).bind(token).bind(error).execute(pool).await.map_err(db_error)?;
    Ok(())
}

/// 按导入任务保留期清理不活跃运行及其预览和幂等标记。
pub async fn prune(pool: &PgPool, before: chrono::DateTime<chrono::Utc>) -> Result<u64, AppError> {
    let result = sqlx::query(
        "WITH expired AS (
            SELECT id FROM mt_meta.import_plan_run
            WHERE updated_at < $1 AND (lease_until IS NULL OR lease_until < now())
            ORDER BY updated_at LIMIT 500 FOR UPDATE SKIP LOCKED
        ), removed_ledger AS (
            DELETE FROM mt_data.import_plan_applied a USING expired e
            WHERE a.run_id=e.id RETURNING a.run_id
        )
        DELETE FROM mt_meta.import_plan_run r USING expired e WHERE r.id=e.id",
    )
    .bind(before)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(result.rows_affected())
}
