//! S1 视图公开链接（合同 docs/API-M11.md）：验收 S1-1 / S1-2 的后端部分。
//!
//! 一条链路走到底：发布 → 访客 open → meta / rows / stats；每个「不能扩大」的点各断一次；
//! 发布后新增列、隐藏列、收紧行权限、发布人被移出都要让旧链接立刻少看见 / 失效。

mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use common::{
    Client, ORIGIN, Reply, TURN, accept, code, fresh, invite, owner, send_h, server_scoped_with,
};
use mt_api::identity::LoginThrottle;
use mt_core::Scope;
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const TOO_MANY: StatusCode = StatusCode::TOO_MANY_REQUESTS;

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("有 id")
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

/// 隐藏列里写的标记值：之后扫所有访客响应，一个都不能出现。
const MARK: &str = "MARKER-SECRET-NOTE";
const SECRET_COST: i64 = 987_654;

/// 任务表：标题 / 状态 / 金额 / 截止日 / 备注（不公开）/ 成本（不公开）/ 负责人（成员列，不可公开）
/// / 创建时间 / 更新时间（系统列，值不在 data 里）。
struct Fix {
    base: String,
    table: String,
    title: String,
    status: String,
    amount: String,
    due: String,
    note: String,
    cost: String,
    owner: String,
    created: String,
    updated: String,
    grid: String,
    kanban: String,
}

/// 发布时的视图筛选：截止日 ≥ 2026-12-01（乙、丁两条）。
fn month_filter(due: &str) -> Value {
    json!({ "conj": "and", "children": [{ "fieldId": due, "op": "gte", "value": "2026-12-01" }] })
}

async fn fixture(c: &Client) -> Fix {
    let (st, b) = c.call(
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("S1 {}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    assert_eq!(st, CREATED, "{b}");
    let base = id(&b).to_string();
    let (st, t) = c
        .call(
            "POST",
            &format!("/api/v1/bases/{base}/tables"),
            Some(json!({
                "name": "任务",
                "primaryFieldName": "标题",
                "fields": [
                    { "name": "状态", "type": "singleSelect", "options": { "choices": [
                        { "name": "待办" }, { "name": "进行中" }, { "name": "完成" } ] } },
                    { "name": "金额", "type": "number" },
                    { "name": "截止日", "type": "date" },
                    { "name": "备注", "type": "singleLineText" },
                    { "name": "成本", "type": "number" },
                    { "name": "负责人", "type": "collaborator", "options": { "multiple": true } },
                    { "name": "创建时间", "type": "createdAt" },
                    { "name": "更新时间", "type": "updatedAt" }
                ]
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let table = id(&t).to_string();
    let (title, status, amount, due, note, cost, owner, created, updated) = (
        field_id(&t, "标题"),
        field_id(&t, "状态"),
        field_id(&t, "金额"),
        field_id(&t, "截止日"),
        field_id(&t, "备注"),
        field_id(&t, "成本"),
        field_id(&t, "负责人"),
        field_id(&t, "创建时间"),
        field_id(&t, "更新时间"),
    );
    let choice = |name: &str| {
        t["fields"][1]["options"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let rows: Vec<Value> = [
        ("甲", "待办", 10, "2026-11-10"),
        ("乙", "进行中", 20, "2026-12-20"),
        ("丙", "待办", 30, "2026-11-15"),
        ("丁", "完成", 5, "2027-02-05"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, s, a, d))| {
        json!({ "data": {
            title.clone(): name, status.clone(): choice(s), amount.clone(): a,
            due.clone(): d, note.clone(): format!("{MARK}-{i}"), cost.clone(): SECRET_COST + i as i64 } })
    })
    .collect();
    let (st, bulk) = c
        .call(
            "POST",
            &format!("/api/v1/tables/{table}/records/bulk"),
            Some(json!({ "inserts": rows })),
        )
        .await;
    assert_eq!(st, OK, "{bulk}");
    let grid = id(&t["views"][0]).to_string();
    let (st, k) = c
        .call(
            "POST",
            &format!("/api/v1/tables/{table}/views"),
            Some(json!({ "type": "kanban", "name": "看板" })),
        )
        .await;
    assert_eq!(st, CREATED, "{k}");
    let kanban = id(&k).to_string();
    let (st, v) = c
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "summaries": { amount.clone(): "sum" } } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
    Fix {
        base,
        table,
        title,
        status,
        amount,
        due,
        note,
        cost,
        owner,
        created,
        updated,
        grid,
        kanban,
    }
}

async fn set_view_filter(c: &Client, grid: &str, filter: Value) {
    let (st, v) = c
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "filter": filter } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
}

/// 发布一条链接，断言 201，返回响应 JSON（含 token 原文）。
async fn publish(
    c: &Client,
    view: &str,
    fields: &[&str],
    password: Option<&str>,
    expires_at: Option<String>,
) -> Value {
    let (st, v) = c
        .call(
            "POST",
            &format!("/api/v1/views/{view}/public-links"),
            Some(json!({ "fieldIds": fields, "password": password, "expiresAt": expires_at })),
        )
        .await;
    assert_eq!(st, CREATED, "{v}");
    assert!(v["token"].as_str().is_some_and(|t| t.len() >= 32));
    v
}

/// 匿名访客：带授权（或什么都不带）、不带 Cookie 发请求。
async fn visitor(
    app: &Router,
    method: &str,
    path: &str,
    grant: Option<&str>,
    body: Value,
) -> Reply {
    let bearer = grant.map(|g| format!("Bearer {g}"));
    let mut headers: Vec<(&str, &str)> = vec![("host", "mtable.test"), ("origin", ORIGIN)];
    if let Some(b) = &bearer {
        headers.push(("authorization", b.as_str()));
    }
    send_h(
        app,
        method,
        path,
        &headers,
        Some("application/json"),
        body.to_string(),
    )
    .await
}

async fn open(app: &Router, token: &str, password: Option<&str>) -> Reply {
    visitor(
        app,
        "POST",
        "/api/v1/public/shares/open",
        None,
        json!({ "token": token, "password": password }),
    )
    .await
}

async fn meta(app: &Router, grant: &str) -> Reply {
    visitor(
        app,
        "GET",
        "/api/v1/public/shares/meta",
        Some(grant),
        Value::Null,
    )
    .await
}

async fn rows(app: &Router, grant: &str, body: Value) -> Reply {
    visitor(app, "POST", "/api/v1/public/shares/rows", Some(grant), body).await
}

async fn stats(app: &Router, grant: &str, body: Value) -> Reply {
    visitor(
        app,
        "POST",
        "/api/v1/public/shares/stats",
        Some(grant),
        body,
    )
    .await
}

/// 一次成功打开，返回授权；顺带断言响应形状与 no-store。
async fn grant_of(app: &Router, link: &Value, password: Option<&str>) -> String {
    let r = open(app, link["token"].as_str().unwrap(), password).await;
    assert_eq!(r.status, OK, "{}", r.text);
    assert_eq!(r.cache_control.as_deref(), Some("no-store"));
    let v = &r.json;
    assert_eq!(v["kind"], "view");
    assert_eq!(v["shareId"], link["id"]);
    assert_eq!(v["version"], link["version"]);
    assert!(v["expiresAt"].is_string());
    assert!(v.get("token").is_none() && v.get("passwordHash").is_none());
    let grant = v["grant"].as_str().unwrap();
    assert!(grant.starts_with("ms1."));
    grant.to_string()
}

fn titles(page: &Value) -> Vec<String> {
    page["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r["cells"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

fn reason(v: &Value) -> &str {
    v["error"]["details"]["reason"].as_str().unwrap_or("")
}

fn field_of(v: &Value) -> &str {
    v["error"]["details"]["field"].as_str().unwrap_or("")
}

async fn view_name(me: &Client, grid: &str) -> Value {
    me.call("GET", &format!("/api/v1/views/{grid}"), None)
        .await
        .1["name"]
        .clone()
}

// ── 管理 ──

#[tokio::test]
async fn s1_management_validates_input_and_lists_without_token() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let path = format!("/api/v1/views/{}/public-links", f.grid);
    // 只有网格视图能发布
    let (st, v) = me
        .call(
            "POST",
            &format!("/api/v1/views/{}/public-links", f.kanban),
            Some(json!({ "fieldIds": [f.title] })),
        )
        .await;
    assert_eq!((st, field_of(&v)), (BAD_REQUEST, "view"), "{v}");
    // 字段白名单的几种错
    for (fields, what) in [
        (json!([]), "空"),
        (json!([f.title, f.title]), "重复"),
        (json!([uuid::Uuid::now_v7().to_string()]), "不存在"),
        (json!([f.owner]), "成员列"),
    ] {
        let (st, v) = me
            .call("POST", &path, Some(json!({ "fieldIds": fields })))
            .await;
        assert_eq!((st, field_of(&v)), (BAD_REQUEST, "fieldIds"), "{what} {v}");
    }
    // 密码太短、有效期已过
    // 一条链接最多 40 列
    let too_many: Vec<String> = (0..41).map(|_| uuid::Uuid::now_v7().to_string()).collect();
    let (st, v) = me
        .call("POST", &path, Some(json!({ "fieldIds": too_many })))
        .await;
    assert_eq!((st, field_of(&v)), (BAD_REQUEST, "fieldIds"), "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("40"),
        "{v}"
    );
    let (st, v) = me
        .call(
            "POST",
            &path,
            Some(json!({ "fieldIds": [f.title], "password": "abc" })),
        )
        .await;
    assert_eq!((st, field_of(&v)), (BAD_REQUEST, "password"), "{v}");
    let (st, v) = me
        .call(
            "POST",
            &path,
            Some(json!({ "fieldIds": [f.title], "expiresAt": (Utc::now() - Duration::seconds(1)).to_rfc3339() })),
        )
        .await;
    assert_eq!((st, field_of(&v)), (BAD_REQUEST, "expiresAt"), "{v}");
    // 正常创建：token 只在这一次出现
    let link = publish(&me, &f.grid, &[&f.title, &f.amount], Some("abcd"), None).await;
    assert_eq!(link["hasPassword"], true);
    assert_eq!(link["version"], 1);
    assert_eq!(link["fieldIds"], json!([f.title, f.amount]));
    assert!(link["createdBy"]["name"].is_string());
    let (st, list) = me.call("GET", &path, None).await;
    assert_eq!(st, OK, "{list}");
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert!(list["items"][0].get("token").is_none(), "列表不能带 token");
    assert_eq!(list["items"][0]["id"], link["id"]);
    assert_eq!(list["items"][0]["hasPassword"], true);
    // 审计：记了链接 id 与操作，没记 token / 密码
    let (_, logs) = me
        .call(
            "GET",
            &format!(
                "/api/v1/audit/logs?targetType=public_share&baseId={}",
                f.base
            ),
            None,
        )
        .await;
    let text = logs.to_string();
    assert!(
        logs["items"].as_array().is_some_and(|l| l
            .iter()
            .any(|e| e["after"]["op"] == "create" && e["targetId"] == link["id"])),
        "{logs}"
    );
    assert!(!text.contains(link["token"].as_str().unwrap()));
    assert!(!text.contains("abcd"));
}

#[tokio::test]
async fn s1_view_with_current_user_filter_cannot_be_published() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let token = json!({ "token": "currentUser" });
    set_view_filter(
        &me,
        &f.grid,
        json!({ "conj": "and", "children": [{ "fieldId": f.owner, "op": "contains", "value": token }] }),
    )
    .await;
    let (st, v) = me
        .call(
            "POST",
            &format!("/api/v1/views/{}/public-links", f.grid),
            Some(json!({ "fieldIds": [f.title] })),
        )
        .await;
    assert_eq!((st, field_of(&v)), (BAD_REQUEST, "filter"), "{v}");
}

// ── 访客：开链 ──

#[tokio::test]
async fn s1_invalid_token_is_404_and_never_echoes_input() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    publish(&me, &f.grid, &[&f.title], None, None).await;
    let bogus = "no-such-token-0123456789";
    let r = open(&app, bogus, Some("whatever")).await;
    assert_eq!(r.status, NOT_FOUND, "{}", r.text);
    assert_eq!(code(&r.json), "RESOURCE_NOT_FOUND");
    assert!(!r.text.contains(bogus) && !r.text.contains("whatever"));
    assert_eq!(r.cache_control.as_deref(), Some("no-store"));
    // 没有授权 / 不是授权的前缀 → 受限
    let r = meta(&app, "ms1.nope").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_RESTRICTED")
    );
    let r = meta(&app, "mt_x").await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "grant_missing"));
    let r = visitor(&app, "GET", "/api/v1/public/shares/meta", None, Value::Null).await;
    assert_eq!(reason(&r.json), "grant_missing");
}

#[tokio::test]
async fn s1_closed_expired_and_revoked_links() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let path = format!("/api/v1/views/{}/public-links", f.grid);
    // 到期
    let soon = (Utc::now() + Duration::milliseconds(1200)).to_rfc3339();
    let short = publish(&me, &f.grid, &[&f.title], None, Some(soon)).await;
    let grant = grant_of(&app, &short, None).await;
    assert_eq!(meta(&app, &grant).await.status, OK);
    tokio::time::sleep(Duration::milliseconds(1500).to_std().unwrap()).await;
    let r = open(&app, short["token"].as_str().unwrap(), None).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "expired")
    );
    let (st, expired_rotate) = me
        .call(
            "POST",
            &format!("/api/v1/public-links/{}/rotate", id(&short)),
            None,
        )
        .await;
    assert_eq!(
        (st, field_of(&expired_rotate)),
        (BAD_REQUEST, "id"),
        "已过期链接不能轮换成仍然不可用的新 token"
    );
    let r = meta(&app, &grant).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "expired"));
    // 撤销：旧授权失效；再撤一次幂等
    let link = publish(&me, &f.grid, &[&f.title], None, None).await;
    let grant = grant_of(&app, &link, None).await;
    let (st, _) = me
        .call(
            "DELETE",
            &format!("/api/v1/public-links/{}", id(&link)),
            None,
        )
        .await;
    assert_eq!(st, NO_CONTENT);
    let r = meta(&app, &grant).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "revoked"));
    let r = open(&app, link["token"].as_str().unwrap(), None).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "revoked")
    );
    let (st, _) = me
        .call(
            "DELETE",
            &format!("/api/v1/public-links/{}", id(&link)),
            None,
        )
        .await;
    assert_eq!(st, NO_CONTENT);
    let (_, list) = me.call("GET", &path, None).await;
    let ids: Vec<&str> = list["items"].as_array().unwrap().iter().map(id).collect();
    assert_eq!(
        ids,
        vec![id(&short)],
        "撤销的不再列出，只到期的还在：{list}"
    );
    // 不存在的链接 id
    let (st, v) = me
        .call(
            "DELETE",
            &format!("/api/v1/public-links/{}", uuid::Uuid::now_v7()),
            None,
        )
        .await;
    assert_eq!(st, NOT_FOUND, "{v}");
}

#[tokio::test]
async fn s1_rotate_invalidates_old_token_and_grant() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let link = publish(&me, &f.grid, &[&f.title], None, None).await;
    let grant = grant_of(&app, &link, None).await;
    // 并发两次轮换：版本各自 +1，只有最后一个 token 能打开
    let p = format!("/api/v1/public-links/{}/rotate", id(&link));
    let (a, b) = tokio::join!(me.call("POST", &p, None), me.call("POST", &p, None));
    assert_eq!((a.0, b.0), (CREATED, CREATED));
    let mut versions = vec![
        a.1["version"].as_i64().unwrap(),
        b.1["version"].as_i64().unwrap(),
    ];
    versions.sort();
    assert_eq!(versions, vec![2, 3]);
    let (last, earlier) = if a.1["version"].as_i64().unwrap() == 3 {
        (&a.1, &b.1)
    } else {
        (&b.1, &a.1)
    };
    for token in [
        link["token"].as_str().unwrap(),
        earlier["token"].as_str().unwrap(),
    ] {
        let r = open(&app, token, None).await;
        assert_eq!(r.status, NOT_FOUND, "轮换过的 token 等于不存在");
    }
    assert_eq!(
        open(&app, last["token"].as_str().unwrap(), None)
            .await
            .status,
        OK
    );
    // 旧授权：授权用 token 摘要做密钥，轮换后摘要变了 → 签名对不上，直接失效
    let r = meta(&app, &grant).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "grant_invalid"));
    // 篡改授权 → 受限
    let fresh = grant_of(&app, last, None).await;
    let tail = if fresh.ends_with("AA") { "BB" } else { "AA" };
    let tampered = format!("{}{tail}", &fresh[..fresh.len() - 2]);
    let r = meta(&app, &tampered).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "grant_invalid"));
    let (_, list) = me
        .call(
            "GET",
            &format!("/api/v1/views/{}/public-links", f.grid),
            None,
        )
        .await;
    assert_eq!(list["items"][0]["version"], 3);
}

#[tokio::test]
async fn s1_wrong_password_is_restricted_and_rate_limited() {
    // 密码错上限调小到 3 次、猜 token 上限调小到 2 次，看 429
    let Some((app, _)) = server_scoped_with(Arc::new(|_: &mt_core::ScopeKey| Scope::all()), |st| {
        st.share_throttle(Arc::new(LoginThrottle::new(
            std::time::Duration::from_secs(600),
            3,
        )))
        .share_open_throttle(Arc::new(LoginThrottle::new(
            std::time::Duration::from_secs(600),
            2,
        )))
    })
    .await
    else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let link = publish(&me, &f.grid, &[&f.title], Some("open-sesame"), None).await;
    let token = link["token"].as_str().unwrap();
    // 没给密码
    let r = open(&app, token, None).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_RESTRICTED", "password_required")
    );
    assert_eq!(
        reason(&open(&app, token, Some("")).await.json),
        "password_required"
    );
    // 密码对：通过，且错误计数清零
    let g = grant_of(&app, &link, Some("open-sesame")).await;
    assert_eq!(meta(&app, &g).await.status, OK);
    // 连错三次
    for _ in 0..3 {
        let r = open(&app, token, Some("wrong-pw")).await;
        assert_eq!(
            (r.status, reason(&r.json)),
            (FORBIDDEN, "password_invalid"),
            "{}",
            r.text
        );
        assert!(!r.text.contains("wrong-pw") && !r.text.contains("open-sesame"));
    }
    let r = open(&app, token, Some("wrong-pw")).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (TOO_MANY, "RATE_LIMIT_EXCEEDED"),
        "{}",
        r.text
    );
    // 挡住期间密码对也不放行
    assert_eq!(
        open(&app, token, Some("open-sesame")).await.status,
        TOO_MANY
    );
    // 另一条链接（不同 key）不受影响
    let other = publish(&me, &f.grid, &[&f.title], None, None).await;
    assert_eq!(
        open(&app, other["token"].as_str().unwrap(), None)
            .await
            .status,
        OK
    );
    // 猜 token：每次都白烧一次 argon2，所以同一 IP 两次不存在的 token 之后就先拒（429）
    for i in 0..2 {
        let r = open(&app, &format!("bogus-{i}"), Some("x")).await;
        assert_eq!(
            (r.status, code(&r.json)),
            (NOT_FOUND, "RESOURCE_NOT_FOUND"),
            "{}",
            r.text
        );
    }
    let r = open(&app, "bogus-3", Some("x")).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (TOO_MANY, "RATE_LIMIT_EXCEEDED"),
        "{}",
        r.text
    );
    assert!(!r.text.contains("bogus-3") && !r.text.contains("\"x\""));
    // 存在的 token 不受这个限速影响（独立的键）
    assert_eq!(
        open(&app, other["token"].as_str().unwrap(), None)
            .await
            .status,
        OK
    );
}

// ── 访客：范围不能扩大 ──

#[tokio::test]
async fn s1_scope_cannot_widen_and_hidden_values_never_leak() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    // 视图筛选：截止日 ≥ 2026-12-01（乙、丁）；只公开 标题 + 金额
    let f = fixture(&me).await;
    set_view_filter(&me, &f.grid, month_filter(&f.due)).await;
    let link = publish(&me, &f.grid, &[&f.title, &f.amount], None, None).await;
    let g = grant_of(&app, &link, None).await;
    let mut seen = String::new();

    // meta：只有两列；没有表达式 / 短键 / 完整 schema / 原始筛选树 / 配置者身份
    let r = meta(&app, &g).await;
    assert_eq!(r.status, OK, "{}", r.text);
    assert_eq!(r.cache_control.as_deref(), Some("no-store"));
    seen.push_str(&r.text);
    let cols = r.json["columns"].as_array().unwrap();
    assert_eq!(
        cols.iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["标题", "金额"]
    );
    assert_eq!(cols[1]["options"]["precision"], 2, "数字列只带展示选项");
    assert_eq!(r.json["title"], view_name(&me, &f.grid).await);
    for forbidden in [
        "expression",
        "\"key\"",
        "\"config\"",
        "\"filter\"",
        "\"data\"",
        "\"derived\"",
        "createdBy",
    ] {
        assert!(
            !r.text.contains(forbidden),
            "meta 不该有 {forbidden}: {}",
            r.text
        );
    }
    assert_eq!(
        r.json["summaries"],
        json!([{ "fieldId": f.amount, "fn": "sum" }])
    );

    // 系统列（创建时间 / 更新时间）：值不在 data 里，公开投影也要给，格式与登录用户看到的一致
    let sys = publish(
        &me,
        &f.grid,
        &[&f.title, &f.created, &f.updated],
        None,
        None,
    )
    .await;
    let gs = grant_of(&app, &sys, None).await;
    let r = rows(&app, &gs, json!({})).await;
    assert_eq!(r.status, OK, "{}", r.text);
    let first = &r.json["records"][0];
    for fid in [&f.created, &f.updated] {
        let v = first["cells"][fid]
            .as_str()
            .unwrap_or_else(|| panic!("{fid} 应是字符串：{}", r.text));
        chrono::DateTime::parse_from_rfc3339(v).expect("RFC3339");
    }
    let (st, internal) = me
        .call("GET", &format!("/api/v1/views/{}/records", f.grid), None)
        .await;
    assert_eq!(st, OK, "{internal}");
    let same = internal["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == first["id"])
        .unwrap();
    assert_eq!(same["data"][&f.created], first["cells"][&f.created]);
    assert_eq!(same["data"][&f.updated], first["cells"][&f.updated]);

    // rows：空筛选 = 发布时筛选，看不见上月的甲、丙；记录只有 id + cells
    let r = rows(&app, &g, json!({})).await;
    assert_eq!(r.status, OK, "{}", r.text);
    seen.push_str(&r.text);
    let mut got = titles(&r.json);
    got.sort();
    assert_eq!(got, vec!["丁", "乙"], "{}", r.text);
    let first = &r.json["records"][0];
    let keys: Vec<&str> = first["cells"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec![f.title.as_str(), f.amount.as_str()]);
    for extra in [
        "data",
        "derived",
        "tableId",
        "version",
        "createdBy",
        "updatedBy",
        "formulaErrors",
    ] {
        assert!(first.get(extra).is_none(), "记录不该有 {extra}");
    }
    assert_eq!(r.json["page"]["total"], 2);
    // 截止日没公开：按它筛（想看上月）→ 400，不能扩大
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.due, "op": "lt", "value": "2026-12-01" }] } })).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (BAD_REQUEST, "FILTER_FIELD_UNKNOWN")
    );
    // 在公开列上收窄是允许的
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.amount, "op": "gte", "value": 15 }] } })).await;
    assert_eq!(r.status, OK, "{}", r.text);
    assert_eq!(titles(&r.json), vec!["乙"]);
    // 隐藏列：筛选 / 排序都 400；没公开的列排序也 400
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.note, "op": "contains", "value": "x" }] } })).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (BAD_REQUEST, "FILTER_FIELD_UNKNOWN")
    );
    let r = rows(
        &app,
        &g,
        json!({ "sort": [{ "fieldId": f.note, "direction": "asc" }] }),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (BAD_REQUEST, "SORT_FIELD_UNKNOWN")
    );
    assert_eq!(
        rows(
            &app,
            &g,
            json!({ "sort": [{ "fieldId": f.due, "direction": "desc" }] })
        )
        .await
        .status,
        BAD_REQUEST
    );
    // 动态条件不能带
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.title, "op": "eq", "value": { "token": "currentUser" } }] } })).await;
    assert_eq!(r.status, BAD_REQUEST);
    // 禁传：tableId / aggregates / groupBy
    for body in [
        json!({ "tableId": f.table }),
        json!({ "aggregates": [{ "fieldId": f.cost, "fn": "sum" }] }),
        json!({ "groupBy": f.status }),
        json!({ "filter": null, "groupBy": [] }),
    ] {
        let r = rows(&app, &g, body.clone()).await;
        assert_eq!(r.status, BAD_REQUEST, "{body}");
    }
    // 游标绑定链接 + 版本：分页游标给另一条链接 / 轮换后 → 400
    let r = rows(&app, &g, json!({ "limit": 1 })).await;
    assert_eq!(r.status, OK);
    let cursor = r.json["page"]["nextCursor"].as_str().unwrap().to_string();
    let r = rows(&app, &g, json!({ "limit": 1, "cursor": cursor })).await;
    assert_eq!(
        (r.status, titles(&r.json)),
        (OK, vec!["丁".to_string()]),
        "{}",
        r.text
    );
    let other = publish(&me, &f.grid, &[&f.title], None, None).await;
    let g2 = grant_of(&app, &other, None).await;
    let r = rows(&app, &g2, json!({ "cursor": cursor })).await;
    assert_eq!((r.status, code(&r.json)), (BAD_REQUEST, "CURSOR_INVALID"));
    let (_, rotated) = me
        .call(
            "POST",
            &format!("/api/v1/public-links/{}/rotate", id(&link)),
            None,
        )
        .await;
    let link2 =
        json!({ "token": rotated["token"], "id": link["id"], "version": rotated["version"] });
    let g3 = grant_of(&app, &link2, None).await;
    let r = rows(&app, &g3, json!({ "cursor": cursor })).await;
    assert_eq!((r.status, code(&r.json)), (BAD_REQUEST, "CURSOR_INVALID"));
    // stats（用轮换后的新授权）：只有视图配置的列底统计（∩ 公开列）与可见行数；不收任意聚合
    let r = stats(&app, &g3, json!({})).await;
    assert_eq!(r.status, OK, "{}", r.text);
    seen.push_str(&r.text);
    assert_eq!(
        r.json["items"],
        json!([{ "fieldId": f.amount, "fn": "sum", "value": 25 }])
    );
    assert_eq!(r.json["count"], 2);
    assert_eq!(
        stats(
            &app,
            &g3,
            json!({ "aggregates": [{ "fieldId": f.note, "fn": "count" }] })
        )
        .await
        .status,
        BAD_REQUEST
    );
    assert_eq!(stats(&app, &g3, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.note, "op": "eq", "value": "x" }] } })).await.status, BAD_REQUEST);
    // 隐藏列里写的标记值、成本的值：所有访客响应里一个都不能出现
    assert!(!seen.contains(MARK), "备注列的值泄露了");
    assert!(!seen.contains(&SECRET_COST.to_string()), "成本列的值泄露了");
    assert!(!seen.contains(&f.note), "没公开的列 id 也不该出现");
    // 坏授权 → 受限
    let r = rows(&app, "ms1.x.y", json!({})).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "grant_invalid"));
}

#[tokio::test]
async fn s1_public_filter_limits_are_per_source_and_restrictions_accumulate() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let filter = |op: &str, value: i64, n: usize| {
        json!({"conj":"and","children":
        vec![json!({"fieldId":f.amount,"op":op,"value":value});n]})
    };
    for n in [25, 26, 49, 50] {
        set_view_filter(&me, &f.grid, filter("gte", 10, n)).await;
        let link = publish(&me, &f.grid, &[&f.title, &f.amount], None, None).await;
        let grant = grant_of(&app, &link, None).await;
        let page = rows(&app, &grant, json!({})).await;
        let counts = stats(&app, &grant, json!({})).await;
        assert_eq!(page.status, OK, "{}", page.text);
        assert_eq!(counts.status, OK, "{}", counts.text);
        assert_eq!(page.json["records"].as_array().unwrap().len(), 3);
        assert_eq!(counts.json["count"], 3);
        if n != 50 {
            continue;
        }

        // 快照排除 5，当前视图排除 30，访客再排除 10，三个来源都使用完整配额。
        set_view_filter(&me, &f.grid, filter("lt", 30, 50)).await;
        let counts = stats(&app, &grant, json!({})).await;
        assert_eq!(counts.json["count"], 2, "{}", counts.text);
        let narrow = json!({"filter":filter("gte",15,50)});
        let page = rows(&app, &grant, narrow.clone()).await;
        let counts = stats(&app, &grant, narrow).await;
        assert_eq!(
            page.json["records"].as_array().unwrap().len(),
            1,
            "{}",
            page.text
        );
        assert_eq!(page.json["records"][0]["cells"][&f.title], "乙");
        assert_eq!(counts.json["count"], 1, "{}", counts.text);
        let oversized = json!({"filter":filter("gte",15,51)});
        assert_eq!(
            rows(&app, &grant, oversized.clone()).await.status,
            BAD_REQUEST
        );
        assert_eq!(stats(&app, &grant, oversized).await.status, BAD_REQUEST);
    }
}

#[tokio::test]
async fn s1_view_filter_made_dynamic_after_publishing_closes_the_link() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let link = publish(&me, &f.grid, &[&f.title], None, None).await;
    let grant = grant_of(&app, &link, None).await;
    assert_eq!(meta(&app, &grant).await.status, OK);
    // 发布后把视图筛选改成「负责人 包含 当前用户」：访客没有身份，重建不了 → 关闭（policy_invalid），不是 400
    set_view_filter(
        &me,
        &f.grid,
        json!({ "conj": "and", "children": [{ "fieldId": f.owner, "op": "contains", "value": { "token": "currentUser" } }] }),
    )
    .await;
    let r = meta(&app, &grant).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "policy_invalid"),
        "{}",
        r.text
    );
    let r = open(&app, link["token"].as_str().unwrap(), None).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "policy_invalid"),
        "{}",
        r.text
    );
    // 改回普通筛选 → 链接恢复可用
    set_view_filter(
        &me,
        &f.grid,
        json!({ "conj": "and", "children": [{ "fieldId": f.title, "op": "eq", "value": "甲" }] }),
    )
    .await;
    let r = meta(&app, &grant).await;
    assert_eq!(r.status, OK, "{}", r.text);
}

#[tokio::test]
async fn s1_visitor_without_origin_can_post_with_grant_but_not_open() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let link = publish(&me, &f.grid, &[&f.title], None, None).await;
    // open 是 Cookie 风格的匿名 POST：没有 Origin → 跨站防护拒
    let r = send_h(
        &app,
        "POST",
        "/api/v1/public/shares/open",
        &[("host", "mtable.test")],
        Some("application/json"),
        json!({ "token": link["token"] }).to_string(),
    )
    .await;
    assert_eq!((r.status, code(&r.json)), (FORBIDDEN, "ORIGIN_REJECTED"));
    // 带授权的 POST：Bearer 不受 Origin 限制（授权不可能被浏览器自动带上）
    let g = grant_of(&app, &link, None).await;
    let bearer = format!("Bearer {g}");
    let r = send_h(
        &app,
        "POST",
        "/api/v1/public/shares/rows",
        &[("host", "mtable.test"), ("authorization", bearer.as_str())],
        Some("application/json"),
        "{}".to_string(),
    )
    .await;
    assert_eq!(r.status, OK, "{}", r.text);
}

// ── 发布后变化：新增列 / 隐藏列 / 收紧行权限 / 发布人被移出 ──

/// 给某个角色在这张表上存一条行列权限策略（自动带当前 revision）。
async fn put_policy(
    root: &Client,
    f: &Fix,
    role: &str,
    hidden: Value,
    row_mode: &str,
    filter: Value,
) {
    let (_, cur) = root
        .call(
            "GET",
            &format!("/api/v1/bases/{}/permissions", f.base),
            None,
        )
        .await;
    let rev = cur["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["tableId"] == f.table && p["role"] == role)
        .map(|p| p["revision"].as_i64().unwrap())
        .unwrap_or(0);
    let (st, v) = root
        .call(
            "PUT",
            &format!("/api/v1/bases/{}/permissions", f.base),
            Some(json!({
                "tableId": f.table, "role": role, "revision": rev,
                "hiddenFieldIds": hidden, "readOnlyFieldIds": [], "rowMode": row_mode, "filter": filter,
            })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
}

#[tokio::test]
async fn s1_policy_changes_and_publisher_removal_shrink_or_close_old_links() {
    let _lock = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let root = owner(app.clone()).await;
    let (_, token) = invite(&root, json!({ "role": "admin" })).await;
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(json!({ "name": "小王", "email": "publisher@mtable.test", "password": "wang-password" })),
            &[],
        )
        .await;
    let wang = r.json["user"]["id"].as_str().unwrap().to_string();
    let admin = Client::anon(app.clone()).login_from(&r);
    let f = fixture(&root).await;
    // admin 能管理（只认会话）；editor 不能
    let (_, etoken) = invite(&root, json!({ "role": "editor" })).await;
    let er = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&etoken),
            Some(
                json!({ "name": "小李", "email": "editor@mtable.test", "password": "li-password" }),
            ),
            &[],
        )
        .await;
    let editor = Client::anon(app.clone()).login_from(&er);
    let (st, v) = editor
        .call(
            "POST",
            &format!("/api/v1/views/{}/public-links", f.grid),
            Some(json!({ "fieldIds": [f.title] })),
        )
        .await;
    assert_eq!(st, FORBIDDEN, "{v}");
    // 行列权限被收紧的 admin 不能管理公开链接（合同 API-M4：管理类接口要完整的数据访问权限）
    put_policy(
        &root,
        &f,
        "admin",
        json!([]),
        "filter",
        json!({ "conj": "and", "children": [{ "fieldId": f.amount, "op": "lt", "value": 15 }] }),
    )
    .await;
    let (st, v) = admin
        .call(
            "POST",
            &format!("/api/v1/views/{}/public-links", f.grid),
            Some(json!({ "fieldIds": [f.title] })),
        )
        .await;
    assert_eq!(st, FORBIDDEN, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("完整的数据访问权限"),
        "{v}"
    );
    put_policy(&root, &f, "admin", json!([]), "all", Value::Null).await;
    // 发布：标题 + 金额 + 备注
    let link = publish(&admin, &f.grid, &[&f.title, &f.amount, &f.note], None, None).await;
    let g = grant_of(&app, &link, None).await;
    let r = meta(&app, &g).await;
    assert_eq!(r.json["columns"].as_array().unwrap().len(), 3);
    assert_eq!(rows(&app, &g, json!({})).await.json["page"]["total"], 4);

    // 只公开了备注的链接：备注被隐藏后一列都不剩 → 关闭（columns_hidden）
    let note_link = publish(&admin, &f.grid, &[&f.note], None, None).await;
    let gn = grant_of(&app, &note_link, None).await;
    assert_eq!(meta(&app, &gn).await.status, OK);
    put_policy(&root, &f, "admin", json!([f.note]), "all", Value::Null).await;
    let r = meta(&app, &gn).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "columns_hidden"),
        "{}",
        r.text
    );
    put_policy(&root, &f, "admin", json!([]), "all", Value::Null).await;

    // 新增一列：旧链接不自动公开
    let (st, t) = root
        .call(
            "POST",
            &format!("/api/v1/tables/{}/fields", f.table),
            Some(json!({ "name": "新列", "type": "singleLineText" })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let r = meta(&app, &g).await;
    assert_eq!(r.json["columns"].as_array().unwrap().len(), 3, "{}", r.text);

    // 收紧 admin 的行列权限：隐藏备注，只看金额 < 15 的行 → 旧链接立刻少看见
    // （行条件只能引用可见字段，所以金额留着、只隐藏备注）
    put_policy(
        &root,
        &f,
        "admin",
        json!([f.note]),
        "filter",
        json!({ "conj": "and", "children": [{ "fieldId": f.amount, "op": "lt", "value": 15 }] }),
    )
    .await;
    let r = meta(&app, &g).await;
    assert_eq!(r.status, OK, "{}", r.text);
    let names: Vec<&str> = r.json["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["标题", "金额"], "隐藏的列不再出现");
    assert!(!r.text.contains(&f.note), "{}", r.text);
    let r = rows(&app, &g, json!({})).await;
    assert_eq!(r.status, OK, "{}", r.text);
    let mut got = titles(&r.json);
    got.sort();
    assert_eq!(got, vec!["丁", "甲"], "只剩金额 < 15 的行");
    assert!(!r.text.contains(MARK));
    // 备注被隐藏后：按它筛选 → 400（之前能筛）
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.note, "op": "contains", "value": "MARK" }] } })).await;
    assert_eq!(r.status, BAD_REQUEST);
    // 在剩下的列上收窄仍然可以
    let r = rows(&app, &g, json!({ "filter": { "conj": "and", "children": [{ "fieldId": f.title, "op": "eq", "value": "甲" }] } })).await;
    assert_eq!(titles(&r.json), vec!["甲"]);

    // 放开权限（rowMode=all，不隐藏列）→ 又能看见，但新列还是不公开
    put_policy(&root, &f, "admin", json!([]), "all", Value::Null).await;
    assert_eq!(
        meta(&app, &g).await.json["columns"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // 发布人被移出 → 旧链接关闭
    let (st, v) = root
        .call("DELETE", &format!("/api/v1/members/{wang}"), None)
        .await;
    assert_eq!(st, NO_CONTENT, "{v}");
    let r = meta(&app, &g).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "publisher_removed")
    );
    let r = open(&app, link["token"].as_str().unwrap(), None).await;
    assert_eq!(
        (r.status, reason(&r.json)),
        (FORBIDDEN, "publisher_removed")
    );
}
// ── 目标没了 / 策略重建不了 / 依赖隐藏列 ──

#[tokio::test]
async fn s1_deleted_view_closes_links_but_they_can_still_be_revoked() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let a = publish(&me, &f.grid, &[&f.title], None, None).await;
    let b = publish(&me, &f.grid, &[&f.title], None, None).await;
    let g = grant_of(&app, &a, None).await;
    let (st, v) = me
        .call("DELETE", &format!("/api/v1/views/{}", f.grid), None)
        .await;
    assert!(st.is_success(), "{v}");
    // 目标进了回收站：旧授权与旧 token 都关（target_gone）
    let r = meta(&app, &g).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "target_gone"),
        "{}",
        r.text
    );
    let r = open(&app, a["token"].as_str().unwrap(), None).await;
    assert_eq!((r.status, reason(&r.json)), (FORBIDDEN, "target_gone"));
    // 视图没了也要能撤销 / 轮换（不然链接永远挂着）
    let (st, v) = me
        .call("DELETE", &format!("/api/v1/public-links/{}", id(&a)), None)
        .await;
    assert_eq!(st, NO_CONTENT, "{v}");
    let (st, v) = me
        .call(
            "POST",
            &format!("/api/v1/public-links/{}/rotate", id(&b)),
            None,
        )
        .await;
    assert_eq!((st, v["version"].as_i64()), (CREATED, Some(2)), "{v}");
}

#[tokio::test]
async fn s1_policy_that_cannot_be_rebuilt_closes_the_link() {
    // 策略函数对这张表给的行级条件引用了一个不存在的字段：发布能成功（管理面不编译行条件），
    // 但访客一打开就该拒绝，而不是 400 或半截数据
    let target: Arc<std::sync::Mutex<Option<uuid::Uuid>>> = Arc::new(std::sync::Mutex::new(None));
    let bad = uuid::Uuid::now_v7().to_string();
    let policy = {
        let target = target.clone();
        Arc::new(move |k: &mt_core::ScopeKey| {
            if k.table_id == *target.lock().unwrap() {
                let row_filter = serde_json::from_value(json!({
                    "conj": "and", "children": [{ "fieldId": bad, "op": "eq", "value": 1 }]
                }))
                .unwrap();
                Scope {
                    row_filter,
                    ..Scope::all()
                }
            } else {
                Scope::all()
            }
        })
    };
    let Some((app, _)) = server_scoped_with(policy, |st| st).await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    *target.lock().unwrap() = Some(uuid::Uuid::parse_str(&f.table).unwrap());
    let link = publish(&me, &f.grid, &[&f.title], None, None).await;
    let r = open(&app, link["token"].as_str().unwrap(), None).await;
    assert_eq!(
        (r.status, code(&r.json), reason(&r.json)),
        (FORBIDDEN, "VIEW_SHARE_CLOSED", "policy_invalid"),
        "{}",
        r.text
    );
}

#[tokio::test]
async fn s1_columns_depending_on_hidden_fields_cannot_be_published() {
    // 发布人看不见备注：备注本身、以及依赖备注的公式列，都不能勾选（按可见 schema 判定）
    let hidden: Arc<std::sync::Mutex<uuid::Uuid>> =
        Arc::new(std::sync::Mutex::new(uuid::Uuid::nil()));
    let policy = {
        let hidden = hidden.clone();
        Arc::new(move |_: &mt_core::ScopeKey| {
            let mut sc = Scope::all();
            sc.hidden.insert(*hidden.lock().unwrap());
            sc
        })
    };
    let Some((app, _)) = server_scoped_with(policy, |st| st).await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    *hidden.lock().unwrap() = uuid::Uuid::parse_str(&f.note).unwrap();
    let (st, fm) = me
        .call(
            "POST",
            &format!("/api/v1/tables/{}/fields", f.table),
            Some(json!({
                "name": "备注长度", "type": "formula",
                "options": { "expression": format!("LEN({{{}}})", f.note), "resultType": "number" }
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{fm}");
    let formula = id(&fm).to_string();
    let path = format!("/api/v1/views/{}/public-links", f.grid);
    for (fields, what, name) in [
        (json!([f.note]), "隐藏列", "备注"),
        (json!([formula]), "依赖隐藏列的公式", "备注长度"),
    ] {
        let (st, v) = me
            .call("POST", &path, Some(json!({ "fieldIds": fields })))
            .await;
        assert_eq!((st, field_of(&v)), (BAD_REQUEST, "fieldIds"), "{what} {v}");
        // 错误文本指名被拒的字段，管理员不用猜是哪一列
        let message = v["error"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains(name),
            "{what}：错误文本要指名字段 {message}"
        );
    }
    let (st, v) = me
        .call(
            "POST",
            &path,
            Some(json!({ "fieldIds": [f.title, f.amount] })),
        )
        .await;
    assert_eq!(st, CREATED, "看得见的列照常能发：{v}");
}

#[tokio::test]
async fn reports_are_scoped_to_selected_cells_and_aggregates() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let (_, p) = me
        .call(
            "POST",
            &format!("/api/v1/views/{}/records/search", f.grid),
            Some(json!({})),
        )
        .await;
    let rid = id(&p["records"][0]);
    let (s, d) = me
        .call(
            "POST",
            &format!("/api/v1/bases/{}/dashboards", f.base),
            Some(json!({"name":"日报"})),
        )
        .await;
    assert_eq!(s, CREATED, "{d}");
    let did = id(&d);
    let(s,w)=me.call("POST",&format!("/api/v1/dashboards/{did}/widgets"),Some(json!({"type":"metric","title":"合计","source":{"tableId":f.table,"aggregate":{"fieldId":f.amount,"fn":"sum"}}}))).await;
    assert_eq!(s, CREATED, "{w}");
    for (path, field) in [
        (format!("records/{rid}"), f.title.as_str()),
        (format!("dashboards/{did}"), id(&w)),
    ] {
        let (s, l) = me
            .call(
                "POST",
                &format!("/api/v1/{path}/public-links"),
                Some(json!({"fieldIds":[field]})),
            )
            .await;
        assert_eq!(s, CREATED, "{l}");
        let auth = open(&app, l["token"].as_str().unwrap(), None).await;
        let grant = auth.json["grant"].as_str().unwrap();
        assert_ne!(meta(&app, grant).await.status, OK);
        let response = visitor(
            &app,
            "GET",
            "/api/v1/public/shares/report",
            Some(grant),
            Value::Null,
        )
        .await;
        assert_eq!(response.status, OK, "{}", response.text);
        assert_eq!(response.cache_control.as_deref(), Some("no-store"));
        assert_eq!(
            response.json["cards"][0]["rows"].as_array().unwrap().len(),
            1
        );
        assert!(
            !response.text.contains(MARK)
                && !response.text.contains(&f.table)
                && !response.text.contains("filter")
        );
        let (s, _) = me
            .call("DELETE", &format!("/api/v1/public-links/{}", id(&l)), None)
            .await;
        assert_eq!(s.as_u16(), 204);
        assert_ne!(
            visitor(
                &app,
                "GET",
                "/api/v1/public/shares/report",
                Some(grant),
                Value::Null
            )
            .await
            .status,
            OK
        );
    }

    let (s, l) = me
        .call(
            "POST",
            &format!("/api/v1/records/{rid}/public-links"),
            Some(json!({"fieldIds":[f.title]})),
        )
        .await;
    assert_eq!(s, CREATED, "{l}");
    let auth = open(&app, l["token"].as_str().unwrap(), None).await;
    let grant = auth.json["grant"].as_str().unwrap();
    let (s, v) = me
        .call("DELETE", &format!("/api/v1/tables/{}", f.table), None)
        .await;
    assert_eq!(s, NO_CONTENT, "{v}");
    let (s, v) = me
        .call(
            "POST",
            &format!("/api/v1/trash/table/{}/restore", f.table),
            None,
        )
        .await;
    assert_eq!(s, OK, "{v}");
    assert_ne!(
        visitor(
            &app,
            "GET",
            "/api/v1/public/shares/report",
            Some(grant),
            Value::Null
        )
        .await
        .status,
        OK
    );
}

#[tokio::test]
async fn public_calendar_uses_published_dates_without_private_titles() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let (status, calendar) = me
        .call(
            "POST",
            &format!("/api/v1/tables/{}/views", f.table),
            Some(json!({"type":"calendar","name":"公开日历"})),
        )
        .await;
    assert_eq!(status, CREATED, "{calendar}");
    let (status, view) = me
        .call(
            "PATCH",
            &format!("/api/v1/views/{}", id(&calendar)),
            Some(json!({"config":{"startFieldId":f.due,"titleFieldIds":[f.note]}})),
        )
        .await;
    assert_eq!(status, OK, "{view}");
    let link = publish(&me, id(&calendar), &[&f.title, &f.due], None, None).await;
    let grant = grant_of(&app, &link, None).await;
    let response = visitor(
        &app,
        "POST",
        "/api/v1/public/shares/events",
        Some(&grant),
        json!({"from":"2026-12-01","to":"2026-12-31"}),
    )
    .await;
    assert_eq!(response.status, OK, "{}", response.text);
    assert_eq!(response.json["events"].as_array().unwrap().len(), 1);
    assert_eq!(response.json["events"][0]["title"], "乙");
    assert!(!response.text.contains(MARK) && !response.text.contains("recordId"));
    assert_ne!(rows(&app, &grant, json!({})).await.status, OK);
}

#[tokio::test]
async fn dashboard_report_returns_projected_rows_and_only_published_options() {
    let Some(app) = common::server().await else {
        return;
    };
    let me = Client::anon(app.clone());
    let f = fixture(&me).await;
    let (_, page) = me
        .call(
            "POST",
            &format!("/api/v1/views/{}/records/search", f.grid),
            Some(json!({})),
        )
        .await;
    let choice = page["records"][0]["data"][&f.status].clone();
    let (status, dash) = me
        .call(
            "POST",
            &format!("/api/v1/bases/{}/dashboards", f.base),
            Some(json!({"name":"公开明细"})),
        )
        .await;
    assert_eq!(status, CREATED, "{dash}");
    let path = format!("/api/v1/dashboards/{}", id(&dash));
    let (status, table) = me.call("POST", &format!("{path}/widgets"), Some(json!({
        "type":"table","title":"明细","source":{"tableId":f.table,"fieldIds":[f.title,f.amount]}
    }))).await;
    assert_eq!(status, CREATED, "{table}");
    let (status, scatter) = me.call("POST", &format!("{path}/widgets"), Some(json!({
        "type":"scatter","title":"分布","source":{"tableId":f.table,"fieldIds":[f.amount,f.cost]}
    }))).await;
    assert_eq!(status, CREATED, "{scatter}");
    let (status, filter) = me.call("POST", &format!("{path}/filters"), Some(json!({
        "label":"状态","kind":"select","bindings":{f.table.clone():f.status},"options":[{"values":[choice]}]
    }))).await;
    assert_eq!(status, CREATED, "{filter}");
    let (status, link) = me
        .call(
            "POST",
            &format!("{path}/public-links"),
            Some(json!({
                "fieldIds":[id(&table),id(&scatter)],"filterIds":[id(&filter)]
            })),
        )
        .await;
    assert_eq!(status, CREATED, "{link}");
    let opened = open(&app, link["token"].as_str().unwrap(), None).await;
    assert_eq!(opened.status, OK, "{}", opened.text);
    let grant = opened.json["grant"].as_str().unwrap().to_owned();
    let url = "/api/v1/public/shares/report";
    let initial = visitor(&app, "GET", url, Some(&grant), Value::Null).await;
    assert_eq!(initial.status, OK, "{}", initial.text);
    assert_eq!(
        initial.json["cards"][0]["table"]["cells"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let filtered = visitor(&app, "POST", url, Some(&grant), json!({id(&filter):0})).await;
    assert_eq!(filtered.status, OK, "{}", filtered.text);
    assert_eq!(
        filtered.json["cards"][0]["table"]["cells"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        filtered.json["cards"][1]["scatter"]["points"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!filtered.text.contains(MARK) && !filtered.text.contains(&f.table));
    let denied = visitor(&app, "POST", url, Some(&grant), json!({id(&filter):100})).await;
    assert_ne!(denied.status, OK);
}
