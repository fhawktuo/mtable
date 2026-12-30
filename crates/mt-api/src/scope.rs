//! 请求的行列授权。单表按有效角色加载，多表读取先收集各表范围。
use crate::{
    error::ApiError,
    extract::{Body, Id},
    identity::{Ident, Identity},
    state::AppState,
};
use axum::{Json, extract::State};
use mt_core::{
    AppError, ErrorCode,
    role::Role,
    scope::{Scope, ScopeKey},
};
use mt_db::{
    DEFAULT_WORKSPACE_ID,
    permissions::{self, Policy},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn denied() -> AppError {
    AppError::new(ErrorCode::Forbidden, "当前权限不允许此操作")
}

pub async fn for_base(st: &AppState, ident: &Identity, base_id: Uuid) -> Result<Scope, ApiError> {
    let role = ident.effective_role().ok_or_else(denied)?;
    let mut sc = Scope {
        user_id: Some(ident.user_id),
        role: Some(role),
        ..Scope::all()
    };
    if let Some(policy) = &st.policy {
        sc = policy(&ScopeKey {
            workspace_id: DEFAULT_WORKSPACE_ID,
            user_id: ident.user_id,
            role: Some(role),
            base_id,
            table_id: None,
        });
        sc.user_id = Some(ident.user_id);
    } else if role != Role::Owner {
        let rules = permissions::list(&st.pools.meta, base_id, Some(role)).await?;
        if !rules.is_empty() {
            let tables = mt_db::tables::list_by_base(&st.pools.meta, base_id).await?;
            for t in &tables {
                sc.tables.insert(
                    t.id,
                    Scope {
                        user_id: Some(ident.user_id),
                        role: Some(role),
                        ..Scope::all()
                    },
                );
            }
            for rule in rules {
                let t = tables
                    .iter()
                    .find(|t| t.id == rule.table_id)
                    .ok_or_else(denied)?;
                let mut scope = rule.scope(ident.user_id, &t.schema())?;
                scope.role = Some(role);
                sc.tables.insert(t.id, scope);
            }
        }
    }
    Ok(sc)
}

pub async fn for_table(st: &AppState, ident: &Identity, table_id: Uuid) -> Result<Scope, ApiError> {
    if let Some(policy) = &st.policy {
        let base_id = mt_db::tables::base_of(&st.pools.meta, table_id).await?;
        let mut sc = policy(&ScopeKey {
            workspace_id: DEFAULT_WORKSPACE_ID,
            user_id: ident.user_id,
            role: ident.effective_role(),
            base_id,
            table_id: Some(table_id),
        });
        sc.user_id = Some(ident.user_id);
        return Ok(sc);
    }
    Ok(permissions::for_table(
        &st.pools.meta,
        ident.user_id,
        ident.effective_role().ok_or_else(denied)?,
        table_id,
    )
    .await?)
}

pub async fn for_record(st: &AppState, ident: &Identity, id: Uuid) -> Result<Scope, ApiError> {
    let table_id = mt_db::records::table_of(&st.pools.meta, id).await?;
    for_table(st, ident, table_id).await
}

pub async fn list(State(st): State<AppState>, Id(base): Id) -> Result<Json<Value>, ApiError> {
    mt_db::bases::get(&st.pools.meta, base).await?;
    Ok(Json(
        json!({"items":permissions::list(&st.pools.meta,base,None).await?}),
    ))
}
pub async fn save(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base): Id,
    Body(input): Body<Policy>,
) -> Result<Json<Policy>, ApiError> {
    if input.role >= ident.effective_role().ok_or_else(denied)? {
        return Err(denied().into());
    }
    mt_db::bases::get(&st.pools.meta, base).await?;
    let saved = permissions::save(&st.pools.meta, base, ident.user_id, input).await?;
    crate::live::meta_changed(
        &st,
        &ident,
        mt_core::live::Entity::Table,
        "update",
        saved.table_id,
    )
    .await;
    Ok(Json(saved))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preview {
    policy: Policy,
    user_id: Uuid,
}
pub async fn preview(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base): Id,
    Body(input): Body<Preview>,
) -> Result<Json<Value>, ApiError> {
    let role = mt_db::members::member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, input.user_id)
        .await?
        .ok_or_else(denied)?
        .role;
    if role != input.policy.role || role >= ident.effective_role().ok_or_else(denied)? {
        return Err(denied().into());
    }
    let table = mt_db::tables::get(&st.pools.meta, input.policy.table_id).await?;
    if table.base_id != base {
        return Err(denied().into());
    }
    let schema = table.schema();
    let sc = input.policy.scope(input.user_id, &schema)?;
    let q = serde_json::from_value(json!({"limit":1})).expect("valid query");
    let result = mt_db::records::search_in(
        &st.pools.data,
        &schema,
        &q,
        None,
        vec![],
        st.default_tz(),
        &sc,
    )
    .await?;
    Ok(Json(json!({"count":result.total})))
}

#[derive(serde::Deserialize)]
pub struct Candidates {
    q: Option<String>,
    ids: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}
pub async fn candidates(
    State(st): State<AppState>,
    axum::extract::Query(p): axum::extract::Query<Candidates>,
) -> Result<Json<Value>, ApiError> {
    let q = p.q.unwrap_or_default().trim().to_lowercase();
    let ids = p
        .ids
        .map(|s| {
            s.split(',')
                .map(Uuid::parse_str)
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()
        .map_err(|_| mt_core::field::invalid("ids", "成员 ID 不合法"))?;
    if ids.as_ref().is_some_and(|ids| ids.len() > 100) {
        return Err(mt_core::field::invalid("ids", "一次最多查询 100 个成员").into());
    }
    let offset = i64::try_from(p.offset.unwrap_or_default())
        .map_err(|_| mt_core::field::invalid("offset", "分页位置过大"))?;
    let limit = p.limit.unwrap_or(30).clamp(1, 100);
    let mut items = mt_db::members::candidates(
        &st.pools.meta,
        DEFAULT_WORKSPACE_ID,
        &q,
        ids,
        offset,
        (limit + 1) as i64,
    )
    .await?
    .into_iter()
    .map(|(id, name)| json!({"id":id,"name":name}))
    .collect::<Vec<_>>();
    let more = items.len() > limit;
    items.truncate(limit);
    Ok(Json(json!({"items":items,"more":more})))
}

/// 在身份门之后检查会越过单行作用域的管理入口。按路由模板区分配置和记录数据。
pub async fn check_management(
    st: &AppState,
    role: Role,
    req: &mut axum::extract::Request,
) -> Result<(), AppError> {
    use axum::{
        RequestExt,
        extract::{MatchedPath, Path},
    };
    use std::collections::HashMap;
    if role == Role::Owner {
        return Ok(());
    }
    let Some(route) = req.extensions().get::<MatchedPath>() else {
        return Ok(());
    };
    let route = route
        .as_str()
        .trim_start_matches("/api/v1")
        .trim_start_matches('/');
    let mut parts = route.split('/');
    let kind = parts.next().unwrap_or("");
    let sub = parts.nth(1);
    let write = req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD;
    if kind == "trash" || route == "audit/logs" {
        return permissions::require_full(&st.pools.meta, role, None).await;
    }
    let Some(target) = permissions::management_target(kind, sub, write) else {
        return Ok(());
    };
    let Ok(Path(params)) = req.extract_parts::<Path<HashMap<String, String>>>().await else {
        return Err(denied());
    };
    let Some(id) = params.get("id").and_then(|s| Uuid::parse_str(s).ok()) else {
        return Ok(());
    };
    target.check(&st.pools.meta, role, id).await
}
