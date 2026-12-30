//! 账号与会话的接口（合同 docs/API-M4.md §1）。登录、首次设置是公开的；其余在 lib.rs 里按门分组。
//!
//! 会话 Cookie 只在这里下发和清除：HttpOnly、SameSite=Lax，https 下加 Secure；前端拿不到令牌明文。

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::role::Role;
use mt_db::auth::{self, AccountSource, AccountStatus, NewApiToken, NewSession};
use mt_db::{DEFAULT_USER_ID, DEFAULT_WORKSPACE_ID, normalize_email};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ApiError;
use crate::extract::Body;
use crate::identity::{
    ClientIp, Ident, MaybeIdent, SESSION_ABSOLUTE, SESSION_COOKIE, SESSION_IDLE, Via, is_https,
};
use crate::state::AppState;

// ── 公开：实例状态、首次设置、登录、登出 ──

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusOut {
    pub setup_required: bool,
    /// 没启用目录登录时**不带这个键**（合同 API-M6 §2.3：前端据此判断，不看 enabled: false）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ldap: Option<LdapOut>,
}

/// 目录登录对外的那点信息（合同 API-M6 §2.3）。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LdapOut {
    pub enabled: bool,
    /// 第一次用目录账号登录时给的角色
    pub default_role: Role,
    /// 登录页那一行灰字（MT_LDAP_LOGIN_HINT），可能为空串
    pub hint: String,
}

pub async fn status(State(st): State<AppState>) -> Result<Json<StatusOut>, ApiError> {
    Ok(Json(StatusOut {
        setup_required: auth::setup_required(&st.pools.meta).await?,
        ldap: st.ldap().as_ref().map(|l| LdapOut {
            enabled: true,
            default_role: l.default_role,
            hint: l.hint.clone(),
        }),
    }))
}

#[derive(Deserialize)]
pub struct SetupIn {
    pub email: String,
    pub name: String,
    pub password: String,
}

pub async fn setup(
    State(st): State<AppState>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    Body(body): Body<SetupIn>,
) -> Result<Response, ApiError> {
    if !auth::setup_required(&st.pools.meta).await? {
        return Err(ApiError(AppError::new(
            ErrorCode::SetupClosed,
            "首次设置已经完成，请直接登录",
        )));
    }
    check_email(&body.email)?;
    check_name(&body.name)?;
    check_password("password", &body.password)?;
    let hash = mt_auth::hash_password(&body.password)?;
    auth::complete_setup(
        &st.pools.meta,
        DEFAULT_USER_ID,
        &body.email,
        body.name.trim(),
        &hash,
    )
    .await?;
    let (raw, session) = start_session(&st, &headers, ip, DEFAULT_USER_ID).await?;
    let me = me_of(&st, DEFAULT_USER_ID, Via::Session { id: session.id }).await?;
    Ok(with_cookie(
        StatusCode::CREATED,
        &headers,
        &raw,
        Json(me).into_response(),
    ))
}

#[derive(Deserialize)]
pub struct LoginIn {
    pub email: String,
    pub password: String,
}

pub async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    Body(body): Body<LoginIn>,
) -> Result<Response, ApiError> {
    let login = body.email.trim().to_string();
    let key = (
        ip.clone().unwrap_or_else(|| "-".to_string()),
        normalize_email(&login),
    );
    // 先看限流，再校验密码：被挡住期间连「账号存不存在」都不透露
    if st.login_throttle.blocked(&key) {
        audit_login_failed(&st, &login).await;
        return Err(ApiError(too_many()));
    }
    // 先本地、后目录（合同 API-M6 §2.2）：本地密码永远优先，目录挂了也锁不住引导账号
    let local = match auth::user_by_email(&st.pools.meta, &login).await? {
        Some(u) => {
            let ok = match u.password_hash.as_deref() {
                Some(hash) => mt_auth::verify_password(&body.password, hash),
                None => {
                    mt_auth::burn_a_hash(&body.password);
                    false
                }
            };
            if ok { Some(u) } else { None }
        }
        None => {
            // 目录账号的登录名不一定是邮箱：这一格也可能是 uid
            mt_auth::burn_a_hash(&body.password);
            None
        }
    };
    let user = match local {
        Some(u) => u,
        None => match &st.directory() {
            Some(dir) => match directory_login(&st, dir.as_ref(), &login, &body.password).await? {
                Some(u) => u,
                None => {
                    audit_login_failed(&st, &login).await;
                    st.login_throttle.record(key);
                    return Err(ApiError(invalid_credentials()));
                }
            },
            None => {
                audit_login_failed(&st, &login).await;
                st.login_throttle.record(key);
                return Err(ApiError(invalid_credentials()));
            }
        },
    };
    if user.status == AccountStatus::Disabled {
        return Err(ApiError(AppError::new(ErrorCode::Forbidden, "账号已停用")));
    }
    st.login_throttle.clear(&key);
    let (raw, session) = start_session(&st, &headers, ip, user.id).await?;
    // 操作日志：登录成功算在刚登录的账号头上（此刻请求上下文里还没有身份）
    mt_db::audit::log_on(
        &st.pools.meta,
        mt_db::audit::entry(mt_db::audit::action::LOGIN, mt_db::audit::target::USER)
            .by(user.id)
            .of_user(user.id),
    )
    .await?;
    let me = me_of(&st, user.id, Via::Session { id: session.id }).await?;
    Ok(with_cookie(
        StatusCode::OK,
        &headers,
        &raw,
        Json(me).into_response(),
    ))
}

/// 走目录认人（合同 API-M6 §2.2 第 3 步）：目录说凭据对 → 按邮箱建号 / 绑 DN，返回账号。
///
/// 目录说「没有这个人 / 密码不对」→ Ok(None)（调用方回 401，不区分是哪一种）；
/// 目录本身连不上 → Err(LDAP_UNAVAILABLE)，不能回 401（不能让人以为是密码错）。
async fn directory_login(
    st: &AppState,
    dir: &dyn mt_auth::directory::Directory,
    login: &str,
    password: &str,
) -> Result<Option<mt_db::auth::User>, AppError> {
    let Some(found) = dir.authenticate(login, password).await? else {
        return Ok(None);
    };
    let default_role = st
        .ldap()
        .as_ref()
        .map(|l| l.default_role)
        .unwrap_or(Role::Editor);
    let (user, _role) = auth::upsert_directory_user(
        &st.pools.meta,
        DEFAULT_WORKSPACE_ID,
        &found.dn,
        &found.email,
        &found.name,
        default_role,
    )
    .await?;
    Ok(Some(user))
}

pub async fn logout(State(st): State<AppState>, MaybeIdent(maybe): MaybeIdent) -> Response {
    if let Some(ident) = maybe
        && let Via::Session { id } = ident.via
    {
        let _ = auth::revoke_session(&st.pools.meta, id, ident.user_id).await;
        let _ = mt_db::audit::log_on(
            &st.pools.meta,
            mt_db::audit::entry(mt_db::audit::action::LOGOUT, mt_db::audit::target::USER)
                .of_user(ident.user_id),
        )
        .await;
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, clear_cookie())],
    )
        .into_response()
}

// ── 登了录就行 ──

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub user: MeUser,
    pub workspace: Option<MeWorkspace>,
    /// session | token
    pub via: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeUser {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub created_at: DateTime<Utc>,
    /// local = 有本地密码；ldap = 密码在目录里（合同 API-M6 §2.3）
    pub source: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeWorkspace {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub role: Role,
}

pub async fn me(State(st): State<AppState>, Ident(ident): Ident) -> Result<Json<Me>, ApiError> {
    Ok(Json(me_of(&st, ident.user_id, ident.via).await?))
}

#[derive(Deserialize)]
pub struct MePatch {
    pub name: Option<String>,
    pub email: Option<String>,
}

pub async fn patch_me(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<MePatch>,
) -> Result<Json<Me>, ApiError> {
    if body.name.is_none() && body.email.is_none() {
        return Err(ApiError(invalid("(body)", "至少带 name 或 email 的一项")));
    }
    let current = me_of(&st, ident.user_id, ident.via).await?;
    let name = body.name.as_deref().unwrap_or(&current.user.name);
    let email = body
        .email
        .as_deref()
        .unwrap_or(current.user.email.as_deref().unwrap_or(""));
    check_name(name)?;
    check_email(email)?;
    auth::update_profile(&st.pools.meta, ident.user_id, name.trim(), email).await?;
    Ok(Json(me_of(&st, ident.user_id, ident.via).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordIn {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<PasswordIn>,
) -> Result<StatusCode, ApiError> {
    let Via::Session { id: keep } = ident.via else {
        // 门已经挡掉令牌；这里是兜底
        return Err(ApiError(AppError::new(
            ErrorCode::TokenPrivilegeRefused,
            "这个接口只认登录会话",
        )));
    };
    let user = auth::user_by_id(&st.pools.meta, ident.user_id)
        .await?
        .ok_or_else(|| mt_db::error::not_found("账号"))?;
    // 密码在目录里、本地又没有密码的账号，本地改不了（合同 API-M6 §2.4）
    if user.source == AccountSource::Ldap && user.password_hash.is_none() {
        return Err(ApiError(AppError::new(
            ErrorCode::LdapManaged,
            "这个账号的密码由目录管理，请到目录里改",
        )));
    }
    let right = user
        .password_hash
        .as_deref()
        .is_some_and(|h| mt_auth::verify_password(&body.current_password, h));
    if !right {
        return Err(ApiError(invalid("currentPassword", "现在的密码不对")));
    }
    check_password("newPassword", &body.new_password)?;
    if body.new_password == body.current_password {
        return Err(ApiError(invalid("newPassword", "新密码不能和现在的一样")));
    }
    let hash = mt_auth::hash_password(&body.new_password)?;
    auth::set_password(&st.pools.meta, ident.user_id, &hash).await?;
    auth::revoke_sessions_except(&st.pools.meta, ident.user_id, Some(keep)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── 会话 ──

/// 列表响应，与其它列表接口一致：{ "items": [...] }
#[derive(Serialize)]
pub struct ListOut<T> {
    pub items: Vec<T>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOut {
    pub id: Uuid,
    pub current: bool,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub absolute_expires_at: DateTime<Utc>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

pub async fn sessions(
    State(st): State<AppState>,
    Ident(ident): Ident,
) -> Result<Json<ListOut<SessionOut>>, ApiError> {
    let current = match ident.via {
        Via::Session { id } => id,
        Via::Token { id, .. } => id,
    };
    let rows = auth::list_sessions(&st.pools.meta, ident.user_id).await?;
    let items = rows
        .into_iter()
        .map(|s| SessionOut {
            current: s.id == current,
            id: s.id,
            created_at: s.created_at,
            last_seen_at: s.last_seen_at,
            expires_at: s.expires_at,
            absolute_expires_at: s.absolute_expires_at,
            ip: s.ip,
            user_agent: s.user_agent,
        })
        .collect();
    Ok(Json(ListOut { items }))
}

pub async fn revoke_session(
    State(st): State<AppState>,
    Ident(ident): Ident,
    crate::extract::Id(id): crate::extract::Id,
) -> Result<Response, ApiError> {
    let gone = auth::revoke_session(&st.pools.meta, id, ident.user_id).await?;
    if !gone {
        return Err(ApiError(mt_db::error::not_found("会话")));
    }
    // 撤销的是当前这个 = 登出：顺手把 Cookie 清掉
    if ident.via == (Via::Session { id }) {
        return Ok((
            StatusCode::NO_CONTENT,
            [(header::SET_COOKIE, clear_cookie())],
        )
            .into_response());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ── 个人令牌 ──

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenOut {
    pub id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
    /// 明文，只在创建时出现一次
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenIn {
    pub name: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

pub const TOKEN_MAX_LIFE: Duration = Duration::days(365);

pub async fn tokens(
    State(st): State<AppState>,
    Ident(ident): Ident,
) -> Result<Json<ListOut<TokenOut>>, ApiError> {
    let rows = auth::list_tokens(&st.pools.meta, ident.user_id).await?;
    let items = rows
        .into_iter()
        .map(|t| TokenOut {
            id: t.id,
            name: t.name,
            scopes: t.scopes,
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            expires_at: t.expires_at,
            token: None,
        })
        .collect();
    Ok(Json(ListOut { items }))
}

pub async fn create_token(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<TokenIn>,
) -> Result<Response, ApiError> {
    check_name(&body.name)?;
    // 只认 read 或 read + write（顺序、重复都无所谓）
    let mut scopes: Vec<String> = body
        .scopes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s == "read" || s == "write")
        .collect();
    scopes.sort();
    scopes.dedup();
    let scopes = match scopes.join(",").as_str() {
        "read" | "read,write" => scopes,
        _ => {
            return Err(ApiError(invalid(
                "scopes",
                "只能是 [\"read\"] 或 [\"read\", \"write\"]",
            )));
        }
    };
    let now = Utc::now();
    let expires_at = body
        .expires_at
        .filter(|t| *t > now && *t <= now + TOKEN_MAX_LIFE)
        .ok_or_else(|| {
            ApiError(AppError::new(
                ErrorCode::TokenExpiryRequired,
                "必须填过期时间：晚于现在、且不超过一年",
            ))
        })?;
    let raw = mt_auth::new_api_token()?;
    let t = auth::create_token(
        &st.pools.meta,
        NewApiToken {
            user_id: ident.user_id,
            name: body.name.trim().to_string(),
            token_hash: mt_auth::token_hash(&raw),
            scopes: scopes.clone(),
            expires_at,
        },
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(TokenOut {
            id: t.id,
            name: t.name,
            scopes: t.scopes,
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            expires_at: t.expires_at,
            token: Some(raw),
        }),
    )
        .into_response())
}

pub async fn revoke_token(
    State(st): State<AppState>,
    Ident(ident): Ident,
    crate::extract::Id(id): crate::extract::Id,
) -> Result<StatusCode, ApiError> {
    if !auth::revoke_token(&st.pools.meta, id, ident.user_id).await? {
        return Err(ApiError(mt_db::error::not_found("令牌")));
    }
    Ok(StatusCode::NO_CONTENT)
}

// ── 内部小工具 ──

fn invalid_credentials() -> AppError {
    AppError::new(ErrorCode::InvalidCredentials, "邮箱或密码不对")
}

fn too_many() -> AppError {
    AppError::new(
        ErrorCode::RateLimitExceeded,
        "试错次数太多，请 15 分钟后再试",
    )
}

pub fn check_email(email: &str) -> Result<(), AppError> {
    let e = email.trim();
    let (local, domain) = e.split_once('@').unwrap_or(("", ""));
    let ok = (5..=254).contains(&e.len())
        && !local.is_empty()
        && domain.contains('.')
        && !e.chars().any(char::is_whitespace);
    if ok {
        Ok(())
    } else {
        Err(invalid("email", "邮箱格式不对"))
    }
}

pub(crate) fn check_name(name: &str) -> Result<(), AppError> {
    let n = name.trim().chars().count();
    if (1..=50).contains(&n) {
        Ok(())
    } else {
        Err(invalid("name", "名字要 1–50 个字符"))
    }
}

pub(crate) fn check_password(field: &str, pw: &str) -> Result<(), AppError> {
    let n = pw.chars().count();
    if (8..=128).contains(&n) {
        Ok(())
    } else {
        Err(invalid(field, "密码要 8–128 个字符"))
    }
}

fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(200).collect())
}

/// 发一条新会话，返回（Cookie 明文, 会话行）。
pub(crate) async fn start_session(
    st: &AppState,
    headers: &HeaderMap,
    ip: Option<String>,
    user_id: Uuid,
) -> Result<(String, mt_db::auth::Session), AppError> {
    let raw = mt_auth::random_token()?;
    let ua = user_agent(headers);
    let session = auth::create_session(
        &st.pools.meta,
        NewSession {
            user_id,
            token_hash: mt_auth::token_hash(&raw),
            idle: Duration::from_std(SESSION_IDLE).unwrap(),
            absolute: Duration::from_std(SESSION_ABSOLUTE).unwrap(),
            ip: ip.as_deref(),
            user_agent: ua.as_deref(),
        },
    )
    .await?;
    Ok((raw, session))
}

pub fn session_cookie(headers: &HeaderMap, token: &str) -> String {
    let secure = if is_https(headers) { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{secure}",
        SESSION_ABSOLUTE.as_secs()
    )
}

fn clear_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

pub(crate) fn with_cookie(
    status: StatusCode,
    headers: &HeaderMap,
    token: &str,
    body: Response,
) -> Response {
    (
        status,
        [(header::SET_COOKIE, session_cookie(headers, token))],
        body,
    )
        .into_response()
}

pub(crate) async fn me_of(st: &AppState, user_id: Uuid, via: Via) -> Result<Me, AppError> {
    let user = auth::user_by_id(&st.pools.meta, user_id)
        .await?
        .ok_or_else(|| mt_db::error::not_found("账号"))?;
    // 角色以库为准（会话中间被改了角色也立刻生效）
    let role = auth::member_role(&st.pools.meta, mt_db::DEFAULT_WORKSPACE_ID, user_id).await?;
    let workspace = match role {
        Some(role) => auth::workspace_by_id(&st.pools.meta, mt_db::DEFAULT_WORKSPACE_ID)
            .await?
            .map(|w| MeWorkspace {
                id: w.id,
                name: w.name,
                slug: w.slug,
                role,
            }),
        None => None,
    };
    Ok(Me {
        user: MeUser {
            id: user.id,
            name: user.name,
            email: user.email,
            created_at: user.created_at,
            source: user.source.as_str(),
        },
        workspace,
        via: match via {
            Via::Session { .. } => "session",
            Via::Token { .. } => "token",
        },
    })
}

/// 登录失败也记一条：谁试的（登录名）、从哪儿来。写不进去也不影响拒绝登录。
async fn audit_login_failed(st: &AppState, login: &str) {
    let _ = mt_db::audit::log_on(
        &st.pools.meta,
        mt_db::audit::entry(
            mt_db::audit::action::LOGIN_FAILED,
            mt_db::audit::target::USER,
        )
        .named(login.to_string()),
    )
    .await;
}
