//! 站内通知（合同 docs/API-M3.md §6）：/notifications、/notifications/unread-count、
//! /notifications/:id/read、/notifications/read-all、/notifications/:id。
//! 都只看「我」的通知；M4 之前「我」= 默认用户（没有登录）。

use std::collections::HashMap;

use axum::{Json, extract::State, http::StatusCode};
use mt_core::field::invalid;
use mt_core::history::{Cursor, parse_limit};
use mt_core::notification::Notification;
use mt_db::error::not_found;
use mt_db::notifications::{self, NotificationQuery};
use serde::Serialize;
use serde_json::{Value, json};

use crate::identity::Ident;

use crate::{
    error::ApiError,
    extract::{Id, Params},
    state::AppState,
};

/// 一页默认多少条
const DEFAULT_LIMIT: u64 = 30;
/// 一页最多多少条
const MAX_LIMIT: u64 = 100;

/// 收件箱的一页（合同 §6.2）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationList {
    pub items: Vec<Notification>,
    pub next_cursor: Option<String>,
    /// 我的全部未读数，不受筛选和分页影响
    pub unread_count: i64,
}

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Params(p): Params,
) -> Result<Json<NotificationList>, ApiError> {
    reject_unknown(&p)?;
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        DEFAULT_LIMIT,
        MAX_LIMIT,
        "limit",
    )? as i64;
    let cursor = match p
        .get("cursor")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(Cursor::decode(raw).map_err(|mut e| {
            if let Some(Value::Object(d)) = &mut e.details {
                d.insert("field".into(), json!("cursor"));
            }
            ApiError(e)
        })?),
    };
    let unread_only = match p
        .get("unread")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => false,
        Some("true") => true,
        Some("false") => false,
        Some(_) => return Err(ApiError(invalid("unread", "只能是 true 或 false"))),
    };
    let page = notifications::list(
        &st.pools.meta,
        ident.user_id,
        &NotificationQuery {
            limit,
            cursor,
            unread_only,
        },
    )
    .await?;
    Ok(Json(NotificationList {
        items: page.items,
        next_cursor: page.next_cursor,
        unread_count: page.unread_count,
    }))
}

pub async fn unread_count(
    Ident(ident): Ident,
    State(st): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let count = notifications::unread_count(&st.pools.meta, ident.user_id).await?;
    Ok(Json(json!({ "count": count })))
}

/// 标记已读（已读过也 200）。
pub async fn read(
    Ident(ident): Ident,
    State(st): State<AppState>,
    Id(id): Id,
) -> Result<Json<Notification>, ApiError> {
    let n = notifications::mark_read(&st.pools.meta, ident.user_id, id).await?;
    notify_inbox(&st, ident.user_id).await;
    Ok(Json(n))
}

/// 收件箱变了（标已读、删掉、全部已读）：别的标签页同步刷新。worker 写入的通知在 mt-db 里发。
async fn notify_inbox(st: &AppState, user_id: uuid::Uuid) {
    mt_db::live::notify(
        &st.pools.meta,
        &mt_core::live::Signal::Notifications { user_id },
    )
    .await;
}

/// 全部标为已读。
pub async fn read_all(
    Ident(ident): Ident,
    State(st): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let updated = notifications::mark_all_read(&st.pools.meta, ident.user_id).await?;
    notify_inbox(&st, ident.user_id).await;
    Ok(Json(json!({ "updated": updated })))
}

/// 从我的收件箱删掉一条。
pub async fn delete(
    Ident(ident): Ident,
    State(st): State<AppState>,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let gone = notifications::delete(&st.pools.meta, ident.user_id, id).await?;
    if !gone {
        return Err(ApiError(not_found("通知")));
    }
    notify_inbox(&st, ident.user_id).await;
    Ok(StatusCode::NO_CONTENT)
}

fn reject_unknown(p: &HashMap<String, String>) -> Result<(), ApiError> {
    match p
        .keys()
        .find(|k| !["limit", "cursor", "unread"].contains(&k.as_str()))
    {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}

pub async fn push_key() -> Json<Value> {
    Json(json!({"key":mt_notify::push::Sender::configured().map(|s|s.key())}))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    endpoint: String,
    enable: bool,
}
pub async fn push(
    State(st): State<AppState>,
    Ident(user): Ident,
    crate::extract::Body(sub): crate::extract::Body<Subscription>,
) -> Result<StatusCode, ApiError> {
    if sub.enable
        && (mt_notify::push::Sender::configured().is_none()
            || mt_notify::push::endpoint(&sub.endpoint).is_none())
    {
        return Err(invalid("endpoint", "推送未配置或设备地址不受支持").into());
    }
    notifications::push_subscription(&st.pools.meta, user.user_id, &sub.endpoint, sub.enable)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
