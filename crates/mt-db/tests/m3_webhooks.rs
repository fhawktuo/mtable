//! M3-B：出站 Webhook 的落库一侧（真库）：配置的增改删与校验、事件扇出、认领与结果写回、
//! 重试梯度、作废、发送测试、过期清理；另起本地 HTTP 服务把 worker 的真实发送走一遍
//!（合同 docs/API-M3.md §3）。
//!
//! 每个 #[tokio::test] 都是单线程运行时；测试之间用 std 锁串行——drain 和 claim_due 都是全库范围的，
//! 不串行就没法精确断言「取到几条」。
#![allow(clippy::await_holding_lock, unused_imports, unused_macros)]

mod common;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use common::*;
use mt_core::error::ErrorCode;
use mt_core::history::Op;
use mt_core::webhook::{DeliveryStatus, Outcome, SecretChange, WebhookConfig, sign};
use mt_db::history;
use mt_db::webhooks::{self, DeliveryQuery, DeliveryResult};
use mt_db::{records, tables};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

static SERIAL: Mutex<()> = Mutex::new(());

/// 拿锁、连库、把缓冲清空：每个测试从「缓冲是空的」开始。
async fn fresh() -> Option<(
    common::GuardedPools,
    mt_db::Actor,
    std::sync::MutexGuard<'static, ()>,
)> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (pools, actor) = common::pools().await?;
    while history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    // 上一轮没跑完的测试会留下待发的投递，claim_due 是全库范围的：先清场，断言「取到几条」才准
    for sql in [
        "DELETE FROM mt_meta.webhook_delivery",
        "DELETE FROM mt_meta.webhook",
    ] {
        sqlx::query(sql).execute(&pools.meta).await.unwrap();
    }
    Some((pools, actor, guard))
}

async fn drain(pools: &mt_db::Pools) -> usize {
    history::drain_once(&pools.meta, 200, chrono_tz::UTC)
        .await
        .unwrap()
}

fn cfg(name: &str, url: &str) -> WebhookConfig {
    WebhookConfig {
        name: name.to_string(),
        ops: vec![Op::Insert, Op::Update, Op::Delete],
        field_ids: None,
        url: url.to_string(),
        method: "POST".to_string(),
        headers: BTreeMap::new(),
        body_template: None,
        secret: SecretChange::Keep,
        retries: 3,
        active: true,
    }
}

fn dq(limit: i64) -> DeliveryQuery {
    DeliveryQuery {
        limit,
        cursor: None,
        status: None,
    }
}

async fn log_of(pools: &mt_db::Pools, id: Uuid) -> Vec<mt_core::webhook::WebhookDelivery> {
    webhooks::deliveries(&pools.meta, id, &dq(50))
        .await
        .unwrap()
        .0
}

fn ok_result(c: &webhooks::Claimed) -> DeliveryResult {
    DeliveryResult {
        id: c.id,
        attempts: c.attempts,
        retries: c.retries,
        request: mt_core::webhook::OutgoingRequest {
            method: c.method.clone(),
            url: c.url.clone(),
            headers: c.headers.clone(),
            body: String::new(),
        },
        response_status: Some(200),
        response_body: Some("ok".to_string()),
        error: None,
        ms: Some(3),
        outcome: Outcome::Success,
    }
}

fn title_of(payload: &Value, key: &str) -> Value {
    payload["after"]["data"][key].clone()
}

// ── 本地 HTTP 服务：记下收到的请求，按给定的状态码依次回应 ──────────────────────

#[derive(Debug, Clone)]
struct Captured {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

/// 起一个只收明文 HTTP 的服务：每条连接处理一个请求就关。返回地址与收到的请求（共享）。
async fn serve(statuses: Vec<u16>) -> (std::net::SocketAddr, Arc<Mutex<Vec<Captured>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let statuses = Arc::new(Mutex::new(VecDeque::from(statuses)));
    let (cap, st) = (captured.clone(), statuses.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let (cap, st) = (cap.clone(), st.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // 读到头结束，再按 content-length 补齐正文
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut lines = head.lines();
                let first = lines.next().unwrap_or_default().to_string();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let headers = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                    .collect();
                let body = String::from_utf8_lossy(&buf[head_end..head_end + len]).to_string();
                cap.lock().unwrap().push(Captured {
                    method,
                    path,
                    headers,
                    body,
                });
                let status = st.lock().unwrap().pop_front().unwrap_or(200);
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Whatever",
                };
                let payload = format!("ok-{status}");
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (addr, captured)
}

fn url_at(addr: std::net::SocketAddr) -> String {
    format!("http://{addr}/hook")
}

#[tokio::test]
async fn create_validates_then_fans_out_claims_and_records_success() {
    let Some((pools, actor, _g)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();

    // ── 校验：字段不属于表 / 重名
    let mut bad = cfg("发货", "https://example.com/hook");
    bad.field_ids = Some(vec![Uuid::now_v7()]);
    let err = webhooks::create(&pools.meta, t.id, actor.user_id, bad)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    assert_eq!(err.details.as_ref().unwrap()["field"], "fieldIds");

    let wh = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("发货", "https://example.com/hook"),
    )
    .await
    .unwrap();
    assert_eq!(wh.table_id, t.id);
    assert_eq!(wh.ops, vec![Op::Insert, Op::Update, Op::Delete]);
    assert!(!wh.has_secret);
    let err = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("发货", "https://example.com/x"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.as_ref().unwrap()["field"], "name");
    assert_eq!(webhooks::list(&pools.meta, t.id).await.unwrap().len(), 1);

    // ── 新增一条记录 → drain → 一条待发，载荷带整条记录
    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "买菜", "待办", 12.5, "2026-12-31"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    let log = log_of(&pools, wh.id).await;
    assert_eq!(log.len(), 1);
    let d = &log[0];
    assert_eq!(d.status.as_str(), "pending");
    assert_eq!(d.op, Some(Op::Insert));
    assert_eq!(d.record_id, Some(rec.id));
    assert_eq!(d.attempts, 0);
    assert!(d.request.is_none() && d.next_attempt_at.is_some());
    let payload: Value = d_payload(&pools, d.id).await.unwrap();
    assert_eq!(payload["event"]["op"], "insert");
    assert_eq!(payload["event"]["tableId"], t.id.to_string());
    assert_eq!(payload["event"]["actor"]["id"], actor.user_id.to_string());
    assert_eq!(payload["recordId"], rec.id.to_string());
    assert!(payload["before"].is_null());
    assert_eq!(
        title_of(&payload, &fid(&t, "标题").to_string()),
        json!("买菜")
    );
    assert_eq!(d.event_id.map(|_| ()), Some(()));

    // ── 认领 → 成功写回
    let claimed = webhooks::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    let c = &claimed[0];
    assert_eq!(
        (c.id, c.attempts, c.retries, c.method.as_str()),
        (d.id, 1, 3, "POST")
    );
    assert_eq!(c.url, "https://example.com/hook");
    assert_eq!(
        title_of(&c.payload, &fid(&t, "标题").to_string()),
        json!("买菜")
    );
    assert_eq!(c.secret, None);
    // 认领后日志里是 sending
    assert_eq!(log_of(&pools, wh.id).await[0].status.as_str(), "sending");
    webhooks::finish(&pools.meta, &ok_result(c)).await.unwrap();
    let d = &log_of(&pools, wh.id).await[0];
    assert_eq!(d.status.as_str(), "success");
    assert_eq!(
        (
            d.attempts,
            d.response_status.as_ref(),
            d.response_body.as_deref()
        ),
        (1, Some(&200), Some("ok"))
    );
    let req = d.request.as_ref().unwrap();
    assert_eq!(req["method"], "POST");
    assert_eq!(req["url"], "https://example.com/hook");
    assert!(d.error.is_none() && d.finished_at.is_some() && d.next_attempt_at.is_none());
    assert!(
        webhooks::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// 载荷只在 claim 时给；日志接口不带它，测试里直接从库里取。
async fn d_payload(pools: &mt_db::Pools, id: Uuid) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar::<_, Value>("SELECT payload FROM mt_meta.webhook_delivery WHERE id = $1")
        .bind(id)
        .fetch_one(&pools.meta)
        .await
}

#[tokio::test]
async fn field_whitelist_and_op_filter_decide_what_fans_out() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let status = fid(&t, "状态");
    let title = fid(&t, "标题");

    let mut a = cfg("只看状态", "https://example.com/a");
    a.field_ids = Some(vec![status]);
    a.ops = vec![Op::Update];
    let a = webhooks::create(&pools.meta, t.id, actor.user_id, a)
        .await
        .unwrap();
    let mut b = cfg("只看新增", "https://example.com/b");
    b.ops = vec![Op::Insert];
    let b = webhooks::create(&pools.meta, t.id, actor.user_id, b)
        .await
        .unwrap();

    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "甲", "待办", 1.0, "2026-12-01"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    assert_eq!(
        log_of(&pools, a.id).await.len(),
        0,
        "只订阅更新的不该收到新增"
    );
    assert_eq!(log_of(&pools, b.id).await.len(), 1);

    records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        None,
        json!({ title.to_string(): "乙" }),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    assert_eq!(
        log_of(&pools, a.id).await.len(),
        0,
        "改了白名单外的字段不发"
    );

    records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        None,
        json!({ status.to_string(): choice_id(&t, "状态", "完成") }),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    let log = log_of(&pools, a.id).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].op, Some(Op::Update));
    assert_eq!(
        log_of(&pools, b.id).await.len(),
        1,
        "只订阅新增的不该收到更新"
    );
    let payload = d_payload(&pools, log[0].id).await.unwrap();
    assert_eq!(
        payload["event"]["changedFieldIds"],
        json!([status.to_string()])
    );
    assert_eq!(
        payload["before"]["data"][status.to_string()],
        json!(choice_id(&t, "状态", "待办"))
    );
    assert_eq!(
        payload["after"]["data"][status.to_string()],
        json!(choice_id(&t, "状态", "完成"))
    );
}

#[tokio::test]
async fn inactive_webhooks_are_skipped_and_deleted_with_the_table() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();

    // 停用的不扇出
    let mut off = cfg("停用", "https://example.com/off");
    off.active = false;
    let off = webhooks::create(&pools.meta, t.id, actor.user_id, off)
        .await
        .unwrap();
    records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "甲", "待办", 1.0, "2026-12-01"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    assert_eq!(log_of(&pools, off.id).await.len(), 0);

    // 已排队、还没发就停用的：认领时作废
    let on = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("在用", "https://example.com/on"),
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "乙", "待办", 2.0, "2026-12-02"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    assert_eq!(log_of(&pools, on.id).await.len(), 1);
    let cur = webhooks::get(&pools.meta, on.id).await.unwrap();
    let mut disabled = cfg(&cur.name, &cur.url);
    disabled.ops = cur.ops.clone();
    disabled.field_ids = cur.field_ids.clone();
    disabled.active = false;
    webhooks::patch(&pools.meta, on.id, disabled).await.unwrap();
    assert!(
        webhooks::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let d = &log_of(&pools, on.id).await[0];
    assert_eq!(d.status.as_str(), "skipped");
    assert!(d.finished_at.is_some() && d.request.is_none());

    // 删表：挂在表上的 Webhook 一起没了
    tables::delete(&pools.meta, t.id).await.unwrap();
    assert_eq!(webhooks::list(&pools.meta, t.id).await.unwrap().len(), 0);
    let err = webhooks::get(&pools.meta, on.id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    let err = webhooks::delete(&pools.meta, off.id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn retryable_outcomes_wait_then_give_up_and_permanent_ones_do_not() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let mut one = cfg("只重试一次", "https://example.com/r");
    one.retries = 1;
    let one = webhooks::create(&pools.meta, t.id, actor.user_id, one)
        .await
        .unwrap();
    let perm = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("不重试", "https://example.com/p"),
    )
    .await
    .unwrap();

    records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "甲", "待办", 1.0, "2026-12-01"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);

    // 第一次：5xx → 回到 pending，30 秒后再发；这会儿认领不到
    let claimed = webhooks::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 2);
    let c = claimed.iter().find(|c| c.webhook_id == one.id).unwrap();
    let one_delivery = c.id;
    let mut r = ok_result(c);
    r.outcome = Outcome::Retryable;
    r.response_status = Some(500);
    r.error = Some("对方回 500".to_string());
    webhooks::finish(&pools.meta, &r).await.unwrap();
    let d = &log_of(&pools, one.id).await[0];
    assert_eq!(d.status.as_str(), "pending");
    assert_eq!(d.attempts, 1);
    let wait = d.next_attempt_at.unwrap() - Utc::now();
    assert!(
        wait > Duration::seconds(25) && wait < Duration::seconds(35),
        "第一次重试等 30 秒，实际 {wait:?}"
    );

    // 4xx 不重试：直接 failed
    let c = claimed.iter().find(|c| c.webhook_id == perm.id).unwrap();
    let mut r = ok_result(c);
    r.outcome = Outcome::Permanent;
    r.response_status = Some(404);
    webhooks::finish(&pools.meta, &r).await.unwrap();
    let d = &log_of(&pools, perm.id).await[0];
    assert_eq!((d.status.as_str(), d.attempts), ("failed", 1));
    assert!(d.next_attempt_at.is_none());

    // 第二次（把等待时间拨到现在）：又是 5xx，次数用完 → failed
    sqlx::query("UPDATE mt_meta.webhook_delivery SET next_attempt_at = now() WHERE id = $1")
        .bind(one_delivery)
        .execute(&pools.meta)
        .await
        .unwrap();
    let claimed = webhooks::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].attempts, 2);
    let mut r = ok_result(&claimed[0]);
    r.outcome = Outcome::Retryable;
    r.response_status = None;
    r.error = Some("连不上".to_string());
    webhooks::finish(&pools.meta, &r).await.unwrap();
    let d = &log_of(&pools, one.id).await[0];
    assert_eq!((d.status.as_str(), d.attempts), ("failed", 2));
    assert!(
        webhooks::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn worker_really_sends_with_headers_signature_and_template() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    // 先回 200，再回 500
    let (addr, captured) = serve(vec![200, 200, 500]).await;
    let title = fid(&t, "标题");
    let mut c = cfg("本地", &url_at(addr));
    c.method = "PUT".to_string();
    c.headers = BTreeMap::from([("x-token".to_string(), "abc".to_string())]);
    c.body_template = Some(
        r#"{"title":"{{TITLE}}","op":"{{event.op}}"}"#
            .replace("{{TITLE}}", &format!("{{{{{title}}}}}")),
    );
    c.secret = SecretChange::Set("topsecret".to_string());
    let wh = webhooks::create(&pools.meta, t.id, actor.user_id, c)
        .await
        .unwrap();
    assert!(wh.has_secret);

    // 表里先有一条记录：发送测试的 after 就是它
    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "最新的一条", "待办", 9.0, "2026-12-09"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);

    // ── 发送测试。注意上一条「新增」也扇出了一条，所以这一轮发两条：先回的 200 两条都成功
    let test_id = webhooks::enqueue_test(&pools.meta, wh.id).await.unwrap();
    let d = &log_of(&pools, wh.id).await[0];
    assert_eq!(
        (d.id, d.op.as_ref(), d.status.as_str()),
        (test_id, None, "pending")
    );
    let payload = d_payload(&pools, test_id).await.unwrap();
    assert_eq!(payload["event"]["op"], "test");
    assert_eq!(payload["recordId"], rec.id.to_string());
    assert_eq!(
        payload["after"]["data"][title.to_string()],
        json!("最新的一条")
    );

    let client = mt_worker::http_client().unwrap();
    assert_eq!(
        mt_worker::deliver_once(&pools, &client, 10).await.unwrap(),
        2
    );
    let got = captured.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    let g = got
        .iter()
        .find(|g| g.headers["x-mt-event"] == "test")
        .expect("有一条是发送测试");
    assert_eq!((g.method.as_str(), g.path.as_str()), ("PUT", "/hook"));
    let ts: i64 = g.headers["x-mt-timestamp"].parse().unwrap();
    assert_eq!(g.headers["x-mt-webhook"], wh.id.to_string());
    assert_eq!(g.headers["x-mt-delivery"], test_id.to_string());
    assert_eq!(g.headers["x-mt-signature"], sign("topsecret", ts, &g.body));
    assert_eq!(g.headers["x-token"], "abc");
    assert_eq!(g.headers["content-type"], "application/json");
    assert!(g.headers["user-agent"].starts_with("mtable/"));
    assert_eq!(g.body, r#"{"title":"最新的一条","op":"test"}"#);
    let log = log_of(&pools, wh.id).await;
    let d = log.iter().find(|d| d.id == test_id).unwrap();
    assert_eq!(d.status.as_str(), "success");
    assert_eq!(d.response_body.as_deref(), Some("ok-200"));
    let req = d.request.as_ref().unwrap();
    assert_eq!(req["headers"]["x-token"], "abc");
    assert!(
        req["headers"].get("x-mt-signature").is_none(),
        "日志不存签名头"
    );

    // ── 真实事件：再新增一条 → 默认载荷；这次对方回 500 → 等重试
    records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "第二条", "待办", 1.0, "2026-12-10"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    assert_eq!(
        mt_worker::deliver_once(&pools, &client, 10).await.unwrap(),
        1
    );
    let got = captured.lock().unwrap().clone();
    assert_eq!(got.len(), 3);
    let g = &got[2];
    assert_eq!(g.headers["x-mt-event"], "insert");
    let ts: i64 = g.headers["x-mt-timestamp"].parse().unwrap();
    assert_eq!(g.headers["x-mt-signature"], sign("topsecret", ts, &g.body));
    // 这个 Webhook 配了模板：正文是模板套上真实事件后的样子
    let body: Value = serde_json::from_str(&g.body).unwrap();
    assert_eq!(body, json!({ "title": "第二条", "op": "insert" }));
    let d = &log_of(&pools, wh.id).await[0];
    assert_eq!(d.status.as_str(), "pending");
    assert_eq!(d.response_status, Some(500));
    assert!(d.next_attempt_at.unwrap() > Utc::now());
}

#[tokio::test]
async fn unreachable_targets_are_retryable_with_a_readable_error() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    // 端口 1 上没人听：连接被拒
    let wh = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("没人听", "http://127.0.0.1:1/hook"),
    )
    .await
    .unwrap();
    webhooks::enqueue_test(&pools.meta, wh.id).await.unwrap();
    let client = mt_worker::http_client().unwrap();
    assert_eq!(
        mt_worker::deliver_once(&pools, &client, 10).await.unwrap(),
        1
    );
    let d = &log_of(&pools, wh.id).await[0];
    assert_eq!(d.status.as_str(), "pending");
    assert_eq!(d.attempts, 1);
    assert!(d.response_status.is_none());
    let err = d.error.as_deref().unwrap();
    assert!(
        !err.is_empty() && !err.contains("127.0.0.1"),
        "错误要能看懂且不泄露整串 URL：{err}"
    );
}

#[tokio::test]
async fn prune_drops_only_expired_deliveries() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let wh = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("清理", "https://example.com/c"),
    )
    .await
    .unwrap();
    let a = webhooks::enqueue_test(&pools.meta, wh.id).await.unwrap();
    let b = webhooks::enqueue_test(&pools.meta, wh.id).await.unwrap();
    sqlx::query(
        "UPDATE mt_meta.webhook_delivery SET created_at = now() - interval '40 days' WHERE id = $1",
    )
    .bind(a)
    .execute(&pools.meta)
    .await
    .unwrap();
    let removed = webhooks::prune(&pools.meta, Utc::now() - Duration::days(30))
        .await
        .unwrap();
    assert_eq!(removed, 1);
    let log = log_of(&pools, wh.id).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].id, b);
}

#[tokio::test]
async fn deliveries_page_by_cursor_and_filter_by_status() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let wh = webhooks::create(
        &pools.meta,
        t.id,
        actor.user_id,
        cfg("翻页", "https://example.com/p"),
    )
    .await
    .unwrap();
    for _ in 0..3 {
        webhooks::enqueue_test(&pools.meta, wh.id).await.unwrap();
    }
    let claimed = webhooks::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 3);
    webhooks::finish(&pools.meta, &ok_result(&claimed[0]))
        .await
        .unwrap();

    let (page1, next) = webhooks::deliveries(&pools.meta, wh.id, &dq(2))
        .await
        .unwrap();
    assert_eq!(page1.len(), 2);
    let next = next.unwrap();
    let (page2, more) = webhooks::deliveries(
        &pools.meta,
        wh.id,
        &DeliveryQuery {
            limit: 2,
            cursor: Some(mt_core::history::Cursor::decode(&next).unwrap()),
            status: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.len(), 1);
    assert!(more.is_none());
    let ids: Vec<Uuid> = page1.iter().chain(page2.iter()).map(|d| d.id).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids.iter().filter(|id| **id == claimed[0].id).count(), 1);

    let (done, _) = webhooks::deliveries(
        &pools.meta,
        wh.id,
        &DeliveryQuery {
            limit: 10,
            cursor: None,
            status: Some(DeliveryStatus::Success),
        },
    )
    .await
    .unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].id, claimed[0].id);

    // 不存在的 Webhook：404
    let err = webhooks::deliveries(&pools.meta, Uuid::now_v7(), &dq(10))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
}
