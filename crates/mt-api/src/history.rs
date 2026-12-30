//! 变更历史与事件流的只读接口（合同 docs/API-M3.md §1）。
//!
//! 历史是异步落表的：写入 → 触发器进缓冲 → worker 在约 100ms 内算好。刚保存完立刻查，
//! 可能还看不到最新那一条；前端对「保存后立刻打开历史」的场景短暂重试即可。

use std::collections::HashMap;

use axum::{Json, extract::State};
use mt_core::{
    field::invalid,
    history::{ChangeEvent, Cursor, Op, Revision, parse_limit},
};
use mt_db::{
    history::{self, EventsQuery, HistoryQuery},
    records,
};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Id, Params},
    identity::Ident,
    scope,
    state::AppState,
};

/// 历史的一页（合同 §1.1）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionPage {
    pub revisions: Vec<Revision>,
    pub next_cursor: Option<String>,
}

/// 事件流的一页（合同 §1.2）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    pub events: Vec<ChangeEvent>,
    pub next_cursor: Option<String>,
}

/// 历史接口一页最多多少条（默认 50）。
const MAX_HISTORY_LIMIT: u64 = 200;
/// 事件流一页最多多少条（默认 200）。
const MAX_EVENTS_LIMIT: u64 = 1000;

fn reject_unknown(p: &HashMap<String, String>, known: &[&str]) -> Result<(), ApiError> {
    match p.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}

fn limit_of(p: &HashMap<String, String>, default: u64, max: u64) -> Result<i64, ApiError> {
    Ok(parse_limit(p.get("limit").map(String::as_str), default, max, "limit")? as i64)
}

fn cursor_of(p: &HashMap<String, String>, name: &str) -> Result<Option<Cursor>, ApiError> {
    match p.get(name).map(String::as_str).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => Cursor::decode(raw).map(Some).map_err(|mut e| {
            // 错误体里标出是哪个参数：历史叫 cursor，事件流叫 since
            if let Some(serde_json::Value::Object(d)) = &mut e.details {
                d.insert("field".into(), serde_json::json!(name));
            }
            ApiError(e)
        }),
    }
}

fn op_of(raw: &str, name: &str) -> Result<Op, ApiError> {
    Op::parse(raw).ok_or_else(|| ApiError(invalid(name, "必须是 insert、update 或 delete")))
}

fn ops_of(p: &HashMap<String, String>) -> Result<Option<Vec<Op>>, ApiError> {
    match p.get("ops").map(String::as_str).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => raw
            .split(',')
            .map(|raw| op_of(raw, "ops"))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
    }
}

fn uuid_arg(p: &HashMap<String, String>, name: &str) -> Result<Option<Uuid>, ApiError> {
    match p.get(name) {
        None => Ok(None),
        Some(raw) => Uuid::parse_str(raw)
            .map(Some)
            .map_err(|_| ApiError(invalid(name, "必须是 UUID"))),
    }
}

/// 一条记录的变更历史，最新的在前（合同 §1.1）。
pub async fn record_revisions(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<RevisionPage>, ApiError> {
    reject_unknown(&p, &["limit", "cursor", "op", "fieldId"])?;
    let q = HistoryQuery {
        limit: limit_of(&p, 50, MAX_HISTORY_LIMIT)?,
        cursor: cursor_of(&p, "cursor")?,
        op: match p.get("op").map(String::as_str).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) => Some(op_of(raw, "op")?),
        },
        field_id: uuid_arg(&p, "fieldId")?,
    };
    // 看不见的记录和不存在的一个待遇：空列表（合同 §3；不泄露它在不在）。
    let empty = || {
        Json(RevisionPage {
            revisions: Vec::new(),
            next_cursor: None,
        })
    };
    let Ok(table_id) = records::table_of(&st.pools.meta, id).await else {
        return Ok(empty());
    };
    let schema = mt_db::tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    match records::get_in(&st.pools.data, &schema, id, &sc, st.default_tz()).await {
        Ok(_) => {}
        Err(e) if e.code == mt_core::error::ErrorCode::ResourceNotFound => return Ok(empty()),
        Err(e) => return Err(e.into()),
    }
    let page = history::record_revisions_in(&st.pools.meta, id, &q, &sc).await?;
    Ok(Json(RevisionPage {
        revisions: page.revisions,
        next_cursor: page.next_cursor,
    }))
}

/// 一张表的事件流，按发生顺序（合同 §1.2）。`ops=insert,update` 只看指定操作。
pub async fn table_events(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<EventPage>, ApiError> {
    reject_unknown(&p, &["limit", "since", "ops"])?;
    let q = EventsQuery {
        limit: limit_of(&p, 200, MAX_EVENTS_LIMIT)?,
        since: cursor_of(&p, "since")?,
        ops: ops_of(&p)?,
    };
    let sc = scope::for_table(&st, &ident, id).await?;
    let page =
        history::table_events_in(&st.pools.meta, &st.pools.data, id, &q, &sc, st.default_tz())
            .await?;
    Ok(Json(EventPage {
        events: page.events,
        next_cursor: page.next_cursor,
    }))
}
