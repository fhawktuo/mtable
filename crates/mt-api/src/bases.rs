//! /bases：库的增删改查。

use axum::{Json, extract::State, http::StatusCode};
use mt_core::meta::{Base, CreateBase, PatchBase};
use mt_db::{bases, tables};
use serde_json::{Value, json};

use crate::identity::Ident;
use crate::live::meta_changed;
use mt_core::live::Entity;

use crate::{
    error::ApiError,
    extract::{Body, Id},
    state::AppState,
};

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
) -> Result<Json<Value>, ApiError> {
    let items = bases::list(&st.pools.meta, ident.actor().workspace_id).await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(input): Body<CreateBase>,
) -> Result<(StatusCode, Json<Base>), ApiError> {
    let base = bases::create(
        &st.pools.meta,
        ident.actor().workspace_id,
        ident.user_id,
        input,
    )
    .await?;
    meta_changed(&st, &ident, Entity::Base, "create", base.id).await;
    Ok((StatusCode::CREATED, Json(base)))
}

/// 一个库 + 它下面的全部表与仪表盘（进 Base 首页一次拿全）。
pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let base = bases::get(&st.pools.meta, id).await?;
    let sc = crate::scope::for_base(&st, &ident, id).await?;
    let items = tables::list_by_base(&st.pools.meta, id)
        .await?
        .into_iter()
        .map(|t| crate::tables::visible(t, &sc, ident.effective_role()))
        .collect::<Vec<_>>();
    let dashes = mt_db::dashboards::list(&st.pools.meta, id).await?;
    Ok(json!({ "base": base, "tables": items, "dashboards": dashes }).into())
}

pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchBase>,
) -> Result<Json<Base>, ApiError> {
    let updated = bases::patch(&st.pools.meta, id, input).await?;
    meta_changed(&st, &ident, Entity::Base, "update", updated.id).await;
    Ok(Json(updated))
}

/// 连同下面的表、字段、视图、仪表盘一起软删除。
pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    bases::delete_by(&st.pools.meta, id, Some(ident.user_id)).await?;
    meta_changed(&st, &ident, Entity::Base, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn archive(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    crate::settings::owner_only(&me)?;
    let sc = crate::scope::for_base(&st, &me, id).await?;
    if !sc.is_all() {
        return Err(
            mt_core::AppError::new(mt_core::ErrorCode::Forbidden, "需要完整数据权限").into(),
        );
    }
    sc.check_export()?;
    for s in sc.tables.values() {
        s.check_export()?;
    }
    let storage = st.storage.current();
    let file =
        mt_db::archive::export_with_storage(&st.pools.meta, id, me.actor(), Some(storage.as_ref()))
            .await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(file),
    ))
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Restore {
    archive: Value,
    name: String,
    #[serde(default)]
    commit: bool,
    #[serde(default)]
    member_map: std::collections::BTreeMap<uuid::Uuid, Option<uuid::Uuid>>,
}
pub async fn restore(
    State(st): State<AppState>,
    Ident(me): Ident,
    Body(input): Body<Restore>,
) -> Result<Json<Value>, ApiError> {
    crate::settings::owner_only(&me)?;
    let storage = st.storage.current();
    let result = mt_db::archive::restore_with_assets(
        &st.pools.meta,
        me.actor(),
        input.archive,
        &input.name,
        input.commit,
        &input.member_map,
        Some(storage.as_ref()),
    )
    .await?;
    if let Ok(id) = serde_json::from_value(result["baseId"].clone()) {
        meta_changed(&st, &me, Entity::Base, "create", id).await;
    }
    Ok(Json(result))
}
