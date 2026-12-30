//! M7-A 合同（docs/API-M7.md）§1.4 链接候选 picker 走一遍真实 HTTP：
//! 主字段模糊搜、游标翻页、参数校验、linkFieldId 校验。连库需要 TEST_DATABASE_URL。

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{call, test_db_url};
use mt_api::{router, state::AppState};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;

fn id(v: &Value) -> String {
    v["id"]
        .as_str()
        .unwrap_or_else(|| panic!("有 id：{v}"))
        .to_string()
}

#[tokio::test]
async fn picker_over_http() {
    let Some(url) = test_db_url() else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let cfg = mt_db::DbConfig::new(url, 3, 4, 2, 1).unwrap();
    let pools = mt_db::Pools::connect(&cfg).await.unwrap();
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    let app = router(AppState::with_actor(Arc::new(pools), actor));

    // Base + 两张表（目标表「账户」主字段=户名；源表「流水」）
    let (st, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("m7-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    assert_eq!(st, axum::http::StatusCode::CREATED, "{base}");
    let base = id(&base);
    let (st, accounts) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "账户", "primaryFieldName": "户名", "fields": []
        })),
    )
    .await;
    assert_eq!(st, axum::http::StatusCode::CREATED, "{accounts}");
    let accounts = id(&accounts);
    let (st, flows) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "流水", "primaryFieldName": "事项", "fields": []
        })),
    )
    .await;
    assert_eq!(st, axum::http::StatusCode::CREATED, "{flows}");
    let flows = id(&flows);

    // 建 link 字段（双向，服务端回填反向字段）
    let (st, f) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{flows}/fields"),
        Some(json!({
            "name": "账户", "type": "link",
            "options": { "tableId": accounts, "bidirectional": true }
        })),
    )
    .await;
    assert_eq!(st, axum::http::StatusCode::CREATED, "{f}");
    let link_field = id(&f);

    // 目标表放三行
    let (st, t) = call(&app, "GET", &format!("/api/v1/tables/{accounts}"), None).await;
    assert_eq!(st, OK);
    let primary = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["isPrimary"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut ids = Vec::new();
    for name in ["甲公司", "乙公司", "丙公司"] {
        let (st, r) = call(
            &app,
            "POST",
            &format!("/api/v1/tables/{accounts}/records"),
            Some(json!({ "data": { &primary: name } })),
        )
        .await;
        assert_eq!(st, axum::http::StatusCode::CREATED, "{r}");
        ids.push(id(&r));
    }

    // 按 id 读取主字段，不返回其他表或不存在的记录。
    let labels_path = format!("/api/v1/tables/{accounts}/record-labels");
    let (st, labels) = call(
        &app,
        "POST",
        &labels_path,
        Some(json!({ "ids": [ids[1], uuid::Uuid::now_v7()] })),
    )
    .await;
    assert_eq!(st, OK, "{labels}");
    assert_eq!(
        labels["items"],
        json!([{ "id": ids[1], "primary": "乙公司" }])
    );
    let (st, labels) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{flows}/record-labels"),
        Some(json!({ "ids": ids })),
    )
    .await;
    assert_eq!(st, OK);
    assert_eq!(labels["items"], json!([]));

    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/records/{}?expectedVersion=1", ids[1]),
        Some(json!({ "data": { &primary: "乙公司新名" } })),
    )
    .await;
    assert_eq!(st, OK);
    let (st, labels) = call(&app, "POST", &labels_path, Some(json!({ "ids": [ids[1]] }))).await;
    assert_eq!(st, OK);
    assert_eq!(labels["items"][0]["primary"], "乙公司新名");
    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/records/{}?expectedVersion=2", ids[1]),
        Some(json!({ "data": { &primary: "乙公司" } })),
    )
    .await;
    assert_eq!(st, OK);
    let (st, _) = call(
        &app,
        "POST",
        &labels_path,
        Some(json!({ "ids": vec![uuid::Uuid::now_v7(); 1001] })),
    )
    .await;
    assert_eq!(st, BAD_REQUEST);

    let path = |extra: &str| {
        format!("/api/v1/tables/{flows}/link-candidates?linkFieldId={link_field}{extra}")
    };

    // 全量：position 顺序
    let (st, page) = call(&app, "GET", &path(""), None).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(id)
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(page["items"][0]["primary"], "甲公司");
    assert!(page["nextCursor"].is_null());

    // 模糊搜 + limit/cursor
    let (st, page) = call(&app, "GET", &path("&q=乙"), None).await;
    assert_eq!(st, OK);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["primary"], "乙公司");

    let (st, p1) = call(&app, "GET", &path("&limit=2"), None).await;
    assert_eq!(st, OK);
    assert_eq!(p1["items"].as_array().unwrap().len(), 2);
    let cursor = p1["nextCursor"].as_str().expect("还有下一页").to_string();
    let (st, p2) = call(
        &app,
        "GET",
        &path(&format!("&limit=2&cursor={cursor}")),
        None,
    )
    .await;
    assert_eq!(st, OK);
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert!(p2["nextCursor"].is_null());

    // 参数校验：limit 越界
    for bad in ["&limit=0", "&limit=51"] {
        let (st, e) = call(&app, "GET", &path(bad), None).await;
        assert_eq!(st, BAD_REQUEST, "{e}");
        assert_eq!(e["error"]["code"], "VALIDATION_FAILED");
        assert_eq!(e["error"]["details"]["field"], "limit");
    }

    // linkFieldId 校验：不是这张表的字段 / 不是 link 字段
    let (st, e) = call(
        &app,
        "GET",
        &format!(
            "/api/v1/tables/{flows}/link-candidates?linkFieldId={}",
            uuid::Uuid::now_v7()
        ),
        None,
    )
    .await;
    assert_eq!(st, BAD_REQUEST, "{e}");
    assert_eq!(e["error"]["details"]["field"], "linkFieldId");
    let amount_field = {
        let (_, t) = call(&app, "GET", &format!("/api/v1/tables/{flows}"), None).await;
        t["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "事项")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (st, e) = call(
        &app,
        "GET",
        &format!("/api/v1/tables/{flows}/link-candidates?linkFieldId={amount_field}"),
        None,
    )
    .await;
    assert_eq!(st, BAD_REQUEST, "{e}");
    assert_eq!(e["error"]["details"]["field"], "linkFieldId");
}
