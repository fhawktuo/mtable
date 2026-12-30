//! 身份：每个请求进来先在这里认一次，处理函数用 [Ident] / [MaybeIdent] 取。
//!
//! 路由按「最低角色」分组，每组套一层 [require]（lib.rs）：没登录 401、角色不足 403、令牌越权 403。
//! 处理函数拿到 [Ident] 时身份已经验过，只管用。跨站防护（合同 §0.5）也在这里，排在认身份之前。
//!
//! 凭据两种：Cookie `mt_session`（浏览器）和 `Authorization: Bearer mt_…`（脚本）。都只拿摘要查库。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, Method, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use mt_core::error::{AppError, ErrorCode};
use mt_core::history::ActorKind;
use mt_core::role::{Role, TOKEN_MAX_ROLE};
use mt_core::settings::{McpSettings, Settings, SettingsHandle};
use mt_db::auth;
use mt_db::{Actor, DEFAULT_WORKSPACE_ID};
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "mt_session";
/// 会话的闲置期限、绝对期限（合同 §1.5）
pub const SESSION_IDLE: Duration = Duration::from_secs(12 * 3600);
pub const SESSION_ABSOLUTE: Duration = Duration::from_secs(30 * 24 * 3600);
/// `last_seen` 最多多久写一次库
pub const TOUCH_EVERY: Duration = Duration::from_secs(5 * 60);

/// 凭据的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Session {
        id: Uuid,
    },
    /// `write` = scope 里有 write
    Token {
        id: Uuid,
        write: bool,
    },
}

/// 已认出来的身份。`role` 为 None：账号在，但不是这个空间的成员。
#[derive(Debug, Clone)]
pub struct Identity {
    pub user_id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub role: Option<Role>,
    pub via: Via,
}

impl Identity {
    /// 这次请求实际能用到哪个角色：令牌最多按 [TOKEN_MAX_ROLE]（editor），即使是 owner 的令牌。
    /// 处理函数里判「能不能做」一律用它，不用 [Self::role]。
    pub fn effective_role(&self) -> Option<Role> {
        match self.via {
            Via::Session { .. } => self.role,
            Via::Token { .. } => self.role.map(|r| r.min(TOKEN_MAX_ROLE)),
        }
    }

    /// 写记录、写元数据时算在谁头上。
    pub fn actor(&self) -> Actor {
        Actor {
            workspace_id: DEFAULT_WORKSPACE_ID,
            user_id: self.user_id,
            kind: ActorKind::User,
        }
    }
}

/// 凭据带了但不对（过期、撤销、摘要对不上）——处理函数一取身份就报它。
/// 只留可克隆的三样（[AppError] 自己带 source 不能克隆）。
#[derive(Clone)]
struct AuthFailure {
    code: ErrorCode,
    message: String,
    details: Option<serde_json::Value>,
}

impl AuthFailure {
    fn of(err: &AppError) -> Self {
        Self {
            code: err.code,
            message: err.message.clone(),
            details: err.details.clone(),
        }
    }

    fn build(&self) -> AppError {
        let mut err = AppError::new(self.code, self.message.clone());
        if let Some(d) = &self.details {
            err = err.with_details(d.clone());
        }
        err
    }
}

fn anonymous() -> AppError {
    AppError::new(ErrorCode::AuthenticationRequired, "请先登录")
}

fn expired() -> AppError {
    AppError::new(ErrorCode::SessionExpired, "登录已过期，请重新登录")
}

fn token_refused(message: &str) -> AppError {
    AppError::new(ErrorCode::TokenPrivilegeRefused, message)
}

fn need(role: Role) -> AppError {
    AppError::new(ErrorCode::Forbidden, format!("需要{}权限", role.label()))
}

enum Outcome {
    Anonymous,
    Failed(AppError),
    Identified(Identity),
}

/// 每个请求必经：先挡跨站写请求，再认身份。认出来的放进请求的 extensions。
pub async fn resolve(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    // 前端页面和静态文件不认身份：浏览器给每个资源都带 Cookie，没必要每个都查一次库
    let path = req.uri().path();
    if !path.starts_with("/api/") && !path.starts_with("/public/") {
        return next.run(req).await;
    }
    if let Some(err) = origin_rejected(&st, &req) {
        return ApiError(err).into_response();
    }
    match resolve_credentials(&st, req.headers()).await {
        Ok(Outcome::Anonymous) => {}
        Ok(Outcome::Failed(err)) => {
            req.extensions_mut().insert(AuthFailure::of(&err));
        }
        Ok(Outcome::Identified(ident)) => {
            let user_id = ident.user_id;
            req.extensions_mut().insert(ident);
            // 写进请求的 span（observability::request_id 开的），之后每行日志都带 user_id
            tracing::Span::current().record("user_id", tracing::field::display(user_id));
        }
        Err(err) => return ApiError(err).into_response(),
    }
    next.run(req).await
}

/// Bearer 优先于 Cookie：两个都带时按令牌算。
async fn resolve_credentials(st: &AppState, headers: &HeaderMap) -> Result<Outcome, AppError> {
    if let Some(fixed) = &st.fixed_identity {
        return Ok(Outcome::Identified(fixed.clone()));
    }
    let meta = &st.pools.meta;
    if let Some(raw) = bearer(headers) {
        let found = auth::load_token(meta, DEFAULT_WORKSPACE_ID, &mt_auth::token_hash(raw)).await?;
        return Ok(match found {
            None => Outcome::Failed(expired()),
            Some(t) if !t.active => Outcome::Failed(expired()),
            Some(t) => {
                // 「最近用过」不着急记，不让请求等它
                let id = t.token.id;
                let pool = meta.clone();
                tokio::spawn(async move {
                    let _ = auth::touch_token(&pool, id).await;
                });
                Outcome::Identified(Identity {
                    user_id: t.user_id,
                    name: t.user_name,
                    email: t.user_email,
                    role: t.role,
                    via: Via::Token {
                        id,
                        write: t.token.scopes.iter().any(|s| s == "write"),
                    },
                })
            }
        });
    }
    let Some(raw) = cookie_value(headers, SESSION_COOKIE) else {
        return Ok(Outcome::Anonymous);
    };
    Ok(
        match auth::load_session(meta, DEFAULT_WORKSPACE_ID, &mt_auth::token_hash(&raw)).await? {
            None => Outcome::Failed(expired()),
            Some(s) if !s.active => Outcome::Failed(expired()),
            Some(s) => {
                let session = s.session;
                if Utc::now() - session.last_seen_at
                    >= chrono::Duration::from_std(TOUCH_EVERY).unwrap()
                {
                    let idle = chrono::Duration::from_std(SESSION_IDLE).unwrap();
                    auth::touch_session(meta, session.id, idle).await?;
                }
                Outcome::Identified(Identity {
                    user_id: session.user_id,
                    name: s.user_name,
                    email: s.user_email,
                    role: s.role,
                    via: Via::Session { id: session.id },
                })
            }
        },
    )
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(mt_auth::parse_bearer)
}

/// `Cookie` 头里某一个的值（不做 URL 解码：令牌本身不含需要编码的字符）。
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

// ── 跨站请求防护（合同 §0.5）──

/// 用 Cookie 的写请求必须带同源的 `Origin`；Bearer 不受限；GET / HEAD / OPTIONS 不查。
/// 对外的来源 = `X-Forwarded-Proto` /`X-Forwarded-Host`，没有就取 `Host`。
pub fn origin_rejected(st: &AppState, req: &Request) -> Option<AppError> {
    // 入站 Webhook（合同 API-M12 §3）：机器对机器，没有浏览器 Origin；凭据由这条路由自己验。
    // 只放这一条专用路径，其余 POST 的同源校验一律照旧。
    if is_hook_path(req.uri().path()) {
        return None;
    }
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return None;
    }
    let headers = req.headers();
    let has_bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
        });
    if has_bearer {
        return None;
    }
    // MCP key（合同 API-M6 §1.2）：这类凭据不可能被浏览器自动带上，没有 CSRF 面
    if headers.get("x-api-key").is_some() {
        return None;
    }
    let rejected = |reason: &str| {
        AppError::new(ErrorCode::OriginRejected, "请求来源不对，已拒绝")
            .with_details(serde_json::json!({ "reason": reason }))
    };
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Some(rejected("缺少 Origin"));
    };
    if origin.is_empty() || origin == "null" {
        return Some(rejected("Origin 为空"));
    }
    if st
        .settings
        .get()
        .general
        .allowed_origins
        .iter()
        .any(|o| o == origin)
    {
        return None;
    }
    match external_origin(headers) {
        Some(ext) if ext.eq_ignore_ascii_case(origin) => None,
        _ => Some(rejected("与站点来源不同")),
    }
}

/// 入站 Webhook 的专用路径：`/api/v1/public/hooks/{endpointId}`，endpointId 必须能按路由的 `Id` 提取器
/// 解析成 UUID。精确到这一段：空 id、多一段、带 `..`、带 `%` 编码、大小写不同（`hooksx`、`HOOKS`）都不算，
/// 它们照常要 Origin。
pub fn is_hook_path(path: &str) -> bool {
    path.strip_prefix("/api/v1/public/hooks/")
        .is_some_and(|id| Uuid::parse_str(id).is_ok())
}

/// 请求对外的来源：scheme://host[:port]。
pub fn external_origin(headers: &HeaderMap) -> Option<String> {
    let first = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let scheme = first("x-forwarded-proto").unwrap_or_else(|| "http".to_string());
    let host = first("x-forwarded-host").or_else(|| first("host"))?;
    Some(format!("{scheme}://{host}"))
}

/// 请求对外是不是 https：Cookie 要不要加 Secure。
pub fn is_https(headers: &HeaderMap) -> bool {
    external_origin(headers).is_some_and(|o| o.starts_with("https://"))
}

// ── 按角色的门 ──

macro_rules! gate {
    ($(#[$doc:meta])* $name:ident, $min:expr, $session_only:expr) => {
        $(#[$doc])*
        pub async fn $name(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
            match check(&st, &req, $min, $session_only) {
                Ok(()) => {
                    let role=req.extensions().get::<Identity>().and_then(Identity::effective_role);
                    if let Some(role)=role && let Err(e)=crate::scope::check_management(&st,role,&mut req).await {
                        return ApiError(e).into_response();
                    }
                    next.run(req).await
                },
                Err(e) => ApiError(e).into_response(),
            }
        }
    };
}

gate!(
    /// 至少是空间成员（viewer）：看。
    require_viewer,
    Some(Role::Viewer),
    false
);
gate!(
    /// 至少 commenter：写自己的评论、关注（M4-E）。
    require_commenter,
    Some(Role::Commenter),
    false
);
gate!(
    /// 至少 editor：结构与数据的全部写操作。
    require_editor,
    Some(Role::Editor),
    false
);
gate!(
    /// 至少 admin，且只认登录会话：成员与邀请是管理类接口，个人令牌一律不接受（合同 §0.3 第 7 条）。
    require_admin,
    Some(Role::Admin),
    true
);
gate!(
    /// owner 才行。
    require_owner,
    Some(Role::Owner),
    false
);
gate!(
    /// 登了录就行（可以不是成员）：看「我是谁」。
    signed_in,
    Option::<Role>::None,
    false
);
gate!(
    /// 只认登录会话、不接受个人令牌：改资料 / 密码、管会话与令牌。
    signed_in_session,
    Option::<Role>::None,
    true
);

fn check(
    _st: &AppState,
    req: &Request,
    min: Option<Role>,
    session_only: bool,
) -> Result<(), AppError> {
    let ident = identity_of_parts(req.extensions())?;
    check_role(&ident, min, session_only)
}

pub(crate) fn check_role(
    ident: &Identity,
    min: Option<Role>,
    session_only: bool,
) -> Result<(), AppError> {
    if session_only && matches!(ident.via, Via::Token { .. }) {
        return Err(token_refused("这个接口只认登录会话，不接受个人令牌"));
    }
    // 没要求角色的门（signed_in）到此为止
    let Some(min) = min else {
        return Ok(());
    };
    let Some(role) = ident.role else {
        return Err(AppError::new(ErrorCode::Forbidden, "你还没有加入这个空间"));
    };
    let effective = match ident.via {
        Via::Session { .. } => role,
        Via::Token { write, .. } => {
            // 令牌最多按 editor 用；动笔的组（commenter 及以上）要有 write scope
            if min >= Role::Commenter && !write {
                return Err(token_refused("这个令牌是只读的，不能做写操作"));
            }
            role.min(TOKEN_MAX_ROLE)
        }
    };
    if effective < min {
        return Err(need(min));
    }
    Ok(())
}

fn identity_of_parts(ext: &axum::http::Extensions) -> Result<Identity, AppError> {
    if let Some(i) = ext.get::<Identity>() {
        return Ok(i.clone());
    }
    match ext.get::<AuthFailure>() {
        Some(f) => Err(f.build()),
        None => Err(anonymous()),
    }
}

// ── 提取器 ──

/// 已登录的身份。放在需要身份的处理函数的参数里（请求体之前）。
#[derive(Debug, Clone)]
pub struct Ident(pub Identity);

impl FromRequestParts<AppState> for Ident {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        identity_of_parts(&parts.extensions)
            .map(Ident)
            .map_err(ApiError)
    }
}

/// 请求方的 IP（记在会话上、给登录限流用）：先看 `X-Forwarded-For`，取**最后一个**——
/// 反向代理是在客户端自带的值后面追加真实对端，取第一个等于让客户端自己报 IP，限流就白做了。
/// 没有这个头再取连接对端（服务要用 `into_make_service_with_connect_info` 起，测试里没有就是 None）。
#[derive(Debug, Clone)]
pub struct ClientIp(pub Option<String>);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(ClientIp(client_ip(&parts.headers, &parts.extensions)))
    }
}

pub(crate) fn client_ip(headers: &HeaderMap, ext: &axum::http::Extensions) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            ext.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|c| c.0.ip().to_string())
        })
}

/// 可有可无的身份（公开接口想知道「是不是已经登录了」）。
#[derive(Debug, Clone, Default)]
pub struct MaybeIdent(pub Option<Identity>);

impl FromRequestParts<AppState> for MaybeIdent {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(MaybeIdent(parts.extensions.get::<Identity>().cloned()))
    }
}

// ── 登录限流（合同 §1.3；进程内）──

/// 同一 `IP + 邮箱` 在窗口内错够次数就先拒掉，不再校验密码。
pub struct LoginThrottle {
    window: Duration,
    max: usize,
    misses: Mutex<HashMap<(String, String), Vec<Instant>>>,
}

impl LoginThrottle {
    pub fn new(window: Duration, max: usize) -> Self {
        Self {
            window,
            max,
            misses: Mutex::new(HashMap::new()),
        }
    }

    /// 这个键现在是不是被挡住了。
    pub fn blocked(&self, key: &(String, String)) -> bool {
        let now = Instant::now();
        let mut map = self.misses.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| !v.is_empty());
        let Some(v) = map.get_mut(key) else {
            return false;
        };
        v.retain(|t| now.duration_since(*t) < self.window);
        v.len() >= self.max
    }

    pub fn record(&self, key: (String, String)) {
        self.misses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_default()
            .push(Instant::now());
    }

    pub fn clear(&self, key: &(String, String)) {
        self.misses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}

pub fn new_login_throttle() -> Arc<LoginThrottle> {
    Arc::new(LoginThrottle::new(Duration::from_secs(15 * 60), 10))
}

/// 公开链接密码错误：同一 IP 对同一条链接 15 分钟内错 5 次就先拒（合同 API-M11 §2.2）。
pub fn new_share_throttle() -> Arc<LoginThrottle> {
    Arc::new(LoginThrottle::new(Duration::from_secs(15 * 60), 5))
}

/// 公开链接 `open` 猜 token：同一 IP 15 分钟内 30 次不存在的 token 就先拒（每次都会白烧一次 argon2）。
pub fn new_share_open_throttle() -> Arc<LoginThrottle> {
    Arc::new(LoginThrottle::new(Duration::from_secs(15 * 60), 30))
}

/// 入站 Webhook 的频率限制（合同 API-M12 §3）：同一来源对同一端点每分钟最多 [HOOK_RATE_PER_MIN] 次，超了 429。
/// 这里每个通过验签的请求都记一次（不是只记失败）。
pub const HOOK_RATE_PER_MIN: usize = 120;

pub fn new_hook_throttle() -> Arc<LoginThrottle> {
    Arc::new(LoginThrottle::new(
        Duration::from_secs(60),
        HOOK_RATE_PER_MIN,
    ))
}

// ── MCP 限流（合同 API-M6 §1.7；进程内，每个 key 一个桶）──

/// 每个 key 每分钟最多几次工具调用。超了就 429。
/// 上限从系统设置 mcp.ratePerMin 读（页面上改了，下一次调用就生效）。
pub struct McpThrottle {
    window: Duration,
    settings: Arc<SettingsHandle>,
    calls: Mutex<HashMap<Uuid, Vec<Instant>>>,
}

impl McpThrottle {
    pub fn new(window: Duration, settings: Arc<SettingsHandle>) -> Self {
        Self {
            window,
            settings,
            calls: Mutex::new(HashMap::new()),
        }
    }

    /// 【仅测试】固定上限，不看设置。
    pub fn with_max(window: Duration, max: i64) -> Self {
        Self::new(
            window,
            Arc::new(SettingsHandle::new(Settings {
                mcp: McpSettings { rate_per_min: max },
                ..Settings::default()
            })),
        )
    }

    fn max(&self) -> usize {
        self.settings.get().mcp.rate_per_min.max(1) as usize
    }

    /// 记一次调用；返回 false 表示这一分钟已经用满了。
    pub fn allow(&self, key_id: Uuid) -> bool {
        let now = Instant::now();
        let max = self.max();
        let mut map = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        let slot = map.entry(key_id).or_default();
        slot.retain(|t| now.duration_since(*t) < self.window);
        if slot.len() >= max {
            return false;
        }
        slot.push(now);
        // 顺手清理一下没人再用的桶，免得 key 多了之后内存只涨不落
        if map.len() > 1024 {
            map.retain(|_, v| v.iter().any(|t| now.duration_since(*t) < self.window));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(method: &str, headers: &[(&str, &str)]) -> Request {
        let mut b = Request::builder().method(method).uri("/api/v1/x");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(axum::body::Body::empty()).unwrap()
    }

    #[test]
    fn cookie_is_found_among_others() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            "a=1; mt_session=abc==; b=2".parse().unwrap(),
        );
        assert_eq!(cookie_value(&h, SESSION_COOKIE).as_deref(), Some("abc=="));
        assert_eq!(cookie_value(&h, "zzz"), None);
    }

    #[test]
    fn external_origin_follows_forwarding_headers() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "mtable.example.test:8443".parse().unwrap());
        assert_eq!(
            external_origin(&h).as_deref(),
            Some("http://mtable.example.test:8443")
        );
        assert!(!is_https(&h));
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(
            external_origin(&h).as_deref(),
            Some("https://mtable.example.test:8443")
        );
        assert!(is_https(&h));
        h.insert("x-forwarded-host", "a.example, b.example".parse().unwrap());
        assert_eq!(external_origin(&h).as_deref(), Some("https://a.example"));
    }

    #[tokio::test]
    async fn origin_rules() {
        let st = AppState::new(Arc::new(mt_db::Pools::unreachable_for_tests()));
        // GET 不查
        assert!(origin_rejected(&st, &mk("GET", &[])).is_none());
        // POST 没 Origin → 拒；Origin: null → 拒
        let rejected = ErrorCode::OriginRejected;
        assert_eq!(
            origin_rejected(&st, &mk("POST", &[])).unwrap().code,
            rejected
        );
        assert_eq!(
            origin_rejected(&st, &mk("POST", &[("origin", "null")]))
                .unwrap()
                .code,
            rejected
        );
        // 同源放行（不分大小写），不同源拒
        let same = [
            ("host", "Localhost:5199"),
            ("origin", "http://localhost:5199"),
        ];
        assert!(origin_rejected(&st, &mk("POST", &same)).is_none());
        let cross = [("host", "a.test"), ("origin", "http://evil.test")];
        assert_eq!(
            origin_rejected(&st, &mk("POST", &cross)).unwrap().code,
            rejected
        );
        // 反向代理之后：看 X-Forwarded-*
        let proxied = [
            ("host", "127.0.0.1:8181"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "mtable.example.test:8443"),
            ("origin", "https://mtable.example.test:8443"),
        ];
        assert!(origin_rejected(&st, &mk("DELETE", &proxied)).is_none());
        // Bearer 不受限
        assert!(origin_rejected(&st, &mk("POST", &[("authorization", "Bearer mt_x")])).is_none());
        // 入站 Webhook 专用路径不查 Origin（机器对机器），别的路径照旧
        let mut hook = mk("POST", &[]);
        *hook.uri_mut() = "/api/v1/public/hooks/0197a0b0-0000-7000-8000-000000000001"
            .parse()
            .unwrap();
        assert!(origin_rejected(&st, &hook).is_none());
        // 白名单追加
        let st = st.with_allowed_origin("https://portal.example".to_string());
        assert!(
            origin_rejected(
                &st,
                &mk(
                    "POST",
                    &[("host", "a.test"), ("origin", "https://portal.example")]
                )
            )
            .is_none()
        );
    }

    /// T3 / review F2：Origin 绕过只给 `/api/v1/public/hooks/{uuid}` 这一条精确路径。
    /// 空 id、多一段、带 `..`、编码过的、大小写不同、前缀相近的都不绕——没 Origin 照拒。
    #[tokio::test]
    async fn t3_hook_origin_bypass_matches_only_the_exact_path() {
        let st = AppState::new(Arc::new(mt_db::Pools::unreachable_for_tests()));
        let id = "0197a0b0-0000-7000-8000-000000000001";
        let exact = format!("/api/v1/public/hooks/{id}");
        assert!(is_hook_path(&exact));
        let mut hook = mk("POST", &[]);
        *hook.uri_mut() = exact.parse().unwrap();
        assert!(origin_rejected(&st, &hook).is_none());

        for path in [
            "/api/v1/public/hooks/",
            "/api/v1/public/hooks/../x",
            "/api/v1/public/hooks//x",
            &format!("/api/v1/public/hooks/{id}/x"),
            &format!("/api/v1/public/hooks/{id}."),
            &format!("/api/v1/public/hooks/%32{id}"),
            "/api/v1/public/hooksx",
            "/api/v1/public/HOOKS/x",
            "/api/v1/public/hooks/abc",
            "/api/v1/public/hook/",
        ] {
            assert!(!is_hook_path(path), "{path} 不该被当成入站 Webhook 路径");
            let mut req = mk("POST", &[]);
            *req.uri_mut() = path.parse().unwrap();
            assert_eq!(
                origin_rejected(&st, &req).map(|e| e.code),
                Some(ErrorCode::OriginRejected),
                "{path} 没有 Origin 必须被拒"
            );
        }
    }

    #[test]
    fn throttle_counts_misses_in_window() {
        let t = LoginThrottle::new(Duration::from_secs(60), 2);
        let k = ("1.2.3.4".to_string(), "a@b.c".to_string());
        assert!(!t.blocked(&k));
        t.record(k.clone());
        t.record(k.clone());
        assert!(t.blocked(&k));
        assert!(!t.blocked(&("1.2.3.4".to_string(), "x@b.c".to_string())));
        t.clear(&k);
        assert!(!t.blocked(&k));
    }
}
