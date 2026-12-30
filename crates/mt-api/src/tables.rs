//! /bases/{id}/tables、/tables/{id}、/tables/{id}/fields、/fields/{id}。

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use mt_core::field::FieldDef;
use mt_core::meta::{CreateTable, PatchTable, Table};
use mt_db::{bases, tables};
use serde_json::{Value, json};
use uuid::Uuid;

use mt_core::error::{AppError, ErrorCode};

use crate::live::meta_changed;
use crate::{
    error::ApiError,
    extract::{Body, Id},
    identity::Ident,
    scope,
    state::AppState,
};
use mt_core::live::Entity;

pub(crate) fn visible(
    mut t: Table,
    sc: &mt_core::scope::Scope,
    role: Option<mt_core::role::Role>,
) -> Value {
    let sc = sc.table(t.id);
    let schema = sc.visible_schema(&t.schema());
    t.fields = schema.fields.clone();
    t.views.retain(|view| {
        view.visible_roles.as_ref().is_none_or(|allowed| {
            role.is_some_and(|role| role >= mt_core::role::Role::Admin || allowed.contains(&role))
        })
    });
    if !sc.is_all() {
        for view in &mut t.views {
            view.share_token = None;
            view.config = view.config.clone().normalize(view.kind, &schema);
        }
    }
    let mut result = json!(t);
    if sc.deny_import {
        result["allowImport"] = json!(false);
    }
    if sc.deny_export {
        result["allowExport"] = json!(false);
    }
    if !sc.is_all() {
        result["restricted"] = json!(true);
        if let Some(fields) = result["fields"].as_array_mut() {
            for field in fields {
                if field["id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .is_some_and(|id| sc.freezes(id))
                {
                    field["readOnly"] = json!(true);
                }
            }
        }
    }
    result
}

pub async fn list_by_base(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
) -> Result<Json<Value>, ApiError> {
    bases::get(&st.pools.meta, base_id).await?;
    let sc = scope::for_base(&st, &ident, base_id).await?;
    let items: Vec<_> = tables::list_by_base(&st.pools.meta, base_id)
        .await?
        .into_iter()
        .map(|t| visible(t, &sc, ident.effective_role()))
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// 建表：同时建好主字段和一个默认网格视图。
pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
    Body(input): Body<CreateTable>,
) -> Result<(StatusCode, Json<Table>), ApiError> {
    let table =
        tables::create(&st.pools.meta, &st.pools.ddl, base_id, ident.user_id, input).await?;
    meta_changed(&st, &ident, Entity::Table, "create", table.id).await;
    Ok((StatusCode::CREATED, Json(table)))
}

pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let t = tables::get(&st.pools.meta, id).await?;
    let sc = scope::for_table(&st, &ident, id).await?;
    Ok(Json(visible(t, &sc, ident.effective_role())))
}

pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchTable>,
) -> Result<Json<Value>, ApiError> {
    let updated = tables::patch(&st.pools.meta, id, input).await?;
    meta_changed(&st, &ident, Entity::Table, "update", updated.id).await;
    let sc = scope::for_table(&st, &ident, id).await?;
    Ok(Json(visible(updated, &sc, ident.effective_role())))
}

/// 连同记录、视图一起软删除。
pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    tables::delete_by(&st.pools.meta, id, Some(ident.user_id)).await?;
    meta_changed(&st, &ident, Entity::Table, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 加字段，排在最后。
pub async fn add_field(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Body(input): Body<mt_core::field::FieldInput>,
) -> Result<(StatusCode, Json<FieldDef>), ApiError> {
    let field = tables::add_field(&st.pools.meta, table_id, ident.user_id, input).await?;
    meta_changed(&st, &ident, Entity::Field, "create", field.id).await;
    Ok((StatusCode::CREATED, Json(field)))
}

/// 改字段。M1 不支持改类型（传了 `type` → 400）。
pub async fn patch_field(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<mt_core::field::FieldInput>,
) -> Result<Json<FieldDef>, ApiError> {
    let updated = tables::patch_field(&st.pools.data, id, input, ident.actor()).await?;
    meta_changed(&st, &ident, Entity::Field, "update", updated.id).await;
    Ok(Json(updated))
}

/// 主字段不能删（409 DISPLAY_FIELD_IN_USE）；其余字段连同记录里的值一起删。
pub async fn delete_field(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    tables::delete_field_by(&st.pools.data, id, Some(ident.user_id)).await?;
    meta_changed(&st, &ident, Entity::Field, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// picker 的查询串参数（合同 API-M7 §1.4）。limit 默认 10、最大 50。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCandidateQuery {
    link_field_id: Uuid,
    source_value: Option<String>,
    q: Option<String>,
    limit: Option<u64>,
    cursor: Option<String>,
}

fn invalid(name: &str, reason: impl std::fmt::Display) -> crate::error::ApiError {
    crate::error::ApiError(
        AppError::new(ErrorCode::ValidationFailed, format!("{name}：{reason}"))
            .with_details(serde_json::json!({ "field": name })),
    )
}

#[derive(serde::Deserialize)]
pub struct RecordLabelsRequest {
    ids: Vec<Uuid>,
}

/// POST /tables/{id}/record-labels：只读取指定记录的主字段文本。
pub async fn record_labels(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Body(input): Body<RecordLabelsRequest>,
) -> Result<Json<Value>, ApiError> {
    if input.ids.len() > 1000 {
        return Err(invalid("ids", "最多 1000 条"));
    }
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let labels =
        mt_db::links::record_labels(&st.pools.data, &schema, &sc, &input.ids, st.default_tz())
            .await?;
    Ok(Json(
        json!({ "items": labels.into_iter().map(|(id, primary)|
        json!({ "id": id, "primary": primary })).collect::<Vec<_>>() }),
    ))
}

/// GET /tables/{id}/link-candidates：为 {id} 表的某个 link 字段挑目标表的记录。
/// linkFieldId 必须是这张表里的 link 字段；权限按目标表的读范围合并（行级过滤照常）。
pub async fn link_candidates(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Query(p): Query<LinkCandidateQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let schema = scope::for_table(&st, &ident, table_id)
        .await?
        .visible_schema(&schema);
    let field = schema
        .fields
        .iter()
        .find(|f| f.id == p.link_field_id)
        .ok_or_else(|| invalid("linkFieldId", "不是这张表的字段"))?;
    let Some((target_table, _, _)) = field.link_options() else {
        return Err(invalid("linkFieldId", "不是关联字段"));
    };
    let limit = p.limit.unwrap_or(10);
    if limit == 0 || limit > 50 {
        return Err(invalid("limit", "取值 1..=50"));
    }
    let target = tables::load_schema(&st.pools.meta, target_table).await?;
    let sc = scope::for_table(&st, &ident, target_table).await?;
    let out = mt_db::links::filtered_candidates(
        &st.pools.data,
        &target,
        &sc,
        field,
        p.source_value.as_deref(),
        p.q.as_deref().unwrap_or(""),
        limit,
        p.cursor.as_deref(),
        st.default_tz(),
    )
    .await?;
    Ok(Json(serde_json::json!({
        "items": out
            .items
            .iter()
            .map(|(id, primary)| serde_json::json!({ "id": id, "primary": primary }))
            .collect::<Vec<_>>(),
        "nextCursor": out.next_cursor,
    })))
}
