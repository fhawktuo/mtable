//! V4 视图锁定（设计 07 #v4，验收 V4-1 / V4-2）走真实 HTTP：操作矩阵（锁前普通编辑者能改配置；
//! 锁后改配置 / 改名 / 删除 / 移动 / 改分享全部 409 VIEW_LOCKED，管理员也一样，先解锁；记录照常改；
//! 解锁不给只读成员写权限）、并发（甲编辑中乙锁定 → 甲带着旧版本的保存 412 且配置不变；
//! 重排不能绕过；表进回收站再恢复锁仍在）、PUT /views/{id}/lock 只认管理员会话。连库的部分需要 TEST_DATABASE_URL。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const PRECONDITION_FAILED: StatusCode = StatusCode::PRECONDITION_FAILED;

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

async fn setup(owner: &Client) -> (String, String, String, String) {
    let (_, b) = owner
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({ "name": format!("V4 {}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
        )
        .await;
    let bid = id(&b);
    let (st, t) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{bid}/tables"),
            Some(json!({
                "name": "订单", "primaryFieldName": "客户",
                "fields": [
                    { "name": "金额", "type": "number" },
                    { "name": "状态", "type": "singleSelect", "options": { "choices": [ { "name": "新" }, { "name": "旧" } ] } }
                ]
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let tid = id(&t);
    let amount = field_id(&t, "金额");
    let (_, bulk) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/records/bulk"),
            Some(json!({ "inserts": [
                { "data": { &amount: 10 } }, { "data": { &amount: 20 } } ] })),
        )
        .await;
    let rid = id(&bulk["inserted"][0]);
    (bid, tid, amount, rid)
}

/// 建一个指定角色的成员并登录。
async fn member(app: axum::Router, owner: &Client, role: &str, email: &str) -> Client {
    let (_, token) = invite(owner, json!({ "role": role })).await;
    let acc = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(json!({ "name": "成员", "email": email, "password": "zhang-password-1" })),
            &[],
        )
        .await;
    assert!(acc.status.is_success(), "{} {}", acc.status, acc.text);
    Client::anon(app).login_from(&acc)
}

async fn lock(c: &Client, view: &str, mode: &str) -> (StatusCode, Value) {
    c.call(
        "PUT",
        &format!("/api/v1/views/{view}/lock"),
        Some(json!({ "mode": mode })),
    )
    .await
}

async fn get_view(c: &Client, view: &str) -> Value {
    let (st, v) = c.call("GET", &format!("/api/v1/views/{view}"), None).await;
    assert_eq!(st, OK, "{v}");
    v
}

#[tokio::test]
async fn v4_1_lock_matrix_over_http() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = owner(app.clone()).await;
    let (bid, tid, amount, rid) = setup(&owner).await;
    let (_, t) = owner
        .call("GET", &format!("/api/v1/tables/{tid}"), None)
        .await;
    let grid = id(&t["views"][0]);
    let (_, kanban) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/views"),
            Some(json!({ "type": "kanban", "name": "看板" })),
        )
        .await;
    let kanban = id(&kanban);
    let (_, form) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/views"),
            Some(json!({ "type": "form", "name": "表单" })),
        )
        .await;
    let form = id(&form);

    let editor = member(app.clone(), &owner, "editor", "v4-editor@mtable.test").await;
    let admin = member(app.clone(), &owner, "admin", "v4-admin@mtable.test").await;
    let viewer = member(app.clone(), &owner, "viewer", "v4-viewer@mtable.test").await;

    // ───────────── 锁前：普通编辑者能保存配置；版本随每次保存 +1 ─────────────
    let v0 = get_view(&editor, &grid).await;
    assert_eq!(v0["lock"]["mode"], "collaborative");
    assert_eq!(v0["configVersion"], 1);
    let (st, v1) = editor
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "rowHeight": 56 } })),
        )
        .await;
    assert_eq!(st, OK, "{v1}");
    assert_eq!(
        (
            v1["config"]["rowHeight"].as_i64(),
            v1["configVersion"].as_i64()
        ),
        (Some(56), Some(2))
    );

    // 锁定是管理员动作：编辑者 403；PUT 不认 Token、只认会话由 identity 层保证
    let (st, e) = lock(&editor, &grid, "locked").await;
    assert_eq!(st, FORBIDDEN, "{e}");

    // ───────────── 管理员（受邀的 admin）锁定 ─────────────
    let (st, res) = lock(&admin, &grid, "locked").await;
    assert_eq!(st, OK, "{res}");
    assert_eq!(res["canConfigure"], false);
    assert_eq!(res["lock"]["mode"], "locked");
    assert_eq!(res["lock"]["lockedBy"], admin_id(&admin).await);
    assert!(res["lock"]["lockedAt"].is_string());
    let v2 = get_view(&editor, &grid).await;
    assert_eq!(v2["lock"]["mode"], "locked", "锁对编辑者可见");
    assert_eq!(v2["configVersion"], 3, "锁定也让版本 +1");
    // 表详情里的 views 也带锁
    let (_, detail) = owner
        .call("GET", &format!("/api/v1/tables/{tid}"), None)
        .await;
    assert_eq!(detail["views"][0]["lock"]["mode"], "locked");

    // ───────────── 锁后：编辑者 / 管理员 / 所有者 改配置、改名、删除、移动、改分享 全部 409 ─────────────
    for who in [&editor, &admin, &owner] {
        let (st, e) = who
            .call(
                "PATCH",
                &format!("/api/v1/views/{grid}"),
                Some(json!({ "config": { "rowHeight": 88 } })),
            )
            .await;
        assert_eq!(
            (st, code(&e)),
            (CONFLICT, "VIEW_LOCKED"),
            "管理员也要先解锁：{e}"
        );
        let (st, e) = who
            .call(
                "PATCH",
                &format!("/api/v1/views/{grid}"),
                Some(json!({ "name": "改名" })),
            )
            .await;
        assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");
        let (st, e) = who
            .call("DELETE", &format!("/api/v1/views/{grid}"), None)
            .await;
        assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");
        let (st, e) = who
            .call(
                "PUT",
                &format!("/api/v1/tables/{tid}/views/order"),
                Some(json!({ "viewIds": [kanban, grid, form] })),
            )
            .await;
        assert_eq!(
            (st, code(&e)),
            (CONFLICT, "VIEW_LOCKED"),
            "移动锁定视图：{e}"
        );
        // 锁定视图不动、其它视图换位：放行
        let (st, r) = who
            .call(
                "PUT",
                &format!("/api/v1/tables/{tid}/views/order"),
                Some(json!({ "viewIds": [grid, form, kanban] })),
            )
            .await;
        assert_eq!(st, OK, "{r}");
        assert_eq!(r["items"][0]["id"], grid, "锁定视图还在原位");
    }
    // 公开链接：锁着的视图加不了
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{grid}/public-links"),
            Some(json!({ "fieldIds": [amount] })),
        )
        .await;
    assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");
    // 表单分享：锁着的视图分享 / 轮换 / 收回都 409
    lock(&admin, &form, "locked").await;
    for (method, path) in [
        ("POST", format!("/api/v1/views/{form}/share")),
        ("POST", format!("/api/v1/views/{form}/share/rotate")),
        ("DELETE", format!("/api/v1/views/{form}/share")),
    ] {
        let (st, e) = owner.call(method, &path, None).await;
        assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{path}：{e}");
    }
    // 配置原样没被任何一次失败请求改动
    let v3 = get_view(&owner, &grid).await;
    assert_eq!(v3["config"]["rowHeight"], 56);
    assert_eq!(v3["name"], v0["name"]);
    assert_eq!(v3["configVersion"], 3);

    // 记录照常改（锁的是视图不是数据，A1 不受影响）
    let (st, rec) = editor
        .call(
            "PATCH",
            &format!("/api/v1/records/{rid}"),
            Some(json!({ "data": { &amount: 99 } })),
        )
        .await;
    assert_eq!(st, OK, "{rec}");

    // 审计：锁定有 before/after
    let (_, logs) = owner
        .call(
            "GET",
            &format!("/api/v1/audit/logs?baseId={bid}&targetType=view&action=update&limit=200"),
            None,
        )
        .await;
    let items = logs["items"].as_array().expect("items");
    let entry = items
        .iter()
        .find(|it| it["targetId"] == grid && it["after"]["lock"]["mode"] == "locked")
        .expect("锁定审计");
    assert_eq!(entry["before"]["lock"]["mode"], "collaborative");

    // ───────────── 解锁：幂等；编辑者又能存；只读成员不会因为解锁拿到写权限 ─────────────
    let (st, res) = lock(&owner, &grid, "collaborative").await;
    assert_eq!(st, OK, "{res}");
    assert_eq!(res["canConfigure"], true);
    assert_eq!(res["lock"], json!({ "mode": "collaborative" }));
    let (st, again) = lock(&owner, &grid, "collaborative").await;
    assert_eq!(
        (st, again["lock"].clone()),
        (OK, res["lock"].clone()),
        "重复解锁幂等"
    );
    let v4 = get_view(&owner, &grid).await;
    assert_eq!(v4["configVersion"], 4, "解锁 +1，重复解锁不加");
    let (st, e) = viewer
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "rowHeight": 36 } })),
        )
        .await;
    assert_eq!(st, FORBIDDEN, "只读成员：{e}");
    let (st, v5) = editor
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "configVersion": 4, "config": { "rowHeight": 36 } })),
        )
        .await;
    assert_eq!(st, OK, "{v5}");
    assert_eq!(v5["configVersion"], 5);

    // 解锁后公开链接能加了
    let (st, link) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{grid}/public-links"),
            Some(json!({ "fieldIds": [amount] })),
        )
        .await;
    assert_eq!(st, CREATED, "{link}");

    // ───────────── 参数与门 ─────────────
    let (st, e) = lock(&owner, &grid, "frozen").await;
    assert_eq!(st, BAD_REQUEST, "{e}");
    let (st, e) = owner
        .call(
            "PUT",
            &format!("/api/v1/views/{grid}/lock"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, BAD_REQUEST, "{e}");
    let (st, e) = lock(&owner, &uuid::Uuid::now_v7().to_string(), "locked").await;
    assert_eq!(st, NOT_FOUND, "{e}");
    let (st, _) = Client::anon(app.clone())
        .call(
            "PUT",
            &format!("/api/v1/views/{grid}/lock"),
            Some(json!({ "mode": "locked" })),
        )
        .await;
    assert_eq!(st, UNAUTHORIZED, "未登录");
}

async fn admin_id(c: &Client) -> Value {
    let (_, me) = c.call("GET", "/api/v1/auth/me", None).await;
    me["user"]["id"].clone()
}

#[tokio::test]
async fn v4_2_lock_beats_stale_save_and_survives_restore() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = owner(app.clone()).await;
    let (_, tid, _amount, _rid) = setup(&owner).await;
    let (_, t) = owner
        .call("GET", &format!("/api/v1/tables/{tid}"), None)
        .await;
    let grid = id(&t["views"][0]);
    let (_, kanban) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/views"),
            Some(json!({ "type": "kanban", "name": "看板" })),
        )
        .await;
    let kanban = id(&kanban);
    let editor = member(app.clone(), &owner, "editor", "v4-editor2@mtable.test").await;

    // 甲（编辑者）打开页面时的版本
    let v0 = get_view(&editor, &grid).await;
    let stale = v0["configVersion"].clone();
    assert_eq!(stale, 1);

    // 乙（所有者）先改了一次 → 甲带着旧版本保存：412，乙的配置不被覆盖
    let (_, v1) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "rowHeight": 88 } })),
        )
        .await;
    assert_eq!(v1["configVersion"], 2);
    let (st, e) = editor
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "configVersion": stale, "config": { "rowHeight": 56 } })),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (PRECONDITION_FAILED, "VERSION_CONFLICT"),
        "{e}"
    );
    let after = get_view(&owner, &grid).await;
    assert_eq!(after["config"]["rowHeight"], 88, "乙的配置不变");

    // 乙锁定 → 甲再保存（还是旧版本）：锁优先，409 VIEW_LOCKED，配置不变
    lock(&owner, &grid, "locked").await;
    let (st, e) = editor
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "configVersion": stale, "config": { "rowHeight": 56 } })),
        )
        .await;
    assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");
    let after = get_view(&owner, &grid).await;
    assert_eq!(after["config"]["rowHeight"], 88, "源配置不变");
    assert_eq!(after["lock"]["mode"], "locked");
    assert_eq!(after["configVersion"], 3);

    // 重排不能绕过锁：把锁着的视图挪到后面 409；只动别的视图放行
    let (st, e) = owner
        .call(
            "PUT",
            &format!("/api/v1/tables/{tid}/views/order"),
            Some(json!({ "viewIds": [kanban, grid] })),
        )
        .await;
    assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");
    let (st, _) = owner
        .call(
            "PUT",
            &format!("/api/v1/tables/{tid}/views/order"),
            Some(json!({ "viewIds": [grid, kanban] })),
        )
        .await;
    assert_eq!(st, OK);

    // 表进回收站再恢复：锁仍在
    let (st, _) = owner
        .call("DELETE", &format!("/api/v1/tables/{tid}"), None)
        .await;
    assert!(st.is_success(), "删表 {st}");
    let (st, r) = owner
        .call("POST", &format!("/api/v1/trash/table/{tid}/restore"), None)
        .await;
    assert!(st.is_success(), "{r}");
    let restored = get_view(&owner, &grid).await;
    assert_eq!(restored["lock"]["mode"], "locked", "恢复后锁仍在");
    let (st, e) = editor
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!((st, code(&e)), (CONFLICT, "VIEW_LOCKED"), "{e}");

    // ───────────── 真并发：解锁后锁与保存同时发出，两种结局都自洽 ─────────────
    lock(&owner, &grid, "collaborative").await;
    let before = get_view(&editor, &grid).await;
    let ver = before["configVersion"].clone();
    let patch_path = format!("/api/v1/views/{grid}");
    let (saved, locked) = tokio::join!(
        editor.call(
            "PATCH",
            &patch_path,
            Some(json!({ "configVersion": ver, "config": { "rowHeight": 56 } }))
        ),
        lock(&owner, &grid, "locked")
    );
    let final_view = get_view(&owner, &grid).await;
    assert_eq!(final_view["lock"]["mode"], "locked");
    assert_eq!(
        final_view["configVersion"],
        ver.as_i64().unwrap() + if saved.0 == OK { 2 } else { 1 },
        "锁定 +1；保存只有落在锁之前才 +1"
    );
    if saved.0 == OK {
        assert_eq!(final_view["config"]["rowHeight"], 56, "保存在锁之前落地");
    } else {
        assert_eq!(
            final_view["config"]["rowHeight"], before["config"]["rowHeight"],
            "保存在锁之后被拒，配置不变"
        );
        assert!(locked.0 == OK);
    }
}
