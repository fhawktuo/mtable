//! 审计接口（合同 docs/API-M10.md "3）走一遍真实 HTTP：状态、校验、断点、锚点列表、权限、参数。
//!
//! 连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use common::{call, code};
use mt_api::identity::Identity;
use mt_core::role::Role;
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

async fn build(pools: Arc<mt_db::Pools>, actor: mt_db::Actor, role: Role) -> Router {
    let st = mt_api::state::AppState::with_actor(pools, actor).fixed_identity(Identity {
        user_id: actor.user_id,
        name: "tester".to_string(),
        email: None,
        role: Some(role),
        via: mt_api::identity::Via::Session { id: actor.user_id },
    });
    mt_api::router(st)
}

async fn rig(role: Role) -> Option<Router> {
    rig_pools(role).await.map(|(app, _)| app)
}

async fn rig_pools(role: Role) -> Option<(Router, Arc<mt_db::Pools>)> {
    let url = common::test_db_url()?;
    let cfg = mt_db::DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(mt_db::Pools::connect(&cfg).await.expect("connect"));
    mt_db::migrate::run(&pools.ddl).await.expect("migrate");
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    let app = build(Arc::clone(&pools), actor, role).await;
    Some((app, pools))
}

#[tokio::test]
async fn status_before_any_verify_is_empty_and_not_ok() {
    let Some(app) = rig(Role::Admin).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, v) = call(&app, "GET", "/api/v1/audit/status", None).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["chains"], json!([]), "{v}");
    assert_eq!(v["full"], json!(false));
    assert_eq!(v["checkedAt"], Value::Null);
    assert_eq!(v["ok"], json!(false), "没校验过不能说 ok");
}

#[tokio::test]
async fn full_verify_reports_all_chains() {
    let Some(app) = rig(Role::Admin).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, v) = call(&app, "GET", "/api/v1/audit/verify?full=1", None).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["full"], json!(true), "{v}");
    assert!(v["checkedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(v["error"], Value::Null);
    let names: Vec<&str> = v["chains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["chain"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "record_revision",
            "app_setting_log",
            "mcp_call",
            "llm_call",
            "audit_log"
        ]
    );
    for c in v["chains"].as_array().unwrap() {
        assert_eq!(c["seq"], c["verifiedSeq"], "{c}");
        assert_eq!(c["head"], c["verifiedHead"], "{c}");
        assert_eq!(
            c["brokenTotal"].as_u64().unwrap() as usize,
            c["broken"].as_array().unwrap().len(),
            "{c}"
        );
    }
    let all_clean = v["chains"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["brokenTotal"] == 0 && c["unlinked"] == 0);
    assert_eq!(v["ok"], json!(all_clean), "{v}");

    // 状态接口读到的是刚存进去的结果
    let (st, s) = call(&app, "GET", "/api/v1/audit/status", None).await;
    assert_eq!(st, OK);
    assert_eq!(s["checkedAt"], v["checkedAt"]);
    assert_eq!(s["ok"], v["ok"]);
}

#[tokio::test]
async fn anchors_list_is_newest_first_with_cursor() {
    let Some((app, pools)) = rig_pools(Role::Admin).await else {
        return;
    };
    // 库里可能已有别的锚点（只增不删）：断言都用相对值
    let heads = mt_db::audit::heads(&pools.meta).await.unwrap();
    mt_db::audit::insert_anchor(&pools.meta, &heads)
        .await
        .unwrap();
    let newest = mt_db::audit::insert_anchor(&pools.meta, &heads)
        .await
        .unwrap();
    let (st, v) = call(&app, "GET", "/api/v1/audit/anchors?limit=1", None).await;
    assert_eq!(st, OK, "{v}");
    let list = v["anchors"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    for key in ["seq", "heads", "prevHash", "hash", "createdAt", "published"] {
        assert!(list[0].get(key).is_some(), "锚点要有 {key}：{v}");
    }
    let first = list[0]["seq"].as_i64().unwrap();
    assert!(first >= newest.seq, "新的在前");
    let cursor = v["nextCursor"].as_str().unwrap().to_string();
    let (st, v2) = call(
        &app,
        "GET",
        &format!("/api/v1/audit/anchors?limit=1&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{v2}");
    let second = v2["anchors"][0]["seq"].as_i64().unwrap();
    assert!(second < first, "cursor 往旧翻");
}

#[tokio::test]
async fn only_admin_and_strict_params() {
    let Some(viewer) = rig(Role::Viewer).await else {
        return;
    };
    for path in [
        "/api/v1/audit/status",
        "/api/v1/audit/verify",
        "/api/v1/audit/anchors",
    ] {
        let (st, e) = call(&viewer, "GET", path, None).await;
        assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{path}: {e}");
    }
    let Some(admin) = rig(Role::Admin).await else {
        return;
    };
    for path in [
        "/api/v1/audit/verify?ful=1",
        "/api/v1/audit/verify?full=maybe",
        "/api/v1/audit/anchors?limit=0",
        "/api/v1/audit/anchors?limit=201",
        "/api/v1/audit/anchors?cursor=abc",
        "/api/v1/audit/status?x=1",
    ] {
        let (st, e) = call(&admin, "GET", path, None).await;
        assert_eq!(st, BAD_REQUEST, "{path}: {e}");
    }
}

#[tokio::test]
async fn external_check_without_sink_is_a_state_not_an_error() {
    let Some(app) = rig(Role::Admin).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, v) = call(&app, "GET", "/api/v1/audit/verify?full=1&external=1", None).await;
    assert_eq!(st, OK, "{v}");
    let ext = &v["external"];
    assert!(ext.is_object(), "{v}");
    assert_eq!(ext["ok"], json!(false));
    assert!(ext["error"].as_str().unwrap().contains("没有启用"), "{ext}");
    assert_eq!(ext["compared"], json!(0));
    assert!(v["anchor"].is_object(), "锚点状况随校验结果一起回");
    assert_eq!(v["anchor"]["overdue"], json!(false));
    // 不带 external：保留上一次的核对结果
    let (st, v2) = call(&app, "GET", "/api/v1/audit/verify", None).await;
    assert_eq!(st, OK);
    assert!(v2["external"].is_object(), "{v2}");
}

#[tokio::test]
async fn operations_through_the_api_land_in_the_log() {
    let Some(app) = rig(Role::Admin).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 通过接口建一个 Base：日志里就有一条，身份是管理员，来源带 request id
    let name = format!("审计日志 Base {}", mt_core::new_id().simple());
    let (st, b) = call(&app, "POST", "/api/v1/bases", Some(json!({ "name": name }))).await;
    assert!(st.is_success(), "{st} {b}");
    let base_id = b["id"].as_str().unwrap().to_string();
    let (st, page) = call(
        &app,
        "GET",
        "/api/v1/audit/logs?targetType=base&action=create&limit=200",
        None,
    )
    .await;
    assert_eq!(st, OK, "{page}");
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["targetId"] == json!(base_id))
        .expect("建 Base 的那条日志");
    assert_eq!(item["actor"]["kind"], json!("user"));
    assert!(item["actor"]["id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(
        item["actor"]["name"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        item["source"]["requestId"]
            .as_str()
            .is_some_and(|s| s.len() >= 16)
    );
    assert_eq!(item["after"]["name"], json!(name));
    assert!(item["createdAt"].as_str().unwrap().ends_with('Z'));

    // 按 Base 筛：全是这个 Base 的；翻页：limit=1 有游标，第二页接得上且不重复
    let (_, by_base) = call(
        &app,
        "GET",
        &format!("/api/v1/audit/logs?baseId={base_id}&limit=1"),
        None,
    )
    .await;
    assert_eq!(by_base["items"].as_array().unwrap().len(), 1);
    assert_eq!(by_base["items"][0]["baseName"], json!(name));
    let cursor = by_base["nextCursor"].as_str().map(str::to_owned);
    let Some(cursor) = cursor else {
        return;
    };
    let (st, page2) = call(
        &app,
        "GET",
        &format!("/api/v1/audit/logs?baseId={base_id}&limit=1&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{page2}");
    let second = &page2["items"][0];
    assert_ne!(second["id"], by_base["items"][0]["id"]);
    assert!(
        second["createdAt"].as_str().unwrap() <= by_base["items"][0]["createdAt"].as_str().unwrap()
    );
    // 翻页：第二页接得上且不重复（共享库里还有别的 Base 的日志）

    // 登录失败也记一条：没有身份，登录名在 targetName
    let (st, _) = call(
        &app,
        "POST",
        "/api/v1/auth/login",
        Some(json!({ "email": "nobody-audit-test@example.com", "password": "wrong-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{st}");
    let (st, failed) = call(
        &app,
        "GET",
        "/api/v1/audit/logs?action=login_failed&limit=5",
        None,
    )
    .await;
    assert_eq!(st, OK, "{failed}");
    let row = failed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["targetName"] == json!("nobody-audit-test@example.com"))
        .expect("登录失败的日志");
    assert_eq!(row["actor"]["id"], Value::Null);
    assert_eq!(row["targetType"], json!("user"));

    // 参数不对 → 400；非管理员 → 403
    for q in [
        "baseId=abc",
        "since=2026-13-01",
        "action=Create",
        "limit=0",
        "cursor=zz",
        "foo=1",
    ] {
        let (st, v) = call(&app, "GET", &format!("/api/v1/audit/logs?{q}"), None).await;
        assert_eq!(st, BAD_REQUEST, "{q}: {v}");
    }
    let Some(viewer) = rig(Role::Viewer).await else {
        return;
    };
    let (st, _) = call(&viewer, "GET", "/api/v1/audit/logs", None).await;
    assert_eq!(st, FORBIDDEN);
}
