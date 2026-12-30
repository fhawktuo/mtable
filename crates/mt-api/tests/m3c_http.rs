//! M3 合同（docs/API-M3.md）§4 自动化、§5 按钮走一遍真实 HTTP：草稿 / 发布 / 启停、手动跑与
//! 运行日志、参数校验、按钮绑定与点击的 409。连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use common::{call, code, test_db_url};
use mt_api::{router, state::AppState};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const ACCEPTED: StatusCode = StatusCode::ACCEPTED;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const UNPROCESSABLE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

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

/// 连一次库、建默认身份，按给定开关组一个 router（默认脚手架不允许内网地址）。
async fn build(allow_private: bool) -> Option<Router> {
    build_with_pools(allow_private).await.map(|(app, _)| app)
}

async fn build_with_pools(allow_private: bool) -> Option<(Router, Arc<mt_db::Pools>)> {
    let cfg = mt_db::DbConfig::new(test_db_url()?, 3, 4, 2, 1).unwrap();
    let pools = Arc::new(mt_db::Pools::connect(&cfg).await.unwrap());
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    Some((
        router(
            AppState::with_actor(pools.clone(), actor).with_webhook_allow_private(allow_private),
        ),
        pools,
    ))
}

async fn new_base(app: &Router) -> String {
    let (st, base) = call(
        app,
        "POST",
        "/api/v1/bases",
        Some(
            json!({ "name": format!("m3c-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) }),
        ),
    )
    .await;
    assert_eq!(st, CREATED, "{base}");
    id(&base)
}

/// 一张表：标题（主）/ 金额（数字）。返回 (tableId, 标题字段 id, 金额字段 id)。
async fn new_table(app: &Router, base: &str) -> (String, String, String) {
    let (st, table) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "任务", "primaryFieldName": "标题",
            "fields": [{ "name": "金额", "type": "number", "defaultValue": 0 }]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{table}");
    let fields = table["fields"].as_array().unwrap();
    let find = |name: &str| {
        fields
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    (id(&table), find("标题"), find("金额"))
}

async fn new_record(app: &Router, table: &str, title: &str) -> String {
    let schema = {
        let (_, t) = call(app, "GET", &format!("/api/v1/tables/{table}"), None).await;
        t
    };
    let title_field = schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["isPrimary"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, rec) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/records"),
        Some(json!({ "data": { title_field: title } })),
    )
    .await;
    assert_eq!(st, CREATED, "{rec}");
    id(&rec)
}

/// 最省事的合法步骤：发一条站内通知。
fn note(title: &str) -> Value {
    json!({
        "key": "n", "type": "send_notification",
        "config": { "to": { "kind": "base" }, "title": title }
    })
}

fn note_steps(title: &str) -> Value {
    json!([note(title)])
}

#[tokio::test]
async fn automation_lifecycle_over_http() {
    let Some(app) = build(false).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let base = new_base(&app).await;
    let (table, title, _amount) = new_table(&app, &base).await;
    let list_path = format!("/api/v1/bases/{base}/automations");
    let _ = title;

    // ── 列表：空；Base 不存在 → 404
    let (st, list) = call(&app, "GET", &list_path, None).await;
    assert_eq!((st, list["items"].as_array().unwrap().len()), (OK, 0));
    let (st, e) = call(
        &app,
        "GET",
        &format!("/api/v1/bases/{}/automations", uuid::Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"));

    // ── 新建：步骤不能为空；触发器表的字段写错，错误指到字段
    let (st, e) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({ "tableId": table, "name": "空步骤", "trigger": { "type": "record_created" }, "steps": [] })),
    )
    .await;
    assert_eq!(
        (st, code(&e), field(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED", "steps")
    );
    let (st, e) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({ "tableId": uuid::Uuid::now_v7().to_string(), "name": "别的表", "trigger": { "type": "record_created" }, "steps": note_steps("x") })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"));
    // 表在别的 Base 里 → 400 指到 tableId
    let base2 = new_base(&app).await;
    let (table2, _, _) = new_table(&app, &base2).await;
    let (st, e) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({ "tableId": table2, "name": "别的 Base 的表", "trigger": { "type": "record_created" }, "steps": note_steps("x") })),
    )
    .await;
    assert_eq!((st, field(&e)), (BAD_REQUEST, "tableId"));
    // 内网地址：http_request 和 Webhook 共用一把开关
    let (st, e) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({ "tableId": table, "name": "打内网", "trigger": { "type": "record_created" }, "steps": [
            { "key": "h", "type": "http_request", "config": { "url": "http://192.168.1.10/hook", "method": "POST" } }
        ] })),
    )
    .await;
    assert_eq!(
        (st, code(&e), field(&e)),
        (
            UNPROCESSABLE,
            "WEBHOOK_TARGET_REJECTED",
            "steps[0].config.url"
        )
    );

    let (st, a) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({ "tableId": table, "name": "新记录提醒", "description": "试试", "trigger": { "type": "record_created" }, "steps": note_steps("来了") })),
    )
    .await;
    assert_eq!(st, CREATED, "{a}");
    let aid = id(&a);
    assert_eq!(
        (
            a["active"].as_bool(),
            a["publishedAt"].clone(),
            a["hasDraft"].as_bool(),
            a["lastRunAt"].clone(),
            a["nextRunAt"].clone(),
            a["baseId"].clone(),
            a["steps"][0]["config"]["title"].clone()
        ),
        (
            Some(false),
            Value::Null,
            Some(false),
            Value::Null,
            Value::Null,
            json!(base),
            json!("来了")
        )
    );
    let one = format!("/api/v1/automations/{aid}");

    // ── 没发布：不能启用、不能手动跑
    let (st, e) = call(&app, "PATCH", &one, Some(json!({ "active": true }))).await;
    assert_eq!((st, code(&e)), (CONFLICT, "AUTOMATION_NOT_PUBLISHED"));
    let (st, e) = call(&app, "POST", &format!("{one}/run"), Some(json!({}))).await;
    assert_eq!((st, code(&e)), (CONFLICT, "AUTOMATION_NOT_PUBLISHED"));

    // ── 发布 → 启用；再改进草稿，丢草稿回到线上
    let (st, a) = call(&app, "POST", &format!("{one}/publish"), None).await;
    assert_eq!(st, OK, "{a}");
    assert!(a["publishedAt"].is_string());
    let (st, a) = call(
        &app,
        "PATCH",
        &one,
        Some(json!({ "active": true, "name": "改名了" })),
    )
    .await;
    assert_eq!(
        (st, a["active"].as_bool(), a["name"].as_str()),
        (OK, Some(true), Some("改名了"))
    );
    let (st, a) = call(
        &app,
        "PUT",
        &one,
        Some(json!({ "tableId": table, "name": "改名了", "trigger": { "type": "record_created" }, "steps": note_steps("草稿里的") })),
    )
    .await;
    assert_eq!(
        (
            st,
            a["hasDraft"].as_bool(),
            a["steps"][0]["config"]["title"].clone()
        ),
        (OK, Some(true), json!("草稿里的"))
    );
    let (st, a) = call(&app, "DELETE", &format!("{one}/draft"), None).await;
    assert_eq!(
        (
            st,
            a["hasDraft"].as_bool(),
            a["steps"][0]["config"]["title"].clone()
        ),
        (OK, Some(false), json!("来了"))
    );
    let (st, _) = call(&app, "DELETE", &format!("{one}/draft"), None).await;
    assert_eq!(st, OK);

    // ── 手动跑：记录类触发器要带记录；记录得在表里
    let (st, e) = call(&app, "POST", &format!("{one}/run"), Some(json!({}))).await;
    assert_eq!(
        (st, code(&e), field(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED", "recordId")
    );
    let (st, e) = call(
        &app,
        "POST",
        &format!("{one}/run"),
        Some(json!({ "recordId": uuid::Uuid::now_v7() })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"));
    let rid = new_record(&app, &table, "第一条").await;
    let (st, r) = call(
        &app,
        "POST",
        &format!("{one}/run"),
        Some(json!({ "recordId": rid })),
    )
    .await;
    assert_eq!(st, ACCEPTED, "{r}");
    let run1 = r["runId"].as_str().unwrap().to_string();

    // ── 运行日志：形状、筛选、翻页参数、校验
    let runs = format!("{one}/runs");
    let (st, page) = call(&app, "GET", &runs, None).await;
    assert_eq!(st, OK, "{page}");
    let first = &page["runs"][0].clone();
    assert_eq!(
        (
            page["runs"].as_array().unwrap().len(),
            first["id"].clone(),
            first["status"].as_str(),
            first["trigger"]["recordId"].clone(),
            first["trigger"].clone()["manual"].as_bool(),
            first["steps"].as_array().unwrap().len(),
            first["error"].clone(),
            page["nextCursor"].clone()
        ),
        (
            1,
            json!(run1),
            Some("queued"),
            json!(rid),
            Some(true),
            0,
            Value::Null,
            Value::Null
        )
    );
    let (st, page) = call(&app, "GET", &format!("{runs}?status=success"), None).await;
    assert_eq!((st, page["runs"].as_array().unwrap().len()), (OK, 0));
    for (query, f) in [
        ("status=done", "status"),
        ("limit=0", "limit"),
        ("foo=1", "foo"),
    ] {
        let (st, e) = call(&app, "GET", &format!("{runs}?{query}"), None).await;
        assert_eq!(
            (st, code(&e), field(&e)),
            (BAD_REQUEST, "VALIDATION_FAILED", f),
            "{query}"
        );
    }
    let (_, e) = call(&app, "GET", &format!("{runs}?cursor=nope"), None).await;
    assert_eq!(code(&e), "CURSOR_INVALID");
    let (st, run) = call(&app, "GET", &format!("{runs}/{run1}"), None).await;
    assert_eq!(
        (
            st,
            run["id"].as_str(),
            run["startedAt"].clone(),
            run["finishedAt"].clone()
        ),
        (OK, Some(run1.as_str()), Value::Null, Value::Null)
    );
    let (st, e) = call(&app, "GET", &format!("{runs}/not-a-uuid"), None).await;
    assert_eq!((st, field(&e)), (BAD_REQUEST, "runId"));
    let (st, e) = call(
        &app,
        "GET",
        &format!("{runs}/{}", uuid::Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"));

    // ── 重新运行 = 同一上下文再排一条
    let (st, r) = call(&app, "POST", &format!("{runs}/{run1}/rerun"), None).await;
    assert_eq!(st, ACCEPTED, "{r}");
    let run2 = r["runId"].as_str().unwrap().to_string();
    assert_ne!(run1, run2);
    let (_, page) = call(&app, "GET", &format!("{runs}?limit=1"), None).await;
    assert_eq!(
        (
            page["runs"].as_array().unwrap().len(),
            page["nextCursor"].is_string()
        ),
        (1, true)
    );
    let (_, page2) = call(
        &app,
        "GET",
        &format!(
            "{runs}?limit=1&cursor={}",
            page["nextCursor"].as_str().unwrap()
        ),
        None,
    )
    .await;
    assert_eq!(
        (
            page2["runs"][0].clone()["id"].as_str(),
            page2["nextCursor"].clone()
        ),
        (Some(run1.as_str()), Value::Null)
    );

    // ── 软删：之后一切 404
    let (st, _) = call(&app, "DELETE", &one, None).await;
    assert_eq!(st, NO_CONTENT);
    for (method, path) in [
        ("GET", one.as_str()),
        ("GET", format!("{one}/runs").leak() as &str),
    ] {
        let (st, e) = call(&app, method, path, None).await;
        assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{path}");
    }
    let (_, list) = call(&app, "GET", &list_path, None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn button_click_over_http() {
    let Some(app) = build(false).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let base = new_base(&app).await;
    let (table, _title, _amount) = new_table(&app, &base).await;
    let rid = new_record(&app, &table, "要点按钮的").await;
    let list_path = format!("/api/v1/bases/{base}/automations");

    // 自动化：按钮触发，动作用触发记录更新金额
    let (_, t) = call(&app, "GET", &format!("/api/v1/tables/{table}"), None).await;
    let amount = t["fields"]
        .clone()
        .clone()
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "金额")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // 按钮字段要先于触发器存在：先建一个不绑定的按钮，再建自动化，再改绑
    let fields = format!("/api/v1/tables/{table}/fields");
    let (st, btn) = call(
        &app,
        "POST",
        &fields,
        Some(json!({ "name": "完成", "type": "button", "options": { "label": "完成", "color": "green" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{btn}");
    assert_eq!(btn["options"]["automationId"].clone(), Value::Null);
    let btn_id = id(&btn);

    let click = format!("/api/v1/records/{rid}/buttons/{btn_id}/click");
    let (st, e) = call(&app, "POST", &click, None).await;
    assert_eq!((st, code(&e)), (CONFLICT, "BUTTON_UNBOUND"));

    let (st, a) = call(
        &app,
        "POST",
        &list_path,
        Some(json!({
            "tableId": table, "name": "点一下记一笔",
            "trigger": { "type": "button_clicked", "config": { "fieldId": btn_id } },
            "steps": [{
                "key": "u", "type": "update_record",
                "config": { "tableId": table, "target": { "kind": "trigger" }, "fields": { amount.clone(): 1 } }
            }]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{a}");
    let aid = id(&a);
    let one = format!("/api/v1/automations/{aid}");

    // 改绑到这条自动化
    let (st, btn) = call(
        &app,
        "PATCH",
        &format!("/api/v1/fields/{btn_id}"),
        Some(json!({ "options": { "label": "完成", "color": "blue", "automationId": aid } })),
    )
    .await;
    assert_eq!(
        (st, btn["options"].clone()["automationId"].as_str()),
        (OK, Some(aid.as_str())),
        "{btn}"
    );

    // 没发布 → 409；发布但没启用 → 409；启用了 → 202；一秒内再点 → 合并
    let (st, e) = call(&app, "POST", &click, None).await;
    assert_eq!(
        (st, code(&e), e["error"].clone()["message"].as_str()),
        (
            CONFLICT,
            "AUTOMATION_NOT_ACTIVE",
            Some("这个按钮绑定的自动化还没发布")
        )
    );
    call(&app, "POST", &format!("{one}/publish"), None).await;
    let (st, e) = call(&app, "POST", &click, None).await;
    assert_eq!(
        (st, code(&e), e["error"].clone()["message"].as_str()),
        (
            CONFLICT,
            "AUTOMATION_NOT_ACTIVE",
            Some("这个按钮绑定的自动化已停用")
        )
    );
    call(&app, "PATCH", &one, Some(json!({ "active": true }))).await;
    let (st, r) = call(&app, "POST", &click, None).await;
    assert_eq!((st, r["merged"].as_bool()), (ACCEPTED, Some(false)), "{r}");
    let run_id = r["runId"].as_str().unwrap().to_string();
    let (st, r2) = call(&app, "POST", &click, None).await;
    assert_eq!(
        (st, r2["runId"].as_str(), r2["merged"].as_bool()),
        (ACCEPTED, Some(run_id.as_str()), Some(true))
    );
    let (_, run) = call(&app, "GET", &format!("{one}/runs/{run_id}"), None).await;
    assert_eq!(
        (
            run["trigger"].clone()["type"].as_str(),
            run["trigger"]["recordId"].clone(),
            run["trigger"]["fieldId"].clone(),
            run["trigger"].clone()["manual"].as_bool()
        ),
        (
            Some("button_clicked"),
            json!(rid),
            json!(btn_id),
            Some(false)
        )
    );

    // 点错地方：不是按钮的字段 → 400；字段不在表里 → 404；路径不是 UUID → 400 指到参数名
    let title_field = t["fields"]
        .clone()
        .clone()
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["isPrimary"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/records/{rid}/buttons/{title_field}/click"),
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e), field(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED", "fieldId")
    );
    let (st, _) = call(
        &app,
        "POST",
        &format!(
            "/api/v1/records/{rid}/buttons/{}/click",
            uuid::Uuid::now_v7()
        ),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/records/{rid}/buttons/x/click"),
        None,
    )
    .await;
    assert_eq!((st, field(&e)), (BAD_REQUEST, "fieldId"));
    let (st, _) = call(
        &app,
        "POST",
        &format!(
            "/api/v1/records/{}/buttons/{btn_id}/click",
            uuid::Uuid::now_v7()
        ),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND);

    // 绑定别的 Base 的自动化 → 400 指到 options.automationId
    let base2 = new_base(&app).await;
    let (table2, _, _) = new_table(&app, &base2).await;
    let (_, a2) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base2}/automations"),
        Some(json!({ "tableId": table2, "name": "别处的", "trigger": { "type": "record_created" }, "steps": note_steps("x") })),
    )
    .await;
    let a2_id = id(&a2);
    let (st, e) = call(
        &app,
        "POST",
        &fields,
        Some(json!({ "name": "坏按钮", "type": "button", "options": { "label": "坏", "color": "red", "automationId": a2_id } })),
    )
    .await;
    assert_eq!(
        (st, code(&e), field(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED", "options.automationId")
    );

    // 自动化删掉：按钮配置不动，点击 409 并说明是哪一种
    let (st, _) = call(&app, "DELETE", &one, None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, e) = call(&app, "POST", &click, None).await;
    assert_eq!(
        (st, code(&e), e["error"].clone()["message"].as_str()),
        (
            CONFLICT,
            "AUTOMATION_NOT_ACTIVE",
            Some("这个按钮绑定的自动化已被删除")
        )
    );
    let (_, btn) = call(&app, "GET", &format!("/api/v1/tables/{table}"), None).await;
    let fields_now = btn["fields"].clone();
    let still = fields_now
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == btn_id)
        .unwrap();
    assert_eq!(
        still["options"]["automationId"].as_str(),
        Some(aid.as_str())
    );
}

#[tokio::test]
async fn failed_notification_delivery_can_be_retried_over_http() {
    let Some((app, pools)) = build_with_pools(false).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let base = new_base(&app).await;
    let (table, _, _) = new_table(&app, &base).await;
    let (st, automation) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/automations"),
        Some(json!({
            "tableId": table,
            "name": "外发重试",
            "trigger": { "type": "manual" },
            "steps": [{ "key": "notify", "type": "send_notification", "config": {
                "to": { "kind": "base" }, "channels": ["email"], "title": "提醒"
            }}]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{automation}");
    let automation_id = id(&automation);
    let (st, _) = call(
        &app,
        "POST",
        &format!("/api/v1/automations/{automation_id}/publish"),
        None,
    )
    .await;
    assert_eq!(st, OK);
    let (st, run) = call(
        &app,
        "POST",
        &format!("/api/v1/automations/{automation_id}/run"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, ACCEPTED, "{run}");
    let run_id = uuid::Uuid::parse_str(run["runId"].as_str().unwrap()).unwrap();
    mt_db::notification_deliveries::enqueue(
        &pools.meta,
        &[mt_db::notification_deliveries::NewDelivery {
            run_id,
            base_id: uuid::Uuid::parse_str(&base).unwrap(),
            step_path: "notify".into(),
            channel: "email".into(),
            recipient_key: "test-user".into(),
            recipient_id: None,
            title: "提醒".into(),
            body: Some("正文".into()),
        }],
    )
    .await
    .unwrap();
    let delivery_id: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM mt_meta.notification_delivery WHERE run_id=$1 AND step_path='notify'",
    )
    .bind(run_id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    // 禁用 SMTP 后保留队列。恢复时才认领，不消耗此前的尝试次数。
    let mut settings = mt_core::settings::NotificationSettings::default();
    assert!(
        mt_db::notification_deliveries::claim_due(&pools.meta, 100, &settings)
            .await
            .unwrap()
            .is_empty()
    );
    settings.smtp.enabled = true;
    let ready = mt_db::notification_deliveries::claim_due(&pools.meta, 100, &settings)
        .await
        .unwrap();
    assert!(ready.iter().any(|r| r.id == delivery_id && r.attempts == 1));
    sqlx::query("UPDATE mt_meta.notification_delivery SET status='failed',attempts=5 WHERE id=$1")
        .bind(delivery_id)
        .execute(&pools.meta)
        .await
        .unwrap();

    let path =
        format!("/api/v1/automations/{automation_id}/runs/{run_id}/deliveries/{delivery_id}/retry");
    let (st, response) = call(&app, "POST", &path, Some(json!({}))).await;
    assert_eq!(st, ACCEPTED, "{response}");
    assert_eq!(
        response["deliveryId"].as_str(),
        Some(delivery_id.to_string().as_str())
    );
    let (st, deliveries) = call(
        &app,
        "GET",
        &format!("/api/v1/automations/{automation_id}/runs/{run_id}/deliveries"),
        None,
    )
    .await;
    assert_eq!(st, OK);
    assert_eq!(deliveries[0]["status"], "queued");
    assert_eq!(deliveries[0]["attempts"], 0);
}
