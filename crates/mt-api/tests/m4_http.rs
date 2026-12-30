//! M4-A 身份与会话、M4-B 成员与邀请（合同 docs/API-M4.md §0、§1、§2；§3.1 的第 2、3 条契约测试）。
//!
//! 每个连库的测试开头都把账号表收拾成「刚装好」，所以测试之间、重复跑都不互相依赖。

mod common;

use axum::{Router, http::StatusCode};
use common::{
    Client, EMAIL, HOST, PASSWORD, Reply, TURN, accept, code, cold_app_anon, enc, fresh, invite,
    invite_info, login_as, owner, send, send_h,
};
use serde_json::{Value, json};
use std::collections::HashMap;

const NIL: &str = "00000000-0000-0000-0000-000000000000";
/// 不要登录就能调的接口（其余 /api/v1 的路由匿名访问都必须 401）。
const PUBLIC: &[&str] = &[
    "/api/v1/auth/status",
    "/api/v1/auth/setup",
    "/api/v1/auth/login",
    "/api/v1/auth/logout",
    "/api/v1/public/forms/{token}",
    "/api/v1/public/forms/{token}/link-candidates",
    "/api/v1/public/forms/{token}/submit",
    // X2 表单品牌图：匿名，凭表单 token 且只认当前绑定（合同 API-M2 §2.6.1）
    "/api/v1/public/forms/{token}/assets/{slot}/{asset_id}",
    "/api/v1/public/invites/{token}",
    "/api/v1/public/invites/{token}/accept",
    // 视图公开链接的访客面（合同 API-M11）：匿名，凭 Authorization 里的短期授权
    "/api/v1/public/shares/open",
    "/api/v1/public/shares/report",
    "/api/v1/public/shares/meta",
    "/api/v1/public/shares/rows",
    "/api/v1/public/shares/events",
    "/api/v1/public/shares/files/{id}",
    "/api/v1/public/shares/stats",
    // 入站 Webhook（合同 API-M12）：匿名，凭据由端点自己验
    "/api/v1/public/hooks/{endpointId}",
];

/// 带个人令牌调接口（不带 Origin：令牌不受跨站检查）。
async fn read(app: &Router, method: &str, path: &str, token: &str, body: Option<Value>) -> Reply {
    send_h(
        app,
        method,
        path,
        &[("host", HOST), ("authorization", token)],
        body.as_ref().map(|_| "application/json"),
        body.map(|v| v.to_string()).unwrap_or_default(),
    )
    .await
}

#[tokio::test]
async fn setup_login_logout_flow() {
    let _turn = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let c = Client::anon(app.clone());

    // 刚装好：需要首次设置
    let (s, v) = c.call("GET", "/api/v1/auth/status", None).await;
    assert_eq!(
        (s, v["setupRequired"].clone()),
        (StatusCode::OK, json!(true))
    );

    // 校验先于一切：邮箱格式、密码长度
    let (s, v) = c
        .call(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"email": "nope", "name": "老板", "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    assert_eq!(v["error"]["details"]["field"], "email");
    let (s, v) = c
        .call(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"email": EMAIL, "name": "老板", "password": "short"})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    assert_eq!(v["error"]["details"]["field"], "password");

    // 首次设置：给默认空间的 owner 设上邮箱密码并登录
    let r = c
        .send(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"email": EMAIL, "name": "老板", "password": PASSWORD})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let cookie = r.set_cookie.clone().expect("Set-Cookie");
    assert!(cookie.starts_with("mt_session="), "{cookie}");
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Lax")
            && cookie.contains("Max-Age=2592000"),
        "{cookie}"
    );
    assert!(!cookie.contains("Secure"), "http 下不加 Secure：{cookie}");
    assert_eq!(r.json["user"]["email"], EMAIL);
    assert_eq!(r.json["user"]["name"], "老板");
    assert_eq!(r.json["workspace"]["slug"], "default");
    assert_eq!(r.json["workspace"]["role"], "owner");
    assert_eq!(r.json["via"], "session");

    // 再设置一次：已关闭
    let (s, v) = c
        .call(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"email": EMAIL, "name": "老板", "password": PASSWORD})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::CONFLICT, "SETUP_CLOSED"));

    // 没带凭据 → 401；带了 → 是谁
    let (s, v) = c.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED")
    );
    let c = Client::anon(app.clone()).login_from(&r);
    let (s, v) = c.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["user"]["name"], "老板");

    // 登录：密码错 → 401，不透露是邮箱还是密码的问题；对了 → 换一条新会话
    let (s, v) = Client::anon(app.clone())
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": "wrong-password"})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("邮箱或密码")
    );
    let (s, v) = Client::anon(app.clone())
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": "nobody@mtable.test", "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
    let r = Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": " Owner@MTable.Test ", "password": PASSWORD})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let second = Client::anon(app.clone()).login_from(&r);

    // 登出：撤销这一条会话、清 Cookie；另一条不受影响
    let r = second.send("POST", "/api/v1/auth/logout", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(r.set_cookie.unwrap().contains("Max-Age=0"));
    let (s, v) = second.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!((s, code(&v)), (StatusCode::UNAUTHORIZED, "SESSION_EXPIRED"));
    let (s, _) = c.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn cookie_writes_need_same_origin() {
    let _turn = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let c = owner(app.clone()).await;

    // GET 不查 Origin
    let r = c
        .send_raw("GET", "/api/v1/auth/me", &[("host", HOST)], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // 写请求：跨站 → 403；没带 Origin → 403；同源 → 放行
    let body = Some(json!({"name": "新名字"}));
    let r = c
        .send_raw(
            "PATCH",
            "/api/v1/auth/me",
            &[("host", HOST), ("origin", "https://evil.test")],
            body.clone(),
        )
        .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "ORIGIN_REJECTED")
    );
    let r = c
        .send_raw("PATCH", "/api/v1/auth/me", &[("host", HOST)], body.clone())
        .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "ORIGIN_REJECTED")
    );
    assert_eq!(r.json["error"]["details"]["reason"], "缺少 Origin");
    let r = c
        .send_raw(
            "PATCH",
            "/api/v1/auth/me",
            &[("host", HOST), ("origin", "null")],
            body.clone(),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // 反向代理之后：对外来源看 X-Forwarded-*
    let r = c
        .send_raw(
            "PATCH",
            "/api/v1/auth/me",
            &[
                ("host", "127.0.0.1:8181"),
                ("x-forwarded-proto", "https"),
                ("x-forwarded-host", "mtable.example.test:8443"),
                ("origin", "https://mtable.example.test:8443"),
            ],
            body,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["user"]["name"], "新名字");

    // 对外是 https 时 Cookie 加 Secure
    let r = Client::anon(app)
        .send_raw(
            "POST",
            "/api/v1/auth/login",
            &[
                ("host", HOST),
                ("origin", "https://mtable.example.test:8443"),
                ("x-forwarded-proto", "https"),
                ("x-forwarded-host", "mtable.example.test:8443"),
            ],
            Some(json!({"email": EMAIL, "password": PASSWORD})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.set_cookie.unwrap().contains("Secure"));
}

#[tokio::test]
async fn role_gates() {
    let _turn = TURN.lock().await;
    let Some((app, pools)) = fresh().await else {
        return;
    };
    let o = owner(app.clone()).await;
    let (s, _) = o.call("GET", "/api/v1/bases", None).await;
    assert_eq!(s, StatusCode::OK);

    // 只读成员：能看，不能动结构和数据
    mt_db::testing::add_user_for_tests(
        &pools.meta,
        mt_db::testing::TestUser {
            email: "viewer@mtable.test",
            name: "看客",
            password: Some(PASSWORD),
            role: Some("viewer"),
        },
    )
    .await
    .unwrap();
    let r = Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": "viewer@mtable.test", "password": PASSWORD})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let v = Client::anon(app.clone()).login_from(&r);
    let (s, me) = v.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(
        (s, me["workspace"]["role"].clone()),
        (StatusCode::OK, json!("viewer"))
    );
    let (s, _) = v.call("GET", "/api/v1/bases", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, e) = v
        .call("POST", "/api/v1/bases", Some(json!({"name": "偷建"})))
        .await;
    assert_eq!((s, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"));
    assert!(
        e["error"]["message"].as_str().unwrap().contains("编辑者"),
        "{}",
        e
    );
    let nil = format!("/api/v1/bases/{NIL}");
    let (s, e) = v.call("DELETE", &nil, None).await;
    assert_eq!((s, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"));

    // 有账号但不是成员：能登录、能看「我是谁」，空间是 null；业务接口一律 403
    mt_db::testing::add_user_for_tests(
        &pools.meta,
        mt_db::testing::TestUser {
            email: "outsider@mtable.test",
            name: "外人",
            password: Some(PASSWORD),
            role: None,
        },
    )
    .await
    .unwrap();
    let r = Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": "outsider@mtable.test", "password": PASSWORD})),
            &[],
        )
        .await;
    let x = Client::anon(app).login_from(&r);
    let (s, me) = x.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(me["workspace"].is_null(), "{}", me);
    let (s, e) = x.call("GET", "/api/v1/bases", None).await;
    assert_eq!((s, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"));
}

#[tokio::test]
async fn personal_tokens() {
    let _turn = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let o = owner(app.clone()).await;
    let month = (chrono::Utc::now() + chrono::Duration::days(30)).to_rfc3339();

    // 过期时间必填、不超过一年；scope 只认 read / write
    let (s, e) = o
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "ci", "scopes": ["read"]})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "TOKEN_EXPIRY_REQUIRED")
    );
    let two_years = (chrono::Utc::now() + chrono::Duration::days(730)).to_rfc3339();
    let (s, e) = o
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "ci", "scopes": ["read"], "expiresAt": two_years})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "TOKEN_EXPIRY_REQUIRED")
    );
    let (s, e) = o
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "ci", "scopes": ["write"], "expiresAt": month})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );

    // 只读令牌：明文只出现这一次
    let (s, t) = o
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "ci", "scopes": ["read"], "expiresAt": month})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let raw = t["token"].as_str().unwrap().to_string();
    assert!(raw.starts_with("mt_") && raw.len() == 46, "{raw}");
    assert_eq!(t["scopes"], json!(["read"]));
    let (s, list) = o.call("GET", "/api/v1/auth/tokens", None).await;
    assert_eq!(s, StatusCode::OK);
    let list = &list["items"];
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|t| t.get("token").is_none()),
        "列表里不该有明文：{list}"
    );

    // 用令牌：不用带 Origin；能读、能看「我是谁」，不能写、不能动账号
    let bearer = format!("Bearer {raw}");
    let r = read(&app, "GET", "/api/v1/bases", &bearer, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let r = read(&app, "GET", "/api/v1/auth/me", &bearer, None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["via"], "token");
    let r = read(
        &app,
        "POST",
        "/api/v1/bases",
        &bearer,
        Some(json!({"name": "想建"})),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "TOKEN_PRIVILEGE_REFUSED")
    );
    // 实时只认会话（合同 §4.1）：EventSource 带不了令牌，拿着令牌也进不了 SSE
    let r = read(&app, "GET", "/api/v1/events", &bearer, None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = read(
        &app,
        "PATCH",
        "/api/v1/auth/me",
        &bearer,
        Some(json!({"name": "改名"})),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "TOKEN_PRIVILEGE_REFUSED")
    );
    let r = read(
        &app,
        "POST",
        "/api/v1/auth/tokens",
        &bearer,
        Some(json!({"name": "套娃", "scopes": ["read"], "expiresAt": month})),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // 自带的写令牌才够不到：编一个不存在的令牌 → 当成已过期
    let r = read(&app, "GET", "/api/v1/bases", "Bearer mt_nope", None).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "SESSION_EXPIRED")
    );

    // 可写令牌：最多按编辑者用
    let (s, w) = o
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "脚本", "scopes": ["read", "write"], "expiresAt": month})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{w}");
    let wb = format!("Bearer {}", w["token"].as_str().unwrap());
    let r = read(
        &app,
        "POST",
        "/api/v1/bases",
        &wb,
        Some(json!({"name": "脚本建的"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let base_id = r.json["id"].as_str().unwrap().to_string();
    // 令牌动不了管理员的事（成员管理 M4-B 才有，这里只验它进不了账号接口）
    let r = read(
        &app,
        "DELETE",
        &format!("/api/v1/bases/{base_id}"),
        &wb,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text);

    // 撤销后立刻失效
    let r = o
        .send(
            "DELETE",
            &format!("/api/v1/auth/tokens/{}", t["id"].as_str().unwrap()),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = read(&app, "GET", "/api/v1/bases", &bearer, None).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "SESSION_EXPIRED")
    );
    // 别人的令牌删不到（这里只有一个用户，验的是「不存在的 id」→ 404）
    let r = o
        .send("DELETE", &format!("/api/v1/auth/tokens/{NIL}"), None, &[])
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sessions_and_password_change() {
    let _turn = TURN.lock().await;
    let Some((app, pools)) = fresh().await else {
        return;
    };
    let a = owner(app.clone()).await;
    let r = Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": PASSWORD})),
            &[],
        )
        .await;
    let b = Client::anon(app.clone()).login_from(&r);

    // 会话列表：两条，当前这条标出来
    let (s, list) = a.call("GET", "/api/v1/auth/sessions", None).await;
    assert_eq!(s, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{list}");
    assert_eq!(items.iter().filter(|i| i["current"] == true).count(), 1);
    assert!(
        items
            .iter()
            .all(|i| i["ip"].is_string() || i["ip"].is_null())
    );

    // 撤销另一条：它马上失效；撤销当前这条 = 登出
    let other = items.iter().find(|i| i["current"] != true).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _) = a
        .call("DELETE", &format!("/api/v1/auth/sessions/{other}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, e) = b.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!((s, code(&e)), (StatusCode::UNAUTHORIZED, "SESSION_EXPIRED"));
    let (s, _) = a
        .call("DELETE", &format!("/api/v1/auth/sessions/{NIL}"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 改密码：要验现在的密码；改完其它会话全部撤销，当前这条留着
    let (s, e) = a
        .call(
            "PUT",
            "/api/v1/auth/me/password",
            Some(json!({"currentPassword": "wrong", "newPassword": "owner-password-2"})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    let (s, e) = a
        .call(
            "PUT",
            "/api/v1/auth/me/password",
            Some(json!({"currentPassword": PASSWORD, "newPassword": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    let r = Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": PASSWORD})),
            &[],
        )
        .await;
    let c = Client::anon(app.clone()).login_from(&r);
    let (s, _) = a
        .call(
            "PUT",
            "/api/v1/auth/me/password",
            Some(json!({"currentPassword": PASSWORD, "newPassword": "owner-password-2"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = a.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::OK, "当前会话要留着");
    let (s, e) = c.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!((s, code(&e)), (StatusCode::UNAUTHORIZED, "SESSION_EXPIRED"));
    let (s, e) = Client::anon(app.clone())
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
    let r = Client::anon(app)
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": "owner-password-2"})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let _ = pools;
}

#[tokio::test]
async fn login_is_throttled() {
    let _turn = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let c = owner(app.clone()).await;
    let wrong = json!({"email": EMAIL, "password": "wrong-password"});
    for i in 1..=10 {
        let (s, e) = c
            .call("POST", "/api/v1/auth/login", Some(wrong.clone()))
            .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "第 {i} 次：{e}");
    }
    // 错够了：密码对了也先拒掉，且不透露账号状态
    let (s, e) = c
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMIT_EXCEEDED")
    );
    // 换一个邮箱不受影响
    let (s, e) = c
        .call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": "other@mtable.test", "password": PASSWORD})),
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
}

// ── M4-B 成员与邀请（合同 §2）──

/// 用邮箱密码登录一个已有的账号。
#[tokio::test]
async fn members_and_invites() {
    let _turn = TURN.lock().await;
    let Some((app, pools)) = fresh().await else {
        return;
    };
    let owner = owner(app.clone()).await;

    // 一开始只有 owner 一个成员，邮箱看得到
    let (s, v) = owner.call("GET", "/api/v1/members", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["members"].as_array().unwrap().len(), 1);
    assert_eq!(v["members"][0]["role"], "owner");
    assert_eq!(v["members"][0]["email"], EMAIL);
    let owner_id = v["members"][0]["userId"].as_str().unwrap().to_string();

    // 建邀请：默认 7 天，链接带站点来源
    let (first_id, first) = invite(&owner, json!({"role": "editor"})).await;
    {
        let r = owner
            .send(
                "POST",
                "/api/v1/invites",
                Some(json!({"role": "editor"})),
                &[],
            )
            .await;
        let url = r.json["url"].as_str().unwrap();
        assert!(url.starts_with("http://mtable.test/invite/"), "{url}");
        let expires = chrono::DateTime::parse_from_rfc3339(r.json["expiresAt"].as_str().unwrap())
            .unwrap()
            .with_timezone(&chrono::Utc);
        let days = (expires - chrono::Utc::now()).num_days();
        assert!((6..=7).contains(&days), "{days}");
    }
    // 参数：天数 1–30；邮箱要合法；不认识的邮箱 / 天数都不行
    let (s, v) = owner
        .call(
            "POST",
            "/api/v1/invites",
            Some(json!({"role": "editor", "expiresInDays": 60})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    assert_eq!(v["error"]["details"]["field"], "expiresInDays");
    let (s, v) = owner
        .call(
            "POST",
            "/api/v1/invites",
            Some(json!({"role": "editor", "email": "不是邮箱"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["details"]["field"], "email");
    // 匿名不能列邀请
    let (s, _) = Client::anon(app.clone())
        .call("GET", "/api/v1/invites", None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // 链接信息是公开的
    let (s, v) = Client::anon(app.clone())
        .call("GET", &invite_info(&first), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["workspaceName"], "我的空间");
    assert_eq!(v["role"], "editor");
    assert!(v["email"].is_null());

    // 新账号接受：建号 + 加入 + 登录
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&first),
            Some(json!({"name": "小王", "email": "Wang@mtable.test", "password": "wang-password"})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{} {}", r.status, r.text);
    assert_eq!(r.json["workspace"]["role"], "editor");
    assert_eq!(r.json["user"]["email"], "wang@mtable.test");
    let wang = Client::anon(app.clone()).login_from(&r);
    let wang_id = r.json["user"]["id"].as_str().unwrap().to_string();
    // 链接是一次性的
    let (s, v) = Client::anon(app.clone())
        .call("GET", &invite_info(&first), None)
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "INVITE_UNAVAILABLE"));
    let (s, v) = Client::anon(app.clone())
        .call(
            "POST",
            &accept(&first),
            Some(json!({"name": "x", "email": "x@mtable.test", "password": "x-password"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "INVITE_UNAVAILABLE"));
    // 不传请求体又没登录 → 401
    let (_, second) = invite(&owner, json!({"role": "editor"})).await;
    let (s, v) = Client::anon(app.clone())
        .call("POST", &accept(&second), None)
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED")
    );

    // 小王（editor）：看得到成员列表但看不到邮箱；不能建邀请、不能改角色
    let (s, v) = wang.call("GET", "/api/v1/members", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["members"].as_array().unwrap().len(), 2);
    assert!(
        v["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["email"].is_null())
    );
    let (s, v) = wang
        .call("POST", "/api/v1/invites", Some(json!({"role": "viewer"})))
        .await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "FORBIDDEN"));
    // 小王用第二条链接再进来一次？他的邮箱已经有账号了 → 409 ACCOUNT_EXISTS
    let (s, v) = Client::anon(app.clone())
        .call(
            "POST",
            &accept(&second),
            Some(json!({"name": "小王", "email": "wang@mtable.test", "password": "wang-password"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::CONFLICT, "ACCOUNT_EXISTS"));

    // owner 把小王提成 admin
    let (s, v) = owner
        .call(
            "PATCH",
            &format!("/api/v1/members/{wang_id}"),
            Some(json!({"role": "admin"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{} {}", s, v);
    assert_eq!(v["role"], "admin");
    // admin：看得到邮箱；不能动 owner；不能发 owner 的邀请、不能把人提成 owner
    let (_, v) = wang.call("GET", "/api/v1/members", None).await;
    assert!(
        v["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["email"] == EMAIL)
    );
    let (s, v) = wang
        .call(
            "PATCH",
            &format!("/api/v1/members/{owner_id}"),
            Some(json!({"role": "editor"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "ADMIN_REQUIRED"));
    let (s, v) = wang
        .call("POST", "/api/v1/invites", Some(json!({"role": "owner"})))
        .await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "ADMIN_REQUIRED"));
    let li_id = mt_db::testing::add_user_for_tests(
        &pools.meta,
        mt_db::testing::TestUser {
            email: "li@mtable.test",
            name: "小李",
            password: Some("li-password"),
            role: Some("editor"),
        },
    )
    .await
    .unwrap()
    .to_string();
    let (s, v) = wang
        .call(
            "PATCH",
            &format!("/api/v1/members/{li_id}"),
            Some(json!({"role": "owner"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "ADMIN_REQUIRED"));
    let (s, v) = wang
        .call(
            "PATCH",
            &format!("/api/v1/members/{li_id}"),
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["role"], "viewer");
    // 改一个不是成员的人 → 404
    let (s, v) = owner
        .call(
            "PATCH",
            &format!("/api/v1/members/{NIL}"),
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "RESOURCE_NOT_FOUND"));

    // 最后一个 owner：不能降级、不能移出自己
    let (s, v) = owner
        .call(
            "PATCH",
            &format!("/api/v1/members/{owner_id}"),
            Some(json!({"role": "admin"})),
        )
        .await;
    assert_eq!((s, code(&v)), (StatusCode::CONFLICT, "LAST_OWNER"));
    let (s, v) = owner
        .call("DELETE", &format!("/api/v1/members/{owner_id}"), None)
        .await;
    assert_eq!((s, code(&v)), (StatusCode::CONFLICT, "LAST_OWNER"));

    // 小李自己退出（viewer 也能调）：会话还在，但不是成员了
    let li = login_as(app.clone(), "li@mtable.test", "li-password").await;
    let (s, v) = li
        .call("DELETE", &format!("/api/v1/members/{li_id}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{} {}", s, v);
    let (s, v) = li.call("GET", "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["workspace"].is_null());
    let (s, v) = li.call("GET", "/api/v1/bases", None).await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "FORBIDDEN"));
    // 不是成员的人想移出别人 → 403
    let (s, v) = li
        .call("DELETE", &format!("/api/v1/members/{wang_id}"), None)
        .await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "FORBIDDEN"));

    // 已登录、不是成员：带 Cookie 不传请求体 → 按邀请的角色加入
    let (_, viewer_link) = invite(&owner, json!({"role": "viewer"})).await;
    let r = li.send("POST", &accept(&viewer_link), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{} {}", r.status, r.text);
    assert_eq!(r.json["workspace"]["role"], "viewer");
    assert!(r.set_cookie.is_none(), "已有账号不换会话");
    // 已经是成员：200，角色保持现状
    let (_, editor_link) = invite(&owner, json!({"role": "editor"})).await;
    let r = li.send("POST", &accept(&editor_link), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["workspace"]["role"], "viewer");

    // 限定邮箱的邀请：别人的账号不行，新账号也要是这个邮箱
    let (_, zhao_link) = invite(
        &owner,
        json!({"role": "editor", "email": "zhao@mtable.test", "expiresInDays": 3}),
    )
    .await;
    let r = li.send("POST", &accept(&zhao_link), None, &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    assert_eq!(r.json["error"]["details"]["field"], "email");
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&zhao_link),
            Some(json!({"name": "x", "email": "x@mtable.test", "password": "x-password"})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&zhao_link),
            Some(json!({"name": "小赵", "email": "zhao@mtable.test", "password": "zhao-password"})),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{} {}", r.status, r.text);

    // 换链接、撤销：列表里只剩还能用的
    let (rot_id, old_link) = invite(&owner, json!({"role": "commenter"})).await;
    let (s, v) = owner.call("GET", "/api/v1/invites", None).await;
    assert_eq!(s, StatusCode::OK);
    // 还能用的：刚建的这条，加上前面没用掉的几条（过期 60 天那条没建成；用过、撤销的不算）
    let listed = v["items"].as_array().unwrap();
    assert_eq!(listed.len(), 4, "{v}");
    assert_eq!(listed[0]["id"], rot_id);
    assert!(listed[0]["url"].is_null(), "列表不带 url");
    let r = owner
        .send(
            "POST",
            &format!("/api/v1/invites/{rot_id}/rotate"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{} {}", r.status, r.text);
    let new_link = r.json["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_string();
    assert_ne!(new_link, old_link);
    let (s, v) = Client::anon(app.clone())
        .call("GET", &invite_info(&old_link), None)
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "INVITE_UNAVAILABLE"));
    let (s, v) = Client::anon(app.clone())
        .call("GET", &invite_info(&new_link), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["role"], "commenter");
    let (s, _) = owner
        .call("DELETE", &format!("/api/v1/invites/{rot_id}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = Client::anon(app.clone())
        .call("GET", &invite_info(&new_link), None)
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "INVITE_UNAVAILABLE"));
    // 再撤销一次无妨；没有这条 → 404
    let (s, _) = owner
        .call("DELETE", &format!("/api/v1/invites/{rot_id}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = owner
        .call("DELETE", &format!("/api/v1/invites/{NIL}"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // 已经用过的不能换
    let (s, _) = owner
        .call("POST", &format!("/api/v1/invites/{first_id}/rotate"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // 个人令牌不能管成员与邀请（即使是 owner 的可写令牌）
    let r = owner
        .send(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name": "脚本", "scopes": ["read", "write"],
                "expiresAt": "2027-06-01T00:00:00.000Z"})),
            &[],
        )
        .await;
    let token = format!("Bearer {}", r.json["token"].as_str().unwrap());
    let r = read(
        &app,
        "POST",
        "/api/v1/invites",
        &token,
        Some(json!({"role": "viewer"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{} {}", r.status, r.text);
    assert_eq!(code(&r.json), "TOKEN_PRIVILEGE_REFUSED");
    // 令牌列成员：过得了门（viewer 组），但邮箱看不到（令牌最多按 editor）
    let r = read(&app, "GET", "/api/v1/members", &token, None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.json["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["email"].is_null())
    );
}

// ── 不连库 ──

/// 路由表里 /api/v1 下的每一条（除了公开的那几个），匿名访问每种允许的方法都必须 401：
/// 以后新加路由忘了放进某个带门的组，这里会先红。
#[tokio::test]
async fn every_api_route_is_gated_or_public() {
    let app = cold_app_anon();
    let dump = format!("{app:?}");
    let (routes, _) = dump
        .split_once("fallback_router")
        .expect("Router 的 Debug 里有 fallback_router");
    let (methods, paths) = routes
        .split_once("node: Node { paths: {")
        .expect("Router 的 Debug 里有路径表");
    // RouteId(N): MethodRouter(… allow_header: Bytes(b"GET,HEAD") …)
    let mut allowed: HashMap<String, String> = HashMap::new();
    let mut rest = methods;
    while let Some((_, after)) = rest.split_once("RouteId(") {
        let (id, after) = after.split_once(')').unwrap();
        let (_, next) = after.split_once("allow_header: ").unwrap();
        let methods = if next.starts_with("Skip") {
            ""
        } else {
            next.strip_prefix("Bytes(b\"")
                .unwrap()
                .split_once('"')
                .unwrap()
                .0
        };
        allowed.insert(id.to_string(), methods.to_string());
        rest = next;
    }
    let paths = paths.split("} }").next().unwrap();
    let mut checked = 0;
    for chunk in paths.split("RouteId(").skip(1) {
        let (id, tail) = chunk.split_once("): \"").unwrap();
        let path = tail.split_once('"').unwrap().0;
        if !path.starts_with("/api/v1") || PUBLIC.contains(&path) {
            continue;
        }
        let concrete = path
            .replace("{id}", NIL)
            .replace("{runId}", NIL)
            .replace("{fieldId}", NIL)
            .replace("{userId}", NIL)
            .replace("{token}", "x")
            .replace("{endpointId}", NIL);
        // any() 的 allow_header 是 Skip（空串）——MCP 端点自己回 405，探 POST 就够
        let raw = &allowed[&id.to_string()];
        let list: Vec<&str> = if raw.is_empty() {
            vec!["POST"]
        } else {
            raw.split(',').filter(|m| *m != "HEAD").collect()
        };
        for method in list {
            let r = send(&app, method, &concrete, None, "{}".to_string()).await;
            assert_eq!(
                (r.status, code(&r.json)),
                (StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED"),
                "{method} {path} 没挡住匿名请求：{} {}",
                r.status,
                r.text
            );
            checked += 1;
        }
    }
    assert!(checked > 60, "只探到 {checked} 条，路由表解析坏了？");
}

#[tokio::test]
async fn health_and_status_stay_public() {
    let app = cold_app_anon();
    let r = send(&app, "GET", "/healthz", None, String::new()).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = send(&app, "GET", "/", Some("application/json"), String::new()).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // 公开接口不查登录：没凭据也进得到处理函数（这里是碰库失败 503，不是 401）
    let r = send(&app, "GET", "/api/v1/auth/status", None, String::new()).await;
    assert_ne!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.status.is_server_error(), "{}", r.status);
    let _ = enc("x");
}
