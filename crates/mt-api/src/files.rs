//! 附件接口（合同 docs/API-M5.md §3）：POST /tables/{id}/files（multipart 上传，一次一个）、
//! GET /files/{id}（下载 / 在线看）。
//!
//! 上传是流式的：文件边收边写进存储、边算 SHA-256，只把前 64 KB 留在内存里探测类型和尺寸，
//! 所以上限放到 200 MB 也不占内存。写进单元格走平时的写记录接口，校验与簿记在 mt-db 的 files 模块。

use axum::{
    Json,
    body::Body,
    extract::{
        Multipart, State,
        multipart::{MultipartError, MultipartRejection},
    },
    http::{Response, StatusCode, header},
    response::Response as AxumResponse,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::export::disposition;
use mt_core::file::{self, FileRef, SNIFF_BYTES};
use mt_db::files::{self, NewFile};
use tokio::io::{AsyncWriteExt, BufWriter};
use uuid::Uuid;

use crate::{error::ApiError, extract::Id, identity::Ident, scope, state::AppState};

/// 单文件上限（MT_MAX_UPLOAD_BYTES），默认 200 MB。
pub const DEFAULT_MAX_UPLOAD_BYTES: i64 = 200 * 1024 * 1024;

fn too_large(max: i64) -> AppError {
    AppError::new(
        ErrorCode::FileTooLarge,
        format!("单个文件最多 {} MB", max / (1024 * 1024)),
    )
    .with_details(serde_json::json!({ "limit": max }))
}

fn multipart_rejection(e: MultipartRejection, max: i64) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError(too_large(max));
    }
    tracing::warn!(error = %e, "上传的 multipart 读不了");
    ApiError(AppError::new(
        ErrorCode::UnsupportedMediaType,
        "要用 multipart/form-data 上传，文件放在 file 字段",
    ))
}

fn multipart_error(e: MultipartError, max: i64) -> AppError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return too_large(max);
    }
    AppError::internal(format!("上传的文件读不完整：{e}"))
}

/// POST /tables/{id}/files：上传一个文件，回单元格里的那一项（此时还没挂在任何记录上）。
pub async fn upload(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<FileRef>), ApiError> {
    let max = st.max_upload_bytes();
    let mut mp = mp.map_err(|e| multipart_rejection(e, max))?;
    let table = mt_db::tables::get(&st.pools.meta, table_id).await?;
    let mut uploaded: Option<FileRef> = None;
    // 只认第一个 file 字段；一次一个，多个让前端排队传
    while let Some(mut field) = mp.next_field().await.map_err(|e| multipart_error(e, max))? {
        if field.name() != Some("file") || uploaded.is_some() {
            continue;
        }
        let raw_name = field.file_name().map(str::to_string).unwrap_or_default();
        let name = file::clean_file_name(&raw_name);
        if file::is_blocked_extension(&name) {
            return Err(ApiError(
                AppError::new(
                    ErrorCode::FileTypeBlocked,
                    format!("不收这种后缀的文件：{}", name),
                )
                .with_details(serde_json::json!({ "name": name })),
            ));
        }
        let id = Uuid::now_v7();
        let key = files::storage_key(id);
        let mut writer = BufWriter::with_capacity(256 * 1024, st.storage().create(&key).await?);
        let mut digest = file::Digest::default();
        let mut head: Vec<u8> = Vec::new();
        let mut size: i64 = 0;
        let write_err = async {
            while let Some(chunk) = field.chunk().await.map_err(|e| multipart_error(e, max))? {
                size += chunk.len() as i64;
                if size > max {
                    return Err(too_large(max));
                }
                digest.update(&chunk);
                if head.len() < SNIFF_BYTES {
                    let take = (SNIFF_BYTES - head.len()).min(chunk.len());
                    head.extend_from_slice(&chunk[..take]);
                }
                writer
                    .write_all(&chunk)
                    .await
                    .map_err(mt_storage::storage_error)?;
            }
            writer.flush().await.map_err(mt_storage::storage_error)?;
            writer.shutdown().await.map_err(mt_storage::storage_error)?;
            Ok::<(), AppError>(())
        }
        .await;
        if let Err(e) = write_err {
            let _ = st.storage().delete(&key).await;
            return Err(ApiError(e));
        }
        let dims = file::sniff(&head).and_then(|(_, d)| d);
        let mime_type = file::resolve_mime(field.content_type(), &head);
        let row = files::insert(
            &st.pools.meta,
            &NewFile {
                id,
                base_id: table.base_id,
                table_id,
                name,
                size,
                mime_type,
                width: dims.map(|(w, _)| w as i32),
                height: dims.map(|(_, h)| h as i32),
                sha256: digest.finish(),
                created_by: ident.user_id,
            },
        )
        .await;
        let row = match row {
            Ok(r) => r,
            Err(e) => {
                let _ = st.storage().delete(&key).await;
                return Err(ApiError(e));
            }
        };
        uploaded = Some(row.to_ref());
    }
    match uploaded {
        Some(f) => Ok((StatusCode::CREATED, Json(f))),
        None => Err(ApiError(AppError::new(
            ErrorCode::UnsupportedMediaType,
            "要用 multipart/form-data 上传，文件放在 file 字段",
        ))),
    }
}

/// GET /files/{id}：文件内容。图片和 PDF 直接在浏览器里看，其它下载。
pub async fn download(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<AxumResponse, ApiError> {
    let f = files::get_live(&st.pools.meta, id).await?;
    // 表删了（进了回收站）→ 404；按请求人的范围判能不能读这张表
    let sc = scope::for_table(&st, &ident, f.table_id).await?;
    if let Some(rid) = f.attached_record_id {
        let schema = mt_db::tables::load_schema(&st.pools.meta, f.table_id).await?;
        let record =
            mt_db::records::get_in(&st.pools.data, &schema, rid, &sc, st.default_tz()).await?;
        if !schema.fields.iter().any(|field| {
            field.ty.is_file()
                && record.data[field.id.to_string()]
                    .as_array()
                    .is_some_and(|values| values.iter().any(|v| v["id"] == id.to_string()))
        }) {
            return Err(mt_db::error::not_found("附件").into());
        }
    } else if f.created_by != ident.user_id && f.form_view_id.is_none() {
        // X2：表单品牌图对能读这张表的人可见（预览要用）；其它未挂上的文件只有上传者自己能看
        return Err(mt_db::error::not_found("附件").into());
    }
    stream_file(&st, &f, file::is_inline(&f.mime_type)).await
}

pub(crate) async fn stream_file(
    st: &AppState,
    f: &files::File,
    inline: bool,
) -> Result<AxumResponse, ApiError> {
    let reader = st
        .storage()
        .open(&f.storage_key)
        .await?
        .ok_or_else(|| AppError::internal("文件不在存储里"))?;
    let mut res = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(reader)));
    *res.status_mut() = StatusCode::OK;
    let kind = if inline { "inline" } else { "attachment" };
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(&f.mime_type)
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_str(&disposition(kind, &f.name))
            .expect("Content-Disposition 只含 ASCII"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    if let Ok(v) = header::HeaderValue::from_str(&f.size.to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    Ok(res)
}
