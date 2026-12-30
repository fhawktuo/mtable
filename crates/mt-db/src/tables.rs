//! 表与字段的元数据读写。
//!
//! 连接池的分工（技术方案 §6）：
//! - 建表、改表：meta 池事务；
//! - 建表后给主字段建索引：**ddl 池**（结构操作不占服务池的连接，见 basedb 的三池教训）；
//! - 改字段选项要顺手改记录：data 池事务（既锁字段行，又改 `mt_data.record`）。
//!
//! 字段短键（`field.key`，3 位）：表内唯一、不可变、已删字段不复用。全表 36 的 3 次方个组合，
//! 撞了就换一个重试。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::{
    FieldDef, FieldInput, FieldOptions, FieldType, NewField, NumberDisplay, RollupAgg,
    new_field_key,
};
use mt_core::meta::{CreateTable, PatchTable, Table, View, ViewConfig, ViewKind};
use mt_core::new_id;
use mt_core::query::Maybe;
use mt_core::record::TableSchema;
use mt_core::text_format::{TextFormat, tightened_text_format};
use mt_core::time;
use serde_json::Value;
use sqlx::postgres::PgPool;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::bootstrap::Actor;
use crate::capture::{WriteCtx, set_write_context};
use crate::error::{db_error, duplicate, not_found};

// ───────────── 行形状 ─────────────

#[derive(Debug, sqlx::FromRow)]
pub struct TableRow {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub primary_field_id: Option<Uuid>,
    pub auto_number_seq: i64,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FieldRow {
    pub id: Uuid,
    pub table_id: Uuid,
    pub key: String,
    pub name: String,
    pub field_type: String,
    pub options: Value,
    pub is_primary: bool,
    pub is_required: bool,
    pub is_unique: bool,
    pub default_value: Option<Value>,
    pub description: Option<String>,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct ViewRow {
    pub id: Uuid,
    pub table_id: Uuid,
    pub field_type: String,
    pub name: String,
    pub position: i64,
    pub config: Value,
    pub visible_roles: Option<Vec<String>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn corrupt(message: &str, e: impl std::error::Error + Send + Sync + 'static) -> AppError {
    AppError::new(
        ErrorCode::InternalError,
        format!("{message}：元数据损坏或无法序列化"),
    )
    .with_source(e)
}

impl FieldRow {
    pub fn to_def(&self) -> Result<FieldDef, AppError> {
        let ty: FieldType = serde_json::from_value(Value::String(self.field_type.clone()))
            .map_err(|e| corrupt("字段类型", e))?;
        Ok(FieldDef {
            id: self.id,
            table_id: self.table_id,
            key: self.key.clone(),
            name: self.name.clone(),
            ty,
            options: serde_json::from_value(self.options.clone())
                .map_err(|e| corrupt("字段选项", e))?,
            is_primary: self.is_primary,
            is_required: self.is_required,
            is_unique: self.is_unique,
            default_value: self.default_value.clone(),
            description: self.description.clone(),
            position: self.position,
            invalidated: false,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

impl ViewRow {
    pub fn to_view(&self) -> Result<View, AppError> {
        let visible_roles = self
            .visible_roles
            .as_ref()
            .map(|roles| {
                roles
                    .iter()
                    .map(|role| {
                        mt_core::role::Role::parse(role).ok_or_else(|| {
                            corrupt(
                                "视图可见角色",
                                AppError::internal(format!("不认识的角色 {role}")),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        Ok(View {
            id: self.id,
            table_id: self.table_id,
            kind: ViewKind::parse(&self.field_type).ok_or_else(|| {
                corrupt(
                    "视图类型",
                    AppError::internal(format!("不认识的视图类型 {}", self.field_type)),
                )
            })?,
            name: self.name.clone(),
            position: self.position,
            config: serde_json::from_value(self.config.clone())
                .map_err(|e| corrupt("视图配置", e))?,
            visible_roles,
            created_at: self.created_at,
            updated_at: self.updated_at,
            // 刚 INSERT 出来的行就是锁与配置版本的默认值
            lock: Default::default(),
            config_version: 1,
            // 分享 token 另查（只有表单用得上），列表接口不带
            share_token: None,
        })
    }
}

// ───────────── 读 ─────────────

/// 表的当前字段（未删、按位置）。查询与写入都要先拿到它。
pub async fn load_schema(meta: &PgPool, table_id: Uuid) -> Result<TableSchema, AppError> {
    let mut conn = meta.acquire().await.map_err(db_error)?;
    // 表必须有主字段。回收时字段一起软删，不能把空字段集当成可读写的表。
    // 历史缓冲仍走 load_schema_tx，允许消费已回收对象的旧事件。
    let schema = load_schema_on(&mut conn, table_id).await?;
    if schema.fields.is_empty() {
        return Err(not_found("表"));
    }
    Ok(schema)
}

/// 与增删字段、改约束、回收表或空间的 FOR UPDATE 互斥。KEY SHARE 允许不同记录
/// 同时写，也不与自动编号对非键列的 UPDATE 互斥。等待结束后用下一条语句的新快照取字段。
pub(crate) async fn lock_write_schema(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<TableSchema, AppError> {
    sqlx::query(
        "SELECT t.id FROM mt_meta.table_def t JOIN mt_meta.base b ON b.id=t.base_id
         WHERE t.id=$1 AND t.deleted_at IS NULL AND b.deleted_at IS NULL
         FOR KEY SHARE OF b,t",
    )
    .bind(table_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    let schema = load_schema_tx(tx, table_id).await?;
    if schema.fields.is_empty() {
        return Err(not_found("表"));
    }
    Ok(schema)
}

/// 字段写入和 add_field 保持相同的锁顺序，先表后字段，再检查存量数据。
async fn lock_field_table(
    tx: &mut Transaction<'_, Postgres>,
    field_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "SELECT t.id FROM mt_meta.table_def t JOIN mt_meta.field f ON f.table_id=t.id
         WHERE f.id=$1 AND f.deleted_at IS NULL AND t.deleted_at IS NULL FOR UPDATE OF t",
    )
    .bind(field_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("字段"))?;
    Ok(())
}

pub(crate) async fn load_schema_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<TableSchema, AppError> {
    load_schema_on(tx, table_id).await
}

pub(crate) async fn load_schema_on(
    conn: &mut PgConnection,
    table_id: Uuid,
) -> Result<TableSchema, AppError> {
    let rows = sqlx::query_as::<_, FieldRow>(
        "SELECT f.id, f.table_id, f.key, f.name, f.type AS field_type, f.options, f.is_primary,
                f.is_required, f.is_unique, f.default_value, f.description, f.position, f.created_at, f.updated_at
         FROM mt_meta.field f JOIN mt_meta.table_def t ON f.table_id=t.id
         JOIN mt_meta.base b ON b.id=t.base_id
         WHERE f.table_id=$1 AND f.deleted_at IS NULL AND t.deleted_at IS NULL AND b.deleted_at IS NULL
         ORDER BY f.position ASC, f.id ASC",
    )
    .bind(table_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_error)?;
    let mut fields = rows
        .iter()
        .map(FieldRow::to_def)
        .collect::<Result<Vec<_>, _>>()?;
    mark_invalidated(conn, &mut fields).await?;
    Ok(TableSchema::new(table_id, fields))
}

/// D14 的读时失效判定。表详情、记录读写和事务内加载共用一次依赖检查。
/// 只查实际引用的目标表、原值列和筛选列，恢复后下一次查询自动生效。
async fn mark_invalidated(
    conn: &mut PgConnection,
    fields: &mut [FieldDef],
) -> Result<(), AppError> {
    let links: HashMap<_, _> = fields
        .iter()
        .filter_map(|f| f.link_options().map(|(table, _, _)| (f.id, table)))
        .collect();
    let mut tables: HashSet<_> = links.values().copied().collect();
    let mut dependencies = HashMap::new();
    for field in fields.iter_mut() {
        let (table, target, filter) = match &field.options {
            FieldOptions::Rollup {
                link_field_id,
                target_field_id,
                filter,
                ..
            } => {
                let Some(table) = links.get(link_field_id) else {
                    field.invalidated = true;
                    continue;
                };
                (*table, *target_field_id, filter)
            }
            FieldOptions::ConditionalRollup {
                table_id,
                target_field_id,
                filter,
                ..
            } => (*table_id, *target_field_id, filter),
            _ => continue,
        };
        tables.insert(table);
        let mut refs = vec![(table, target)];
        if let Some(raw) = filter {
            crate::rollup::filter_refs(raw, field.table_id, table, &mut refs);
        }
        tables.extend(refs.iter().map(|&(t, _)| t));
        dependencies.insert(field.id, refs);
    }
    if tables.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = dependencies.values().flatten().map(|&(_, id)| id).collect();
    let live = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
        "SELECT t.id, f.id FROM mt_meta.table_def t LEFT JOIN mt_meta.field f
         ON f.table_id=t.id AND f.deleted_at IS NULL AND f.id=ANY($2)
         WHERE t.id=ANY($1) AND t.deleted_at IS NULL",
    )
    .bind(tables.into_iter().collect::<Vec<_>>())
    .bind(ids)
    .fetch_all(conn)
    .await
    .map_err(db_error)?;
    let tables: HashSet<_> = live.iter().map(|&(table, _)| table).collect();
    let present: HashSet<_> = live
        .into_iter()
        .filter_map(|(t, f)| f.map(|id| (t, id)))
        .collect();
    for field in fields {
        field.invalidated |= links.get(&field.id).is_some_and(|t| !tables.contains(t))
            || dependencies
                .get(&field.id)
                .is_some_and(|refs| refs.iter().any(|key| !present.contains(key)));
    }
    Ok(())
}

pub async fn list_by_base(meta: &PgPool, base_id: Uuid) -> Result<Vec<Table>, AppError> {
    let rows = sqlx::query_as!(
        TableRow,
        "SELECT id, base_id, name, description, primary_field_id, auto_number_seq, position, \
         created_at, updated_at
         FROM mt_meta.table_def WHERE base_id = $1 AND deleted_at IS NULL
         ORDER BY position ASC, id ASC",
        base_id
    )
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    assemble(meta, rows).await
}

/// 这张表在哪个 Base。按表算权限范围要用（合同 API-M4 §3）。
pub async fn base_of(meta: &PgPool, table_id: Uuid) -> Result<Uuid, AppError> {
    sqlx::query_scalar("SELECT base_id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL")
        .bind(table_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("表"))
}

pub async fn get(meta: &PgPool, table_id: Uuid) -> Result<Table, AppError> {
    let row = sqlx::query_as!(
        TableRow,
        "SELECT id, base_id, name, description, primary_field_id, auto_number_seq, position, \
         created_at, updated_at
         FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL",
        table_id
    )
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    assemble(meta, vec![row])
        .await?
        .pop()
        .ok_or_else(|| not_found("表"))
}

/// 一次取回这批表的全部字段与视图，再按表组装（两条 ANY 查询，不是 N+1）。
async fn assemble(meta: &PgPool, rows: Vec<TableRow>) -> Result<Vec<Table>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let fields = sqlx::query_as!(
        FieldRow,
        "SELECT id, table_id, key, name, type AS field_type, options, is_primary, is_required, is_unique, \
         default_value, description, position, created_at, updated_at
         FROM mt_meta.field WHERE table_id = ANY($1) AND deleted_at IS NULL
         ORDER BY position ASC, id ASC",
        &ids
    )
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    let view_sql = format!(
        "SELECT v.id, v.table_id, v.type AS field_type, v.name, v.position, v.config, v.created_at, v.updated_at, \
         {} FROM mt_meta.view_def v WHERE v.table_id = ANY($1) AND v.deleted_at IS NULL \
         ORDER BY v.position ASC, v.id ASC",
        crate::views::LOCKED_VIEW_COLS
    );
    let views = sqlx::query_as::<_, crate::views::LockedViewRow>(&view_sql)
        .bind(&ids)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;

    let mut defs = fields
        .iter()
        .map(FieldRow::to_def)
        .collect::<Result<Vec<_>, _>>()?;
    let mut conn = meta.acquire().await.map_err(db_error)?;
    mark_invalidated(&mut conn, &mut defs).await?;
    let mut by_table_fields: HashMap<Uuid, Vec<FieldDef>> = HashMap::new();
    for f in defs {
        let table_id = f.table_id;
        by_table_fields.entry(table_id).or_default().push(f);
    }
    let mut by_table_views: HashMap<Uuid, Vec<View>> = HashMap::new();
    for v in views
        .into_iter()
        .map(crate::views::LockedViewRow::into_view)
        .collect::<Result<Vec<View>, AppError>>()?
    {
        let table_id = v.table_id;
        by_table_views.entry(table_id).or_default().push(v);
    }
    Ok(rows
        .into_iter()
        .map(|r| Table {
            id: r.id,
            base_id: r.base_id,
            name: r.name,
            description: r.description,
            primary_field_id: r.primary_field_id.unwrap_or_else(Uuid::nil),
            position: r.position,
            fields: by_table_fields.remove(&r.id).unwrap_or_default(),
            views: by_table_views.remove(&r.id).unwrap_or_default(),
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect())
}

// ───────────── 表的增改删 ─────────────

pub async fn create(
    meta: &PgPool,
    ddl: &PgPool,
    base_id: Uuid,
    user: Uuid,
    input: CreateTable,
) -> Result<Table, AppError> {
    let CreateTable {
        name,
        description,
        primary_field_name,
        primary_field_type,
        fields: extra,
    } = input.validate()?;
    let now = time::now_ms();
    let mut tx = meta.begin().await.map_err(db_error)?;

    let base = sqlx::query_scalar!(
        "SELECT id FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        base_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if base.is_none() {
        return Err(not_found("数据空间"));
    }
    // position 留 1024 的间隔，方便以后在中间插入
    let position: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.table_def
         WHERE base_id = $1 AND deleted_at IS NULL",
    )
    .bind(base_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let table_id = new_id();
    let (log_name, log_description) = (name.clone(), description.clone());
    duplicate(
        "name",
        "同一数据空间内表不能重名",
        sqlx::query!(
            "INSERT INTO mt_meta.table_def
               (id, base_id, name, description, position, created_by, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
            table_id,
            base_id,
            name,
            description,
            position,
            user,
            now
        )
        .execute(&mut *tx)
        .await
        .map(|_| ()),
    )?;

    // 主字段永远排在第一个，不可删；自动编号主字段由记录写入事务生成值。
    let primary = FieldInput {
        name: Some(primary_field_name.unwrap_or_else(|| "标题".to_string())),
        ty: Some(primary_field_type),
        options: None,
        is_required: None,
        is_unique: None,
        default_value: Default::default(),
        description: Default::default(),
    }
    .into_primary(table_id, 1024)?;
    let mut fields = vec![insert_field(&mut tx, primary, user).await?];
    for (i, fi) in extra.into_iter().enumerate() {
        let f = fi.into_new(table_id, 2048 + i as i64 * 1024)?;
        if f.ty == FieldType::Formula {
            prepare_formula(&mut tx, &f).await?;
        }
        fields.push(insert_field(&mut tx, f, user).await?);
    }
    sqlx::query!(
        "UPDATE mt_meta.table_def SET primary_field_id = $2 WHERE id = $1",
        table_id,
        fields[0].id
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    // 每张表自带一个网格视图「表格」
    let config = ViewConfig {
        field_order: fields.iter().map(|f| f.id).collect(),
        row_height: Some(36),
        ..ViewConfig::default()
    };
    sqlx::query!(
        "INSERT INTO mt_meta.view_def
           (id, table_id, type, name, position, config, created_by, created_at, updated_at)
         VALUES ($1, $2, 'grid', '表格', 1024, $3, $4, $5, $5)",
        new_id(),
        table_id,
        serde_json::to_value(&config).map_err(|e| corrupt("视图配置", e))?,
        user,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::CREATE, crate::audit::target::TABLE)
            .base(Some(base_id))
            .of(Some(table_id))
            .named(log_name.clone())
            .after(serde_json::json!({ "name": log_name, "description": log_description })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;

    index_primary_field(ddl, table_id, &fields[0]).await;
    get(meta, table_id).await
}

/// 主字段的表达式 + 部分索引（技术方案 D1.2）：筛选、排序主字段走它。
///
/// 在 ddl 池上做，且失败只记日志——索引是提速手段，不该让建表失败。
async fn index_primary_field(ddl: &PgPool, table_id: Uuid, field: &FieldDef) {
    let name = format!("ix_rec_{}", field.id.simple());
    let sql = format!(
        "CREATE INDEX IF NOT EXISTS {name} ON mt_data.record ((data->>'{}'))
         WHERE table_id = '{table_id}' AND deleted_at IS NULL",
        field.key
    );
    if let Err(e) = sqlx::query(&sql).execute(ddl).await {
        tracing::error!(table = %table_id, field = %field.id, error = %e, "主字段索引创建失败");
    }
}

/// 插入一个字段行。短键撞了就换一个重来（撞键被 ON CONFLICT 吞掉，表现成 0 行受影响）。
async fn insert_field(
    tx: &mut Transaction<'_, Postgres>,
    mut f: FieldDef,
    user: Uuid,
) -> Result<FieldDef, AppError> {
    for _ in 0..32 {
        f.key = new_field_key();
        let options = serde_json::to_value(&f.options).map_err(|e| corrupt("字段选项", e))?;
        let done = duplicate(
            "name",
            "同一表内字段不能重名",
            sqlx::query!(
                "INSERT INTO mt_meta.field
                   (id, table_id, key, name, type, options, is_primary, is_required, is_unique, default_value,
                    description, position, created_by, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14)
                 ON CONFLICT (table_id, key) DO NOTHING",
                f.id,
                f.table_id,
                f.key.as_str(),
                f.name.as_str(),
                f.ty.as_str(),
                options,
                f.is_primary,
                f.is_required,
                f.is_unique,
                f.default_value.clone(),
                f.description.as_deref(),
                f.position,
                user,
                f.created_at
            )
            .execute(&mut **tx)
            .await
            .map(|d| d.rows_affected()),
        )?;
        if done == 1 {
            if f.is_unique {
                create_unique_field_index(tx, &f).await?;
            }
            return Ok(f);
        }
    }
    Err(AppError::internal("字段短键分配失败：重试 32 次仍冲突"))
}

fn unique_field_index_name(field_id: Uuid) -> String {
    format!("ix_field_unique_{}", field_id.simple())
}

pub(crate) async fn create_unique_field_index(
    tx: &mut Transaction<'_, Postgres>,
    field: &FieldDef,
) -> Result<(), AppError> {
    let name = unique_field_index_name(field.id);
    let sql = format!(
        "CREATE UNIQUE INDEX {name} ON mt_data.record ((data -> '{key}'))
         WHERE table_id = '{table}' AND deleted_at IS NULL AND data ? '{key}'
           AND data -> '{key}' <> 'null'::jsonb AND data -> '{key}' <> '\"\"'::jsonb
           AND data -> '{key}' <> '[]'::jsonb",
        name = name,
        key = field.key,
        table = field.table_id,
    );
    sqlx::query(&sql)
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(db_error)
}

pub(crate) async fn drop_unique_field_index(
    tx: &mut Transaction<'_, Postgres>,
    field_id: Uuid,
) -> Result<(), AppError> {
    let name = unique_field_index_name(field_id);
    sqlx::query(&format!("DROP INDEX IF EXISTS mt_data.{name}"))
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(db_error)
}

pub async fn patch(meta: &PgPool, table_id: Uuid, patch: PatchTable) -> Result<Table, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = sqlx::query_as!(
        TableRow,
        "SELECT id, base_id, name, description, primary_field_id, auto_number_seq, position, \
         created_at, updated_at
         FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    let (old_name, old_description) = (row.name.clone(), row.description.clone());
    let touched = (
        !matches!(patch.name, Maybe::Skip),
        !matches!(patch.description, Maybe::Skip),
    );
    let (name, description) = patch.apply(&row.name, row.description.as_deref())?;
    let now = time::now_ms();
    duplicate(
        "name",
        "同一数据空间内表不能重名",
        sqlx::query!(
            "UPDATE mt_meta.table_def SET name = $2, description = $3, updated_at = $4 WHERE id = $1",
            table_id,
            name,
            description,
            now
        )
        .execute(&mut *tx)
        .await
        .map(|_| ()),
    )?;
    let (mut before, mut after) = (serde_json::Map::new(), serde_json::Map::new());
    for (key, touched, old, new) in [
        (
            "name",
            touched.0,
            serde_json::json!(old_name),
            serde_json::json!(name),
        ),
        (
            "description",
            touched.1,
            serde_json::json!(old_description),
            serde_json::json!(description),
        ),
    ] {
        if touched {
            before.insert(key.into(), old);
            after.insert(key.into(), new);
        }
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::TABLE)
            .of(Some(table_id))
            .in_table(table_id)
            .named(name.clone())
            .before(serde_json::Value::Object(before))
            .after(serde_json::Value::Object(after)),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, table_id).await
}

/// 软删表及其字段、视图。表里的记录不动：字段定义已经没了，数据成为不可达的孤儿，
/// 在回收站里算这张表的孩子，恢复表它们就回来，彻底删除时一起清（见 `trash`）。
pub async fn delete(meta: &PgPool, table_id: Uuid) -> Result<(), AppError> {
    delete_by(meta, table_id, None).await
}

/// 同上，并记下是谁删的（回收站列表里显示「谁删的」）。
pub async fn delete_by(meta: &PgPool, table_id: Uuid, by: Option<Uuid>) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let locked = sqlx::query_scalar!(
        "SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if locked.is_none() {
        return Err(not_found("表"));
    }
    let now = time::now_ms();
    sqlx::query!(
        "UPDATE mt_meta.field SET deleted_at = $2, updated_at = $2
         WHERE table_id = $1 AND deleted_at IS NULL",
        table_id,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "UPDATE mt_meta.view_def SET deleted_at = $2, updated_at = $2
         WHERE table_id = $1 AND deleted_at IS NULL",
        table_id,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 挂在表上的 Webhook 一起软删；没发的投递由 worker 下一轮记为 skipped
    sqlx::query(
        "UPDATE mt_meta.webhook SET deleted_at = $2, updated_at = $2 WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(table_id)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 挂在表上的自动化一起软删；排队中的运行由 worker 下一轮收掉
    crate::automations::soft_delete_by_table(&mut tx, table_id, now).await?;
    sqlx::query!(
        "UPDATE mt_meta.table_def SET deleted_at = $2, updated_at = $2, deleted_by = $3 WHERE id = $1",
        table_id,
        now,
        by
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::DELETE, crate::audit::target::TABLE)
            .of(Some(table_id))
            .in_table(table_id),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

// ───────────── 字段 ─────────────

/// 往表里加一个字段。锁表行：位置的分配与「每表最多一个自动编号」的检查都串行化在这把锁上。
/// 按钮字段绑定的自动化必须是同一个 Base 里、没删的（合同 API-M3 §5）。
async fn check_button_automation(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    automation_id: Uuid,
) -> Result<(), AppError> {
    let ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mt_meta.automation a
         JOIN mt_meta.table_def t ON t.id = a.table_id
         WHERE a.id = $1 AND a.deleted_at IS NULL
           AND t.base_id = (SELECT base_id FROM mt_meta.table_def WHERE id = $2))",
    )
    .bind(automation_id)
    .bind(table_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if !ok {
        return Err(mt_core::field::invalid(
            "options.automationId",
            "自动化不存在，或者不在这个数据空间里",
        ));
    }
    Ok(())
}

/// 调用前由新增或恢复操作锁定 table_def，同表的自动编号变更串行。
pub(crate) async fn ensure_auto_number_available(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<(), AppError> {
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mt_meta.field
             WHERE table_id = $1 AND type = 'autoNumber' AND deleted_at IS NULL)",
    )
    .bind(table_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if taken {
        return Err(mt_core::field::invalid(
            "type",
            "每张表最多一个自动编号字段",
        ));
    }
    Ok(())
}

/// 收紧必填、恢复字段及迁移时都检查存活记录。0 和 false 是有效值。
pub(crate) async fn check_required_field(
    tx: &mut Transaction<'_, Postgres>,
    field: &FieldDef,
) -> Result<(), AppError> {
    if !field.is_required {
        return Ok(());
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_data.record
         WHERE table_id=$1 AND deleted_at IS NULL
           AND (NULLIF(data->>$2::text, '') IS NULL OR data->$2::text = '[]'::jsonb)",
    )
    .bind(field.table_id)
    .bind(&field.key)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if count > 0 {
        return Err(AppError::new(
            ErrorCode::RequiredNullValues,
            format!(
                "字段「{}」还有 {count} 条记录为空，先填齐再设为必填",
                field.name
            ),
        )
        .with_details(
            serde_json::json!({"field":"isRequired","fieldIds":[field.id],"count":count}),
        ));
    }
    Ok(())
}

pub async fn add_field(
    meta: &PgPool,
    table_id: Uuid,
    user: Uuid,
    input: FieldInput,
) -> Result<FieldDef, AppError> {
    let mut f = input.into_new(table_id, 0)?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    let locked_row = sqlx::query!(
        "SELECT id, name FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(locked_row) = locked_row else {
        return Err(not_found("表"));
    };
    if f.ty == FieldType::AutoNumber {
        ensure_auto_number_available(&mut tx, table_id).await?;
    }
    if let FieldOptions::Button {
        automation_id: Some(aid),
        ..
    } = &f.options
    {
        check_button_automation(&mut tx, table_id, *aid).await?;
    }
    if f.ty.is_link() {
        prepare_link(&mut tx, table_id, locked_row.name, &mut f, user).await?;
    }
    if f.ty == FieldType::Rollup {
        prepare_rollup(&mut tx, table_id, &f).await?;
    } else if f.ty == FieldType::ConditionalRollup {
        prepare_conditional_rollup(&mut tx, table_id, &f).await?;
    } else if f.ty == FieldType::Formula {
        prepare_formula(&mut tx, &f).await?;
    }
    f.position = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.field
         WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(table_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let f = insert_field(&mut tx, f, user).await?;
    check_required_field(&mut tx, &f).await?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::CREATE, crate::audit::target::FIELD)
            .of(Some(f.id))
            .in_table(f.table_id)
            .named(f.name.clone())
            .after(serde_json::json!({ "name": f.name, "type": f.ty })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(f)
}

/// 关联字段的事务内准备（合同 API-M7 §1.2）：目标表必须存在、在同一个 Base、没在回收站；
/// 双向时同事务在目标表建反向字段（默认名 = 本表显示名，可改名），并互相回填 reverseFieldId。
/// 请求方不填 reverseFieldId——那个键由这里写进两边的 options。
async fn prepare_link(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    my_table_name: String,
    f: &mut FieldDef,
    user: Uuid,
) -> Result<(), AppError> {
    let Some((target_id, bidirectional, given_reverse)) = f.link_options() else {
        return Err(mt_core::field::invalid(
            "options.tableId",
            "关联字段必须指向同一数据空间里的一张表",
        ));
    };
    let multiple = f.link_multiple().unwrap_or(true);
    if given_reverse.is_some() {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "reverseFieldId 由服务端回填，请求里不能带",
        ));
    }
    let my_base: Uuid = sqlx::query_scalar("SELECT base_id FROM mt_meta.table_def WHERE id = $1")
        .bind(table_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    let target_base: Option<Uuid> = sqlx::query_scalar(
        "SELECT base_id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(target_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(target_base) = target_base else {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "关联的目标表不存在",
        ));
    };
    if target_base != my_base {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "关联的目标表必须在同一个数据空间里",
        ));
    }
    if bidirectional && target_id == table_id {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "同一张表不能和自己双向关联",
        ));
    }
    check_link_filter(tx, f).await?;
    if !bidirectional {
        return Ok(());
    }
    // 双向：反向字段的 options 先指回本字段；本字段的 options 等拿到反向字段 id 后再换。
    let mut rev = FieldDef::validate_new(NewField {
        table_id: target_id,
        id: new_id(),
        name: my_table_name,
        ty: FieldType::Link,
        options: Some(FieldOptions::Link {
            table_id,
            multiple: true,
            bidirectional: true,
            reverse_field_id: Some(f.id),
            filter: None,
        }),
        is_required: false,
        default_value: None,
        description: None,
        position: 0,
    })?;
    rev.position = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.field
         WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(target_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let rev = insert_field(tx, rev, user).await?;
    let filter = match &f.options {
        FieldOptions::Link { filter, .. } => filter.clone(),
        _ => None,
    };
    f.options = FieldOptions::Link {
        table_id: target_id,
        multiple,
        bidirectional: true,
        reverse_field_id: Some(rev.id),
        filter,
    };
    Ok(())
}

/// 校验动态筛选引用的两端字段及本表依赖，避免循环引用。
async fn check_link_filter(
    tx: &mut Transaction<'_, Postgres>,
    field: &FieldDef,
) -> Result<(), AppError> {
    let FieldOptions::Link {
        table_id,
        filter: Some(raw),
        ..
    } = &field.options
    else {
        return Ok(());
    };
    let bad = || {
        mt_core::field::invalid(
            "options.filter",
            "请选择指向同一张表的关联字段，且不能循环引用",
        )
    };
    let rule: mt_core::field::LinkFilter =
        serde_json::from_value(raw.clone()).map_err(|_| bad())?;
    let rows: Vec<(Uuid, Uuid, String, Value)> = sqlx::query_as(
        "SELECT id, table_id, type::text, options FROM mt_meta.field WHERE table_id IN ($1, $2) AND deleted_at IS NULL"
    ).bind(field.table_id).bind(*table_id).fetch_all(&mut **tx).await.map_err(db_error)?;
    let find = |id: Uuid, table: Uuid| {
        rows.iter()
            .find(|(i, t, ty, _)| *i == id && *t == table && ty == "link")
    };
    let source = find(rule.source_field_id, field.table_id).ok_or_else(bad)?;
    let target = find(rule.target_field_id, *table_id).ok_or_else(bad)?;
    if source.3.get("tableId") != target.3.get("tableId") || source.3.get("tableId").is_none() {
        return Err(bad());
    }
    let mut id = rule.source_field_id;
    let mut seen = std::collections::HashSet::from([field.id]);
    loop {
        if !seen.insert(id) {
            return Err(bad());
        }
        let Some(row) = find(id, field.table_id) else {
            return Err(bad());
        };
        let Some(next) = row.3.get("filter").filter(|v| !v.is_null()) else {
            break;
        };
        let next: mt_core::field::LinkFilter =
            serde_json::from_value(next.clone()).map_err(|_| bad())?;
        id = next.source_field_id;
    }
    Ok(())
}

fn same_link_options_except_multiple(a: &FieldOptions, b: &FieldOptions) -> bool {
    match (a, b) {
        (
            FieldOptions::Link {
                table_id: at,
                bidirectional: ab,
                reverse_field_id: ar,
                filter: af,
                ..
            },
            FieldOptions::Link {
                table_id: bt,
                bidirectional: bb,
                reverse_field_id: br,
                filter: bf,
                ..
            },
        ) => {
            let _ = (af, bf);
            at == bt && ab == bb && ar == br
        }
        _ => false,
    }
}

/// 改字段。在 **data 池**的事务里做：被删掉的选项要立刻从记录里摘掉，这两步必须一起成功。
/// 摘值会触发变更捕获：按「这位用户的连带修改」记（isCascade），不与手改单元格混在一起。
pub async fn patch_field(
    data: &PgPool,
    field_id: Uuid,
    input: FieldInput,
    actor: Actor,
) -> Result<FieldDef, AppError> {
    let mut tx = data.begin().await.map_err(db_error)?;
    set_write_context(&mut tx, &WriteCtx::from(actor).cascade()).await?;
    lock_field_table(&mut tx, field_id).await?;
    let row = sqlx::query_as!(
        FieldRow,
        "SELECT id, table_id, key, name, type AS field_type, options, is_primary, is_required, is_unique, \
         default_value, description, position, created_at, updated_at
         FROM mt_meta.field WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        field_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("字段"))?;
    let current = row.to_def()?;
    let patch = input.apply(&current)?;
    let f = patch.field;
    if matches!(f.options,FieldOptions::Collaborator{multiple:false})
        && matches!(current.options,FieldOptions::Collaborator{multiple:true}) &&
          sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM mt_data.record WHERE table_id=$1 AND jsonb_array_length(data -> $2::text)>1)")
            .bind(f.table_id).bind(&f.key).fetch_one(&mut *tx).await.map_err(db_error)? {
            return Err(mt_core::field::invalid("options.multiple","请先移除多余成员再切换为单人"));
    }
    // 文本格式收紧（合同 F3 编码步骤 1）：旧值里有不合新格式的就拒绝改字段，错误给条数与记录定位，
    // 不改任何记录、不回显原值；切回 plain 只是放宽，不扫。
    if let Some(format) = tightened_text_format(&current, &f) {
        let (count, record_ids) = scan_text_values(&mut tx, &f, TEXT_CONFLICT_SAMPLE).await?;
        if count > 0 {
            return Err(text_format_conflict(format, count, &record_ids));
        }
    }
    if f.ty == FieldType::Formula {
        prepare_formula(&mut tx, &f).await?;
    }
    if let FieldOptions::Button {
        automation_id: Some(aid),
        ..
    } = &f.options
    {
        check_button_automation(&mut tx, current.table_id, *aid).await?;
    }
    // 关联字段的指向与方向建好后不可改（合同 API-M7 §1.3）：反向字段已经互相指，
    // 改了就会出现只改一头的坏链。要调整就删字段重建。
    // 汇总字段同理（合同 API-M7 §2）：口径（关联/被汇总字段/聚合/筛选）建好后不可改，只有显示配置可调。
    if f.ty.is_link() {
        if !same_link_options_except_multiple(&f.options, &current.options) {
            return Err(mt_core::field::invalid(
                "options",
                "关联字段的目标表与方向不能修改；要调整就删除后重建",
            ));
        }
        check_link_filter(&mut tx, &f).await?;
        if current.link_multiple() == Some(true) && f.link_multiple() == Some(false) {
            let has_many: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM mt_data.record
                   WHERE table_id = $2 AND deleted_at IS NULL
                     AND jsonb_array_length(CASE
                       WHEN jsonb_typeof(data -> $1) = 'array' THEN data -> $1
                       ELSE '[]'::jsonb
                     END) > 1
                 )",
            )
            .bind(row.key.as_str())
            .bind(current.table_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
            if has_many {
                return Err(mt_core::field::invalid(
                    "options.multiple",
                    "已有记录关联了多条数据，先移除多余关联再改为单条",
                ));
            }
        }
    } else if f.ty == FieldType::ConditionalRollup && f.options != current.options {
        let same_source = match (
            f.conditional_rollup_options(),
            current.conditional_rollup_options(),
        ) {
            (Some((table, field, agg, _)), Some((old_table, old_field, old_agg, _))) => {
                table == old_table && field == old_field && agg == old_agg
            }
            _ => false,
        };
        if !same_source {
            return Err(mt_core::field::invalid(
                "options",
                "汇总目标表、被汇总字段与聚合方式不能修改",
            ));
        }
        prepare_conditional_rollup(&mut tx, f.table_id, &f).await?;
    } else if f.ty == FieldType::Rollup && f.options != current.options {
        // 去掉 display 后比较：口径不变只改显示格式时放行（与上面条件汇总的 same_source 同一思路）。
        let same_source = match (f.rollup_source(), current.rollup_source()) {
            (
                Some((link, target, agg, filter)),
                Some((old_link, old_target, old_agg, old_filter)),
            ) => link == old_link && target == old_target && agg == old_agg && filter == old_filter,
            _ => false,
        };
        if !same_source {
            return Err(mt_core::field::invalid(
                "options",
                "汇总字段的口径不能修改；要调整就删除后重建",
            ));
        }
        // 只改显示格式：请求带 display 时走 prepare_rollup 的同一套校验（日期类目标的 min / max
        // 不能配数字显示格式，合同 F1 §3）；不带 display 不重查，存量不清洗。
        if matches!(
            &f.options,
            FieldOptions::Rollup {
                display: Some(_),
                ..
            }
        ) {
            prepare_rollup(&mut tx, f.table_id, &f).await?;
        }
    }
    let options = serde_json::to_value(&f.options).map_err(|e| corrupt("字段选项", e))?;
    duplicate(
        "name",
        "同一表内字段不能重名",
        sqlx::query!(
            "UPDATE mt_meta.field
             SET name = $2, options = $3, is_required = $4, is_unique = $5, default_value = $6, description = $7,
                 updated_at = $8
             WHERE id = $1",
            field_id,
            f.name.as_str(),
            options,
            f.is_required,
            f.is_unique,
            f.default_value.clone(),
            f.description.as_deref(),
            f.updated_at
        )
        .execute(&mut *tx)
        .await
        .map(|_| ()),
    )?;
    strip_removed_choices(
        &mut tx,
        row.table_id,
        row.key.as_str(),
        f.ty,
        &patch.removed_choice_ids,
    )
    .await?;
    if !current.is_required || !patch.removed_choice_ids.is_empty() {
        check_required_field(&mut tx, &f).await?;
    }
    // V2：这个字段若正被甘特视图当作前置字段，改完不再合规（多条改单条）就摘掉配置、清边属性。
    if !mt_core::dependency::usable_as_predecessor(&f, f.table_id) {
        crate::links::demote_predecessor_tx(&mut tx, f.table_id, f.id).await?;
    }
    match (current.is_unique, f.is_unique) {
        (false, true) => create_unique_field_index(&mut tx, &f).await?,
        (true, false) => drop_unique_field_index(&mut tx, f.id).await?,
        _ => {}
    }
    let (mut before, mut after) = (serde_json::Map::new(), serde_json::Map::new());
    for (key, old, new) in [
        (
            "name",
            serde_json::json!(current.name),
            serde_json::json!(f.name),
        ),
        (
            "type",
            serde_json::json!(current.ty),
            serde_json::json!(f.ty),
        ),
        (
            "description",
            serde_json::json!(current.description),
            serde_json::json!(f.description),
        ),
        (
            "isRequired",
            serde_json::json!(current.is_required),
            serde_json::json!(f.is_required),
        ),
        (
            "isUnique",
            serde_json::json!(current.is_unique),
            serde_json::json!(f.is_unique),
        ),
    ] {
        if old != new {
            before.insert(key.into(), old);
            after.insert(key.into(), new);
        }
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::FIELD)
            .of(Some(f.id))
            .in_table(f.table_id)
            .named(f.name.clone())
            .before(serde_json::Value::Object(before))
            .after(serde_json::Value::Object(after)),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(f)
}

/// 日期类（date / dateTime）被汇总字段的 min / max 结果还是日期字符串，百分比 / 货币等数字
/// 显示格式没有意义（合同 F1 §3）：请求带 display 才拦，定位 options.display；不带 display
/// 不重查，存量字段里的非法 display 不在这里清洗。agg 的数值性在 mt-core 的 normalize_display
/// 查（只看 agg.is_numeric()），目标字段类型只有这里（跨表校验）知道。
fn reject_display_on_date_target(
    agg: RollupAgg,
    target_ty: FieldType,
    display: Option<&NumberDisplay>,
) -> Result<(), AppError> {
    if display.is_some()
        && matches!(agg, RollupAgg::Min | RollupAgg::Max)
        && matches!(target_ty, FieldType::Date | FieldType::DateTime)
    {
        return Err(mt_core::field::invalid(
            "options.display",
            format!(
                "{} 作用在 {} 字段的结果是日期，不能配置数字显示格式",
                agg.as_str(),
                target_ty.as_str()
            ),
        ));
    }
    Ok(())
}

/// 汇总字段的事务内准备（合同 API-M7 §2.1）：linkFieldId 必须是本表存活的 link 字段且未失效；
/// 被汇总字段必须属于关联的目标表，是原值字段（排除关联/汇总/附件/只读），类型与 agg 匹配；
/// 日期类目标的 min / max 不能配数字显示格式；filter 原样保存，但在这里对目标表 schema
/// 试编译一遍，坏筛选在建字段时就被拦下。
async fn prepare_rollup(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    f: &FieldDef,
) -> Result<(), AppError> {
    let Some((link_field_id, target_field_id, agg)) = f.rollup_options() else {
        return Err(mt_core::field::invalid(
            "options.linkFieldId",
            "汇总字段必须指向本表的一个关联字段",
        ));
    };
    let link_row = sqlx::query!(
        "SELECT type AS field_type, options FROM mt_meta.field
         WHERE id = $1 AND table_id = $2 AND deleted_at IS NULL",
        link_field_id,
        table_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let link_target: Uuid = match link_row {
        // 本表存在且确实是 link 字段：取出它指向的目标表
        Some(row) if row.field_type == "link" => {
            serde_json::from_value::<FieldOptions>(row.options)
                .ok()
                .and_then(|o| match o {
                    FieldOptions::Link { table_id, .. } => Some(table_id),
                    _ => None,
                })
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::LinkTargetInvalid,
                        "linkFieldId 指向的字段不是有效的关联字段",
                    )
                })?
        }
        _ => {
            return Err(AppError::new(
                ErrorCode::LinkTargetInvalid,
                "linkFieldId 必须是本表已存在的关联字段",
            ));
        }
    };
    // 关联目标表必须还在（回收站里的目标表 = 关联已失效，不能在它上面新建汇总）
    let live: Option<Uuid> = sqlx::query_scalar(
        "SELECT base_id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(link_target)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    if live.is_none() {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "关联的目标表在回收站里，字段已失效",
        ));
    }
    // 被汇总字段：必须属于目标表、是原值字段、类型与 agg 匹配（D6/D7）
    let target_row = sqlx::query!(
        "SELECT name, type AS field_type, options FROM mt_meta.field
         WHERE id = $1 AND table_id = $2 AND deleted_at IS NULL",
        target_field_id,
        link_target
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(row) = target_row else {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            "被汇总字段必须在关联的目标表里",
        ));
    };
    let target_ty =
        serde_json::from_str::<mt_core::field::FieldType>(&format!(r#""{}""#, row.field_type))
            .map_err(|_| {
                AppError::new(ErrorCode::RollupAggTypeMismatch, "被汇总字段类型无法识别")
            })?;
    if target_ty.is_derived() || target_ty.is_link() {
        // rollup 套 rollup / rollup 套 link 是依赖环的入口（方案 D6），链深超限
        return Err(AppError::new(
            ErrorCode::RollupDepthExceeded,
            "被汇总字段不能是关联或汇总字段",
        ));
    }
    if target_ty.is_file() || target_ty.is_read_only() {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            "被汇总字段必须是原值字段（附件、按钮、系统列不行）",
        ));
    }
    if !agg.allows(target_ty) {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            format!("{} 不能作用于 {} 字段", agg.as_str(), target_ty.as_str()),
        ));
    }
    if let FieldOptions::Rollup { display, .. } = &f.options {
        reject_display_on_date_target(agg, target_ty, display.as_ref())?;
    }
    if let FieldOptions::Rollup {
        filter: Some(raw), ..
    } = &f.options
    {
        let target = load_schema_tx(tx, link_target).await?;
        crate::rollup::validate_filter(None, &target, raw)?;
    }
    Ok(())
}

/// 条件汇总（M7-C）建字段校验：同 Base、目标表存活、被汇总字段属目标表且是原值、
/// agg 类型白名单、目标不能是派生/link（同 rollup 的 D6/D7 口径）。
async fn prepare_formula(
    tx: &mut Transaction<'_, Postgres>,
    field: &FieldDef,
) -> Result<(), AppError> {
    let schema = load_schema_tx(tx, field.table_id).await?;
    mt_core::formula::validate(&schema, field)?;
    for (_, f) in
        mt_core::formula::conditionals(field).map_err(|e| mt_core::field::invalid("source", e))?
    {
        prepare_conditional_rollup(tx, field.table_id, &f).await?;
    }
    Ok(())
}

async fn prepare_conditional_rollup(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    f: &FieldDef,
) -> Result<(), AppError> {
    let Some((target_table, target_field_id, agg, _)) = f.conditional_rollup_options() else {
        return Err(mt_core::field::invalid(
            "options.tableId",
            "条件汇总字段必须指向一个目标表",
        ));
    };
    if target_table == table_id {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "条件汇总不能以本表为目标",
        ));
    }
    // 同 Base（与 link 的口径一致）且目标表存活。
    let row: Option<(Uuid,)> = sqlx::query_as(
        "SELECT base_id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(target_table)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some((target_base,)) = row else {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "条件汇总的目标表在回收站里或不存在",
        ));
    };
    let same_base: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mt_meta.table_def
         WHERE id = $1 AND base_id = $2 AND deleted_at IS NULL)",
    )
    .bind(table_id)
    .bind(target_base)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if !same_base {
        return Err(AppError::new(
            ErrorCode::LinkTargetInvalid,
            "条件汇总的目标表必须在同一个数据空间里",
        ));
    }
    // 被汇总字段：属目标表、原值、类型匹配（与 prepare_rollup 同一套口径）。
    let target_row = sqlx::query!(
        "SELECT name, type AS field_type FROM mt_meta.field
         WHERE id = $1 AND table_id = $2 AND deleted_at IS NULL",
        target_field_id,
        target_table
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(row) = target_row else {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            "被汇总字段必须在目标表里",
        ));
    };
    let target_ty = serde_json::from_str::<FieldType>(&format!(r#""{}""#, row.field_type))
        .map_err(|_| AppError::new(ErrorCode::RollupAggTypeMismatch, "被汇总字段类型无法识别"))?;
    if target_ty.is_derived() || target_ty.is_link() {
        return Err(AppError::new(
            ErrorCode::RollupDepthExceeded,
            "被汇总字段不能是关联或汇总字段",
        ));
    }
    if target_ty.is_file() || target_ty.is_read_only() {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            "被汇总字段必须是原值字段（附件、按钮、系统列不行）",
        ));
    }
    if !agg.allows(target_ty) {
        return Err(AppError::new(
            ErrorCode::RollupAggTypeMismatch,
            format!("{} 不能作用于 {} 字段", agg.as_str(), target_ty.as_str()),
        ));
    }
    if let FieldOptions::ConditionalRollup { display, .. } = &f.options {
        reject_display_on_date_target(agg, target_ty, display.as_ref())?;
    }
    if let FieldOptions::ConditionalRollup {
        filter: Some(raw), ..
    } = &f.options
    {
        let schema = load_schema_tx(tx, table_id).await?;
        let target = load_schema_tx(tx, target_table).await?;
        crate::rollup::validate_filter(Some(&schema), &target, raw)?;
    }
    Ok(())
}

/// 文本格式收紧时错误里最多列出的记录数（只给定位，不给原值）。
const TEXT_CONFLICT_SAMPLE: usize = 5;

/// 逐条按字段改完后的选项重新校验旧值，统计不合规的条数与前几条记录 id（合同 F3）。
/// 校验规则只在 Rust 里有一份，所以这里全表取值再过 normalize_value，不用 SQL 复刻规则。
async fn scan_text_values(
    tx: &mut Transaction<'_, Postgres>,
    f: &FieldDef,
    sample: usize,
) -> Result<(i64, Vec<Uuid>), AppError> {
    let mut count: i64 = 0;
    let mut ids: Vec<Uuid> = Vec::new();
    // 按 id 分批取，大表也不一次装进内存
    let mut after: Option<Uuid> = None;
    loop {
        let rows: Vec<(Uuid, Value)> = sqlx::query_as::<_, (Uuid, Value)>(
            "SELECT id, data -> $2::text FROM mt_data.record \
             WHERE table_id = $1 AND deleted_at IS NULL AND data ? $2 \
               AND ($3::uuid IS NULL OR id > $3) \
             ORDER BY id LIMIT 1000",
        )
        .bind(f.table_id)
        .bind(f.key.as_str())
        .bind(after)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
        let got = rows.len();
        for (id, value) in rows {
            after = Some(id);
            if value.is_null() {
                continue;
            }
            if mt_core::field::normalize_value(f.ty, &f.options, value).is_err() {
                count += 1;
                if ids.len() < sample {
                    ids.push(id);
                }
            }
        }
        if got < 1000 {
            break;
        }
    }
    Ok((count, ids))
}

/// 格式收紧与旧值冲突：details 带 count 与前几条 recordIds，message 只含定位不含原值。
fn text_format_conflict(format: TextFormat, count: i64, record_ids: &[Uuid]) -> AppError {
    let mut listed = record_ids
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("、");
    if usize::try_from(count).unwrap_or(0) > record_ids.len() {
        listed.push_str(" 等");
    }
    let reason = format!(
        "有 {count} 条记录的值不符合{}格式，请先修正再切换；记录：{listed}",
        format.label()
    );
    AppError::new(
        ErrorCode::ValidationFailed,
        format!("options.format：{reason}"),
    )
    .with_details(serde_json::json!({
        "field": "options.format",
        "reason": reason,
        "count": count,
        "recordIds": record_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
    }))
}

/// 选项被删后，把记录里指向它的值摘掉：单选清空，多选只留还在的。
/// 不改 version——这不是用户的编辑，不该让别人手里的行忽然「冲突」。
async fn strip_removed_choices(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    key: &str,
    ty: FieldType,
    removed: &[String],
) -> Result<(), AppError> {
    if removed.is_empty() {
        return Ok(());
    }
    let res = match ty {
        FieldType::SingleSelect => {
            sqlx::query(
                "UPDATE mt_data.record SET data = data - $2
                 WHERE table_id = $1 AND deleted_at IS NULL AND data->>$2 = ANY($3::text[])",
            )
            .bind(table_id)
            .bind(key)
            .bind(removed)
            .execute(&mut **tx)
            .await
        }
        FieldType::MultiSelect => {
            sqlx::query(
                "UPDATE mt_data.record r
                 SET data = CASE
                       WHEN s.kept = '[]'::jsonb THEN r.data - $2
                       ELSE jsonb_set(r.data, ARRAY[$2]::text[], s.kept, true)
                     END
                 FROM (
                   SELECT r2.id,
                          (SELECT COALESCE(jsonb_agg(t.v ORDER BY t.ord), '[]'::jsonb)
                             FROM jsonb_array_elements(r2.data->$2) WITH ORDINALITY AS t(v, ord)
                            WHERE (t.v #>> '{}') <> ALL($3::text[])) AS kept
                     FROM mt_data.record r2
                    WHERE r2.table_id = $1 AND r2.deleted_at IS NULL
                      AND jsonb_typeof(r2.data->$2) = 'array'
                      AND r2.data->$2 ?| $3::text[]
                 ) s
                 WHERE r.id = s.id",
            )
            .bind(table_id)
            .bind(key)
            .bind(removed)
            .execute(&mut **tx)
            .await
        }
        _ => Ok(Default::default()),
    };
    res.map(|_| ()).map_err(db_error)
}

/// 软删字段。主字段不能删：每条记录都得有个能显示的名字。
pub async fn delete_field(data: &PgPool, field_id: Uuid) -> Result<(), AppError> {
    delete_field_by(data, field_id, None).await
}

/// 同上，并记下是谁删的。
pub async fn delete_field_by(
    data: &PgPool,
    field_id: Uuid,
    by: Option<Uuid>,
) -> Result<(), AppError> {
    let mut tx = data.begin().await.map_err(db_error)?;
    lock_field_table(&mut tx, field_id).await?;
    let row = sqlx::query_as!(
        FieldRow,
        "SELECT id, table_id, key, name, type AS field_type, options, is_primary, is_required, is_unique, \
         default_value, description, position, created_at, updated_at
         FROM mt_meta.field WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        field_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("字段"))?;
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM mt_meta.table_policy WHERE table_id=$1 AND strpos(rules::text,$2)>0)")
        .bind(row.table_id).bind(field_id.to_string()).fetch_one(&mut *tx).await.map_err(db_error)?{
        return Err(mt_core::field::invalid("fieldId","请先从权限配置中移除此字段"));
    }
    // 主字段记在两处（field.is_primary 与 table_def.primary_field_id），以更严的为准：
    // 任何一处认它是主字段就不许删。
    let primary_of_table: Option<Option<Uuid>> = sqlx::query_scalar!(
        "SELECT primary_field_id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL",
        row.table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if row.is_primary || primary_of_table.flatten() == Some(field_id) {
        return Err(AppError::new(
            ErrorCode::DisplayFieldInUse,
            "主字段不能删除",
        ));
    }
    let now = time::now_ms();
    sqlx::query!(
        "UPDATE mt_meta.field SET deleted_at = $2, updated_at = $2, deleted_by = $3 WHERE id = $1",
        field_id,
        now,
        by
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 双向关联删一端 → 对端同事务降级为单向（合同 API-M7 §0.2 D2）：bidirectional=false、
    // reverseFieldId 摘掉。对端已经存的镜像值保留（单向字段本来就存值）。
    if let Some((_, true, Some(rev_id))) = row.to_def()?.link_options() {
        sqlx::query(
            "UPDATE mt_meta.field SET options = options || $2::jsonb, updated_at = $3
             WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(rev_id)
        .bind(serde_json::json!({
            "tableId": row.table_id,
            "bidirectional": false,
            "reverseFieldId": serde_json::Value::Null,
            "filter": serde_json::Value::Null
        }))
        .bind(time::now_ms())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    // 字段没了，视图里指向它的配置一并清掉（同一个事务，不留悬空引用）
    strip_field_from_views(&mut tx, row.table_id, field_id).await?;
    // V2：它作为前置字段存下的边属性（类型 / 缓冲）也没有意义了
    crate::links::clear_field_edges_tx(&mut tx, field_id).await?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::DELETE, crate::audit::target::FIELD)
            .of(Some(field_id))
            .in_table(row.table_id)
            .named(row.name.clone()),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// 把一张表全部视图里对某个字段的引用摘掉：分组字段、卡片字段、表单字段、筛选排序里的规则……
async fn strip_field_from_views(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    field_id: Uuid,
) -> Result<(), AppError> {
    let rows = sqlx::query_as::<_, ViewRow>(
        "SELECT id, table_id, type AS field_type, name, position, config, visible_roles, created_at, updated_at
         FROM mt_meta.view_def WHERE table_id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(table_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let now = time::now_ms();
    for row in rows {
        let view = row.to_view()?;
        let cleaned = serde_json::to_value(view.config.clone().remove_field(field_id))
            .map_err(|e| corrupt("视图配置", e))?;
        if cleaned == row.config {
            continue;
        }
        // V4：系统清理不受锁限制（字段都没了，引用不能留着），但配置版本照常 +1，
        // 锁定的视图再记一条审计说明为什么变了
        let lock_mode: Option<String> =
            sqlx::query_scalar("SELECT lock_mode FROM mt_meta.view_def WHERE id = $1")
                .bind(row.id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        sqlx::query(
            "UPDATE mt_meta.view_def SET config = $2, updated_at = $3, config_version = config_version + 1 \
             WHERE id = $1",
        )
        .bind(row.id)
        .bind(&cleaned)
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        if lock_mode.as_deref() == Some(mt_core::meta::LockMode::Locked.as_str()) {
            crate::audit::log(
                &mut *tx,
                crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::VIEW)
                    .of(Some(row.id))
                    .in_table(table_id)
                    .named(row.name.clone())
                    .before(serde_json::json!({ "config": row.config }))
                    .after(serde_json::json!({ "config": cleaned, "reason": "field_deleted" })),
            )
            .await?;
        }
    }
    Ok(())
}

// ───────────── 视图 ─────────────

pub async fn get_view(meta: &PgPool, view_id: Uuid) -> Result<View, AppError> {
    let sql = format!(
        "SELECT v.id, v.table_id, v.type AS field_type, v.name, v.position, v.config, v.created_at, v.updated_at, \
         {} FROM mt_meta.view_def v WHERE v.id = $1 AND v.deleted_at IS NULL",
        crate::views::LOCKED_VIEW_COLS
    );
    sqlx::query_as::<_, crate::views::LockedViewRow>(&sql)
        .bind(view_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("视图"))?
        .into_view()
}

/// 改视图：config 是**顶层键的部分合并**（只改传了的那个键），合并后按视图类型校验。
pub async fn patch_view(
    meta: &PgPool,
    view_id: Uuid,
    patch: mt_core::meta::PatchView,
) -> Result<View, AppError> {
    patch_view_scoped(meta, view_id, patch, None).await
}

/// 同 [patch_view]；`access` 是请求身份的权限（配成前置字段时扫环报错要按它遮住看不见的记录）。
pub async fn patch_view_scoped(
    meta: &PgPool,
    view_id: Uuid,
    patch: mt_core::meta::PatchView,
    access: crate::links::Access<'_>,
) -> Result<View, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = sqlx::query_as::<_, ViewRow>(
        "SELECT id, table_id, type AS field_type, name, position, config, visible_roles, created_at, updated_at
         FROM mt_meta.view_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(view_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("视图"))?;
    let view = row.to_view()?;
    // V4：锁着的视图谁都改不了；带了版本却不是当前版本的页面也不能覆盖（同事务锁行）
    let lock = crate::views::lock_state_tx(&mut tx, view_id).await?;
    lock.ensure_unlocked()?;
    lock.ensure_version(patch.config_version)?;
    let name = patch.apply_name(&view.name)?;
    let schema = load_schema_tx(&mut tx, row.table_id).await?;
    let old_config_value = serde_json::to_value(&view.config).unwrap_or_default();
    let old_predecessor = view.config.predecessor_field_id;
    let config = match patch.apply_config(view.kind, &view.config, &schema)? {
        // 合并时已经校验过；这里按视图类型再过一遍，与其它写路径保持同一道闸
        Some(c) => {
            c.validate(view.kind, &schema)?;
            c.normalize(view.kind, &schema)
        }
        None => view.config,
    };
    // V2：把某个字段配成甘特前置字段前，先在图修改锁下扫既有边——已经有环的不许当依赖字段。
    if let Some(fid) = config.predecessor_field_id
        && Some(fid) != old_predecessor
    {
        crate::links::lock_dependency_tx(&mut tx, row.table_id).await?;
        crate::links::scan_field_cycles_tx(&mut tx, row.table_id, fid, access).await?;
    }
    if patch.config.is_some() {
        crate::views::apply_form_extras_tx(&mut tx, view_id, row.table_id, &config).await?;
    }
    let now = time::now_ms();
    sqlx::query(
        "UPDATE mt_meta.view_def SET name = $2, config = $3, updated_at = $4, \
         config_version = config_version + 1 WHERE id = $1",
    )
    .bind(view_id)
    .bind(&name)
    .bind(serde_json::to_value(&config).map_err(|e| corrupt("视图配置", e))?)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let (mut before, mut after) = (serde_json::Map::new(), serde_json::Map::new());
    if !matches!(patch.name, Maybe::Skip) {
        before.insert("name".into(), serde_json::json!(view.name));
        after.insert("name".into(), serde_json::json!(name));
    }
    if patch.config.is_some() {
        before.insert("config".into(), old_config_value);
        after.insert(
            "config".into(),
            serde_json::to_value(&config).unwrap_or_default(),
        );
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::VIEW)
            .of(Some(view_id))
            .in_table(row.table_id)
            .named(name.clone())
            .before(serde_json::Value::Object(before))
            .after(serde_json::Value::Object(after)),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get_view(meta, view_id).await
}
