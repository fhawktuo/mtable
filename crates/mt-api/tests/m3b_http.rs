//! M3 合同（docs/API-M3.md）§3 出站 Webhook 走一遍真实 HTTP：配置的增改删与校验、
//! 内网地址限制、发送测试、投递日志与游标。连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use common::{call, code, server, test_db_url};
use mt_api::{router, state::AppState};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field_id(table: &Value, name: &str) -> String {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 连一次库、建默认身份，按给定开关组一个 router（默认脚手架不允许内网地址）。
async fn build(allow_private: bool) -> Option<Router> {
    let cfg = mt_db::DbConfig::new(test_db_url()?, 3, 4, 2, 1).unwrap();
    let pools = mt_db::Pools::connect(&cfg).await.unwrap();
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    Some(router(
        AppState::with_actor(Arc::new(pools), actor).with_webhook_allow_private(allow_private),
    ))
}

/// 历史队列由全库共享，同一次消费可能还包含其他测试的事件。
/// 只对当前 Webhook 和本次插入的记录断言恰好一条投递。
async fn drain(webhook: &str, record: &str) {
    let pools = drain_pools().await;
    loop {
        let consumed = mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
            .await
            .unwrap();
        let deliveries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM mt_meta.webhook_delivery WHERE webhook_id=$1 AND record_id=$2",
        )
        .bind(uuid::Uuid::parse_str(webhook).unwrap())
        .bind(uuid::Uuid::parse_str(record).unwrap())
        .fetch_one(&pools.meta)
        .await
        .unwrap();
        if deliveries != 0 || consumed == 0 {
            assert_eq!(deliveries, 1);
            return;
        }
    }
}

/// 一个 Base + 一张表：标题（主）/ 状态（单选）/ 金额（数字）。返回 (tableId, 标题字段 id, 状态字段 id)。
async fn sample(app: &Router) -> (String, String, String) {
    let (st, base) = call(
        app,
        "POST",
        "/api/v1/bases",
        Some(
            json!({ "name": format!("m3b-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) }),
        ),
    )
    .await;
    assert_eq!(st, CREATED, "{base}");
    let (st, table) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name": "任务", "primaryFieldName": "标题",
            "fields": [
                { "name": "状态", "type": "singleSelect", "options": { "choices": [
                    { "name": "待办" }, { "name": "完成" }] } },
                { "name": "金额", "type": "number", "defaultValue": 0 } ]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{table}");
    (
        id(&table),
        field_id(&table, "标题"),
        field_id(&table, "状态"),
    )
}

#[tokio::test]
async fn webhook_crud_over_http() {
    let Some(app) = build(true).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (tid, title, status) = sample(&app).await;
    let hooks = format!("/api/v1/tables/{tid}/webhooks");

    // ── 空列表
    let (st, list) = call(&app, "GET", &hooks, None).await;
    assert_eq!((st, list.as_str().is_none()), (OK, true));
    assert_eq!(list, json!({ "items": [] }));

    // ── 校验：未知字段 / 方法 / 请求头 / 地址 / ops
    async fn bad(app: &Router, hooks: &str, body: Value, field: &str) {
        let (st, e) = call(app, "POST", hooks, Some(body)).await;
        assert_eq!(st, BAD_REQUEST, "{e}");
        assert_eq!(code(&e), "VALIDATION_FAILED", "{e}");
        assert_eq!(e["error"]["details"]["field"], field, "{e}");
    }
    let bad = |body: Value, field: &'static str| bad(&app, &hooks, body, field);
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "nope": 1 }),
        "nope",
    )
    .await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "method": "GET" }),
        "method",
    )
    .await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "headers": { "Host": "x" } }),
        "headers",
    )
    .await;
    bad(json!({ "name": "a", "url": "ftp://example.com/h" }), "url").await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "ops": ["delete", "nuke"] }),
        "ops[1]",
    )
    .await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "retries": 9 }),
        "retries",
    )
    .await;
    bad(
        json!({ "name": "", "url": "https://example.com/h" }),
        "name",
    )
    .await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "fieldIds": ["00000000-0000-7000-8000-000000000000"] }),
        "fieldIds",
    )
    .await;
    bad(
        json!({ "name": "a", "url": "https://example.com/h", "bodyTemplate": "{{" }),
        "bodyTemplate",
    )
    .await;

    // ── 新建：默认值齐全，密钥只写不读
    let template = "{\"t\":\"{{".to_string() + &title + "}}\"}";
    let (st, hook) = call(
        &app,
        "POST",
        &hooks,
        Some(json!({
            "name": "发货",
            "ops": ["insert", "update"],
            "fieldIds": [status],
            "url": "http://127.0.0.1:9/hook",
            "method": "PATCH",
            "headers": { "x-token": "abc" },
            "bodyTemplate": template,
            "secret": "s3cr3t",
            "retries": 2
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");
    assert_eq!(hook["tableId"], tid);
    assert_eq!(hook["ops"], json!(["insert", "update"]));
    assert_eq!(hook["fieldIds"], json!([status]));
    assert_eq!(hook["method"], "PATCH");
    assert_eq!(hook["headers"], json!({ "x-token": "abc" }));
    assert_eq!(hook["bodyTemplate"], template, "{hook}");
    assert_eq!(
        (hook["retries"].as_i64(), hook["active"].clone()),
        (Some(2), json!(true))
    );
    assert_eq!(hook["hasSecret"], json!(true));
    assert!(hook.get("secret").is_none(), "密钥不能回显");
    assert!(
        hook["createdAt"].is_string() && hook["updatedAt"].is_string(),
        "时间是 RFC3339 字符串"
    );
    let hid = id(&hook);
    let one = format!("/api/v1/webhooks/{hid}");

    // 重名 → 409
    let (st, e) = call(
        &app,
        "POST",
        &hooks,
        Some(json!({ "name": "发货", "url": "https://example.com/x" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(code(&e), "DUPLICATE_VALUE");
    assert_eq!(e["error"]["details"]["field"], "name");

    // ── 改：三态（没传 / null / 值）、密钥三态、headers 传 {} 清空
    let (st, p) = call(
        &app,
        "PATCH",
        &one,
        Some(json!({ "fieldIds": null, "active": false, "secret": "", "headers": {} })),
    )
    .await;
    assert_eq!(st, OK, "{p}");
    assert_eq!(
        (
            p["fieldIds"].as_null(),
            p["active"].clone(),
            p["hasSecret"].clone(),
            p["headers"].clone()
        ),
        (Some(()), json!(false), json!(false), json!({}))
    );
    assert_eq!(p["name"], "发货", "没传的不变");
    assert_eq!(p["bodyTemplate"], hook["bodyTemplate"], "没传的不变");
    let (st, p) = call(
        &app,
        "PATCH",
        &one,
        Some(json!({ "bodyTemplate": null, "ops": ["delete"] })),
    )
    .await;
    assert_eq!(st, OK, "{p}");
    assert_eq!(
        (p["bodyTemplate"].as_null(), p["ops"].clone()),
        (Some(()), json!(["delete"]))
    );
    let (st, p) = call(
        &app,
        "PATCH",
        &one,
        Some(json!({ "secret": "another", "name": "收货", "retries": 0 })),
    )
    .await;
    assert_eq!(st, OK, "{p}");
    assert_eq!(
        (
            p["hasSecret"].clone(),
            p["name"].clone(),
            p["retries"].clone()
        ),
        (json!(true), json!("收货"), json!(0))
    );

    // 列表里是软删的之外的全部
    let (_, list) = call(&app, "GET", &hooks, None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(list["items"][0]["name"], "收货");

    // ── 删：204，再找不到
    let (st, _) = call(&app, "DELETE", &one, None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(&app, "DELETE", &one, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = call(&app, "PATCH", &one, Some(json!({ "name": "x" }))).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{e}");
    assert_eq!(code(&e), "RESOURCE_NOT_FOUND");
    let (_, list) = call(&app, "GET", &hooks, None).await;
    assert_eq!(list, json!({ "items": [] }));

    // 不认识的表
    let (st, e) = call(
        &app,
        "POST",
        "/api/v1/tables/00000000-0000-7000-8000-000000000000/webhooks",
        Some(json!({ "name": "a", "url": "https://example.com/h" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{e}");
}

#[tokio::test]
async fn private_targets_are_rejected_unless_the_switch_is_on() {
    // 默认：不让往内网推
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (tid, _, _) = sample(&app).await;
    let hooks = format!("/api/v1/tables/{tid}/webhooks");
    let rejected = [
        ("http://127.0.0.1:9/hook", "127.0.0.1"),
        ("http://localhost:8080/hook", "localhost"),
        ("http://db.internal/hook", "db.internal"),
        ("http://printer.local/hook", "printer.local"),
        ("http://192.168.1.2/hook", "192.168.1.2"),
        ("http://10.0.0.5/hook", "10.0.0.5"),
        ("http://172.20.0.1/hook", "172.20.0.1"),
        ("http://169.254.169.254/latest", "169.254.169.254"),
        ("http://[::1]:9000/hook", "::1"),
        ("http://0.0.0.0/hook", "0.0.0.0"),
    ];
    for (url, host) in rejected {
        let (st, e) = call(
            &app,
            "POST",
            &hooks,
            Some(json!({ "name": "x", "url": url })),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{url} → {e}");
        assert_eq!(code(&e), "WEBHOOK_TARGET_REJECTED", "{e}");
        assert_eq!(e["error"]["details"]["field"], "url", "{e}");
        assert_eq!(e["error"]["details"]["host"], host, "{e}");
        assert!(
            e["error"]["message"].as_str().unwrap().contains("系统设置"),
            "{e}"
        );
    }
    // 公网地址可以；改成内网的也被拦
    let (st, hook) = call(
        &app,
        "POST",
        &hooks,
        Some(json!({ "name": "公网", "url": "https://hooks.example.com/x?a=1" })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");
    let (st, e) = call(
        &app,
        "PATCH",
        &format!("/api/v1/webhooks/{}", id(&hook)),
        Some(json!({ "url": "http://192.168.0.2/hook" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(code(&e), "WEBHOOK_TARGET_REJECTED");

    // 开了开关：内网放行
    let Some(open) = build(true).await else {
        return;
    };
    let (st, hook) = call(
        &open,
        "POST",
        &hooks,
        Some(json!({ "name": "内网", "url": "http://127.0.0.1:9/hook" })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");
}

#[tokio::test]
async fn send_test_and_delivery_log_over_http() {
    let Some(app) = build(true).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (tid, title, _) = sample(&app).await;
    let (st, hook) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/webhooks"),
        Some(json!({ "name": "发货", "url": "http://127.0.0.1:9/hook", "ops": ["insert"] })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");
    let hid = id(&hook);
    let log_path = format!("/api/v1/webhooks/{hid}/deliveries");

    // 先有一条记录：发送测试拿它当 after
    let (st, inserted) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/records"),
        Some(json!({ "data": { title.clone(): "买菜" } })),
    )
    .await;
    assert_eq!(st, CREATED);
    drain(&hid, &id(&inserted)).await;

    // ── 参数校验
    let (st, e) = call(&app, "GET", &format!("{log_path}?foo=1"), None).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"));
    let (st, e) = call(&app, "GET", &format!("{log_path}?status=bogus"), None).await;
    assert_eq!(
        (st, e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, json!("status"))
    );
    let (st, e) = call(&app, "GET", &format!("{log_path}?cursor=abc"), None).await;
    assert_eq!(
        (st, e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, json!("cursor"))
    );
    let (st, _) = call(&app, "GET", &format!("{log_path}?limit=0"), None).await;
    assert_eq!(st, BAD_REQUEST);
    let (st, _) = call(
        &app,
        "GET",
        "/api/v1/webhooks/00000000-0000-7000-8000-000000000000/deliveries",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // ── 发送测试：202 + 投递 id。日志里两条：真实的新增事件 + 发送测试（更新，排前面）
    let (st, t) = call(&app, "POST", &format!("/api/v1/webhooks/{hid}/test"), None).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{t}");
    let delivery = t["deliveryId"].as_str().expect("deliveryId").to_string();
    let (st, page) = call(&app, "GET", &log_path, None).await;
    assert_eq!(st, OK, "{page}");
    let rows = page["deliveries"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{page}");
    let d = &rows[0];
    assert_eq!(d["id"], delivery);
    assert_eq!(d["webhookId"], hid);
    assert_eq!(d["op"], Value::Null, "发送测试没有 op");
    assert_eq!(d["status"], "pending");
    assert_eq!(d["attempts"], 0);
    assert!(d["request"].is_null() && d["nextAttemptAt"].is_string() && d["createdAt"].is_string());
    assert!(d.get("finishedAt").is_none(), "没发完就没有 finishedAt");
    assert_eq!(rows[1]["op"], "insert");
    assert!(page["nextCursor"].is_null(), "不到一页没有游标");

    // ── 再新增一条真实记录 → 再扇出一条，新的在前
    let (st, inserted) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/records"),
        Some(json!({ "data": { title.clone(): "卖菜" } })),
    )
    .await;
    assert_eq!(st, CREATED);
    drain(&hid, &id(&inserted)).await;
    let (_, page) = call(&app, "GET", &log_path, None).await;
    let rows = page["deliveries"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["op"], "insert", "最新的一条是刚新增的");
    assert_eq!(rows[1]["id"], delivery);

    // ── 按状态筛 + 游标翻页（每页 2 条：2 + 1）
    let (_, page) = call(&app, "GET", &format!("{log_path}?status=success"), None).await;
    assert_eq!(page["deliveries"], json!([]));
    let (_, page) = call(
        &app,
        "GET",
        &format!("{log_path}?status=pending&limit=2"),
        None,
    )
    .await;
    assert_eq!(page["deliveries"].as_array().unwrap().len(), 2);
    let cursor = page["nextCursor"].as_str().expect("还有下一页").to_string();
    let (_, page) = call(
        &app,
        "GET",
        &format!("{log_path}?limit=2&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(page["deliveries"].as_array().unwrap().len(), 1);
    assert!(page["nextCursor"].is_null(), "最后一页");

    // ── 停用后，排着的两条作废：认领时变 skipped（worker 的活儿，这里直接调库模拟一轮）
    let (_, p) = call(
        &app,
        "PATCH",
        &format!("/api/v1/webhooks/{hid}"),
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(p["active"], json!(false));
    let pools = drain_pools().await;
    // 别的测试 binary 留下的旧 sending 行也会被这一轮认领，这里不关心；只看本 Webhook 的三条
    let _ = mt_db::webhooks::claim_due(&pools.meta, 10).await.unwrap();
    let (_, page) = call(&app, "GET", &format!("{log_path}?status=skipped"), None).await;
    assert_eq!(page["deliveries"].as_array().unwrap().len(), 3);
    for d in page["deliveries"].as_array().unwrap() {
        assert_eq!(d["status"], "skipped");
        assert!(
            d["request"].is_null()
                && d["finishedAt"].is_string()
                && d.get("nextAttemptAt").is_none()
        );
    }
}

async fn drain_pools() -> mt_db::Pools {
    let cfg = mt_db::DbConfig::new(test_db_url().unwrap(), 1, 1, 1, 1).unwrap();
    mt_db::Pools::connect(&cfg).await.unwrap()
}

#[tokio::test]
async fn disable_a_webhook_after_its_field_is_deleted() {
    let Some(app) = build(true).await else { return };
    let (tid, title, status) = sample(&app).await;
    let (st,hook)=call(&app,"POST",&format!("/api/v1/tables/{tid}/webhooks"),Some(json!({
        "name":"通知","url":"https://example.com/h","fieldIds":[status],"secret":"sample-webhook-key"
    }))).await;
    assert_eq!(st, CREATED, "{hook}");
    let path = format!("/api/v1/webhooks/{}", id(&hook));
    assert_eq!(
        call(&app, "DELETE", &format!("/api/v1/fields/{status}"), None)
            .await
            .0,
        NO_CONTENT
    );
    for body in [
        json!({"active":false,"name":"不应修改"}),
        json!({"active":false}),
        json!({"active":true}),
        json!({"active":false}),
    ] {
        let (st, res) = call(&app, "PATCH", &path, Some(body.clone())).await;
        if body == json!({"active":false}) {
            assert_eq!(st, OK, "{res}");
            assert_eq!(res["active"], false);
            assert_eq!(res["fieldIds"], json!([status]));
            assert_eq!(res["name"], "通知");
            assert_eq!(res["hasSecret"], true);
        } else {
            assert_eq!(st, BAD_REQUEST, "{res}");
            assert_eq!(res["error"]["details"]["field"], "fieldIds");
        }
    }
    let (st, res) = call(
        &app,
        "PATCH",
        &path,
        Some(json!({"active":true,"fieldIds":[title]})),
    )
    .await;
    assert_eq!(st, OK, "{res}");
    assert_eq!(res["active"], true);
}
