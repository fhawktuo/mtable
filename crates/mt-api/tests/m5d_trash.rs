//! M5-D 回收站（合同 API-M5 §4）：列表、恢复（连带 / 重名 / 冲突）、彻底删除、到期清理、角色门。
//!
//! 测试库是共用的：回收站列表、到期清理都是全局的，断言只认自己造的东西；几段在一个用例里串行跑。
mod common;

use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

use common::{call, code, test_db_url};
use mt_api::identity::{Identity, Via};
use mt_api::state::AppState;
use mt_core::role::Role;
use mt_db::bootstrap::{Actor, ensure_default_workspace};
use mt_db::{DbConfig, Pools, migrate};
use mt_storage::{LocalDir, Storage};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    storage: Arc<dyn Storage>,
    actor: Actor,
    _dir: PathBuf,
}

async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mt-trash-{}-{}",
        std::process::id(),
        Uuid::now_v7()
    ));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app =
        mt_api::router(AppState::with_actor(pools.clone(), actor).with_storage(storage.clone()));
    Some(Rig {
        app,
        pools,
        storage,
        actor,
        _dir: dir,
    })
}

async fn new_base(app: &Router, name: &str) -> String {
    let (st, b) = call(app, "POST", "/api/v1/bases", Some(json!({ "name": name }))).await;
    assert_eq!(st, CREATED, "{b}");
    id(&b)
}

/// 一张表：标题（主字段）+ 状态（单选）+ 金额（数字），带 count 条记录。返回 (表 id, 标题字段 id, 记录 id)。
async fn new_table(
    app: &Router,
    base: &str,
    name: &str,
    count: usize,
) -> (String, String, Vec<String>) {
    let (st, t) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": name,
            "fields": [
                { "name": "状态", "type": "singleSelect", "options": { "choices": [{ "name": "待办" }, { "name": "完成" }] } },
                { "name": "金额", "type": "number", "options": { "precision": 2 } }
            ]
        })),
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
    let names = ["甲", "乙", "丙", "丁", "戊", "己"];
    let mut records = Vec::new();
    for name in names.iter().take(count) {
        let (st, r) = call(
            app,
            "POST",
            &format!("/api/v1/tables/{}/records", id(&t)),
            Some(json!({ "data": { &title: name } })),
        )
        .await;
        assert_eq!(st, CREATED, "{r}");
        records.push(id(&r));
    }
    (id(&t), title, records)
}

async fn field_id(app: &Router, table: &str, name: &str) -> String {
    let (st, t) = call(app, "GET", &format!("/api/v1/tables/{table}"), None).await;
    assert_eq!(st, OK);
    t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .map(id)
        .expect("有这个字段")
}

async fn field_id_trashed(app: &Router, base: &str, table: &str, name: &str) -> String {
    let (_, v) = trash(app, &format!("?baseId={base}&kind=field")).await;
    items(&v)
        .iter()
        .find(|i| i["name"] == name && i["tableId"] == table)
        .map(id)
        .expect("这个字段在回收站里")
}

async fn trash(app: &Router, query: &str) -> (StatusCode, Value) {
    call(app, "GET", &format!("/api/v1/trash{query}"), None).await
}

fn items(v: &Value) -> &Vec<Value> {
    v["items"].as_array().expect("items")
}

fn find<'a>(v: &'a Value, kind: &str, id: &str) -> Option<&'a Value> {
    items(v).iter().find(|i| i["kind"] == kind && i["id"] == id)
}

async fn restore(app: &Router, kind: &str, id: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        &format!("/api/v1/trash/{kind}/{id}/restore"),
        None,
    )
    .await
}

async fn purge(app: &Router, kind: &str, id: &str) -> (StatusCode, Value) {
    call(app, "DELETE", &format!("/api/v1/trash/{kind}/{id}"), None).await
}

#[tokio::test]
async fn m5d_trash() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 测试库是共用的：名字带上本次的后缀，上一次没跑完留下的东西不会撞名
    //（取末 4 位：v7 开头是时间戳，同一分钟内都一样）
    let tag: String = Uuid::now_v7()
        .simple()
        .to_string()
        .chars()
        .rev()
        .take(4)
        .collect();
    lists_what_was_deleted(&r, &tag).await;
    restore_brings_them_back(&r, &tag).await;
    conflicts_and_roles(&r, &tag).await;
    purge_and_expiry(&r, &tag).await;
    let _ = std::fs::remove_dir_all(&r._dir);
}

/// 列表：删了什么就列什么（新的在前），记录显示主字段的值与「谁删的」，表带着孩子数；翻页、参数校验、工作台回收站。
async fn lists_what_was_deleted(r: &Rig, tag: &str) {
    let app = &r.app;
    let base = new_base(app, &format!("回收站列表{tag}")).await;
    let (t1, title, recs) = new_table(app, &base, &format!("流水{tag}"), 3).await;
    let (t2, _, recs2) = new_table(app, &base, &format!("乙表{tag}"), 2).await;
    let (st, v) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{t2}/views"),
        Some(json!({ "type": "kanban", "name": "看板" })),
    )
    .await;
    assert_eq!(st, CREATED, "{v}");
    let kanban = id(&v);
    let (st, hook) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{t2}/webhooks"),
        Some(json!({ "name": "发货", "url": "https://example.com/hook", "ops": ["insert"] })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");

    // 空的
    let (st, v) = trash(app, &format!("?baseId={base}")).await;
    assert_eq!((st, items(&v).len()), (OK, 0), "{v}");

    // 删一条记录 → 列表里是主字段的值、谁删的
    let (st, _) = call(app, "DELETE", &format!("/api/v1/records/{}", recs[0]), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = trash(app, &format!("?baseId={base}&kind=record")).await;
    assert_eq!(st, OK, "{v}");
    let it = find(&v, "record", &recs[0]).expect("删掉的记录在回收站里");
    assert_eq!(
        (
            it["name"].as_str(),
            it["baseId"].as_str(),
            it["tableId"].as_str()
        ),
        (Some("甲"), Some(base.as_str()), Some(t1.as_str()))
    );
    assert_eq!(it["deletedBy"]["id"], r.actor.user_id.to_string(), "{it}");
    assert!(it["deletedBy"]["name"].is_string());
    assert!(it["children"].is_null());
    assert!(it["expiresAt"].as_str().unwrap() > it["deletedAt"].as_str().unwrap());

    // 删字段 → 删视图 → 删表（带 Webhook）
    let status = field_id(app, &t1, "状态").await;
    let (st, _) = call(app, "DELETE", &format!("/api/v1/fields/{status}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/views/{kanban}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/tables/{t2}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = trash(app, &format!("?baseId={base}")).await;
    assert_eq!(st, OK, "{v}");
    let kinds: Vec<&str> = items(&v)
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    // 表进了回收站，之前单独删的看板视图算作表的孩子，不再单列
    assert_eq!(kinds, ["table", "field", "record"], "新的在前：{v}");
    let t = find(&v, "table", &t2).unwrap();
    assert_eq!(
        t["children"],
        json!({ "records": 2, "fields": 3, "views": 2 }),
        "{t}"
    );
    assert_eq!(t["name"], format!("乙表{tag}"));
    assert_eq!(find(&v, "field", &status).unwrap()["name"], "状态");
    assert!(find(&v, "view", &kanban).is_none(), "看板跟着表走");
    assert_eq!(find(&v, "field", &status).unwrap()["tableId"], t1);

    // 翻页
    let (st, page1) = trash(app, &format!("?baseId={base}&limit=2")).await;
    assert_eq!(st, OK);
    assert_eq!(items(&page1).len(), 2);
    let cur = page1["page"]["nextCursor"].as_str().expect("还有下一页");
    let (st, page2) = trash(app, &format!("?baseId={base}&limit=2&cursor={cur}")).await;
    assert_eq!(st, OK, "{page2}");
    assert_eq!(items(&page2).len(), 1);
    assert!(page2["page"]["nextCursor"].is_null());

    // 参数校验
    let (st, e) = trash(app, &format!("?baseId={base}&nope=1")).await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("nope"))
    );
    let (st, e) = trash(app, &format!("?baseId={base}&kind=nope")).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"));
    let (st, _) = trash(app, &format!("?baseId={base}&limit=0")).await;
    assert_eq!(st, BAD_REQUEST);
    let (st, e) = trash(app, &format!("?baseId={base}&kind=base")).await;
    assert_eq!((st, items(&e).len()), (OK, 0), "Base 的回收站里没有 Base");
    let (st, _) = trash(app, &format!("?baseId={}", Uuid::now_v7())).await;
    assert_eq!(st, NOT_FOUND);

    // 工作台回收站：只有被删的 Base；被删的 Base 自己的回收站 404
    let (st, v) = trash(app, "").await;
    assert_eq!(st, OK);
    assert!(find(&v, "base", &base).is_none());
    let base2 = new_base(app, &format!("要删的 Base{tag}")).await;
    let (st, _) = call(app, "DELETE", &format!("/api/v1/bases/{base2}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = trash(app, "?kind=base").await;
    assert_eq!(st, OK, "{v}");
    let b = find(&v, "base", &base2).expect("被删的 Base 在工作台回收站里");
    assert_eq!(
        (
            b["name"].as_str(),
            b["baseId"].as_str(),
            b["deletedBy"]["id"].as_str()
        ),
        (
            Some(format!("要删的 Base{tag}").as_str()),
            Some(base2.as_str()),
            Some(r.actor.user_id.to_string().as_str())
        )
    );
    assert!(b["tableId"].is_null());
    assert_eq!(b["children"]["tables"], 0);
    let (st, e) = trash(app, &format!("?baseId={base2}")).await;
    assert_eq!(st, NOT_FOUND, "{e}");
    let (st, _) = restore(app, "base", &base2).await;
    assert_eq!(st, OK, "顺手恢复，后面的段落从干净状态开始");
    let (st, _) = call(app, "DELETE", &format!("/api/v1/bases/{base2}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = purge(app, "base", &base2).await;
    assert_eq!(st, NO_CONTENT);
    // 留给下一段用的东西：流水（记录甲、字段 状态 在回收站）、乙表（整张在回收站）
    let _ = (title, recs, recs2);
}

/// 恢复：原 id 原位置、连带孩子、重名改叫「xxx (恢复)」、记录版本 +1；不在回收站里 404。
async fn restore_brings_them_back(r: &Rig, tag: &str) {
    let app = &r.app;
    let base = new_base(app, &format!("回收站恢复{tag}")).await;
    let (t1, title, recs) = new_table(app, &base, &format!("流水{tag}"), 2).await;
    let (t2, _, recs2) = new_table(app, &base, &format!("乙表{tag}"), 2).await;
    let (st, v) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{t2}/views"),
        Some(json!({ "type": "kanban", "name": "看板" })),
    )
    .await;
    assert_eq!(st, CREATED, "{v}");
    let kanban = id(&v);
    let (st, hook) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{t2}/webhooks"),
        Some(json!({ "name": "发货", "url": "https://example.com/hook", "ops": ["insert"] })),
    )
    .await;
    assert_eq!(st, CREATED, "{hook}");
    let (st, auto) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/automations"),
        Some(json!({ "tableId": t2, "name": "提醒", "trigger": { "type": "record_created" }, "steps": [{ "key": "n", "type": "send_notification", "config": { "to": { "kind": "base" }, "title": "x" } }] })),
    )
    .await;
    assert_eq!(st, CREATED, "{auto}");
    let automation = id(&auto);
    let grid = {
        let (_, t) = call(app, "GET", &format!("/api/v1/tables/{t2}"), None).await;
        id(&t["views"][0])
    };

    // 记录：删（版本 +1）→ 恢复（版本再 +1），值一个不动
    let (st, _) = call(app, "DELETE", &format!("/api/v1/records/{}", recs[0]), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = restore(app, "record", &recs[0]).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(
        (
            v["kind"].as_str(),
            v["name"].as_str(),
            v["restored"].as_array().unwrap().len()
        ),
        (Some("record"), Some("甲"), 0)
    );
    let (st, rec) = call(app, "GET", &format!("/api/v1/records/{}", recs[0]), None).await;
    assert_eq!(
        (st, rec["version"].as_i64(), rec["data"][&title].as_str()),
        (OK, Some(3), Some("甲")),
        "{rec}"
    );
    let (st, e) = restore(app, "record", &recs[0]).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");

    // 字段：先建一个同名的，恢复出来的叫「状态 (恢复)」，id 还是原来的
    let status = field_id(app, &t1, "状态").await;
    let (st, _) = call(app, "DELETE", &format!("/api/v1/fields/{status}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, f) = call(app, "POST", &format!("/api/v1/tables/{t1}/fields"), Some(json!({ "name": "状态", "type": "singleSelect", "options": { "choices": [{ "name": "新" }] } }))).await;
    assert_eq!(st, CREATED, "{f}");
    let (st, v) = restore(app, "field", &status).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["name"], "状态 (恢复)");
    let (_, t) = call(app, "GET", &format!("/api/v1/tables/{t1}"), None).await;
    let names: Vec<&str> = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    // 原 id 原位置：恢复的排在它原来的地方，后建的同名字段在最后
    assert_eq!(names, ["标题", "状态 (恢复)", "金额", "状态"], "{names:?}");
    assert!(
        t["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["id"] == status)
    );

    // 视图：删 → 恢复 → 还在
    let (st, _) = call(app, "DELETE", &format!("/api/v1/views/{kanban}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, v) = restore(app, "view", &kanban).await;
    assert_eq!((st, v["name"].as_str()), (OK, Some("看板")));
    let (st, _) = call(app, "GET", &format!("/api/v1/views/{kanban}"), None).await;
    assert_eq!(st, OK);

    // 表：先建一个同名的 → 恢复出来的叫「乙表 (恢复)」，字段、视图、Webhook、自动化、记录都回来
    let (st, _) = call(app, "DELETE", &format!("/api/v1/tables/{t2}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(
        app,
        "GET",
        &format!("/api/v1/automations/{automation}"),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND, "表删了，自动化跟着软删");
    new_table(app, &base, &format!("乙表{tag}"), 0).await;
    let (st, v) = restore(app, "table", &t2).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["name"], format!("乙表{tag} (恢复)"));
    let restored: Vec<&str> = v["restored"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["kind"].as_str().unwrap())
        .collect();
    // 三个字段 + 两个视图（表格视图和刚才恢复过的看板视图都跟着表一起软删，又一起回来）
    assert_eq!(restored, ["field", "field", "field", "view", "view"], "{v}");
    assert!(
        v["restored"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == grid)
    );
    let (st, t) = call(app, "GET", &format!("/api/v1/tables/{t2}"), None).await;
    assert_eq!(
        (
            st,
            t["name"].as_str(),
            t["views"].as_array().unwrap().len(),
            t["fields"].as_array().unwrap().len()
        ),
        (OK, Some(format!("乙表{tag} (恢复)").as_str()), 2, 3),
        "{t}"
    );
    let (st, hooks) = call(app, "GET", &format!("/api/v1/tables/{t2}/webhooks"), None).await;
    assert_eq!(
        (st, hooks["items"][0]["name"].as_str()),
        (OK, Some("发货")),
        "{hooks}"
    );
    let (st, _) = call(
        app,
        "GET",
        &format!("/api/v1/automations/{automation}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "自动化跟着表回来了");
    let (st, page) = call(
        app,
        "POST",
        &format!("/api/v1/views/{grid}/records/search"),
        Some(json!({ "limit": 100 })),
    )
    .await;
    assert_eq!(
        (st, page["records"].as_array().unwrap().len()),
        (OK, 2),
        "{page}"
    );
    let (_, v) = trash(app, &format!("?baseId={base}")).await;
    assert!(
        find(&v, "table", &t2).is_none() && find(&v, "view", &kanban).is_none(),
        "{v}"
    );
    let _ = recs2;
}

/// 上级还在回收站里 → 409；只读成员不能恢复、谁都不能替 admin 彻底删除、个人令牌一律不行。
async fn conflicts_and_roles(r: &Rig, tag: &str) {
    let app = &r.app;
    let base = new_base(app, &format!("回收站冲突{tag}")).await;
    let (t, _, recs) = new_table(app, &base, &format!("丙{tag}"), 2).await;
    let note = {
        let (st, f) = call(
            app,
            "POST",
            &format!("/api/v1/tables/{t}/fields"),
            Some(json!({ "name": "备注", "type": "singleLineText" })),
        )
        .await;
        assert_eq!(st, CREATED, "{f}");
        id(&f)
    };
    // 先单独删字段，再删表：字段比表早，恢复表时不跟回来
    let (st, _) = call(app, "DELETE", &format!("/api/v1/fields/{note}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/records/{}", recs[1]), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/tables/{t}"), None).await;
    assert_eq!(st, NO_CONTENT);
    for kind in ["field", "record"] {
        let id = if kind == "field" { &note } else { &recs[1] };
        let (st, e) = restore(app, kind, id).await;
        assert_eq!((st, code(&e)), (CONFLICT, "RESTORE_CONFLICT"), "{e}");
        let m = e["error"]["message"].as_str().unwrap();
        assert!(
            m.ends_with("先恢复它所在的表")
                && m.starts_with(if kind == "field" { "字段" } else { "记录" }),
            "{m}"
        );
    }
    let (st, v) = restore(app, "table", &t).await;
    assert_eq!(st, OK, "{v}");
    assert!(
        v["restored"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["id"] != note),
        "更早单独删的字段留在回收站里：{v}"
    );
    let (_, v) = trash(app, &format!("?baseId={base}&kind=field")).await;
    assert!(find(&v, "field", &note).is_some());

    // Base 在回收站里 → 恢复它的表 409；恢复 Base 把表带回来
    let (st, _) = call(app, "DELETE", &format!("/api/v1/bases/{base}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, e) = restore(app, "table", &t).await;
    assert_eq!((st, code(&e)), (CONFLICT, "RESTORE_CONFLICT"), "{e}");
    // 先建一个同名的 Base → 恢复出来叫「xxx (恢复)」
    let base2 = new_base(app, &format!("回收站冲突{tag}")).await;
    let (st, v) = restore(app, "base", &base).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["name"], format!("回收站冲突{tag} (恢复)"));
    assert!(
        v["restored"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["kind"] == "table" && x["id"] == t),
        "{v}"
    );
    let (st, _) = call(app, "GET", &format!("/api/v1/tables/{t}"), None).await;
    assert_eq!(st, OK, "表跟着 Base 回来了");

    // 角色门：viewer 能看不能恢复；editor 能恢复；彻底删除只有 admin 的会话行
    let viewer = mt_api::router(
        AppState::with_actor(r.pools.clone(), r.actor).fixed_identity(Identity {
            user_id: r.actor.user_id,
            name: "viewer".into(),
            email: None,
            role: Some(Role::Viewer),
            via: Via::Session { id: Uuid::now_v7() },
        }),
    );
    let editor = mt_api::router(
        AppState::with_actor(r.pools.clone(), r.actor).fixed_identity(Identity {
            user_id: r.actor.user_id,
            name: "editor".into(),
            email: None,
            role: Some(Role::Editor),
            via: Via::Session { id: Uuid::now_v7() },
        }),
    );
    let admin_token = mt_api::router(
        AppState::with_actor(r.pools.clone(), r.actor).fixed_identity(Identity {
            user_id: r.actor.user_id,
            name: "token".into(),
            email: None,
            role: Some(Role::Admin),
            via: Via::Token {
                id: Uuid::now_v7(),
                write: true,
            },
        }),
    );
    let target = find(
        &trash(app, &format!("?baseId={base}&kind=field")).await.1,
        "field",
        &note,
    )
    .expect("备注 还在回收站里")
    .clone();
    assert_eq!(trash(&viewer, &format!("?baseId={base}")).await.0, OK);
    let (st, e) = restore(&viewer, "field", &note).await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
    let (st, e) = purge(&viewer, "field", &note).await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
    let (st, e) = purge(&editor, "field", &note).await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
    let (st, e) = purge(&admin_token, "field", &note).await;
    assert_eq!(
        (st, code(&e)),
        (FORBIDDEN, "TOKEN_PRIVILEGE_REFUSED"),
        "{e}"
    );
    let anon = mt_api::router(AppState::new(r.pools.clone()));
    for (m, p) in [
        ("GET", format!("/api/v1/trash?baseId={base}")),
        ("POST", format!("/api/v1/trash/field/{note}/restore")),
        ("DELETE", format!("/api/v1/trash/field/{note}")),
    ] {
        let (st, _) = call(&anon, m, &p, None).await;
        assert_eq!(st, UNAUTHORIZED, "{m} {p}");
    }
    // editor 恢复；路径上的类型 / id 不合法 → 400
    let (st, v) = restore(&editor, "field", &note).await;
    assert_eq!((st, v["name"].as_str()), (OK, Some("备注")), "{v}");
    let (st, e) = restore(app, "nope", &note).await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("kind"))
    );
    let (st, e) = purge(app, "record", "not-a-uuid").await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("id"))
    );
    let _ = (&base2, target);
}

/// 彻底删除：记录（连历史、评论、文件脱钩）、字段、视图、表（Webhook / 自动化 / 记录）、Base；到期清理。
async fn purge_and_expiry(r: &Rig, tag: &str) {
    let app = &r.app;
    let base = new_base(app, &format!("回收站彻底删{tag}")).await;
    let (t, _, recs) = new_table(app, &base, &format!("丁{tag}"), 3).await;
    let (_, v) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{t}/views"),
        Some(json!({ "type": "kanban", "name": "看板" })),
    )
    .await;
    let kanban = id(&v);
    let (_, auto) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/automations"),
        Some(json!({ "tableId": t, "name": "提醒", "trigger": { "type": "record_created" }, "steps": [{ "key": "n", "type": "send_notification", "config": { "to": { "kind": "base" }, "title": "x" } }] })),
    )
    .await;
    let automation = id(&auto);
    // 先给记录写一条评论：彻底删记录时评论一起没了
    let (st, _) = call(
        app,
        "POST",
        &format!("/api/v1/records/{}/comments", recs[0]),
        Some(json!({ "body": "要删的评论" })),
    )
    .await;
    assert_eq!(st, CREATED);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/records/{}", recs[0]), None).await;
    assert_eq!(st, NO_CONTENT);
    // 没删过的不能彻底删
    let (st, e) = purge(app, "record", &recs[1]).await;
    assert_eq!(st, NOT_FOUND, "{e}");
    let (st, _) = purge(app, "record", &recs[0]).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = restore(app, "record", &recs[0]).await;
    assert_eq!(st, NOT_FOUND);
    let (st, _) = purge(app, "record", &recs[0]).await;
    assert_eq!(st, NOT_FOUND, "只能删一次");
    let (comments, _, _) = mt_db::testing::row_counts_for_tests(
        &r.pools,
        Uuid::parse_str(&recs[0]).unwrap(),
        Uuid::parse_str(&t).unwrap(),
    )
    .await;
    assert_eq!(comments, 0, "评论跟着记录彻底删除");

    let (st, _) = call(
        app,
        "DELETE",
        &format!("/api/v1/fields/{}", field_id(app, &t, "金额").await),
        None,
    )
    .await;
    assert_eq!(st, NO_CONTENT);
    let amount = field_id_trashed(app, &base, &t, "金额").await;
    let (st, _) = purge(app, "field", &amount).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = restore(app, "field", &amount).await;
    assert_eq!(st, NOT_FOUND);
    let (st, _) = call(app, "DELETE", &format!("/api/v1/views/{kanban}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = purge(app, "view", &kanban).await;
    assert_eq!(st, NO_CONTENT);

    // 表：Webhook 没建（上一段建过）、自动化与运行日志、记录、字段、视图一起没
    let (st, _) = call(app, "DELETE", &format!("/api/v1/tables/{t}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = purge(app, "table", &t).await;
    assert_eq!(st, NO_CONTENT, "彻底删表");
    let (st, _) = call(app, "GET", &format!("/api/v1/tables/{t}"), None).await;
    assert_eq!(st, NOT_FOUND);
    let (st, _) = call(
        app,
        "GET",
        &format!("/api/v1/automations/{automation}"),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let (_, rows, defs) = mt_db::testing::row_counts_for_tests(
        &r.pools,
        Uuid::now_v7(),
        Uuid::parse_str(&t).unwrap(),
    )
    .await;
    assert_eq!((rows, defs), (0, 0), "记录与字段定义都删了");
    let (st, _) = purge(app, "table", &t).await;
    assert_eq!(st, NOT_FOUND);

    // Base
    let (st, _) = call(app, "DELETE", &format!("/api/v1/bases/{base}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = purge(app, "base", &base).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(app, "GET", &format!("/api/v1/bases/{base}"), None).await;
    assert_eq!(st, NOT_FOUND);

    // 到期清理：把一条软删的记录往回拨 31 天 → purge_expired 把它清掉；刚删的留着
    let base = new_base(app, &format!("回收站到期{tag}")).await;
    let (_, _, recs) = new_table(app, &base, &format!("戊{tag}"), 2).await;
    for rec in &recs {
        let (st, _) = call(app, "DELETE", &format!("/api/v1/records/{rec}"), None).await;
        assert_eq!(st, NO_CONTENT);
    }
    mt_db::testing::age_trash_for_tests(
        &r.pools,
        mt_core::trash::TrashKind::Record,
        Uuid::parse_str(&recs[0]).unwrap(),
        31,
    )
    .await;
    let purged = mt_db::trash::purge_expired(
        &r.pools,
        r.storage.as_ref(),
        chrono::Utc::now() - chrono::Duration::days(31),
        500,
    )
    .await
    .unwrap();
    assert!(purged.records >= 1 && purged.failed == 0, "{purged:?}");
    let (st, _) = restore(app, "record", &recs[0]).await;
    assert_eq!(st, NOT_FOUND, "到期的被清掉");
    let (st, _) = restore(app, "record", &recs[1]).await;
    assert_eq!(st, OK, "没到期的还在");
}
