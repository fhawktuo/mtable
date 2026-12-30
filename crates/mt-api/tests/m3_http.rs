//! M3 合同（docs/API-M3.md）走一遍真实 HTTP：变更历史、事件流。
//! 连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use axum::http::StatusCode;
use common::{call, code, server, test_db_url};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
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

/// 历史是 worker 异步落表的：测试里没有 worker，手动 drain 一轮。
async fn drain() {
    let cfg = mt_db::DbConfig::new(test_db_url().unwrap(), 1, 1, 1, 1).unwrap();
    let pools = mt_db::Pools::connect(&cfg).await.unwrap();
    mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap();
}

#[tokio::test]
async fn m3_history_and_events_over_http() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };

    // ───────────── 样本 ─────────────
    // Base 名在空间内唯一：带上随机尾巴，跑多少遍都不撞
    let (st, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("m3-http-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    assert_eq!(st, CREATED, "{base}");
    let path = format!("/api/v1/bases/{}/tables", id(&base));
    let (st, table) = call(
        &app,
        "POST",
        &path,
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
    let (tid, title, status, amount) = (
        id(&table),
        field_id(&table, "标题"),
        field_id(&table, "状态"),
        field_id(&table, "金额"),
    );
    let todo = table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "状态")
        .unwrap()["options"]["choices"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let records = format!("/api/v1/tables/{tid}/records");
    let (st, rec) = call(
        &app,
        "POST",
        &records,
        Some(
            json!({ "data": { title.clone(): "买菜", status.clone(): todo, amount.clone(): 30 } }),
        ),
    )
    .await;
    assert_eq!(st, CREATED, "{rec}");
    let rid = id(&rec);

    // ───────────── §1.1 历史：drain 之前是空的，drain 之后才有 ─────────────
    let history = format!("/api/v1/records/{rid}/history");
    let (st, before) = call(&app, "GET", &history, None).await;
    assert_eq!(
        (st, before["revisions"].as_array().unwrap().len()),
        (OK, 0),
        "{before}"
    );
    assert!(before["nextCursor"].is_null());
    drain().await;
    let (st, page) = call(&app, "GET", &history, None).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["revisions"].as_array().unwrap().len(), 1);
    let r = &page["revisions"][0];
    assert_eq!(r["recordId"], rid);
    assert_eq!(r["op"], "insert");
    assert_eq!(r["version"], 1);
    assert_eq!(r["actor"]["kind"], "user");
    assert!(r["actor"]["id"].is_string() && r["actor"]["name"].is_string());
    assert_eq!(r["isCascade"], false);
    assert!(r["bulkId"].is_null());
    assert!(
        r["occurredAt"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z') && s.len() == 24),
        "与其它接口一样：毫秒 RFC3339：{}",
        r["occurredAt"]
    );
    assert_eq!(
        r["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["name"].as_str().unwrap(), f["type"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [
            ("标题", "singleLineText"),
            ("状态", "singleSelect"),
            ("金额", "number")
        ]
    );
    assert_eq!(r["fields"][0]["before"], Value::Null);
    assert_eq!(r["fields"][0]["after"], "买菜");

    // 改一次再看：最新在前，只列变化的字段
    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/records/{rid}?expectedVersion=1"),
        Some(json!({ "data": { amount.clone(): 45 } })),
    )
    .await;
    assert_eq!(st, OK);
    drain().await;
    let (_, page) = call(&app, "GET", &history, None).await;
    assert_eq!(page["revisions"].as_array().unwrap().len(), 2, "{page}");
    assert_eq!(page["revisions"][0]["op"], "update");
    assert_eq!(page["revisions"][0]["fields"].as_array().unwrap().len(), 1);
    assert_eq!(page["revisions"][0]["fields"][0]["fieldId"], amount);
    assert_eq!(
        (
            page["revisions"][0]["fields"][0]["before"].as_f64(),
            page["revisions"][0]["fields"][0]["after"].as_f64()
        ),
        (Some(30.0), Some(45.0))
    );

    // 翻页 + 筛选
    let (_, p1) = call(&app, "GET", &format!("{history}?limit=1"), None).await;
    assert_eq!(p1["revisions"].as_array().unwrap().len(), 1);
    let cursor = p1["nextCursor"].as_str().expect("还有下一页");
    let (st, p2) = call(
        &app,
        "GET",
        &format!("{history}?limit=1&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(
        (
            st,
            p2["revisions"][0]["op"].as_str().unwrap(),
            p2["nextCursor"].is_null()
        ),
        (OK, "insert", true),
        "{p2}"
    );
    let (_, only) = call(&app, "GET", &format!("{history}?op=update"), None).await;
    assert_eq!(only["revisions"].as_array().unwrap().len(), 1);
    let (_, by_title) = call(&app, "GET", &format!("{history}?fieldId={title}"), None).await;
    assert_eq!(
        by_title["revisions"].as_array().unwrap().len(),
        1,
        "金额那次修改没动标题"
    );
    // 不存在的记录：空列表
    let (st, none) = call(
        &app,
        "GET",
        "/api/v1/records/00000000-0000-0000-0000-000000000000/history",
        None,
    )
    .await;
    assert_eq!((st, none["revisions"].as_array().unwrap().len()), (OK, 0));

    // 参数校验
    for (query, field, expect) in [
        ("limit=0", "limit", "VALIDATION_FAILED"),
        ("limit=201", "limit", "VALIDATION_FAILED"),
        ("cursor=abc", "cursor", "CURSOR_INVALID"),
        ("op=upsert", "op", "VALIDATION_FAILED"),
        ("fieldId=xyz", "fieldId", "VALIDATION_FAILED"),
        ("foo=1", "foo", "VALIDATION_FAILED"),
    ] {
        let (st, e) = call(&app, "GET", &format!("{history}?{query}"), None).await;
        assert_eq!((st, code(&e)), (BAD_REQUEST, expect), "{query} → {e}");
        assert_eq!(e["error"]["details"]["field"], field, "{query} → {e}");
    }
    let (st, e) = call(&app, "GET", "/api/v1/records/not-a-uuid/history", None).await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "id"),
        "{e}"
    );

    // ───────────── §1.2 事件流 ─────────────
    let events = format!("/api/v1/tables/{tid}/events");
    let (st, page) = call(&app, "GET", &events, None).await;
    assert_eq!(st, OK, "{page}");
    let list = page["events"].as_array().unwrap();
    assert_eq!(list.len(), 2, "按发生顺序");
    assert_eq!(
        (
            list[0]["op"].as_str().unwrap(),
            list[0]["before"].is_null(),
            list[0]["after"]["version"].as_i64().unwrap()
        ),
        ("insert", true, 1)
    );
    assert_eq!(list[0]["changedFieldIds"].as_array().unwrap().len(), 3);
    assert!(list[0]["source"].is_null());
    assert_eq!(list[0]["after"]["data"][amount.as_str()], 30);
    assert_eq!(list[1]["op"], "update");
    assert_eq!(list[1]["changedFieldIds"], json!([amount]));
    assert_eq!(
        (
            list[1]["before"]["data"][amount.as_str()].as_f64(),
            list[1]["after"]["data"][amount.as_str()].as_f64()
        ),
        (Some(30.0), Some(45.0))
    );
    assert!(
        list[1]["after"]["createdAt"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z'))
    );
    // ops 筛选、翻页
    let (_, only) = call(&app, "GET", &format!("{events}?ops=update"), None).await;
    assert_eq!(only["events"].as_array().unwrap().len(), 1);
    let (_, p1) = call(&app, "GET", &format!("{events}?limit=1"), None).await;
    let since = p1["nextCursor"].as_str().unwrap();
    let (st, p2) = call(
        &app,
        "GET",
        &format!("{events}?limit=1&since={since}"),
        None,
    )
    .await;
    assert_eq!(
        (
            st,
            p2["events"].as_array().unwrap().len(),
            p2["events"][0]["op"].as_str().unwrap(),
            p2["nextCursor"].is_null()
        ),
        (OK, 1, "update", true),
        "{p2}"
    );
    // 表不存在：空列表；参数校验同历史
    let (st, none) = call(
        &app,
        "GET",
        "/api/v1/tables/00000000-0000-0000-0000-000000000000/events",
        None,
    )
    .await;
    assert_eq!((st, none["events"].as_array().unwrap().len()), (OK, 0));
    for (query, expect) in [
        ("since=1", "CURSOR_INVALID"),
        ("ops=nope", "VALIDATION_FAILED"),
        ("bar=1", "VALIDATION_FAILED"),
    ] {
        let (st, e) = call(&app, "GET", &format!("{events}?{query}"), None).await;
        assert_eq!((st, code(&e)), (BAD_REQUEST, expect), "{query} → {e}");
    }

    // 公开表单提交：历史的操作者是 public_form，事件带来源
    let (st, form) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "form", "name": "报名" })),
    )
    .await;
    assert_eq!(st, CREATED, "{form}");
    let view_id = id(&form);
    let (st, shared) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{view_id}/share"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, CREATED, "{shared}");
    let token = shared["token"].as_str().expect("分享 token").to_string();
    let (st, submitted) = call(
        &app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": { title.clone(): "表单来的" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{submitted}");
    drain().await;
    let sid = submitted["recordId"].as_str().unwrap().to_string();
    let (_, page) = call(&app, "GET", &format!("/api/v1/records/{sid}/history"), None).await;
    assert_eq!(
        page["revisions"][0]["actor"]["kind"], "public_form",
        "{page}"
    );
    let (_, page) = call(&app, "GET", &events, None).await;
    let last = page["events"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["source"], json!({ "formViewId": view_id }), "{last}");
    assert_eq!(last["actor"]["kind"], "public_form");
}
