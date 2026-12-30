//! 评论与关注记录（合同 docs/API-M4.md §5、§6.1）。
//!
//! 看不见的记录 / 单元格和不存在的一个待遇：404（取记录走权限范围）。写完发 comments.changed，
//! 让打开着这条记录的人重取评论、网格重算角标。

use axum::{Json, extract::State, http::StatusCode};
use mt_core::scope::Scope;
use mt_core::{
    field::invalid,
    history::{Cursor, parse_limit},
    live::Signal,
    record::Record,
    role::Role,
};
use mt_db::{
    comments::{self, Comment, NewComment, Thread, WatchStatus},
    records, tables,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body, Id, LastText, Params},
    identity::Ident,
    scope,
    state::AppState,
};

/// 表上讨论的一页默认 / 最多多少条
const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Threads {
    pub threads: Vec<Thread>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPage {
    pub threads: Vec<Thread>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marks {
    pub marks: Vec<comments::Mark>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentIn {
    #[serde(default)]
    pub field_id: Option<Uuid>,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    pub body: String,
    #[serde(default)]
    pub mention_user_ids: Vec<Uuid>,
}

#[derive(Deserialize)]
pub struct PatchIn {
    pub body: String,
}

/// 记录存在、表还在，而且「我」看得见它（权限范围的行级条件）；否则 404。
/// 返回 (schema, record, scope)。
async fn visible_record(
    st: &AppState,
    ident: &crate::identity::Identity,
    record_id: Uuid,
) -> Result<(mt_core::record::TableSchema, Record, Scope), ApiError> {
    let table_id = records::table_of(&st.pools.meta, record_id).await?;
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(st, ident, table_id).await?;
    let record = records::get_in(&st.pools.data, &schema, record_id, &sc, st.default_tz()).await?;
    Ok((schema, record, sc))
}

/// 一条评论所在记录的权限范围 + 这条评论（记录看不见 → 404）。
async fn visible_comment(
    st: &AppState,
    ident: &crate::identity::Identity,
    id: Uuid,
) -> Result<(Comment, Scope), ApiError> {
    let Some((table_id, record_id)) = comments::locate(&st.pools.meta, id).await? else {
        return Err(mt_db::error::not_found("评论").into());
    };
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(st, ident, table_id).await?;
    records::get_in(&st.pools.data, &schema, record_id, &sc, st.default_tz()).await?;
    let c = comments::get(&st.pools.meta, id).await?;
    if sc.hides(c.field_id.unwrap_or(Uuid::nil())) {
        return Err(mt_db::error::not_found("评论").into());
    }
    Ok((c, sc))
}

async fn signal(st: &AppState, c: &Comment, op: &str) {
    mt_db::live::notify(
        &st.pools.meta,
        &Signal::Comments {
            table_id: c.table_id,
            record_id: c.record_id,
            comment_id: c.id,
            op: op.to_string(),
        },
    )
    .await;
}

fn role_of(ident: &crate::identity::Identity) -> Role {
    ident.effective_role().unwrap_or(Role::Viewer)
}

/// 这条记录的全部讨论（旧的在前）。
pub async fn record_comments(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
) -> Result<Json<Threads>, ApiError> {
    let (_, _, sc) = visible_record(&st, &ident, record_id).await?;
    let mut threads = comments::list_threads(&st.pools.meta, record_id).await?;
    threads.retain(|t| !t.root.field_id.is_some_and(|id| sc.hides(id)));
    Ok(Json(Threads { threads }))
}

/// 新评论 / 回复 → 201。被 @ 的人、被回复的人立刻收通知。
pub async fn create_comment(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
    Body(body): Body<CommentIn>,
) -> Result<(StatusCode, Json<Comment>), ApiError> {
    let (schema, record, sc) = visible_record(&st, &ident, record_id).await?;
    if body.field_id.is_some_and(|f| sc.hides(f)) {
        return Err(invalid("fieldId", "字段不在这张表里").into());
    }
    let (comment, notice) = comments::create(
        &st.pools.meta,
        &schema,
        ident.user_id,
        NewComment {
            record_id,
            field_id: body.field_id,
            parent_id: body.parent_id,
            body: body.body,
            mention_user_ids: body.mention_user_ids,
        },
    )
    .await?;
    let base_id = tables::base_of(&st.pools.meta, schema.table_id).await?;
    comments::notify_mentions(
        &st.pools.meta,
        base_id,
        &comment,
        &notice,
        &comments::record_title(&schema, &record),
    )
    .await?;
    signal(&st, &comment, "create").await;
    Ok((StatusCode::CREATED, Json(comment)))
}

/// 这张表的讨论，新的在前；`state=open`（默认）只看还没解决的。
pub async fn table_comments(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Params(p): Params,
) -> Result<Json<ThreadPage>, ApiError> {
    let schema = tables::get(&st.pools.meta, table_id).await?.schema();
    let sc = scope::for_table(&st, &ident, table_id).await?;
    for k in p.keys() {
        if !matches!(k.as_str(), "state" | "limit" | "cursor") {
            return Err(invalid(k, "不认识的查询参数").into());
        }
    }
    let state = p.get("state").map(String::as_str).unwrap_or("open");
    let open_only = match state {
        "open" => true,
        "all" => false,
        _ => return Err(invalid("state", "只能是 open 或 all").into()),
    };
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        DEFAULT_LIMIT,
        MAX_LIMIT,
        "limit",
    )?;
    let cursor = match p.get("cursor").filter(|s| !s.is_empty()) {
        Some(raw) => Some(Cursor::decode(raw)?),
        None => None,
    };
    let (threads, next_cursor) = comments::table_threads(
        &st.pools.meta,
        &schema,
        &sc,
        st.default_tz(),
        open_only,
        limit,
        cursor,
    )
    .await?;
    Ok(Json(ThreadPage {
        threads,
        next_cursor: next_cursor.map(|c| c.encode()),
    }))
}

/// 网格角标用：表上还没解决的讨论，按记录 / 单元格计数。
pub async fn comment_marks(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
) -> Result<Json<Marks>, ApiError> {
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let mut marks = comments::comment_marks(&st.pools.meta, table_id).await?;
    if !sc.is_all() {
        let schema = tables::load_schema(&st.pools.meta, table_id).await?;
        let ids: Vec<_> = marks.iter().map(|m| m.record_id).collect();
        let allowed =
            records::visible_ids(&st.pools.data, &schema, &ids, &sc, st.default_tz()).await?;
        marks.retain(|m| allowed.contains(&m.record_id));
    }
    marks.retain(|m| !m.field_id.is_some_and(|f| sc.hides(f)));
    Ok(Json(Marks { marks }))
}

/// 改正文（只有作者本人）。
pub async fn patch_comment(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(body): Body<PatchIn>,
) -> Result<Json<Comment>, ApiError> {
    let (before, _) = visible_comment(&st, &ident, id).await?;
    let c = comments::patch(&st.pools.meta, id, ident.user_id, &body.body).await?;
    signal(&st, &before, "update").await;
    Ok(Json(c))
}

/// 软删除（作者本人，或 admin 以上）。
pub async fn delete_comment(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let (before, _) = visible_comment(&st, &ident, id).await?;
    comments::soft_delete(&st.pools.meta, id, ident.user_id, role_of(&ident)).await?;
    signal(&st, &before, "delete").await;
    Ok(StatusCode::NO_CONTENT)
}

/// 标记已解决 / 重新打开。
pub async fn resolve_comment(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Comment>, ApiError> {
    let (before, _) = visible_comment(&st, &ident, id).await?;
    let c = comments::set_resolved(&st.pools.meta, id, ident.user_id, true).await?;
    signal(&st, &before, "resolve").await;
    Ok(Json(c))
}

pub async fn reopen_comment(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Comment>, ApiError> {
    let (before, _) = visible_comment(&st, &ident, id).await?;
    let c = comments::set_resolved(&st.pools.meta, id, ident.user_id, false).await?;
    signal(&st, &before, "reopen").await;
    Ok(Json(c))
}

/// 表情回应；再点一次取消。
pub async fn react(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    LastText(emoji): LastText,
) -> Result<Json<Comment>, ApiError> {
    let (before, _) = visible_comment(&st, &ident, id).await?;
    let c = comments::toggle_reaction(&st.pools.meta, id, ident.user_id, &emoji).await?;
    signal(&st, &before, "reaction").await;
    Ok(Json(c))
}

/// 我有没有关注这条记录、还有谁在关注。
pub async fn watch_get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
) -> Result<Json<WatchStatus>, ApiError> {
    visible_record(&st, &ident, record_id).await?;
    let ws = comments::watch_status(&st.pools.meta, record_id, ident.user_id).await?;
    Ok(Json(ws))
}

pub async fn watch_put(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
) -> Result<StatusCode, ApiError> {
    let (schema, _, _) = visible_record(&st, &ident, record_id).await?;
    comments::watch(&st.pools.meta, record_id, schema.table_id, ident.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn watch_delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
) -> Result<StatusCode, ApiError> {
    visible_record(&st, &ident, record_id).await?;
    comments::unwatch(&st.pools.meta, record_id, ident.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
