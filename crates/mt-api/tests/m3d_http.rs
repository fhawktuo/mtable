//! M3 合同（docs/API-M3.md）§6 站内通知走一遍真实 HTTP：参数校验、列表与未读数、
//! 标记已读、全部已读、删除。连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use common::{call, code, cold_app, test_db_url};
use mt_api::{router, state::AppState};
use mt_core::notification::NotificationKind;
use mt_db::notifications::NewNotification;
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field(v: &Value) -> &str {
    v["error"]["details"]["field"]
        .as_str()
        .unwrap_or("<没有 field>")
}

/// 连一次库、建默认身份，组一个 router；把连接也交出来，测试直接往收件箱里写。
async fn build() -> Option<(Router, Arc<mt_db::Pools>, mt_db::Actor)> {
    let cfg = mt_db::DbConfig::new(test_db_url()?, 3, 4, 2, 1).unwrap();
    let pools = mt_db::Pools::connect(&cfg).await.unwrap();
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    let pools = Arc::new(pools);
    Some((
        router(AppState::with_actor(pools.clone(), actor)),
        pools,
        actor,
    ))
}

async fn note(pools: &mt_db::Pools, actor: mt_db::Actor, base: &str, title: &str) -> String {
    let id = mt_db::notifications::insert_many(
        &pools.meta,
        &[NewNotification {
            user_id: actor.user_id,
            base_id: uuid::Uuid::parse_str(base).unwrap(),
            automation_id: None,
            run_id: None,
            title: title.into(),
            body: None,
            table_id: None,
            record_id: None,
            kind: NotificationKind::Automation,
            actor_id: None,
            comment_id: None,
        }],
    )
    .await
    .unwrap()[0];
    id.to_string()
}

/// 只在提取与参数校验阶段就该拒绝的请求：不连库。
#[tokio::test]
async fn bad_queries_are_rejected_before_touching_the_db() {
    let app = cold_app();
    let (st, v) = call(&app, "GET", "/api/v1/notifications?foo=1", None).await;
    assert_eq!(st, BAD_REQUEST);
    assert_eq!(code(&v), "VALIDATION_FAILED");
    assert_eq!(field(&v), "foo");
    let (st, v) = call(&app, "GET", "/api/v1/notifications?limit=0", None).await;
    assert_eq!((st, field(&v)), (BAD_REQUEST, "limit"));
    let (st, v) = call(&app, "GET", "/api/v1/notifications?unread=maybe", None).await;
    assert_eq!((st, field(&v)), (BAD_REQUEST, "unread"));
    let (st, v) = call(&app, "GET", "/api/v1/notifications?cursor=nope", None).await;
    assert_eq!(
        (st, code(&v), field(&v)),
        (BAD_REQUEST, "CURSOR_INVALID", "cursor")
    );
    // 路径里的 id 不是 UUID
    let (st, v) = call(&app, "POST", "/api/v1/notifications/not-a-uuid/read", None).await;
    assert_eq!((st, field(&v)), (BAD_REQUEST, "id"));
    let (st, v) = call(&app, "DELETE", "/api/v1/notifications/not-a-uuid", None).await;
    assert_eq!((st, field(&v)), (BAD_REQUEST, "id"));
}

#[tokio::test]
async fn inbox_over_http() {
    let Some((app, pools, actor)) = build().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 通知挂在一个真实 Base 上（外键）
    let (st, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(
            json!({ "name": format!("m3d-{}", &uuid::Uuid::now_v7().simple().to_string()[26..]) }),
        ),
    )
    .await;
    assert_eq!(st, CREATED, "{base}");
    let base_id = id(&base);
    // 先把之前的清掉（界线放到将来 = 全删），未读数才好断言
    mt_db::notifications::prune(
        &pools.meta,
        mt_core::time::parse("2999-01-01T00:00:00.000Z").unwrap(),
    )
    .await
    .unwrap();

    let n1 = note(&pools, actor, &base_id, "第一条").await;
    let n2 = note(&pools, actor, &base_id, "第二条").await;
    let (st, v) = call(&app, "GET", "/api/v1/notifications/unread-count", None).await;
    assert_eq!((st, v["count"].as_u64()), (OK, Some(2)), "{v}");

    // 列表：新的在前，形状与合同一致
    let (st, v) = call(&app, "GET", "/api/v1/notifications", None).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(
        [v["items"][0]["id"].as_str(), v["items"][1]["id"].as_str()],
        [Some(n2.as_str()), Some(n1.as_str())]
    );
    assert!(v["nextCursor"].is_null());
    assert_eq!(v["unreadCount"], 2);
    let item = &v["items"][0];
    assert_eq!(item["baseId"].as_str(), Some(base_id.as_str()));
    assert_eq!(item["baseName"], base["name"]);
    assert_eq!(item["title"], "第二条");
    assert!(item["readAt"].is_null());
    assert!(item["createdAt"].is_string());
    assert_eq!(item["automationId"], Value::Null);
    // serde_json 的对象按键名排序，比较之前两边都排一下
    let mut keys: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = [
        "id",
        "userId",
        "baseId",
        "baseName",
        "automationId",
        "automationName",
        "runId",
        "title",
        "body",
        "tableId",
        "recordId",
        "kind",
        "actor",
        "commentId",
        "readAt",
        "createdAt",
    ];
    expected.sort_unstable();
    assert_eq!(keys, expected, "M4 起多了 kind / actor / commentId");
    // limit=1 翻页：第二页只剩一条、没有下一页
    let (st, page1) = call(&app, "GET", "/api/v1/notifications?limit=1", None).await;
    assert_eq!(st, OK);
    assert_eq!(page1["items"].as_array().unwrap().len(), 1);
    let cursor = page1["nextCursor"].as_str().expect("有下一页");
    let (st, page2) = call(
        &app,
        "GET",
        &format!(
            "/api/v1/notifications?limit=1&cursor={}",
            common::enc(cursor)
        ),
        None,
    )
    .await;
    assert_eq!(st, OK, "{page2}");
    assert_eq!(page2["items"][0]["id"].as_str(), Some(n1.as_str()));
    assert!(page2["nextCursor"].is_null());

    // 标记已读：幂等，已读时间不变
    let (st, read) = call(
        &app,
        "POST",
        &format!("/api/v1/notifications/{n1}/read"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{read}");
    let read_at = read["readAt"].as_str().unwrap().to_string();
    let (st, again) = call(
        &app,
        "POST",
        &format!("/api/v1/notifications/{n1}/read"),
        None,
    )
    .await;
    assert_eq!((st, again["readAt"].as_str()), (OK, Some(read_at.as_str())));

    // 只要未读的：第一条不在了
    let (st, v) = call(&app, "GET", "/api/v1/notifications?unread=true", None).await;
    assert_eq!(st, OK);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["unreadCount"], 1);
    let (_, v) = call(&app, "GET", "/api/v1/notifications/unread-count", None).await;
    assert_eq!(v["count"], 1);

    // 全部已读
    let (st, v) = call(&app, "POST", "/api/v1/notifications/read-all", None).await;
    assert_eq!((st, v["updated"].as_u64()), (OK, Some(1)), "{v}");
    let (_, v) = call(&app, "POST", "/api/v1/notifications/read-all", None).await;
    assert_eq!(v["updated"].as_u64(), Some(0));
    let (_, v) = call(&app, "GET", "/api/v1/notifications/unread-count", None).await;
    assert_eq!(v["count"], 0);

    // 删除：只删一次；删掉后读、再删都是 404
    let (st, _) = call(&app, "DELETE", &format!("/api/v1/notifications/{n1}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = call(&app, "DELETE", &format!("/api/v1/notifications/{n1}"), None).await;
    assert_eq!((st, code(&v)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{v}");
    let (st, _) = call(
        &app,
        "POST",
        &format!("/api/v1/notifications/{n1}/read"),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let (_, v) = call(&app, "GET", "/api/v1/notifications", None).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}
