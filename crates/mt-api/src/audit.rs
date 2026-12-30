//! 审计接口（合同 docs/API-M10.md §1）：链状态、立即校验、锚点列表。admin 才能看。
//!
//! 校验永远是 200（方案 D10）：链断了是状态（`ok: false` + 断点列表），不是错误——
//! 前端把红色亮出来就够了，不该因为「发现有人动了数据」而报接口失败。
//! 平时 worker 每 10 秒增量校验一次并写进句柄；这里只是读句柄，或者按用户要求再对一遍。

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    extract::{Query, Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, Utc};
use mt_core::{
    audit::{AuditStatus, ExternalCheck},
    field::invalid,
    history::parse_limit,
};
use mt_db::audit::{self, Anchor, AuditLogItem, LogFilter};
use mt_storage::{AnchorStore, check_external};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::Params,
    identity::{Ident, client_ip},
    observability::RequestId,
    state::AppState,
};

/// 把这次请求的身份与来源放进任务局部变量（[mt_db::audit::scope]）：mt-db 里的业务事务写
/// 操作日志时取用（[mt_db::audit::log]）。套在所有处理器外面；没认出身份的请求（登录）也进，
/// `actor_id` 为空，登录处理器用 `AuditEntry::by` 指明是谁。
pub async fn context(req: Request, next: Next) -> Response {
    let ident = req.extensions().get::<crate::identity::Identity>().cloned();
    let request_id = req.extensions().get::<RequestId>().map(|r| r.0.clone());
    let ip = client_ip(req.headers(), req.extensions()).map(|s| s.to_string());
    let user_agent = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(200).collect::<String>());
    let mut source = serde_json::Map::new();
    if let Some(ip) = ip {
        source.insert("ip".into(), json!(ip));
    }
    if let Some(ua) = user_agent {
        source.insert("userAgent".into(), json!(ua));
    }
    if let Some(r) = &request_id {
        source.insert("requestId".into(), json!(r));
    }
    let ctx = mt_db::audit::AuditCtx {
        actor_id: ident.as_ref().map(|i| i.user_id),
        actor_kind: "user",
        source: Value::Object(source),
        request_id,
    };
    mt_db::audit::scope(ctx, next.run(req)).await
}

/// 锚点一页最多多少条（默认 50）。
const MAX_ANCHOR_LIMIT: u64 = 200;
/// 外部核对比对库里最新多少个锚点，以及再往后探多少个 seq。
const EXTERNAL_COMPARE: i64 = 50;
const EXTERNAL_PROBE: i64 = 50;

/// 锚点的一页（合同 §1.3）。cursor = 上一页最小的 seq。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorPage {
    pub anchors: Vec<Anchor>,
    pub next_cursor: Option<String>,
}

fn reject_unknown(p: &HashMap<String, String>, known: &[&str]) -> Result<(), ApiError> {
    match p.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}

/// 查询参数里的开关：1 / true / 0 / false。
fn flag(p: &HashMap<String, String>, name: &str) -> Result<bool, ApiError> {
    match p.get(name).map(String::as_str) {
        None | Some("") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some("0" | "false") => Ok(false),
        Some(_) => Err(ApiError(invalid(name, "只认 1 / 0"))),
    }
}

/// 最近一次校验的结果（合同 §1.1）。还没校验过时 chains 为空。
pub async fn status(
    State(st): State<AppState>,
    Ident(_ident): Ident,
    Params(p): Params,
) -> Result<Json<AuditStatus>, ApiError> {
    reject_unknown(&p, &[])?;
    Ok(Json((**st.audit.load()).clone()))
}

/// 立即校验一次（合同 §1.2）。`full=1` 从头对一遍（大库上慢，走 ddl 池）；默认只对新入链的行增量校验。
/// `external=1`：顺手把最新 50 个锚点从数据库之外（Object Lock 桶）读回来核对，再往后探 50 个 seq
/// 看桶里有没有库里没有的（合同 §1.4）。主锚点没启用 / 连不上都只写进结果，不影响 200。
pub async fn verify(
    State(st): State<AppState>,
    Ident(_ident): Ident,
    Params(p): Params,
) -> Result<Json<AuditStatus>, ApiError> {
    reject_unknown(&p, &["full", "external"])?;
    let full = flag(&p, "full")?;
    let external = flag(&p, "external")?;
    let cutoffs = audit::Cutoffs::from_settings(&st.settings.get(), Utc::now());
    let prev = (**st.audit.load()).clone();
    let mut status = audit::verify_all(&st.pools.ddl, &prev, full, &cutoffs).await?;
    let external_result = if external {
        Some(external_check(&st).await)
    } else {
        None
    };
    st.audit.rcu(|current| {
        status.carry_over(current);
        if let Some(result) = &external_result {
            status.external = Some(result.clone());
        }
        Arc::new(status.clone())
    });
    Ok(Json(status))
}

/// 从数据库之外核对（合同 §1.4）。
async fn external_check(st: &AppState) -> ExternalCheck {
    let cfg = st.settings.get();
    if !cfg.audit.sinks.object_lock.enabled {
        return ExternalCheck::failed("主锚点（Object Lock）没有启用：数据库之外没有副本可以核对");
    }
    let store = match AnchorStore::from_settings(&cfg.audit.sinks.object_lock) {
        Ok(s) => s,
        Err(e) => return ExternalCheck::failed(format!("主锚点配置不对：{e}")),
    };
    let rows = match audit::anchors(&st.pools.meta, EXTERNAL_COMPARE, None).await {
        Ok(r) => r,
        Err(e) => return ExternalCheck::failed(format!("读锚点失败：{e}")),
    };
    let infos: Vec<_> = rows.iter().map(Anchor::info).collect();
    check_external(&store, &infos, EXTERNAL_PROBE).await
}

/// 锚点列表，新的在前（合同 §1.3）。P1 还没有锚点写入，列表为空；P2 起 worker 定期写。
pub async fn anchors(
    State(st): State<AppState>,
    Params(p): Params,
) -> Result<Json<AnchorPage>, ApiError> {
    reject_unknown(&p, &["limit", "cursor"])?;
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        50,
        MAX_ANCHOR_LIMIT,
        "limit",
    )? as i64;
    let before = match p
        .get("cursor")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(
            raw.parse::<i64>()
                .map_err(|_| ApiError(invalid("cursor", "必须是锚点 seq")))?,
        ),
    };
    let mut anchors = audit::anchors(&st.pools.meta, limit + 1, before).await?;
    let has_more = anchors.len() as i64 > limit;
    anchors.truncate(limit as usize);
    let next_cursor = has_more
        .then(|| anchors.last().map(|a| a.seq.to_string()))
        .flatten();
    Ok(Json(AnchorPage {
        anchors,
        next_cursor,
    }))
}

/// 操作日志的一页（合同 §1.5）。cursor 原样传回。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPage {
    pub items: Vec<AuditLogItem>,
    pub next_cursor: Option<String>,
}

/// 日志列表最多一页多少条（默认 50）。
const MAX_LOG_LIMIT: u64 = 200;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogParams {
    base_id: Option<String>,
    actor_id: Option<String>,
    actor_kind: Option<String>,
    action: Option<String>,
    target_type: Option<String>,
    since: Option<String>,
    until: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

fn uuid_filter(name: &str, v: &Option<String>) -> Result<Option<Uuid>, ApiError> {
    match v {
        None => Ok(None),
        Some(s) => Uuid::parse_str(s)
            .map(Some)
            .map_err(|_| ApiError(invalid(name, "不是 uuid"))),
    }
}

fn time_filter(name: &str, v: &Option<String>) -> Result<Option<DateTime<Utc>>, ApiError> {
    match v {
        None => Ok(None),
        Some(s) => DateTime::parse_from_rfc3339(s)
            .map(|t| Some(t.with_timezone(&Utc)))
            .map_err(|_| ApiError(invalid(name, "不是 RFC 3339 时间"))),
    }
}

fn word_filter(name: &str, v: &Option<String>) -> Result<Option<String>, ApiError> {
    match v {
        None => Ok(None),
        Some(s)
            if !s.is_empty()
                && s.len() <= 64
                && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
        {
            Ok(Some(s.clone()))
        }
        Some(_) => Err(ApiError(invalid(
            name,
            "只认小写字母、数字和下划线，最长 64",
        ))),
    }
}

/// GET /audit/logs（合同 API-M10 §1.5）：倒序，游标翻页；筛选项都可选。
pub async fn logs(
    State(st): State<AppState>,
    Ident(_ident): Ident,
    Query(p): Query<LogParams>,
) -> Result<Json<LogPage>, ApiError> {
    let filter = LogFilter {
        base_id: uuid_filter("baseId", &p.base_id)?,
        actor_id: uuid_filter("actorId", &p.actor_id)?,
        actor_kind: word_filter("actorKind", &p.actor_kind)?,
        action: word_filter("action", &p.action)?,
        target_type: word_filter("targetType", &p.target_type)?,
        since: time_filter("since", &p.since)?,
        until: time_filter("until", &p.until)?,
    };
    let limit = match &p.limit {
        None => 50,
        Some(s) => s
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=MAX_LOG_LIMIT).contains(n))
            .ok_or_else(|| ApiError(invalid("limit", format!("1 到 {MAX_LOG_LIMIT}"))))?,
    };
    let cursor = match &p.cursor {
        None => None,
        Some(s) => Some(
            audit::decode_cursor(s)
                .ok_or_else(|| ApiError(invalid("cursor", "游标不对，请从第一页重新开始")))?,
        ),
    };
    let (items, next) = audit::logs(&st.pools.meta, &filter, cursor.as_ref(), limit).await?;
    Ok(Json(LogPage {
        items,
        next_cursor: next.as_ref().map(audit::encode_cursor),
    }))
}
