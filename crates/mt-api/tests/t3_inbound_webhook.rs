//! T3 入站 Webhook（合同 docs/API-M12.md）走一遍真实 HTTP：端点的建 / 看 / 轮换 / 停用，公开收件的
//! 拒绝矩阵（T3-1），去重、排队失败重投、执行器重试只写一笔（T3-2）。
//! 连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use chrono::Utc;
use chrono_tz::Tz;
use common::{HOST, Reply, call, code, send_h, test_db_url};
use mt_api::{identity::LoginThrottle, router, state::AppState};
use mt_core::{error::ErrorCode, hook, webhook};
use serde_json::{Value, json};
use tokio::task::JoinSet;
use uuid::Uuid;

const TZ: Tz = Tz::Asia__Shanghai;
const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const ACCEPTED: StatusCode = StatusCode::ACCEPTED;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const PAYLOAD_TOO_LARGE: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;
const TOO_MANY: StatusCode = StatusCode::TOO_MANY_REQUESTS;

fn id(v: &Value) -> String {
    v["id"]
        .as_str()
        .unwrap_or_else(|| panic!("有 id：{v}"))
        .to_string()
}

/// 出错时 details.field 指向哪里。
fn field(v: &Value) -> &str {
    v["error"]["details"]["field"].as_str().unwrap_or_default()
}

/// 连一次库、建默认身份，按给定方式调一下状态（限流上限等）再组 router。
async fn build(tune: impl FnOnce(AppState) -> AppState) -> Option<(Router, Arc<mt_db::Pools>)> {
    let cfg = mt_db::DbConfig::new(test_db_url()?, 3, 4, 2, 1).unwrap();
    let pools = Arc::new(mt_db::Pools::connect(&cfg).await.unwrap());
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    Some((
        router(tune(AppState::with_actor(pools.clone(), actor))),
        pools,
    ))
}

/// 一条已发布、已启用的 webhook_received 自动化（金额必填、备注可选），步骤把金额写进「入账」表。
struct Fixture {
    automation: Uuid,
    table: Uuid,
    /// 「金额」字段 id（记录 data 按字段 id 存）
    amount: String,
    /// 「状态」字段 id：规则没映射它，Webhook 也改不了它
    status: String,
    /// 网格视图 id：读记录走它
    view: String,
    /// /api/v1/automations/{id}
    one: String,
}

async fn webhook_automation(app: &Router) -> Fixture {
    let (st, base) = call(
        app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("t3-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    assert_eq!(st, CREATED, "{base}");
    let base = id(&base);
    let (st, table) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "入账", "primaryFieldName": "标题",
            "fields": [
                { "name": "金额", "type": "number", "defaultValue": 0 },
                { "name": "状态", "type": "singleSelect", "options": { "choices": [{ "name": "待确认" }, { "name": "已确认" }] } }
            ]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{table}");
    let fields = table["fields"].as_array().unwrap();
    let title = fields.iter().find(|f| f["name"] == "标题").map(id).unwrap();
    let amount = fields.iter().find(|f| f["name"] == "金额").map(id).unwrap();
    let status = fields.iter().find(|f| f["name"] == "状态").map(id).unwrap();
    let table = id(&table);
    let (st, v) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/views"),
        Some(json!({ "type": "grid", "name": "全部" })),
    )
    .await;
    assert_eq!(st, CREATED, "{v}");
    let view = id(&v);
    let (st, a) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/automations"),
        Some(json!({
            "tableId": table, "name": "短信入账",
            "trigger": { "type": "webhook_received", "config": {
                "fields": [
                    { "name": "amount", "type": "number", "required": true },
                    { "name": "memo", "type": "string", "maxLength": 50 }
                ],
                "retentionDays": 7,
                "sample": { "eventId": "s-1", "amount": 38.5, "memo": "交通" }
            } },
            "steps": [{ "key": "c", "type": "create_record", "config": { "tableId": table, "fields": {
                title: "{{trigger.body.memo}}", (amount.clone()): "{{trigger.body.amount}}"
            } } }]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{a}");
    let automation = Uuid::parse_str(&id(&a)).unwrap();
    let one = format!("/api/v1/automations/{automation}");
    let (st, a) = call(app, "POST", &format!("{one}/publish"), None).await;
    assert_eq!(st, OK, "{a}");
    let (st, a) = call(app, "PATCH", &one, Some(json!({ "active": true }))).await;
    assert_eq!((st, a["active"].as_bool()), (OK, Some(true)), "{a}");
    Fixture {
        automation,
        table: Uuid::parse_str(&table).unwrap(),
        amount,
        status,
        view,
        one,
    }
}

async fn endpoint(app: &Router, one: &str, mode: &str) -> Value {
    let (st, ep) = call(
        app,
        "POST",
        &format!("{one}/hook-endpoint"),
        Some(json!({ "mode": mode })),
    )
    .await;
    assert_eq!(st, CREATED, "{ep}");
    ep
}

/// 机器对机器：没有 Origin，只带 host。
async fn deliver(app: &Router, path: &str, headers: &[(String, String)], body: &str) -> Reply {
    let mut h: Vec<(&str, &str)> = vec![("host", HOST)];
    h.extend(headers.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    send_h(
        app,
        "POST",
        path,
        &h,
        Some("application/json"),
        body.to_string(),
    )
    .await
}

fn bearer(credential: &str) -> [(String, String); 1] {
    [("authorization".into(), format!("Bearer {credential}"))]
}

/// 签名模式的三个头：签名输入 = 时间戳 ⏎ 事件号 ⏎ 原始字节。
fn signed(secret: &str, ts: i64, event: &str, body: &str) -> [(String, String); 3] {
    let sig = webhook::sign_input(
        secret.as_bytes(),
        &hook::signature_input(&ts.to_string(), event, body.as_bytes()),
    );
    [
        ("x-mt-timestamp".into(), ts.to_string()),
        ("x-mt-event-id".into(), event.to_string()),
        ("x-mt-signature".into(), sig),
    ]
}

async fn count(pools: &mt_db::Pools, sql: &str, key: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .bind(key)
        .fetch_one(&pools.meta)
        .await
        .unwrap()
}

async fn runs(pools: &mt_db::Pools, automation: Uuid) -> i64 {
    count(
        pools,
        "SELECT count(*) FROM mt_meta.automation_run WHERE automation_id = $1",
        automation,
    )
    .await
}

async fn receipts(pools: &mt_db::Pools, endpoint: Uuid) -> i64 {
    count(
        pools,
        "SELECT count(*) FROM mt_meta.hook_receipt WHERE endpoint_id = $1",
        endpoint,
    )
    .await
}

/// 视图里的记录（按创建顺序），data 按字段 id：库里存的是字段短键，走接口读才是对外的形状。
async fn records(app: &Router, view: &str) -> Vec<Value> {
    let (st, list) = call(app, "GET", &format!("/api/v1/views/{view}/records"), None).await;
    assert_eq!(st, OK, "{list}");
    list["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["data"].clone())
        .collect()
}

// ── 管理：建 / 看 / 轮换 / 停用，Bearer 收件与去重 ──

#[tokio::test]
async fn t3_endpoint_lifecycle_and_bearer_dedupe() {
    ensure_instance_key();
    let Some((app, pools)) = build(|s| s).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let fx = webhook_automation(&app).await;

    // 没建端点：GET 404
    let (st, e) = call(&app, "GET", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");

    let ep = endpoint(&app, &fx.one, "bearer").await;
    assert_eq!(ep["mode"], "bearer");
    assert_eq!(ep["status"], "enabled");
    assert_eq!(ep["version"], 1);
    assert_eq!(ep["retentionDays"], 7);
    assert_eq!(ep["fields"].as_array().unwrap().len(), 2);
    let credential = ep["credential"].as_str().unwrap().to_string();
    assert!(
        credential.starts_with(hook::HOOK_TOKEN_PREFIX),
        "{credential}"
    );
    let endpoint_id = Uuid::parse_str(ep["endpointId"].as_str().unwrap()).unwrap();
    let path = format!("/api/v1/public/hooks/{endpoint_id}");

    // GET：元数据，没有凭据
    let (st, meta) = call(&app, "GET", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(st, OK, "{meta}");
    assert_eq!(meta["status"], "enabled");
    assert_eq!(meta["path"], path.as_str());
    assert!(meta.get("credential").is_none(), "{meta}");
    assert!(meta["createdBy"]["name"].is_string(), "{meta}");

    // 机器对机器：没有 Origin 也能收；没有凭据 → 401，不入队
    let body = r#"{"eventId":"evt-1","amount":38.5,"memo":"交通"}"#;
    let r = deliver(&app, &path, &[], body).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    assert_eq!(runs(&pools, fx.automation).await, 0);
    assert_eq!(receipts(&pools, endpoint_id).await, 0);

    // 带凭据 → 202 + 受理号，no-store
    let r = deliver(&app, &path, &bearer(&credential), body).await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);
    assert_eq!(r.cache_control.as_deref(), Some("no-store"));
    assert_eq!(r.json["duplicate"], false);
    let receipt = r.json["receipt"].as_str().unwrap().to_string();
    assert!(Uuid::parse_str(&receipt).is_ok(), "{receipt}");
    assert_eq!(
        (
            runs(&pools, fx.automation).await,
            receipts(&pools, endpoint_id).await
        ),
        (1, 1)
    );

    // 同事件同内容 → 原受理号、duplicate；同号异内容 → 409；都不多入队
    let r = deliver(&app, &path, &bearer(&credential), body).await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);
    assert_eq!(
        (r.json["receipt"].as_str(), r.json["duplicate"].as_bool()),
        (Some(receipt.as_str()), Some(true))
    );
    let r = deliver(
        &app,
        &path,
        &bearer(&credential),
        r#"{"eventId":"evt-1","amount":39}"#,
    )
    .await;
    assert_eq!((r.status, code(&r.json)), (CONFLICT, "HOOK_EVENT_CONFLICT"));
    assert_eq!(runs(&pools, fx.automation).await, 1);

    // 运行输入只留最小输入；审计里没有凭据
    let input: Value = sqlx::query_scalar(
        "SELECT payload FROM mt_meta.automation_run_input WHERE run_id = (SELECT id FROM mt_meta.automation_run WHERE automation_id = $1)",
    )
    .bind(fx.automation)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(
        input,
        json!({ "eventId": "evt-1", "receiptNo": receipt, "body": { "amount": 38.5, "memo": "交通" } })
    );
    let audit: Vec<Value> = sqlx::query_scalar(
        "SELECT after FROM mt_meta.audit_log WHERE target_type = 'hook_endpoint' AND target_id = $1 ORDER BY created_at",
    )
    .bind(endpoint_id)
    .fetch_all(&pools.meta)
    .await
    .unwrap();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["op"], "create");
    assert!(!audit[0].to_string().contains(&credential), "{}", audit[0]);

    // 轮换：新凭据 version+1，旧凭据立即失效
    let (st, rotated) = call(
        &app,
        "POST",
        &format!("{}/hook-endpoint/rotate", fx.one),
        None,
    )
    .await;
    assert_eq!(st, CREATED, "{rotated}");
    assert_eq!(rotated["version"], 2);
    let rotated_credential = rotated["credential"].as_str().unwrap().to_string();
    assert!(
        rotated_credential.starts_with(hook::HOOK_TOKEN_PREFIX) && rotated_credential != credential
    );
    let r = deliver(
        &app,
        &path,
        &bearer(&credential),
        r#"{"eventId":"evt-2","amount":1}"#,
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    let r = deliver(
        &app,
        &path,
        &bearer(&rotated_credential),
        r#"{"eventId":"evt-2","amount":1}"#,
    )
    .await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);

    // 停用：幂等 204；之后凭据已作废（摘要被换掉）→ 401、轮换 409
    let (st, _) = call(&app, "DELETE", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(&app, "DELETE", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(st, NO_CONTENT);
    let r = deliver(
        &app,
        &path,
        &bearer(&rotated_credential),
        r#"{"eventId":"evt-3","amount":1}"#,
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    let (st, e) = call(
        &app,
        "POST",
        &format!("{}/hook-endpoint/rotate", fx.one),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "HOOK_CLOSED"), "{e}");
    let (_, meta) = call(&app, "GET", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(meta["status"], "disabled");

    // 再 POST = 重新启用并换凭据
    let again = endpoint(&app, &fx.one, "bearer").await;
    assert_eq!(
        (again["status"].clone(), again["version"].clone()),
        (json!("enabled"), json!(3))
    );
    let credential = again["credential"].as_str().unwrap().to_string();
    let r = deliver(
        &app,
        &path,
        &bearer(&credential),
        r#"{"eventId":"evt-3","amount":1}"#,
    )
    .await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);

    // 规则停用 → 拒绝新请求；自动化删掉 → 同样 403
    call(&app, "PATCH", &fx.one, Some(json!({ "active": false }))).await;
    let r = deliver(
        &app,
        &path,
        &bearer(&credential),
        r#"{"eventId":"evt-4","amount":1}"#,
    )
    .await;
    assert_eq!((r.status, code(&r.json)), (FORBIDDEN, "HOOK_CLOSED"));
    let (st, _) = call(&app, "DELETE", &fx.one, None).await;
    assert_eq!(st, NO_CONTENT);
    let r = deliver(
        &app,
        &path,
        &bearer(&credential),
        r#"{"eventId":"evt-4","amount":1}"#,
    )
    .await;
    assert_eq!((r.status, code(&r.json)), (FORBIDDEN, "HOOK_CLOSED"));
    assert_eq!(runs(&pools, fx.automation).await, 3);
}

// ── 签名模式 ──

#[tokio::test]
async fn t3_signature_mode_verifies_hmac_window_and_event_id() {
    ensure_instance_key();
    let Some((app, pools)) = build(|s| s).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let fx = webhook_automation(&app).await;
    let ep = endpoint(&app, &fx.one, "signature").await;
    assert_eq!(ep["mode"], "signature");
    let secret = ep["credential"].as_str().unwrap().to_string();
    assert!(
        !secret.contains(hook::HOOK_TOKEN_PREFIX),
        "签名模式的凭据是密钥本身"
    );
    let endpoint_id = Uuid::parse_str(ep["endpointId"].as_str().unwrap()).unwrap();
    let path = format!("/api/v1/public/hooks/{endpoint_id}");
    let body = r#"{"eventId":"sig-1","amount":12.5}"#;
    let now = Utc::now().timestamp();

    let r = deliver(&app, &path, &signed(&secret, now, "sig-1", body), body).await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);
    assert_eq!(runs(&pools, fx.automation).await, 1);

    // 原文改变（签名是对原文算的）→ 401
    let tampered = r#"{"eventId":"sig-1","amount":99}"#;
    let r = deliver(&app, &path, &signed(&secret, now, "sig-1", body), tampered).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    // 过期时间戳 → 401
    let r = deliver(
        &app,
        &path,
        &signed(&secret, now - 600, "sig-2", body),
        body,
    )
    .await;
    assert_eq!(
        (
            r.status,
            code(&r.json),
            r.json["error"]["details"]["reason"].clone()
        ),
        (
            UNAUTHORIZED,
            "HOOK_CREDENTIAL_INVALID",
            json!("timestamp_expired")
        )
    );
    // 头里的事件号与正文不一致 → 401
    let r = deliver(&app, &path, &signed(&secret, now, "other", body), body).await;
    assert_eq!(
        (r.status, r.json["error"]["details"]["reason"].clone()),
        (UNAUTHORIZED, json!("event_mismatch"))
    );
    // 不降级：Bearer 头对签名端点无效
    let r = deliver(&app, &path, &bearer(&secret), body).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    assert_eq!(runs(&pools, fx.automation).await, 1);

    // 再建 = 换密钥，旧密钥失效
    let ep2 = endpoint(&app, &fx.one, "signature").await;
    let secret2 = ep2["credential"].as_str().unwrap().to_string();
    assert_ne!(secret, secret2);
    let r = deliver(&app, &path, &signed(&secret, now, "sig-3", body), body).await;
    assert_eq!(r.status, UNAUTHORIZED);
    let body3 = r#"{"eventId":"sig-3","amount":12.5}"#;
    let r = deliver(&app, &path, &signed(&secret2, now, "sig-3", body3), body3).await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);
}

/// review F1 / F6 / F7：停用签名端点后没有密钥了——正确签名、错误签名都是 401（不是 500），不入队；
/// 另一个编辑重新生成后端点归他（created_by = 最后生成的人），新密钥能投递，旧密钥 401。
#[tokio::test]
async fn t3_disabled_signature_endpoint_answers_401_and_regenerated_by_last_creator() {
    ensure_instance_key();
    let Some((app, pools)) = build(|s| s).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let fx = webhook_automation(&app).await;
    let ep = endpoint(&app, &fx.one, "signature").await;
    let secret = ep["credential"].as_str().unwrap().to_string();
    let endpoint_id = Uuid::parse_str(ep["endpointId"].as_str().unwrap()).unwrap();
    let path = format!("/api/v1/public/hooks/{endpoint_id}");
    let now = Utc::now().timestamp();
    let body = r#"{"eventId":"sig-off","amount":12.5}"#;

    // 停用：幂等 204；密钥随之作废
    let (st, _) = call(&app, "DELETE", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(st, NO_CONTENT);
    let sealed: Option<String> =
        sqlx::query_scalar("SELECT secret_enc FROM mt_meta.hook_endpoint WHERE id = $1")
            .bind(endpoint_id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert!(sealed.is_none(), "停用后不再存密钥");

    // 正确签名 / 错误签名 / 缺头：都是 401，且不写收件、不入队
    for headers in [
        signed(&secret, now, "sig-off", body),
        signed("wrong-secret", now, "sig-off", body),
        signed(
            &secret,
            now,
            "sig-off",
            r#"{"eventId":"sig-off","amount":1}"#,
        ),
    ] {
        let r = deliver(&app, &path, &headers, body).await;
        assert_eq!(
            (r.status, code(&r.json)),
            (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID"),
            "{}",
            r.text
        );
        assert_eq!(
            r.json["error"]["details"]["reason"],
            json!("mismatch"),
            "{}",
            r.text
        );
    }
    assert_eq!(
        (
            runs(&pools, fx.automation).await,
            receipts(&pools, endpoint_id).await
        ),
        (0, 0)
    );

    // 重新生成（启用 + 换密钥）：版本 +1，新密钥能投，旧密钥仍然 401
    let ep2 = endpoint(&app, &fx.one, "signature").await;
    assert_eq!(ep2["version"], 2);
    assert_eq!(ep2["status"], "enabled");
    let secret2 = ep2["credential"].as_str().unwrap().to_string();
    assert_ne!(secret, secret2);
    let r = deliver(&app, &path, &signed(&secret, now, "sig-off", body), body).await;
    assert_eq!(r.status, UNAUTHORIZED, "{}", r.text);
    let body2 = r#"{"eventId":"sig-on","amount":12.5}"#;
    let r = deliver(&app, &path, &signed(&secret2, now, "sig-on", body2), body2).await;
    assert_eq!(r.status, ACCEPTED, "{}", r.text);
    assert_eq!(runs(&pools, fx.automation).await, 1);

    // review F6：再次生成时 created_by 换成这次操作的人（测试用的 app 固定了身份，这里直接在库层验）
    let other = Uuid::new_v4();
    let base_id = Uuid::parse_str(&base_of(&app, fx.automation).await).unwrap();
    let (again, how) = mt_db::hook_endpoints::create(
        &pools.meta,
        mt_db::hook_endpoints::NewHookEndpoint {
            automation_id: fx.automation,
            base_id,
            mode: mt_db::hook_endpoints::HookMode::Signature,
            credential_hash: "h".into(),
            secret_enc: Some("enc1:x".into()),
            fields: Vec::new(),
            retention_days: 7,
            created_by: other,
        },
        "入账",
    )
    .await
    .unwrap();
    assert_eq!(how, mt_db::hook_endpoints::Created::Reissue);
    assert_eq!(again.version, 3);
    assert_eq!(again.created_by, other);
    let (_, meta) = call(&app, "GET", &format!("{}/hook-endpoint", fx.one), None).await;
    assert_eq!(meta["version"], 3);
    assert_eq!(meta["createdBy"]["id"], json!(other.to_string()));
}

// ── T3-1：拒绝矩阵，每一条都不入队 ──

#[tokio::test]
async fn t3_1_rejections_do_not_enqueue() {
    ensure_instance_key();
    // 限流上限调到 5，验限流
    let throttle = Arc::new(LoginThrottle::new(Duration::from_secs(60), 5));
    let Some((app, pools)) = build(|s| s.hook_throttle(throttle.clone())).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let fx = webhook_automation(&app).await;
    let ep = endpoint(&app, &fx.one, "signature").await;
    let secret = ep["credential"].as_str().unwrap().to_string();
    let endpoint_id = Uuid::parse_str(ep["endpointId"].as_str().unwrap()).unwrap();
    let path = format!("/api/v1/public/hooks/{endpoint_id}");
    let now = Utc::now().timestamp();

    // 触发器不是 webhook_received 的自动化不能建端点
    let note = json!([{ "key": "n", "type": "send_notification", "config": { "to": { "kind": "base" }, "title": "x" } }]);
    let (st, a) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", "00000000-0000-0000-0000-000000000000"),
        Some(json!({ "tableId": fx.table, "name": "x", "trigger": { "type": "manual" }, "steps": note })),
    )
    .await;
    assert_eq!(st, NOT_FOUND, "{a}");
    let (st, a) = call(
        &app,
        "POST",
        &format!(
            "/api/v1/bases/{}/automations",
            base_of(&app, fx.automation).await
        ),
        Some(json!({ "tableId": fx.table, "name": "没发布", "trigger": { "type": "webhook_received", "config": { "fields": [{ "name": "a", "type": "number", "required": true }] } }, "steps": note })),
    )
    .await;
    assert_eq!(st, CREATED, "{a}");
    let unpublished = format!("/api/v1/automations/{}", id(&a));
    let (st, e) = call(
        &app,
        "POST",
        &format!("{unpublished}/hook-endpoint"),
        Some(json!({ "mode": "bearer" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (CONFLICT, "AUTOMATION_NOT_PUBLISHED"),
        "{e}"
    );

    // 端点不存在 → 404
    let r = deliver(
        &app,
        "/api/v1/public/hooks/00000000-0000-0000-0000-000000000000",
        &bearer("x"),
        "{}",
    )
    .await;
    assert_eq!((r.status, code(&r.json)), (NOT_FOUND, "RESOURCE_NOT_FOUND"));

    let good = r#"{"eventId":"m-1","amount":38.5}"#;
    // 缺凭据
    let r = deliver(&app, &path, &[], good).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (UNAUTHORIZED, "HOOK_CREDENTIAL_INVALID")
    );
    // 过期签名
    let r = deliver(&app, &path, &signed(&secret, now - 600, "m-1", good), good).await;
    assert_eq!(r.status, UNAUTHORIZED);
    // 原文改变
    let r = deliver(
        &app,
        &path,
        &signed(&secret, now, "m-1", good),
        r#"{"eventId":"m-1","amount":1}"#,
    )
    .await;
    assert_eq!(r.status, UNAUTHORIZED);
    // 金额为对象 → 400 指到 body.amount
    let bad = r#"{"eventId":"m-1","amount":{"v":38.5}}"#;
    let r = deliver(&app, &path, &signed(&secret, now, "m-1", bad), bad).await;
    assert_eq!(
        (r.status, code(&r.json), field(&r.json)),
        (BAD_REQUEST, "VALIDATION_FAILED", "body.amount"),
        "{}",
        r.text
    );
    // 未声明的字段（外部想改成已确认）→ 400
    let bad = r#"{"eventId":"m-1","amount":38.5,"status":"已确认"}"#;
    let r = deliver(&app, &path, &signed(&secret, now, "m-1", bad), bad).await;
    assert_eq!(
        (r.status, field(&r.json)),
        (BAD_REQUEST, "body.status"),
        "{}",
        r.text
    );
    // 缺事件号
    let bad = r#"{"amount":38.5}"#;
    let r = deliver(&app, &path, &signed(&secret, now, "m-1", bad), bad).await;
    assert_eq!(
        (r.status, field(&r.json)),
        (BAD_REQUEST, "body.eventId"),
        "{}",
        r.text
    );
    // 不是 JSON 对象
    let bad = "[1,2]";
    let r = deliver(&app, &path, &signed(&secret, now, "m-1", bad), bad).await;
    assert_eq!(r.status, BAD_REQUEST);
    // 请求过大（64 KB 上限）→ 413
    let big = format!(
        r#"{{"eventId":"m-1","amount":38.5,"memo":"{}"}}"#,
        "x".repeat(hook::MAX_HOOK_BODY_BYTES)
    );
    let r = deliver(&app, &path, &signed(&secret, now, "m-1", &big), &big).await;
    assert_eq!(r.status, PAYLOAD_TOO_LARGE, "{}", r.text);
    assert_eq!(
        (
            runs(&pools, fx.automation).await,
            receipts(&pools, endpoint_id).await
        ),
        (0, 0),
        "拒绝的请求一个都不能入队"
    );

    // 限流：5 次通过后第 6 次 429（记的是验过凭据的请求，不管正文对不对）
    // 前面验过凭据的 400 也计了数，先清掉再数
    throttle.clear(&(endpoint_id.to_string(), String::new()));
    for i in 0..5 {
        let body = format!(r#"{{"eventId":"r-{i}","amount":{i}}}"#);
        let event = format!("r-{i}");
        let r = deliver(&app, &path, &signed(&secret, now, &event, &body), &body).await;
        assert_eq!(r.status, ACCEPTED, "{}", r.text);
    }
    let r = deliver(&app, &path, &signed(&secret, now, "r-9", good), good).await;
    assert_eq!((r.status, code(&r.json)), (TOO_MANY, "RATE_LIMIT_EXCEEDED"));
    assert_eq!(runs(&pools, fx.automation).await, 5);
}

async fn base_of(app: &Router, automation: Uuid) -> String {
    let (_, a) = call(
        app,
        "GET",
        &format!("/api/v1/automations/{automation}"),
        None,
    )
    .await;
    a["baseId"].as_str().unwrap().to_string()
}

// ── T3-2：并发同事件一次入队；排队失败重投可受理；执行器重试只写一笔 ──

#[tokio::test]
async fn t3_2_concurrent_deliveries_enqueue_once_and_worker_writes_once() {
    let Some((app, pools)) = build(|s| s).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let fx = webhook_automation(&app).await;
    let ep = endpoint(&app, &fx.one, "bearer").await;
    let credential = ep["credential"].as_str().unwrap().to_string();
    let endpoint_id = Uuid::parse_str(ep["endpointId"].as_str().unwrap()).unwrap();
    let path = format!("/api/v1/public/hooks/{endpoint_id}");
    let body = r#"{"eventId":"same","amount":38.5,"memo":"打车"}"#;

    // 并发 10 次同一事件：一次受理、九次 duplicate，受理号全一样
    let mut set = JoinSet::new();
    for _ in 0..10 {
        let app = app.clone();
        let path = path.clone();
        let credential = credential.clone();
        let body = body.to_string();
        set.spawn(async move { deliver(&app, &path, &bearer(&credential), &body).await });
    }
    let mut seen = BTreeSet::new();
    let mut accepted = 0;
    let mut duplicates = 0;
    while let Some(r) = set.join_next().await {
        let r = r.unwrap();
        assert_eq!(r.status, ACCEPTED, "{}", r.text);
        if r.json["duplicate"] == false {
            accepted += 1;
        } else {
            duplicates += 1;
        }
        seen.insert(r.json["receipt"].as_str().unwrap().to_string());
    }
    assert_eq!((accepted, duplicates, seen.len()), (1, 9, 1));
    assert_eq!(
        (
            runs(&pools, fx.automation).await,
            receipts(&pools, endpoint_id).await
        ),
        (1, 1)
    );

    // 模拟排队事务失败：自动化在收件与入队之间没了 → 整个事务回滚，收件不落地；
    // 恢复后重投同一事件能被受理（不是 duplicate）
    sqlx::query("UPDATE mt_meta.automation SET deleted_at = now() WHERE id = $1")
        .bind(fx.automation)
        .execute(&pools.meta)
        .await
        .unwrap();
    let lost = r#"{"eventId":"retry-me","amount":2,"memo":"饭"}"#;
    let ep_row = mt_db::hook_endpoints::get(&pools.meta, endpoint_id)
        .await
        .unwrap();
    let err = mt_db::hook_endpoints::receive(
        &pools.meta,
        &ep_row,
        "retry-me",
        "hash",
        json!({ "amount": 2, "memo": "饭" }),
        Utc::now(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    assert_eq!(receipts(&pools, endpoint_id).await, 1, "事务失败收件不落地");
    // 对外：这时收件是 403，同样不入队
    let r = deliver(&app, &path, &bearer(&credential), lost).await;
    assert_eq!((r.status, code(&r.json)), (FORBIDDEN, "HOOK_CLOSED"));
    sqlx::query("UPDATE mt_meta.automation SET deleted_at = NULL WHERE id = $1")
        .bind(fx.automation)
        .execute(&pools.meta)
        .await
        .unwrap();
    let r = deliver(&app, &path, &bearer(&credential), lost).await;
    assert_eq!(
        (r.status, r.json["duplicate"].as_bool()),
        (ACCEPTED, Some(false)),
        "{}",
        r.text
    );
    assert_eq!(runs(&pools, fx.automation).await, 2);

    // 执行器跑完：同一自动化的运行串行认领、分几轮；两笔运行各写一条。库是各用例共用的，
    // 认领是全局的，所以只数这条自动化的运行
    let client = mt_worker::http_client().unwrap();
    drain(&pools, &client).await;
    assert_eq!(finished(&pools, fx.automation).await, 2);
    let rows = records(&app, &fx.view).await;
    let amounts: Vec<f64> = rows
        .iter()
        .map(|r| r[fx.amount.as_str()].as_f64().unwrap())
        .collect();
    assert_eq!(amounts, vec![38.5, 2.0], "{rows:?}");
    // 规则没映射「状态」：Webhook 发什么都不会把它改成已确认
    assert!(
        rows.iter().all(|r| r[fx.status.as_str()].is_null()),
        "{rows:?}"
    );
    // 模拟执行器在「记录已写入、步骤检查点还没存」时崩了：运行打回队列、检查点清掉，重跑时
    // 来源事件唯一约束保证不重复落账
    sqlx::query(
        "DELETE FROM mt_meta.automation_execution_checkpoint WHERE run_id IN \
         (SELECT id FROM mt_meta.automation_run WHERE automation_id = $1)",
    )
    .bind(fx.automation)
    .execute(&pools.meta)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE mt_meta.automation_run SET status = 'queued', finished_at = NULL, steps = '[]' WHERE automation_id = $1 AND status = 'success'",
    )
    .bind(fx.automation)
    .execute(&pools.meta)
    .await
    .unwrap();
    drain(&pools, &client).await;
    assert_eq!(
        finished(&pools, fx.automation).await,
        2,
        "重试后两笔运行都应是 success"
    );
    let rows = records(&app, &fx.view).await;
    assert_eq!(rows.len(), 2, "重试不新增数据：{rows:?}");

    // 两个循环项共用同一创建节点。断点重跑同一路径时才应该去重。
    let (status, table) = call(&app, "GET", &format!("/api/v1/tables/{}", fx.table), None).await;
    assert_eq!(status, OK);
    let title = id(table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "标题")
        .unwrap());
    let (status,draft) = call(&app,"PUT",&fx.one,Some(json!({
        "name":"逐项入账","tableId":fx.table,
        "trigger":{"type":"webhook_received","config":{"fields":[{"name":"amount","type":"number","required":true}]}},
        "steps":[
            {"type":"find_records","key":"find","config":{"tableId":fx.table,"sort":[],"limit":2}},
            {"type":"loop","key":"each","config":{"findStepKey":"find","steps":[
                {"key":"write","type":"create_record","config":{"tableId":fx.table,"fields":{(title):"{{item.id}}"}}}
            ]}}
        ]
    }))).await;
    assert_eq!(status, OK, "{draft}");
    let (status, published) = call(&app, "POST", &format!("{}/publish", fx.one), None).await;
    assert_eq!(status, OK, "{published}");
    let ep = mt_db::hook_endpoints::get(&pools.meta, endpoint_id)
        .await
        .unwrap();
    mt_db::hook_endpoints::receive(
        &pools.meta,
        &ep,
        "loop-two",
        "hash",
        json!({"amount":1}),
        Utc::now(),
    )
    .await
    .unwrap();
    drain(&pools, &client).await;
    assert_eq!(finished(&pools, fx.automation).await, 3);
    assert_eq!(records(&app, &fx.view).await.len(), 4);
    let keys:Vec<String>=sqlx::query_scalar("SELECT source_step_key FROM mt_data.record WHERE table_id=$1 AND source_event_id='loop-two' ORDER BY source_step_key")
       .bind(fx.table).fetch_all(&pools.data).await.unwrap();
    assert_eq!(
        keys,
        vec![
            format!("{}/each/0/write", fx.automation),
            format!("{}/each/1/write", fx.automation)
        ]
    );
    sqlx::query("DELETE FROM mt_meta.automation_execution_checkpoint WHERE run_id IN (SELECT id FROM mt_meta.automation_run WHERE automation_id=$1 AND id IN (SELECT run_id FROM mt_meta.automation_run_input WHERE payload->>'eventId'='loop-two'))")
        .bind(fx.automation).execute(&pools.meta).await.unwrap();
    let replayed = sqlx::query("UPDATE mt_meta.automation_run SET status='queued',steps='[]',finished_at=NULL WHERE automation_id=$1 AND id IN (SELECT run_id FROM mt_meta.automation_run_input WHERE payload->>'eventId'='loop-two')")
        .bind(fx.automation).execute(&pools.meta).await.unwrap();
    assert_eq!(replayed.rows_affected(), 1);
    drain(&pools, &client).await;
    assert_eq!(finished(&pools, fx.automation).await, 3);
    assert_eq!(records(&app, &fx.view).await.len(), 4);
}

/// 这条自动化已结束且成功的运行数。
async fn finished(pools: &mt_db::Pools, automation: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.automation_run WHERE automation_id = $1 AND status = 'success'",
    )
    .bind(automation)
    .fetch_one(&pools.meta)
    .await
    .unwrap()
}

/// 签名模式要把密钥加密入库，用的是实例密钥 MT_MODEL_SECRET_KEY；测试进程里没有 .env，自己给一个
/// （与 automation_retry 同一做法，只设一次）。
fn ensure_instance_key() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        std::env::set_var(
            "MT_MODEL_SECRET_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        );
    });
}

/// 跑到没有可认领的运行为止。
async fn drain(pools: &mt_db::Pools, client: &reqwest::Client) -> usize {
    let mut total = 0;
    loop {
        let n = mt_worker::run_once(pools, client, TZ, 10, Default::default())
            .await
            .unwrap();
        total += n;
        if n == 0 {
            return total;
        }
    }
}

/// 出站 Webhook 的签名格式不因入站而变（T3-1 回归项）：仍是 "<秒>.<请求体>" 的 HMAC。
#[test]
fn t3_outbound_webhook_signature_format_unchanged() {
    assert_eq!(
        webhook::sign("k", 1, "b"),
        webhook::sign_input(b"k", b"1.b")
    );
}
