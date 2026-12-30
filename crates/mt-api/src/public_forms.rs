//! 公开表单：/public/forms/{token}。**不需要登录**，凭 token 访问；
//! 关闭或过期时 GET 照常返回（界面区分手动停收与过期），submit → 403 FORM_CLOSED。
//! X2：品牌图走 /public/forms/{token}/assets/{slot}/{assetId}——只认活着的表单当前配置里的那个
//! assetId，换图或收回分享后旧 URL 一律 404；匿名返回里只有可展示资源和成功页需要的信息。

use axum::http::header;
use axum::{
    Json,
    body::Body as AxumBody,
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::export::disposition;
use mt_core::history::ActorKind;
use mt_core::meta::{FormConfig, Table, ViewKind};
type AxumResponse = axum::response::Response;
use mt_core::record::PatchRecord;
use mt_core::scope::Scope;
use mt_db::{DEFAULT_ACTOR, capture::WriteCtx, records, tables, views};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{error::ApiError, extract::Body, state::AppState};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFieldPublic {
    field_id: Uuid,
    name: String,
    #[serde(rename = "type")]
    ty: Value,
    options: Value,
    invalidated: bool,
    label: String,
    help: Option<String>,
    required: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCandidateQuery {
    field_id: Uuid,
    source_value: Option<String>,
    q: Option<String>,
    limit: Option<u64>,
    cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableBrief {
    id: Uuid,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormPublic {
    title: String,
    description: Option<String>,
    fields: Vec<FormFieldPublic>,
    success_message: Option<String>,
    submit_another: bool,
    closed: bool,
    expires_at: Option<String>,
    table: TableBrief,
    /// X2：品牌图地址（经表单 token 校验归属）；没配就没有这个键，旧表单的返回一个字节不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    banner_url: Option<String>,
    /// X2：提交成功后的跳转地址；域名已不在允许名单里的不返回（成功页按「无跳转」处理）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    redirect_url: Option<String>,
    /// X2：会不会给填写者发回执邮件（成功页据此显示一句提示）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    receipt: bool,
}

fn gone() -> ApiError {
    ApiError(AppError::new(
        ErrorCode::ResourceNotFound,
        "表单不存在或分享已收回",
    ))
}

fn asset_gone() -> ApiError {
    ApiError(AppError::new(
        ErrorCode::ResourceNotFound,
        "品牌图不存在或已被替换",
    ))
}

/// 品牌图的公开地址：路径里带 assetId，内容不可变。
fn asset_url(token: &str, slot: &str, asset_id: Uuid) -> String {
    format!("/api/v1/public/forms/{token}/assets/{slot}/{asset_id}")
}

/// 按 token 找到表单配置、所在的表，以及这个表单视图的 id（提交时记进变更来源）。
async fn form_of(st: &AppState, token: &str) -> Result<(FormConfig, Table, Uuid), ApiError> {
    let (view, _) = views::public_form_by_token(&st.pools.meta, token)
        .await?
        .ok_or_else(gone)?;
    if view.kind != ViewKind::Form {
        return Err(gone());
    }
    let table = tables::get(&st.pools.meta, view.table_id).await?;
    let form = view
        .config
        .form
        .ok_or_else(|| ApiError(AppError::internal("表单视图缺少 form 配置")))?;
    Ok((form, table, view.id))
}

pub async fn get(
    State(st): State<AppState>,
    Path(token): Path<String>,
) -> Result<Json<FormPublic>, ApiError> {
    Ok(Json(get_form(&st, &token).await?))
}

pub async fn get_form(st: &AppState, token: &str) -> Result<FormPublic, ApiError> {
    let (form, table, _) = form_of(st, token).await?;
    let schema = table.schema();
    let fields = form
        .fields
        .iter()
        .filter_map(|ff| schema.get(ff.field_id))
        .map(|f| FormFieldPublic {
            field_id: f.id,
            name: f.name.clone(),
            ty: serde_json::to_value(f.ty).unwrap_or(Value::Null),
            options: serde_json::to_value(&f.options).unwrap_or(Value::Null),
            invalidated: f.invalidated,
            label: form.label_for(f).to_string(),
            help: form.help_for(f).map(str::to_string),
            required: form.required_for(f),
        })
        .collect();
    Ok(FormPublic {
        title: form.title.clone(),
        description: form.description.clone(),
        fields,
        success_message: form.success_message.clone(),
        submit_another: form.submit_another,
        // 保留手动关闭状态；前端用 expiresAt 显示「已过期」或「已停收」。
        closed: form.closed,
        expires_at: form.expires_at.clone(),
        table: TableBrief {
            id: table.id,
            name: table.name.clone(),
        },
        logo_url: form.logo_asset_id.map(|id| asset_url(token, "logo", id)),
        banner_url: form
            .banner_asset_id
            .map(|id| asset_url(token, "banner", id)),
        redirect_url: form
            .redirect_url
            .as_deref()
            .filter(|u| FormConfig::redirect_allowed(u, &st.form_redirect_hosts()))
            .map(str::to_string),
        receipt: form.receipt_email_field_id.is_some(),
    })
}

#[derive(Deserialize)]
pub struct AssetPath {
    /// 路径参数名就是字段名（snake_case），不走 camelCase。
    token: String,
    slot: String,
    asset_id: Uuid,
}

/// GET /public/forms/{token}/assets/{slot}/{asset_id}：表单品牌图（X2）。
/// 四道闸：表单 token 有效且是表单视图；assetId 必须正是当前配置里这个槽位的那一张
/// （换图后旧 URL 404）；文件没软删、属于这张表、仍绑在这张表单上；类型只能是品牌图允许的图片。
/// 记录附件绑不上，所以永远不经这条路径暴露。
pub async fn asset(
    State(st): State<AppState>,
    Path(p): Path<AssetPath>,
) -> Result<AxumResponse, ApiError> {
    let (form, table, view_id) = form_of(&st, &p.token).await?;
    let expected = match p.slot.as_str() {
        "logo" => form.logo_asset_id,
        "banner" => form.banner_asset_id,
        _ => None,
    };
    let Some(asset_id) = expected.filter(|id| *id == p.asset_id) else {
        return Err(asset_gone());
    };
    let f = mt_db::files::get(&st.pools.meta, asset_id)
        .await
        .map_err(|_| asset_gone())?;
    if f.deleted_at.is_some()
        || f.table_id != table.id
        || f.form_view_id != Some(view_id)
        || mt_core::file::brand_image_rejection(&f.mime_type, f.size, f.width, f.height).is_some()
    {
        return Err(asset_gone());
    }
    let reader = st
        .storage()
        .open(&f.storage_key)
        .await?
        .ok_or_else(|| AppError::internal("文件不在存储里"))?;
    let mut res = Response::new(AxumBody::from_stream(tokio_util::io::ReaderStream::new(
        reader,
    )));
    *res.status_mut() = StatusCode::OK;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(&f.mime_type)
            .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_str(&disposition("inline", &f.name))
            .expect("Content-Disposition 只含 ASCII"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    // URL 里带 assetId，同一地址内容不会变：共享缓存可以放一小时；换图后地址就变了
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=3600"),
    );
    if let Ok(v) = header::HeaderValue::from_str(&f.size.to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    Ok(res)
}

/// GET /public/forms/{token}/link-candidates：只开放该表单中已配置的关联字段候选。
/// 填写者能看到目标记录的主字段文本，这是公开表单字段配置的明确效果。
pub async fn link_candidates(
    State(st): State<AppState>,
    Path(token): Path<String>,
    Query(p): Query<LinkCandidateQuery>,
) -> Result<Json<Value>, ApiError> {
    let (form, table, _) = form_of(&st, &token).await?;
    if !form.is_open(mt_core::time::now_ms()) {
        return Err(ApiError(AppError::new(ErrorCode::FormClosed, "表单已停收")));
    }
    if form.field(p.field_id).is_none() {
        return Err(ApiError(
            AppError::new(ErrorCode::ValidationFailed, "字段不在这张公开表单里")
                .with_details(json!({ "field": "fieldId" })),
        ));
    }
    let schema = table.schema();
    let field = schema.get(p.field_id).ok_or_else(gone)?;
    let Some((target_table, _, _)) = field.link_options() else {
        return Err(ApiError(
            AppError::new(ErrorCode::ValidationFailed, "字段不是关联字段")
                .with_details(json!({ "field": "fieldId" })),
        ));
    };
    let limit = p.limit.unwrap_or(10);
    if limit == 0 || limit > 50 {
        return Err(ApiError(
            AppError::new(ErrorCode::ValidationFailed, "limit：取值 1..=50")
                .with_details(json!({ "field": "limit" })),
        ));
    }
    let target = tables::load_schema(&st.pools.meta, target_table).await?;
    let source_allowed = match &field.options {
        mt_core::field::FieldOptions::Link {
            filter: Some(raw), ..
        } => {
            let rule: mt_core::field::LinkFilter = serde_json::from_value(raw.clone())
                .map_err(|_| ApiError(mt_core::field::invalid("options.filter", "筛选配置无效")))?;
            form.field(rule.source_field_id).is_some()
        }
        _ => true,
    };
    let out = mt_db::links::filtered_candidates(
        &st.pools.data,
        &target,
        &Scope::all(),
        field,
        if source_allowed {
            p.source_value.as_deref()
        } else {
            None
        },
        p.q.as_deref().unwrap_or(""),
        limit,
        p.cursor.as_deref(),
        st.default_tz(),
    )
    .await?;
    Ok(Json(json!({
        "items": out.items.iter().map(|(id, primary)| json!({ "id": id, "primary": primary })).collect::<Vec<_>>(),
        "nextCursor": out.next_cursor,
    })))
}

fn is_blank(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::Object(_)) => true,
        Some(_) => false,
    }
}

/// 提交：只写表单里列出的字段，其它键忽略。
pub async fn submit(
    State(st): State<AppState>,
    Path(token): Path<String>,
    Body(body): Body<PatchRecord>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (form, table, view_id) = form_of(&st, &token).await?;
    if !form.is_open(mt_core::time::now_ms()) {
        return Err(ApiError(AppError::new(ErrorCode::FormClosed, "表单已停收")));
    }
    let schema = table.schema();
    let mut data = Map::new();
    let src = body
        .data
        .as_object()
        .ok_or_else(|| mt_core::field::invalid("data", "必须是对象"))?;
    for (k, v) in src {
        if let Some(f) = schema.get_str(k)
            && form.field(f.id).is_some()
        {
            data.insert(k.clone(), v.clone());
        }
    }
    // 表单层的必填可以比字段更严
    let missing: Vec<String> = form
        .fields
        .iter()
        .filter_map(|ff| {
            let f = schema.get(ff.field_id)?;
            // 和 normalize_write 一样，仅缺省时使用默认值。显式空值会清空默认值。
            let blank = is_blank(data.get(&f.id.to_string()).or(f.default_value.as_ref()));
            (form.required_for(f) && blank).then(|| f.id.to_string())
        })
        .collect();
    if !missing.is_empty() {
        let first = missing[0].clone();
        return Err(ApiError(
            AppError::new(ErrorCode::RequiredNullValues, "有必填字段没填")
                .with_details(json!({ "fieldIds": missing, "field": first })),
        ));
    }
    // 公开表单是「谁」：匿名访客，以 public_form 身份记入历史；来源带上表单视图，
    // 以后做「表单提交」触发器时能分辨。
    let ctx = WriteCtx::from(DEFAULT_ACTOR.as_kind(ActorKind::PublicForm))
        .with_source(json!({ "formViewId": view_id }));
    // 提交也是一次请求（匿名访客，没有成员身份）：派生值按空间默认时区算，与表单主人随后读到的一致
    let rec = records::insert_tz(
        &st.pools.data,
        &schema,
        ctx,
        Value::Object(data),
        st.default_tz(),
    )
    .await?;
    // X2：访客回执——一次成功提交最多一封（记录 ID + 用途去重）；入队失败或超过限频都不影响提交本身
    if let Some(field_id) = form.receipt_email_field_id {
        let receipt = mt_db::form_receipts::NewReceipt {
            record_id: rec.id,
            table_id: table.id,
            field_id,
            view_id,
            base_id: table.base_id,
        };
        match mt_db::form_receipts::enqueue(&st.pools.meta, &receipt).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(%view_id, record_id = %rec.id, "表单回执重复或超过限频，不入队")
            }
            Err(e) => tracing::warn!(error = %e, "表单回执入队失败"),
        }
    }
    // 表单的主人（以及表单里点名通知的成员）要知道来新提交了（合同 API-M4 §6.2）；发不出去不影响提交本身
    if let Err(e) = mt_db::comments::notify_form_submitted(
        &st.pools.meta,
        view_id,
        rec.id,
        &form.notify_member_ids,
    )
    .await
    {
        tracing::warn!(error = %e, "表单提交通知发不出去");
    }
    Ok((StatusCode::CREATED, Json(json!({ "recordId": rec.id }))))
}
