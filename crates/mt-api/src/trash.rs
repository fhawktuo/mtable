//! 回收站接口（合同 API-M5 §4）：列表、恢复、彻底删除。
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use mt_core::error::AppError;
use mt_core::field::invalid;
use mt_core::history::parse_limit;
use mt_core::trash::{MAX_TRASH_LIMIT, Restored, TrashKind, TrashQuery};
use mt_db::trash::TrashList;
use uuid::Uuid;

use crate::error::ApiError;
use crate::extract::Params;
use crate::identity::Ident;
use crate::state::AppState;

fn unknown(p: &std::collections::HashMap<String, String>) -> Result<(), AppError> {
    for key in p.keys() {
        if !matches!(key.as_str(), "baseId" | "kind" | "limit" | "cursor") {
            return Err(invalid(key, "不认识的查询参数"));
        }
    }
    Ok(())
}

/// `GET /trash?baseId=&kind=&limit=&cursor=`（viewer）：不带 baseId 是工作台的回收站。
pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Params(p): Params,
) -> Result<Json<TrashList>, ApiError> {
    unknown(&p)?;
    let _ = &ident;
    let base_id = match p.get("baseId") {
        None => None,
        Some(raw) if raw.is_empty() => None,
        Some(raw) => Some(parse_id("baseId", raw)?),
    };
    let kind = match p.get("kind") {
        None => None,
        Some(raw) if raw.is_empty() => None,
        Some(raw) => Some(TrashKind::parse(raw).ok_or_else(|| invalid("kind", "不认识的类型"))?),
    };
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        50,
        MAX_TRASH_LIMIT,
        "limit",
    )?;
    let q = TrashQuery {
        base_id,
        kind,
        limit: Some(limit),
        cursor: p.get("cursor").cloned(),
    };
    // Base 自己在回收站里 → 404（和别的一致）
    if let Some(base_id) = base_id {
        mt_db::bases::get(&st.pools.meta, base_id).await?;
    }
    let list = mt_db::trash::list(&st.pools, &q, st.trash_limits().retention_days).await?;
    Ok(Json(list))
}

fn parse_id(field: &str, raw: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(raw).map_err(|_| invalid(field, "不是合法的 id"))
}

fn parse_path(kind: String, id: String) -> Result<(TrashKind, Uuid), AppError> {
    let kind = TrashKind::parse(&kind).ok_or_else(|| invalid("kind", "不认识的类型"))?;
    let id = parse_id("id", &id)?;
    Ok((kind, id))
}

/// `POST /trash/{kind}/{id}/restore`（editor）→ 200
pub async fn restore(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Path((kind, id)): Path<(String, String)>,
) -> Result<Json<Restored>, ApiError> {
    let (kind, id) = parse_path(kind, id)?;
    let restored = mt_db::trash::restore(&st.pools, kind, id, ident.user_id).await?;
    Ok(Json(restored))
}

/// `DELETE /trash/{kind}/{id}`（admin，只认会话）→ 204：只能对已经在回收站里的东西做。
pub async fn purge(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Path((kind, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (kind, id) = parse_path(kind, id)?;
    mt_db::trash::purge(&st.pools, st.storage().as_ref(), kind, id).await?;
    tracing::info!(kind = kind.as_str(), %id, by = %ident.user_id, "回收站：彻底删除");
    Ok(StatusCode::NO_CONTENT)
}
