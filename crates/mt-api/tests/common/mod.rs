//! HTTP 测试脚手架：连真库、发请求的小工具。

#![allow(dead_code)]

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use mt_api::{extract::MAX_BODY_BYTES, router, state::AppState};

/// 测试里少写几个字。
pub const MAX: usize = MAX_BODY_BYTES;
use mt_db::{Actor, DEFAULT_ACTOR, DbConfig, Pools, ensure_default_workspace, migrate};
use serde_json::{Value, json};
use tower::ServiceExt;

/// 一个带响应头信息的应答。
pub struct Reply {
    pub status: StatusCode,
    pub allow: Option<String>,
    pub content_type: Option<String>,
    /// 响应里的 Cache-Control（公开接口要求 no-store）
    pub cache_control: Option<String>,
    pub text: String,
    pub json: Value,
    /// 响应里的 Set-Cookie（登录、登出时看它）
    pub set_cookie: Option<String>,
    /// 观测中间件带回的 X-Request-Id
    pub request_id: Option<String>,
    /// 登录会话的交互写入带回的 X-MT-Transaction-Id（C1 撤销）
    pub transaction_id: Option<String>,
}

/// 测试里的站点来源：跨站防护要求带 Cookie 的写请求带同源 `Origin`（合同 API-M4 §0.5）。
pub const HOST: &str = "mtable.test";
pub const ORIGIN: &str = "http://mtable.test";

pub async fn send(
    app: &Router,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: String,
) -> Reply {
    send_h(
        app,
        method,
        path,
        &[("host", HOST), ("origin", ORIGIN)],
        content_type,
        body,
    )
    .await
}

/// 自定请求头的请求（M4 的登录测试要带 Cookie、换 Origin、不带 Origin）。
pub async fn send_h(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    body: String,
) -> Reply {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(ct) = content_type {
        req = req.header("content-type", ct);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = res.status();
    // 先把头取出来再读正文：闭包不跨 await，这个 future 才能 Send（并发投递的测试要 spawn）
    let headers = res.headers().clone();
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(String::from)
    };
    let (allow, content_type) = (header("allow"), header("content-type"));
    let cache_control = header("cache-control");
    let set_cookie = header("set-cookie");
    let request_id = header("x-request-id");
    let transaction_id = header("x-mt-transaction-id");
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply {
        status,
        allow,
        content_type,
        cache_control,
        text,
        json,
        set_cookie,
        request_id,
        transaction_id,
    }
}

/// 发一个 JSON 请求，返回 (状态码, JSON 体；空体是 Null)。
pub async fn call(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let r = send(
        app,
        method,
        path,
        body.as_ref().map(|_| "application/json"),
        body.map(|v| v.to_string()).unwrap_or_default(),
    )
    .await;
    (r.status, r.json)
}

/// 发一个原始请求（自定 Content-Type、自定体）。
pub async fn raw(
    app: &Router,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &str,
) -> Reply {
    send(app, method, path, content_type, body.to_string()).await
}

/// 测试库地址。没设 TEST_DATABASE_URL 返回 None（调用方跳过）。
/// 库名必须以 _test 结尾：测试会建库建表写数据，拒绝指向开发库。
pub fn test_db_url() -> Option<String> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let name = url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    assert!(
        name.ends_with("_test"),
        "拒绝：测试库库名必须以 _test 结尾（现在是 {name:?}），别把开发库当试验田"
    );
    Some(url)
}

/// 连测试库、跑迁移、建默认身份。没设 TEST_DATABASE_URL 返回 None（调用方跳过）。
pub async fn server() -> Option<Router> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Pools::connect(&cfg).await.expect("connect");
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    Some(router(AppState::with_actor(Arc::new(pools), actor)))
}

/// 连库但不给固定身份的应用：登录、角色门这些要真认凭据的测试用它（M4）。
/// 测试库是共用的：每个测试开头先 [mt_db::testing::reset_auth_for_tests] 收拾一遍。
pub async fn server_anon() -> Option<(Router, Arc<Pools>)> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    ensure_default_workspace(&pools.meta).await.unwrap();
    Some((router(AppState::new(pools.clone())), pools))
}

/// 连库、默认身份、带权限策略的应用（M4-C：同一份数据换一个「看的人」）。
pub async fn server_scoped(policy: mt_core::scope::Policy) -> Option<(Router, Arc<Pools>)> {
    server_scoped_with(policy, |st| st).await
}

/// 同 [server_scoped]，但可以再改一下应用状态（比如模型调用策略）。
pub async fn server_scoped_with(
    policy: mt_core::scope::Policy,
    tweak: impl FnOnce(AppState) -> AppState,
) -> Option<(Router, Arc<Pools>)> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    ensure_default_workspace(&pools.meta).await.unwrap();
    let state = AppState::with_actor(pools.clone(), DEFAULT_ACTOR).policy(policy);
    let app = router(tweak(state));
    Some((app, pools))
}

/// 连库、默认身份、并且跑着实时总线（LISTEN + 攒批）的应用（M4-D：SSE 的测试要真的收到帧）。
pub async fn server_live() -> Option<(Router, Arc<Pools>)> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let state = AppState::with_actor(pools.clone(), actor);
    tokio::spawn(mt_api::live::run(
        pools.clone(),
        state.live.clone(),
        state.clone(),
    ));
    Some((router(state), pools))
}

/// 不连库的应用：只在提取器阶段就该拒绝的请求用它（碰库会得到 503）。
pub fn cold_app() -> Router {
    let pools = Pools::unreachable_for_tests();
    router(AppState::with_actor(Arc::new(pools), DEFAULT_ACTOR))
}

/// 不连库、也不给固定身份的应用（M4：没登录的请求该怎么被挡）。
pub fn cold_app_anon() -> Router {
    let pools = Pools::unreachable_for_tests();
    router(AppState::new(Arc::new(pools)))
}

pub fn cold_app_with_web(dir: Option<std::path::PathBuf>) -> Router {
    let pools = Pools::unreachable_for_tests();
    router(AppState::with_actor(Arc::new(pools), DEFAULT_ACTOR).with_web_dir(dir))
}

/// 错误体里的 code；不是错误体时给出占位，断言信息里一眼能看出来。
pub fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("<没有 error.code>")
}

/// 用字段 id 当键的 data 对象。
pub fn obj(pairs: &[(&str, Value)]) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v.clone());
    }
    Value::Object(m)
}

/// 百分号编码（保留 unreserved 字符），给查询串里的 JSON 用。
pub fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 新建记录的路径：记录内容不设长度上限，正好 total 字节的体用来卡体积边界。
pub const BIG_RECORDS_PATH: &str = "/api/v1/tables/00000000-0000-0000-0000-000000000000/records";

/// 一个正好 total 字节、一条记录的合法 JSON 体（total ≥ 52）。
pub fn big_body(total: usize) -> String {
    // 一条记录的请求体：记录内容不设长度上限（Base 的 name/icon 都有上限，会被业务校验先拒掉，测不到体积边界）
    assert!(total >= 52);
    format!(
        "{{\"data\":{{\"00000000-0000-0000-0000-000000000000\":\"{}\"}}}}",
        "a".repeat(total - 52)
    )
}

// ───────────── 账号与登录（M4 起） ─────────────

/// 测试里的管理员账号（首次设置时设的）
pub const EMAIL: &str = "owner@mtable.test";
pub const PASSWORD: &str = "owner-password-1";

/// 带着登录 Cookie 发请求的小客户端。
pub struct Client {
    pub app: Router,
    pub cookie: Option<String>,
}

impl Client {
    pub fn anon(app: Router) -> Self {
        Self { app, cookie: None }
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> Reply {
        let mut headers: Vec<(&str, &str)> = vec![("host", HOST), ("origin", ORIGIN)];
        let cookie;
        if let Some(c) = &self.cookie {
            cookie = format!("{}={c}", mt_api::identity::SESSION_COOKIE);
            headers.push(("cookie", &cookie));
        }
        headers.extend_from_slice(extra);
        send_h(
            &self.app,
            method,
            path,
            &headers,
            body.as_ref().map(|_| "application/json"),
            body.map(|v| v.to_string()).unwrap_or_default(),
        )
        .await
    }

    /// 只带给定的请求头 + 自己的 Cookie（模拟跨站 / 没有 Origin 的请求）。
    pub async fn send_raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut all: Vec<(&str, &str)> = headers.to_vec();
        let cookie;
        if let Some(c) = &self.cookie {
            cookie = format!("{}={c}", mt_api::identity::SESSION_COOKIE);
            all.push(("cookie", &cookie));
        }
        send_h(
            &self.app,
            method,
            path,
            &all,
            body.as_ref().map(|_| "application/json"),
            body.map(|v| v.to_string()).unwrap_or_default(),
        )
        .await
    }

    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let r = self.send(method, path, body, &[]).await;
        (r.status, r.json)
    }

    /// 用一次应答里的 Set-Cookie 登录（只留令牌那一段）。
    pub fn login_from(mut self, r: &Reply) -> Self {
        let raw = r.set_cookie.as_deref().expect("要有 Set-Cookie");
        let token = raw
            .split(';')
            .next()
            .unwrap()
            .split_once('=')
            .map(|(_, v)| v.to_string())
            .expect("Set-Cookie 里要有 mt_session=…");
        self.cookie = Some(token);
        self
    }
}

/// 测试库是共用的，而每个连库的测试都要先把账号表收拾成「刚装好」：它们只能一个一个来。
pub static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 收拾账号表，返回连库、真认凭据的应用。调用前先拿到 [TURN]。
pub async fn fresh() -> Option<(Router, Arc<mt_db::Pools>)> {
    let (app, pools) = server_anon().await?;
    mt_db::testing::reset_auth_for_tests(&pools.meta)
        .await
        .unwrap();
    Some((app, pools))
}

/// 走一遍首次设置（已经设置过就登录），返回已登录的客户端。
pub async fn owner(app: Router) -> Client {
    let c = Client::anon(app.clone());
    let (s, v) = c.call("GET", "/api/v1/auth/status", None).await;
    assert_eq!(s, StatusCode::OK);
    let r = if v["setupRequired"] == true {
        c.send(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({"email": EMAIL, "name": "老板", "password": PASSWORD})),
            &[],
        )
        .await
    } else {
        c.send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": EMAIL, "password": PASSWORD})),
            &[],
        )
        .await
    };
    assert!(r.status.is_success(), "登录失败 {} {}", r.status, r.text);
    Client::anon(app).login_from(&r)
}

pub async fn login_as(app: Router, email: &str, password: &str) -> Client {
    let c = Client::anon(app);
    let r = c
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email": email, "password": password})),
            &[],
        )
        .await;
    assert!(r.status.is_success(), "登录失败 {} {}", r.status, r.text);
    c.login_from(&r)
}

/// 建一条邀请，返回 (id, 令牌明文)。
pub async fn invite(c: &Client, body: Value) -> (String, String) {
    let r = c.send("POST", "/api/v1/invites", Some(body), &[]).await;
    assert!(r.status.is_success(), "建邀请失败 {} {}", r.status, r.text);
    let url = r.json["url"].as_str().expect("带 url").to_string();
    (
        r.json["id"].as_str().unwrap().to_string(),
        url.rsplit('/').next().unwrap().to_string(),
    )
}

pub fn invite_info(token: &str) -> String {
    format!("/api/v1/public/invites/{token}")
}

pub fn accept(token: &str) -> String {
    format!("/api/v1/public/invites/{token}/accept")
}
