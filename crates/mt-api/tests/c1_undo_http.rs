//! C1 撤销走 HTTP（合同 API-M1 §2.6）：X-MT-Transaction-Id 只给登录会话的交互写入、
//! POST /transactions/{id}/undo 的 200 / 404 / 409 / 410 / 401。
mod common;

use axum::Router;
use axum::http::StatusCode;
use common::{call, code, send, test_db_url};
use mt_api::identity::{Identity, Via};
use mt_api::state::AppState;
use mt_core::role::Role;
use mt_db::bootstrap::{Actor, ensure_default_workspace};
use mt_db::{DbConfig, Pools, migrate};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const GONE: StatusCode = StatusCode::GONE;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    actor: Actor,
    _dir: PathBuf,
}

async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!("mt-c1-{}-{}", std::process::id(), Uuid::now_v7()));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = mt_api::router(AppState::with_actor(pools.clone(), actor).with_storage(storage));
    Some(Rig {
        app,
        pools,
        actor,
        _dir: dir,
    })
}

fn fixed(r: &Rig, user_id: Uuid, role: Role, via: Via) -> Router {
    mt_api::router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .fixed_identity(Identity {
                user_id,
                name: "tester".into(),
                email: None,
                role: Some(role),
                via,
            })
            .with_storage(Arc::new(LocalDir::new(&r._dir))),
    )
}

/// 一张只有标题的表，返回 (表 id, 标题字段 id)。
async fn table(r: &Rig) -> (String, String) {
    let (st, b) = call(
        &r.app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("b-c1-{}", Uuid::now_v7()) })),
    )
    .await;
    assert_eq!(st, CREATED, "{b}");
    let (st, t) = call(
        &r.app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&b)),
        Some(json!({ "name": "任务" })),
    )
    .await;
    assert_eq!(st, CREATED, "{t}");
    let title = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["isPrimary"] == true)
        .map(id)
        .unwrap();
    (id(&t), title)
}

async fn undo(app: &Router, txn: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        &format!("/api/v1/transactions/{txn}/undo"),
        None,
    )
    .await
}

#[tokio::test]
async fn c1_session_writes_carry_transaction_id_and_undo_round_trips() {
    let Some(r) = rig().await else {
        return;
    };
    let (t, title) = table(&r).await;
    let ins = send(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{t}/records"),
        Some("application/json"),
        json!({ "data": { &title: "1" } }).to_string(),
    )
    .await;
    assert_eq!(ins.status, CREATED, "{}", ins.text);
    let txn_ins = ins.transaction_id.clone().expect("新增带事务 id");
    assert!(Uuid::parse_str(&txn_ins).is_ok());
    let record = id(&ins.json);
    assert_eq!(ins.json["version"], 1);

    let patch = send(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{record}?expectedVersion=1"),
        Some("application/json"),
        json!({ "data": { &title: "2" } }).to_string(),
    )
    .await;
    assert_eq!(patch.status, OK, "{}", patch.text);
    let txn_patch = patch.transaction_id.clone().expect("修改带事务 id");
    assert_ne!(txn_patch, txn_ins);

    // 空批量没有写入：不带事务 id
    let empty = send(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{t}/records/bulk"),
        Some("application/json"),
        json!({}).to_string(),
    )
    .await;
    assert_eq!(empty.status, OK, "{}", empty.text);
    assert!(empty.transaction_id.is_none());

    let del = send(
        &r.app,
        "DELETE",
        &format!("/api/v1/records/{record}?expectedVersion=2"),
        None,
        String::new(),
    )
    .await;
    assert_eq!(del.status, NO_CONTENT, "{}", del.text);
    let txn_del = del.transaction_id.clone().expect("204 也带事务 id");
    let (st, _) = call(&r.app, "GET", &format!("/api/v1/records/{record}"), None).await;
    assert_eq!(st, NOT_FOUND);

    // 撤销删除 → 恢复：删除占 3，恢复再占一个版本 → 4
    let (st, u) = undo(&r.app, &txn_del).await;
    assert_eq!(st, OK, "{u}");
    assert_eq!(u["transactionId"], txn_del);
    assert_eq!(u["records"][0]["op"], "restored");
    assert_eq!(u["records"][0]["version"], 4);
    let (st, rec) = call(&r.app, "GET", &format!("/api/v1/records/{record}"), None).await;
    assert_eq!(st, OK);
    assert_eq!(rec["version"], 4);
    // 重复请求：原结果
    let (st, again) = undo(&r.app, &txn_del).await;
    assert_eq!((st, again.clone()), (OK, u));
    // 连续撤销：修改 → 新增
    let (st, u) = undo(&r.app, &txn_patch).await;
    assert_eq!(st, OK, "{u}");
    assert_eq!(
        (
            u["records"][0]["op"].as_str(),
            u["records"][0]["version"].as_i64()
        ),
        (Some("reverted"), Some(5))
    );
    let (_, rec) = call(&r.app, "GET", &format!("/api/v1/records/{record}"), None).await;
    assert_eq!(rec["data"][&title], "1");
    let (st, u) = undo(&r.app, &txn_ins).await;
    assert_eq!(st, OK, "{u}");
    assert_eq!(u["records"][0]["op"], "removed");
    let (st, _) = call(&r.app, "GET", &format!("/api/v1/records/{record}"), None).await;
    assert_eq!(st, NOT_FOUND, "撤销新增 = 进回收站");

    // 不存在的 / 乱写的 id
    let (st, e) = undo(&r.app, &Uuid::now_v7().to_string()).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "UNDO_NOT_FOUND"));
    let (st, _) = undo(&r.app, "not-a-uuid").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn c1_token_writes_are_not_enrolled_and_others_cannot_undo() {
    let Some(r) = rig().await else {
        return;
    };
    let (t, title) = table(&r).await;
    // 令牌（API key）写入：不签发事务 id
    let token_app = fixed(
        &r,
        r.actor.user_id,
        Role::Admin,
        Via::Token {
            id: Uuid::now_v7(),
            write: true,
        },
    );
    let w = send(
        &token_app,
        "POST",
        &format!("/api/v1/tables/{t}/records"),
        Some("application/json"),
        json!({ "data": { &title: "令牌写的" } }).to_string(),
    )
    .await;
    assert_eq!(w.status, CREATED, "{}", w.text);
    assert!(w.transaction_id.is_none(), "令牌写入不登记撤销");

    let ins = send(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{t}/records"),
        Some("application/json"),
        json!({ "data": { &title: "会话写的" } }).to_string(),
    )
    .await;
    let txn = ins.transaction_id.clone().expect("会话写入带事务 id");

    // 别人（另一个用户 id 的会话）：按不存在处理
    let yi = fixed(
        &r,
        Uuid::now_v7(),
        Role::Admin,
        Via::Session { id: Uuid::now_v7() },
    );
    let (st, e) = undo(&yi, &txn).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "UNDO_NOT_FOUND"));

    // 匿名：401
    let anon = mt_api::router(
        AppState::new(r.pools.clone()).with_storage(Arc::new(LocalDir::new(&r._dir))),
    );
    let (st, e) = undo(&anon, &txn).await;
    assert_eq!(st, UNAUTHORIZED, "{e}");

    // 超时：动作头回拨 25 小时 → 410
    sqlx::query(
        "UPDATE mt_meta.undo_action SET created_at = now() - interval '25 hours' WHERE id = $1",
    )
    .bind(Uuid::parse_str(&txn).unwrap())
    .execute(&r.pools.data)
    .await
    .unwrap();
    let (st, e) = undo(&r.app, &txn).await;
    assert_eq!((st, code(&e)), (GONE, "UNDO_EXPIRED"));

    // 冲突：记录在之后被改过 → 整批 409
    sqlx::query("UPDATE mt_meta.undo_action SET created_at = now() WHERE id = $1")
        .bind(Uuid::parse_str(&txn).unwrap())
        .execute(&r.pools.data)
        .await
        .unwrap();
    let record = id(&ins.json);
    let (st, _) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{record}?expectedVersion=1"),
        Some(json!({ "data": { &title: "别人改的" } })),
    )
    .await;
    assert_eq!(st, OK);
    let (st, e) = undo(&r.app, &txn).await;
    assert_eq!(st, CONFLICT, "{e}");
    assert_eq!(code(&e), "UNDO_CONFLICT");
    assert_eq!(e["error"]["details"]["reason"], "version_changed");
    let (_, rec) = call(&r.app, "GET", &format!("/api/v1/records/{record}"), None).await;
    assert_eq!(rec["data"][&title], "别人改的", "冲突时一行都不撤");
}
