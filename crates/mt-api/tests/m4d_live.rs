//! M4-D 实时（合同 API-M4 §4）：SSE 的帧、在场、每人流数上限。
//! 「只认会话」的断言在 m4_http.rs 的 personal_tokens 里：那边的用例会把引导用户改名，和这里同进程并发会互相打断（run 979 实录）。

mod common;

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use common::*;
use mt_core::notification::NotificationKind;
use mt_db::DEFAULT_ACTOR;
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tower::ServiceExt;
use uuid::Uuid;

type Frames = axum::body::BodyDataStream;

async fn open_events(
    app: &Router,
    query: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Frames) {
    let mut req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/events{query}"))
        .header("host", HOST)
        .header("accept", "text/event-stream");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let map = res.headers().clone();
    (status, map, res.into_body().into_data_stream())
}

/// 读一帧（到空行为止）；5 秒没来就判失败。
async fn next_frame(s: &mut Frames) -> String {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !buf.contains("\n\n") {
        let chunk = tokio::time::timeout_at(deadline, s.next()).await;
        let Some(Some(Ok(bytes))) = chunk.ok() else {
            panic!("等不到下一帧，已读到：{buf:?}");
        };
        buf.push_str(&String::from_utf8_lossy(&bytes));
    }
    buf
}

/// 帧里 data 那一行的 JSON
fn data(frame: &str) -> Value {
    let line = frame
        .lines()
        .find(|l| l.starts_with("data: "))
        .unwrap_or_else(|| panic!("帧里没有 data：{frame}"));
    serde_json::from_str(&line[6..]).unwrap()
}

/// 一直读到指定类型的帧（中间别的帧跳过，最多 10 帧）
async fn next_event(s: &mut Frames, want: &str) -> String {
    for _ in 0..10 {
        let f = next_frame(s).await;
        if event_of(&f) == want {
            return f;
        }
    }
    panic!("等不到 {want} 帧");
}

fn event_of(frame: &str) -> String {
    frame
        .lines()
        .find(|l| l.starts_with("event: "))
        .map(|l| l[7..].to_string())
        .unwrap_or_default()
}

/// 用在场信号当回声：PUT 一次，1 秒内能在流上看到就说明 LISTEN 已接上；最多试 10 次。
async fn wait_for_bus(app: &Router, table_id: &str, client: Uuid, s: &mut Frames) {
    for _ in 0..10 {
        let r = send(
            app,
            "PUT",
            "/api/v1/presence",
            Some("application/json"),
            json!({ "clientId": client, "tableId": table_id, "state": "viewing" }).to_string(),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text);
        if let Ok(Some(Ok(_))) = tokio::time::timeout(Duration::from_secs(1), s.next()).await {
            return;
        }
    }
    panic!("实时总线 10 秒还没接上");
}

async fn create_base_and_table(app: &Router, tag: &str) -> (Value, Value) {
    let (st, base) = call(
        app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("实时 {tag} {}", Uuid::new_v4().simple()) })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{base}");
    let (st, table) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{}/tables", base["id"].as_str().unwrap()),
        Some(json!({ "name": "任务", "primaryFieldName": "标题" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{table}");
    (base, table)
}

#[tokio::test]
async fn sse_carries_records_meta_presence_and_inbox() {
    let Some((app, pools)) = server_live().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let c1 = Uuid::new_v4();
    let c2 = Uuid::new_v4();
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();

    // 响应头与第一帧
    let (st, h, mut s1) = open_events(&app, &format!("?clientId={c1}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        h.get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    assert_eq!(
        h.get(header::CACHE_CONTROL).unwrap(),
        "no-cache, no-transform"
    );
    assert_eq!(h.get("x-accel-buffering").unwrap(), "no");
    let f = next_frame(&mut s1).await;
    assert_eq!(event_of(&f), "ready", "{f}");
    assert!(f.contains("id: "), "{f}");
    assert_eq!(data(&f), json!({ "type": "ready" }));

    let (_, _, mut s2) = open_events(&app, &format!("?clientId={c2}"), &[]).await;
    assert_eq!(event_of(&next_frame(&mut s2).await), "ready");

    let (base, table) = create_base_and_table(&app, "A").await;
    // 帧里的名字不写死：测试库是共用的，前面做「首次设置」的用例会把引导用户这一行认领走并改名
    let owner = call(&app, "GET", "/api/v1/auth/me", None).await.1["user"]["name"]
        .as_str()
        .unwrap()
        .to_string();
    let table_id = table["id"].as_str().unwrap().to_string();
    let title = table["fields"][0]["id"].as_str().unwrap().to_string();
    // LISTEN 是异步接上的：用它自己回声一次，确认总线通了再往下（刚启动时漏掉的信号本来就找不回来）
    wait_for_bus(&app, &table_id, c1, &mut s1).await;

    // 新增记录：两条流都收到 records.changed（攒批后合并），actor 是默认用户
    let (st, rec) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table_id}/records"),
        Some(json!({ "data": { title.clone(): "写合同" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rec}");
    let rid = rec["id"].as_str().unwrap();
    for s in [&mut s1, &mut s2] {
        let f = next_event(s, "records.changed").await;
        let d = data(&f);
        assert_eq!(d["tableId"], table_id, "{d}");
        assert_eq!(d["recordIds"], json!([rid]), "{d}");
        assert_eq!(d["truncated"], false);
        assert_eq!(d["ops"], json!({ "insert": 1 }), "{d}");
        assert_eq!(d["actor"]["name"], owner, "{d}");
        assert!(d["at"].is_string());
    }

    // 改表名：meta.changed 带它在哪个 Base / 表
    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/tables/{table_id}"),
        Some(json!({ "name": "任务2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // 建表那两帧 meta.changed 可能还没消费掉：一直读到表改名这一帧
    let mut d = Value::Null;
    for _ in 0..5 {
        d = data(&next_event(&mut s1, "meta.changed").await);
        if d["op"] == "update" {
            break;
        }
    }

    assert_eq!(d["entity"], "table", "{d}");
    assert_eq!(d["op"], "update");
    assert_eq!(d["id"], table_id);
    assert_eq!(d["tableId"], table_id);
    assert!(d["baseId"].is_string());
    assert_eq!(d["actor"]["kind"], "user");

    // 在场：PUT 之后两条流都有（自己的也推，前端自己忽略）
    let r = send(
        &app,
        "PUT",
        "/api/v1/presence",
        Some("application/json"),
        json!({ "clientId": c1, "tableId": table_id, "state": "viewing" }).to_string(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text);
    let mut d = Value::Null;
    for _ in 0..5 {
        d = data(&next_event(&mut s2, "presence").await);
        if d["state"] == "viewing" {
            break;
        }
    }
    assert_eq!(d["state"], "viewing", "{d}");
    assert_eq!(d["tableId"], table_id);
    assert_eq!(d["userName"], owner);
    assert!(d["recordId"].is_null());

    // 后连上的流：ready 之后先把当前在场补一遍（不用等对方下一次心跳）
    let c3 = Uuid::new_v4();
    let (st, _, s3) = open_events(&app, &format!("?clientId={c3}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    let mut s3 = s3;
    assert_eq!(event_of(&next_frame(&mut s3).await), "ready");
    let d = data(&next_event(&mut s3, "presence").await);
    assert_eq!(d["tableId"], table_id, "{d}");
    assert_eq!(d["state"], "viewing", "{d}");
    assert_eq!(d["userName"], owner, "{d}");
    drop(s3);

    // 正在编辑要带 recordId
    let r = send(
        &app,
        "PUT",
        "/api/v1/presence",
        Some("application/json"),
        json!({ "clientId": c1, "tableId": table_id, "state": "editing" }).to_string(),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    assert_eq!(code(&r.json), "VALIDATION_FAILED");

    // 这条流断了：它报过的在场在别的流上变成 gone
    let (st, _, s1b) = open_events(&app, &format!("?clientId={c1}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    drop(s1);
    drop(s1b);
    // Leave 走 NOTIFY 总线再回来，给它一点时间；期间只应看到 presence 帧
    let mut saw_gone = false;
    for _ in 0..5 {
        let f = next_event(&mut s2, "presence").await;
        if data(&f)["state"] == "gone" {
            saw_gone = true;
            break;
        }
    }
    assert!(saw_gone, "连接断了应收到 gone");

    // 收件箱变了：只推给收件人本人
    mt_db::notifications::insert_many(
        &pools.meta,
        &[mt_db::notifications::NewNotification {
            user_id: DEFAULT_ACTOR.user_id,
            base_id: Uuid::parse_str(base["id"].as_str().unwrap()).unwrap(),
            automation_id: None,
            run_id: None,
            title: "测试".into(),
            body: None,
            table_id: None,
            record_id: None,
            kind: NotificationKind::Automation,
            actor_id: None,
            comment_id: None,
        }],
    )
    .await
    .unwrap();
    let f = next_event(&mut s2, "notifications.changed").await;
    assert_eq!(data(&f), json!({ "type": "notifications.changed" }));

    // 每人最多 5 条流：现在开着 s2，再开 4 条正好；第 6 条不拒绝，而是挤掉最旧的（s2 那条就此结束）
    let mut extra = Vec::new();
    for _ in 0..4 {
        let (st, _, s) = open_events(&app, "", &[]).await;
        assert_eq!(st, StatusCode::OK);
        extra.push(s);
    }
    let (st, _, s6) = open_events(&app, "", &[]).await;
    assert_eq!(st, StatusCode::OK);
    let ended = tokio::time::timeout(Duration::from_secs(5), s2.next()).await;
    assert!(matches!(ended, Ok(None)), "被挤掉的旧流应该结束：{ended:?}");
    drop(s6);
    drop(extra);
    renamed_actor_reaches_existing_stream(&app, pools, &table_id, &title).await;
}

/// 资料在另一个应用实例改名；当前实例只能通过 LISTEN 信号感知变化。
async fn renamed_actor_reaches_existing_stream(
    app: &Router,
    pools: std::sync::Arc<mt_db::Pools>,
    table_id: &str,
    title: &str,
) {
    let tag = Uuid::new_v4().simple();
    let (user, _) = mt_db::auth::upsert_directory_user(
        &pools.meta,
        mt_db::DEFAULT_WORKSPACE_ID,
        &format!("uid={tag}"),
        &format!("{tag}@mtable.test"),
        "小王",
        mt_core::Role::Editor,
    )
    .await
    .unwrap();
    let actor = mt_db::Actor {
        user_id: user.id,
        ..DEFAULT_ACTOR
    };
    let other = mt_api::router(mt_api::state::AppState::with_actor(pools, actor));
    let (st, _, mut current) = open_events(app, "", &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(event_of(&next_frame(&mut current).await), "ready");
    let cid = Uuid::new_v4();
    let heartbeat = json!({"clientId":cid,"tableId":table_id,"state":"viewing"});
    for name in ["小王", "小明"] {
        if name == "小明" {
            let (st, me) = call(
                &other,
                "PATCH",
                "/api/v1/auth/me",
                Some(json!({"name":name})),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{me}");
            assert_eq!(me["user"]["name"], name);
        }
        let (st, _) = call(&other, "PUT", "/api/v1/presence", Some(heartbeat.clone())).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let d = data(&next_event(&mut current, "presence").await);
        assert_eq!(d["userId"], json!(user.id), "{d}");
        assert_eq!(d["userName"], name, "{d}");
    }
    let (_, _, mut reopened) = open_events(app, "", &[]).await;
    assert_eq!(event_of(&next_frame(&mut reopened).await), "ready");
    let d = data(&next_event(&mut reopened, "presence").await);
    assert_eq!(d["userName"], "小明", "{d}");
    let (st, rec) = call(
        &other,
        "POST",
        &format!("/api/v1/tables/{table_id}/records"),
        Some(json!({"data":{title:"改名后新增"}})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{rec}");
    for s in [&mut current, &mut reopened] {
        let d = data(&next_event(s, "records.changed").await);
        assert_eq!(d["actor"]["id"], json!(user.id), "{d}");
        assert_eq!(d["actor"]["name"], "小明", "{d}");
    }
}
