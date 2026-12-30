//! 附件（M5，合同 API-M5 §3）：文件登记、写记录时的校验与簿记、没人引用的文件的清理。
//!
//! 一个文件同一时间只属于一个单元格：写记录时在这里查「属于这张表、没删、没挂在别的记录上」，
//! 过了就把格子里的值换成 file 表里的正本（客户端只需给 id），再把 attached_record_id 指过来。
//!
//! X2 表单品牌图（logo / 横幅）是另一类用途：form_view_id 指向使用它的表单视图，绑定中的文件
//! 不参与未引用清理，也不能再放进单元格；公开读取走 mt-api 的表单资源端点，不经过这里。

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::file::{FileRef, MAX_FILES_PER_CELL, brand_image_rejection};
use mt_core::record::TableSchema;
use serde_json::{Map, Value};
use sqlx::{FromRow, PgPool, Transaction};
use uuid::Uuid;

use crate::error::{db_error, not_found};

/// 文件在存储里的键：files/ab/cd/<id>（前两位、次两位各一层目录，免得一个目录几万个文件）。
pub fn storage_key(id: Uuid) -> String {
    let s = id.simple().to_string();
    format!("files/{}/{}/{}", &s[..2], &s[2..4], s)
}

pub struct NewFile {
    pub id: Uuid,
    pub base_id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub size: i64,
    pub mime_type: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub sha256: Vec<u8>,
    pub created_by: Uuid,
}

/// 登记表里的一行。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct File {
    pub id: Uuid,
    pub base_id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub size: i64,
    pub mime_type: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub storage_key: String,
    pub attached_record_id: Option<Uuid>,
    /// X2：作为哪张表单视图的品牌图；为空 = 不是品牌图。
    pub form_view_id: Option<Uuid>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
}

impl File {
    /// 单元格里的一项。
    pub fn to_ref(&self) -> FileRef {
        FileRef {
            id: self.id,
            name: self.name.clone(),
            size: self.size,
            mime_type: self.mime_type.clone(),
            width: self.width.map(|v| v.max(0) as u32),
            height: self.height.map(|v| v.max(0) as u32),
            uploaded_by: self.created_by,
            uploaded_at: self.created_at,
        }
    }
}

const COLS: &str = "id, base_id, table_id, name, size, mime_type, width, height, storage_key, attached_record_id, form_view_id, created_by, created_at, deleted_at";

/// 登记一个刚落盘的文件。
pub async fn insert(meta: &PgPool, f: &NewFile) -> Result<File, AppError> {
    let key = storage_key(f.id);
    let row = sqlx::query(
        "INSERT INTO mt_meta.file (id, base_id, table_id, name, size, mime_type, width, height, sha256, storage_key, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         RETURNING id, base_id, table_id, name, size, mime_type, width, height, storage_key, attached_record_id, form_view_id, created_by, created_at, deleted_at",
    )
    .bind(f.id)
    .bind(f.base_id)
    .bind(f.table_id)
    .bind(&f.name)
    .bind(f.size)
    .bind(&f.mime_type)
    .bind(f.width)
    .bind(f.height)
    .bind(&f.sha256)
    .bind(&key)
    .bind(f.created_by)
    .fetch_one(meta)
    .await;
    match row {
        Ok(r) => {
            File::from_row(&r).map_err(|e| AppError::internal("读文件登记失败").with_source(e))
        }
        Err(e) => Err(db_error(e)),
    }
}

/// 按 id 取（软删了的也算，给清理与下载判定用）。
pub async fn get(meta: &PgPool, id: Uuid) -> Result<File, AppError> {
    let row = sqlx::query(&format!("SELECT {COLS} FROM mt_meta.file WHERE id = $1"))
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("文件"))?;
    File::from_row(&row).map_err(|e| AppError::internal("读文件登记失败").with_source(e))
}

async fn get_tx(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<Option<File>, AppError> {
    let row = sqlx::query_as::<_, File>(&format!("SELECT {COLS} FROM mt_meta.file WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(row)
}

/// 活着的文件（软删了 → 404）。
pub async fn get_live(meta: &PgPool, id: Uuid) -> Result<File, AppError> {
    let f = get(meta, id).await?;
    if f.deleted_at.is_some() {
        return Err(not_found("文件"));
    }
    Ok(f)
}

/// 写记录时附件字段的变化：要挂上的、要摘掉的。
#[derive(Debug, Default)]
pub struct AttachmentDiff {
    pub attach: Vec<Uuid>,
    pub detach: Vec<Uuid>,
}

fn file_error(field_id: Uuid, reason: &str, message: String, file_id: Uuid) -> AppError {
    AppError::new(
        ErrorCode::ValidationFailed,
        format!("data.{field_id}：{message}"),
    )
    .with_details(serde_json::json!({
        "field": format!("data.{field_id}"),
        "reason": reason,
        "fileId": file_id,
    }))
}

/// 写入前检查每个附件字段：不超过 20 个、每个文件属于这张表、没删、没挂在别的记录上（同一条记录里
/// 也不能出现在两个格子里）。通过后把格子里的值换成 file 表里的正本，并算出要挂上 / 摘掉的文件。
/// 表里没有附件字段时一次查询都不发。
pub(crate) async fn resolve_tx(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    schema: &TableSchema,
    record_id: Uuid,
    existing: Option<&Map<String, Value>>,
    keyed: &mut Map<String, Value>,
) -> Result<AttachmentDiff, AppError> {
    let fields: Vec<_> = schema.fields.iter().filter(|f| f.ty.is_file()).collect();
    if fields.is_empty() {
        return Ok(AttachmentDiff::default());
    }
    let ids_of = |data: Option<&Value>| mt_core::file::file_ids(data.unwrap_or(&Value::Null));
    let mut before: Vec<Uuid> = Vec::new();
    let mut after: Vec<(usize, Vec<Uuid>)> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut wanted: Vec<Uuid> = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let b = ids_of(existing.and_then(|e| e.get(&f.key)));
        let a = ids_of(keyed.get(&f.key));
        if a.len() > MAX_FILES_PER_CELL {
            return Err(AppError::new(
                ErrorCode::AttachmentLimitExceeded,
                format!("data.{}：一个单元格最多 {MAX_FILES_PER_CELL} 个附件", f.id),
            )
            .with_details(serde_json::json!({
                "field": format!("data.{}", f.id),
                "limit": MAX_FILES_PER_CELL,
            })));
        }
        for id in &a {
            if !seen.insert(*id) {
                return Err(file_error(
                    f.id,
                    "file_in_use",
                    format!("{}：同一个文件不能同时放在两个格里", f.name),
                    *id,
                ));
            }
        }
        before.extend(b);
        wanted.extend(a.iter().copied());
        after.push((i, a));
    }
    let rows: Vec<File> = if wanted.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as::<_, File>(&format!(
            "SELECT {COLS} FROM mt_meta.file WHERE id = ANY($1)"
        ))
        .bind(&wanted)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?
    };
    let mut diff = AttachmentDiff {
        detach: before
            .iter()
            .filter(|id| !wanted.contains(id))
            .copied()
            .collect(),
        attach: Vec::new(),
    };
    for (i, ids) in after {
        let f = fields[i];
        let mut refs: Vec<Value> = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(r) = rows.iter().find(|r| r.id == id) else {
                return Err(file_error(
                    f.id,
                    "file_unknown",
                    format!("{}：附件不存在，先上传再写进格子", f.name),
                    id,
                ));
            };
            if r.table_id != schema.table_id || r.deleted_at.is_some() {
                return Err(file_error(
                    f.id,
                    "file_unknown",
                    format!("{}：附件不存在或不属于这张表", f.name),
                    id,
                ));
            }
            if r.form_view_id.is_some() {
                return Err(file_error(
                    f.id,
                    "file_in_use",
                    format!("{}：{} 是表单品牌图，不能再放进格子", f.name, r.name),
                    id,
                ));
            }
            if r.attached_record_id.is_some_and(|o| o != record_id) {
                return Err(file_error(
                    f.id,
                    "file_in_use",
                    format!("{}：{} 已经挂在别的记录上", f.name, r.name),
                    id,
                ));
            }
            if r.attached_record_id != Some(record_id) {
                diff.attach.push(id);
            }
            // 正本：名字、大小这些以 file 表为准，客户端只给 id 也行
            refs.push(
                serde_json::to_value(r.to_ref())
                    .map_err(|e| AppError::internal("序列化附件失败").with_source(e))?,
            );
        }
        keyed.insert(
            f.key.clone(),
            if refs.is_empty() {
                Value::Null
            } else {
                Value::Array(refs)
            },
        );
    }
    Ok(diff)
}

/// 写入成功后的簿记：挂上的指向这条记录，摘掉的清空。
pub(crate) async fn apply_tx(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    record_id: Uuid,
    diff: &AttachmentDiff,
) -> Result<(), AppError> {
    if !diff.detach.is_empty() {
        sqlx::query(
            "UPDATE mt_meta.file SET attached_record_id = NULL
             WHERE attached_record_id = $1 AND id = ANY($2)",
        )
        .bind(record_id)
        .bind(&diff.detach)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    if !diff.attach.is_empty() {
        sqlx::query("UPDATE mt_meta.file SET attached_record_id = $1 WHERE id = ANY($2)")
            .bind(record_id)
            .bind(&diff.attach)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// 没人引用的文件软删：上传后超过 older_than 还没挂上，或者挂着的记录已经彻底没了。
/// X2：绑定在表单视图上的品牌图不算「没人引用」——视图进回收站期间也保留（恢复后不用重传）；
/// 视图被彻底删除时外键把 form_view_id 置空，图回到未引用状态照常回收。
pub async fn soft_delete_orphans(
    meta: &PgPool,
    older_than: DateTime<Utc>,
) -> Result<(u64, u64), AppError> {
    let unused = sqlx::query(
        "UPDATE mt_meta.file f SET deleted_at = now()
         WHERE f.deleted_at IS NULL AND f.attached_record_id IS NULL AND f.created_at < $1
           AND (f.form_view_id IS NULL OR NOT EXISTS (
                SELECT 1 FROM mt_meta.view_def v
                WHERE v.id = f.form_view_id AND v.type = 'form'))",
    )
    .bind(older_than)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    let dangling = sqlx::query(
        "UPDATE mt_meta.file f SET deleted_at = now()
         WHERE f.deleted_at IS NULL AND f.attached_record_id IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM mt_data.record r WHERE r.id = f.attached_record_id)",
    )
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    Ok((unused, dangling))
}

/// X2：把表单配置里的 logo / 横幅绑定到这张表单上（在写 view_def 的同一事务里调）。
/// 每个资产要满足：文件存在、没软删、属于这张表、不是记录附件、没绑在别的表单上，
/// 类型 / 体积 / 像素合规。通过后写 form_view_id；这张表单之前绑的、这次不再引用的文件把
/// form_view_id 清掉——旧 URL 从此 404，文件回到未引用状态，宽限期后回收。
pub(crate) async fn bind_form_assets_tx(
    tx: &mut Transaction<'_, sqlx::Postgres>,
    view_id: Uuid,
    table_id: Uuid,
    form: &mt_core::meta::FormConfig,
) -> Result<(), AppError> {
    let slots = [
        ("config.form.logoAssetId", form.logo_asset_id),
        ("config.form.bannerAssetId", form.banner_asset_id),
    ];
    let ids: Vec<Uuid> = slots.iter().filter_map(|(_, a)| *a).collect();
    if !ids.is_empty() {
        // 先把要绑的文件行按 id 顺序锁住：两张表单并发绑同一张图时，后到的要等前一个事务提交，
        // 才能看到它已写上的 form_view_id（否则两边都看见「没人用」）
        sqlx::query("SELECT id FROM mt_meta.file WHERE id = ANY($1) ORDER BY id FOR UPDATE")
            .bind(&ids)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    let mut keep: Vec<Uuid> = Vec::new();
    for (field, asset) in slots.into_iter().filter(|(_, a)| a.is_some()) {
        let asset = asset.expect("已过滤掉空槽位");
        let Some(f) = get_tx(tx, asset).await? else {
            return Err(invalid(field, "品牌图不存在，请先上传"));
        };
        if f.deleted_at.is_some() || f.table_id != table_id {
            return Err(invalid(
                field,
                "品牌图不存在或不属于这张表，请在这张表里重新上传",
            ));
        }
        if f.attached_record_id.is_some() {
            return Err(invalid(field, "记录附件不能当品牌图"));
        }
        if f.form_view_id.is_some_and(|v| v != view_id) {
            return Err(invalid(field, "这张图正被另一个表单使用，请重新上传"));
        }
        if let Some(reason) = brand_image_rejection(&f.mime_type, f.size, f.width, f.height) {
            return Err(invalid(field, reason));
        }
        keep.push(asset);
    }
    sqlx::query(
        "UPDATE mt_meta.file SET form_view_id = NULL
         WHERE form_view_id = $1 AND NOT (id = ANY($2))",
    )
    .bind(view_id)
    .bind(&keep)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    if !keep.is_empty() {
        sqlx::query("UPDATE mt_meta.file SET form_view_id = $1 WHERE id = ANY($2)")
            .bind(view_id)
            .bind(&keep)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// 软删超过 before 的文件：可以物理删了。
pub async fn due_for_purge(
    meta: &PgPool,
    before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<File>, AppError> {
    let rows = sqlx::query(&format!(
        "SELECT {COLS} FROM mt_meta.file
         WHERE deleted_at IS NOT NULL AND deleted_at < $1
         ORDER BY deleted_at LIMIT $2"
    ))
    .bind(before)
    .bind(limit)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    rows.iter()
        .map(File::from_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AppError::internal("读文件登记失败").with_source(e))
}

/// 物理删了文件之后把行也删掉。
pub async fn purge(meta: &PgPool, ids: &[Uuid]) -> Result<u64, AppError> {
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query("DELETE FROM mt_meta.file WHERE id = ANY($1)")
        .bind(ids)
        .execute(meta)
        .await
        .map_err(db_error)?
        .rows_affected())
}

/// 表 / Base 被彻底删除时：下面的文件全部软删（worker 随后物理删）。
pub async fn soft_delete_for_tables(meta: &PgPool, table_ids: &[Uuid]) -> Result<u64, AppError> {
    if table_ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query(
        "UPDATE mt_meta.file SET deleted_at = now()
         WHERE deleted_at IS NULL AND table_id = ANY($1)",
    )
    .bind(table_ids)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected())
}
