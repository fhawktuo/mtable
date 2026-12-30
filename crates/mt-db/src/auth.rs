//! 账号、会话、个人令牌（合同 docs/API-M4.md §1）。全部用运行时查询（原因见 dashboards.rs）。
//!
//! 凭据的明文不进这里：mt-auth 生成、算摘要，这里只拿摘要查库。邀请的表在 0008 里一并建好，读写留给 M4-B。

use chrono::{DateTime, Duration, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::new_id;
use mt_core::role::Role;
use sqlx::Row;
use sqlx::postgres::{PgPool, PgRow};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::bootstrap::DEFAULT_WORKSPACE_ID;
use crate::error::{db_error, duplicate, not_found};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Active,
    Disabled,
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: Uuid,
    pub email: Option<String>,
    pub name: String,
    /// 空 = 还没设置登录（引导写入的默认 owner 就是这样）
    pub password_hash: Option<String>,
    pub status: AccountStatus,
    pub created_at: DateTime<Utc>,
    /// 账号来源：local = 有本地密码；ldap = 密码在目录里（合同 API-M6 §2.5）
    pub source: AccountSource,
    /// 绑定的目录 DN（只在 source = ldap 或曾经用目录登录过时有）
    pub ldap_dn: Option<String>,
}

/// 账号来源（合同 API-M6 §2.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSource {
    /// 有本地密码，自己管密码
    Local,
    /// 密码在目录里，本地改不了
    Ldap,
}

impl AccountSource {
    pub fn as_str(self) -> &'static str {
        match self {
            AccountSource::Local => "local",
            AccountSource::Ldap => "ldap",
        }
    }

    pub fn parse(s: &str) -> AccountSource {
        match s {
            "ldap" => AccountSource::Ldap,
            _ => AccountSource::Local,
        }
    }
}

fn row_user(r: &PgRow) -> User {
    let status: String = r.get("status");
    let source: String = r.get("source");
    User {
        id: r.get("id"),
        email: r.get("email"),
        name: r.get("name"),
        password_hash: r.get("password_hash"),
        status: if status == "disabled" {
            AccountStatus::Disabled
        } else {
            AccountStatus::Active
        },
        created_at: r.get("created_at"),
        source: AccountSource::parse(&source),
        ldap_dn: r.get("ldap_dn"),
    }
}

/// 邮箱统一成小写、去掉首尾空白后入库、查库。
pub fn normalize_email(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

pub(crate) fn role_col(r: &PgRow) -> Option<Role> {
    r.get::<Option<String>, _>("role")
        .and_then(|s| Role::parse(&s))
}

// ── 账号 ──

/// 这个空间还没有任何成员设过密码 = 需要首次设置（合同 §1.1）。
pub async fn setup_required(meta: &PgPool) -> Result<bool, AppError> {
    sqlx::query_scalar::<_, bool>(concat!(
        "SELECT NOT EXISTS ( ",
        "SELECT 1 FROM mt_meta.workspace_member m ",
        "JOIN mt_meta.app_user u ON u.id = m.user_id ",
        "WHERE m.workspace_id = $1 AND u.password_hash IS NOT NULL AND u.deleted_at IS NULL)"
    ))
    .bind(DEFAULT_WORKSPACE_ID)
    .fetch_one(meta)
    .await
    .map_err(db_error)
}

pub async fn user_by_id(meta: &PgPool, id: Uuid) -> Result<Option<User>, AppError> {
    let row = sqlx::query(concat!(
        "SELECT id, email, name, password_hash, status, created_at, source, ldap_dn ",
        "FROM mt_meta.app_user WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.as_ref().map(row_user))
}

pub async fn user_by_email(meta: &PgPool, email: &str) -> Result<Option<User>, AppError> {
    let row = sqlx::query(concat!(
        "SELECT id, email, name, password_hash, status, created_at, source, ldap_dn ",
        "FROM mt_meta.app_user WHERE email = $1 AND deleted_at IS NULL"
    ))
    .bind(normalize_email(email))
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.as_ref().map(row_user))
}

async fn profile_changed(meta: &PgPool, user_id: Uuid) {
    crate::live::notify(meta, &mt_core::live::Signal::ProfileChanged { user_id }).await;
}

/// 给默认 owner 设邮箱、名字、密码。这一行已经设过 → `SETUP_CLOSED`。
pub async fn complete_setup(
    meta: &PgPool,
    user_id: Uuid,
    email: &str,
    name: &str,
    password_hash: &str,
) -> Result<(), AppError> {
    let done = duplicate(
        "email",
        "邮箱已被占用",
        sqlx::query(
            concat!("UPDATE mt_meta.app_user SET email = $2, name = $3, password_hash = $4, updated_at = now() ", "WHERE id = $1 AND password_hash IS NULL AND deleted_at IS NULL"),
        )
        .bind(user_id)
        .bind(normalize_email(email))
        .bind(name)
        .bind(password_hash)
        .execute(meta)
        .await,
    )?;
    if done.rows_affected() == 0 {
        return Err(AppError::new(ErrorCode::SetupClosed, "首次设置已经完成"));
    }
    profile_changed(meta, user_id).await;
    Ok(())
}

/// 改自己的资料。邮箱撞车 → `DUPLICATE_VALUE`，`details.field = email`。
pub async fn update_profile(
    meta: &PgPool,
    user_id: Uuid,
    name: &str,
    email: &str,
) -> Result<(), AppError> {
    let done = duplicate(
        "email",
        "邮箱已被别的账号占用",
        sqlx::query(concat!(
            "UPDATE mt_meta.app_user SET name = $2, email = $3, updated_at = now() ",
            "WHERE id = $1 AND deleted_at IS NULL"
        ))
        .bind(user_id)
        .bind(name)
        .bind(normalize_email(email))
        .execute(meta)
        .await,
    )?;
    if done.rows_affected() == 0 {
        return Err(not_found("账号"));
    }
    profile_changed(meta, user_id).await;
    Ok(())
}

pub async fn set_password(
    meta: &PgPool,
    user_id: Uuid,
    password_hash: &str,
) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("UPDATE mt_meta.app_user SET password_hash = $2, updated_at = now() WHERE id = $1")
        .bind(user_id)
        .bind(password_hash)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::PASSWORD_CHANGE,
            crate::audit::target::USER,
        )
        .of_user(user_id),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// 目录登录成功后的建号 / 绑定（合同 API-M6 §2.2 第 3.4 步）。
///
/// 按邮箱找账号：
/// - 有 → 绑上 DN、刷新显示名；有本地密码的保持 `source = local`（本地密码永远优先），
///   没有本地密码的改成 `ldap`；
/// - 没有 → 建号（`source = ldap`、无本地密码）、加入空间、给默认角色。
///
/// 返回账号 id 与它的角色；账号停用 → 403（停用是本地决定，目录里能绑也不放行）。
pub async fn upsert_directory_user(
    meta: &PgPool,
    workspace_id: Uuid,
    dn: &str,
    email: &str,
    name: &str,
    default_role: Role,
) -> Result<(User, Role), AppError> {
    let email = normalize_email(email);
    let mut tx = meta.begin().await.map_err(db_error)?;
    let existing = sqlx::query(concat!(
        "SELECT id, email, name, password_hash, status, created_at, source, ldap_dn ",
        "FROM mt_meta.app_user WHERE email = $1 AND deleted_at IS NULL FOR UPDATE"
    ))
    .bind(&email)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;

    let renamed = existing
        .as_ref()
        .is_some_and(|row| row.get::<&str, _>("name") != name);
    let (user_id, role) = match existing {
        Some(row) => {
            let user = row_user(&row);
            if user.status == AccountStatus::Disabled {
                return Err(AppError::new(
                    ErrorCode::Forbidden,
                    "账号已停用，联系管理员",
                ));
            }
            // 绑 DN、刷新显示名；有本地密码的不改来源（break-glass 那条路要留着）
            let source = if user.password_hash.is_some() {
                AccountSource::Local
            } else {
                AccountSource::Ldap
            };
            duplicate(
                "ldap_dn",
                "这个目录账号已经绑到别的账号上了",
                sqlx::query(concat!(
                    "UPDATE mt_meta.app_user SET ldap_dn = $2, name = $3, source = $4, updated_at = now() ",
                    "WHERE id = $1"
                ))
                .bind(user.id)
                .bind(dn)
                .bind(name)
                .bind(source.as_str())
                .execute(&mut *tx)
                .await,
            )?;
            let role = match member_role_tx(&mut tx, workspace_id, user.id).await? {
                Some(r) => r,
                None => {
                    // 有账号但不是这个空间的成员：拉进来（与邀请同样的效果）
                    sqlx::query(concat!(
                        "INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role, created_at) ",
                        "VALUES ($1, $2, $3, now())"
                    ))
                    .bind(workspace_id)
                    .bind(user.id)
                    .bind(default_role.as_str())
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                    default_role
                }
            };
            (user.id, role)
        }
        None => {
            let id = mt_core::new_id();
            duplicate(
                "ldap_dn",
                "这个目录账号已经绑到别的账号上了",
                sqlx::query(concat!(
                    "INSERT INTO mt_meta.app_user (id, email, name, source, ldap_dn) ",
                    "VALUES ($1, $2, $3, 'ldap', $4)"
                ))
                .bind(id)
                .bind(&email)
                .bind(name)
                .bind(dn)
                .execute(&mut *tx)
                .await,
            )?;
            sqlx::query(concat!(
                "INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role, created_at) ",
                "VALUES ($1, $2, $3, now())"
            ))
            .bind(workspace_id)
            .bind(id)
            .bind(default_role.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            (id, default_role)
        }
    };
    tx.commit().await.map_err(db_error)?;
    if renamed {
        profile_changed(meta, user_id).await;
    }
    let user = user_by_id(meta, user_id)
        .await?
        .ok_or_else(|| not_found("账号"))?;
    Ok((user, role))
}

async fn member_role_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Role>, AppError> {
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM mt_meta.workspace_member WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(role.and_then(|s| Role::parse(&s)))
}

/// 某人在空间里的角色；不是成员 → None。
pub async fn member_role(
    meta: &PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Role>, AppError> {
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM mt_meta.workspace_member WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(role.and_then(|s| Role::parse(&s)))
}

/// 空间的名字和 slug（`GET /auth/me` 用）。
pub async fn workspace_by_id(meta: &PgPool, id: Uuid) -> Result<Option<Workspace>, AppError> {
    let row = sqlx::query(
        "SELECT id, name, slug FROM mt_meta.workspace WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.map(|r| Workspace {
        id: r.get("id"),
        name: r.get("name"),
        slug: r.get("slug"),
    }))
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
}

/// 空间里的一位成员（通知「发给 Base 里的人」、成员列表都用它）。
#[derive(Debug, Clone)]
pub struct Member {
    pub user_id: Uuid,
    pub role: Role,
}

/// 空间里账号正常的全部成员（停用、已删的账号不算），按加入先后。
pub async fn list_members(meta: &PgPool, workspace_id: Uuid) -> Result<Vec<Member>, AppError> {
    let rows = sqlx::query(concat!(
        "SELECT m.user_id, m.role FROM mt_meta.workspace_member m",
        " JOIN mt_meta.app_user u ON u.id = m.user_id",
        " WHERE m.workspace_id = $1 AND u.deleted_at IS NULL AND u.status = 'active'",
        " ORDER BY m.created_at, m.user_id"
    ))
    .bind(workspace_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|r| Member {
            user_id: r.get("user_id"),
            role: Role::parse(&r.get::<String, _>("role")).unwrap_or(Role::Viewer),
        })
        .collect())
}

/// X2：表单配置里点名通知的成员必须都是空间里账号正常的成员（停用、已删的不算）。
pub(crate) async fn ensure_active_members_tx(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
) -> Result<(), AppError> {
    if ids.is_empty() {
        return Ok(());
    }
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT m.user_id) FROM mt_meta.workspace_member m
         JOIN mt_meta.app_user u ON u.id = m.user_id
         WHERE m.workspace_id = $1 AND u.deleted_at IS NULL AND u.status = 'active'
           AND m.user_id = ANY($2)",
    )
    .bind(DEFAULT_WORKSPACE_ID)
    .bind(ids)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let distinct = ids.iter().collect::<std::collections::HashSet<_>>().len();
    if n as usize != distinct {
        return Err(AppError::new(
            ErrorCode::ValidationFailed,
            "config.form.notifyMemberIds：只能通知空间里账号正常的成员",
        )
        .with_details(serde_json::json!({
            "field": "config.form.notifyMemberIds",
            "reason": "只能通知空间里账号正常的成员",
        })));
    }
    Ok(())
}

// ── 会话 ──

#[derive(Debug, Clone)]
pub struct Session {
    pub id: Uuid,
    pub user_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub absolute_expires_at: DateTime<Utc>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

fn row_session(r: &PgRow) -> Session {
    Session {
        id: r.get("id"),
        user_id: r.get("user_id"),
        created_at: r.get("created_at"),
        last_seen_at: r.get("last_seen_at"),
        expires_at: r.get("expires_at"),
        absolute_expires_at: r.get("absolute_expires_at"),
        ip: r.get("ip"),
        user_agent: r.get("user_agent"),
    }
}

pub struct NewSession<'a> {
    pub user_id: Uuid,
    pub token_hash: String,
    /// 闲置多久过期（合同：12 小时）
    pub idle: Duration,
    /// 登录后最长活多久（合同：30 天）
    pub absolute: Duration,
    pub ip: Option<&'a str>,
    pub user_agent: Option<&'a str>,
}

pub async fn create_session(meta: &PgPool, s: NewSession<'_>) -> Result<Session, AppError> {
    let now = Utc::now();
    let row = duplicate(
        "token",
        "令牌重复（不可能，重试即可）",
        sqlx::query(
            concat!("INSERT INTO mt_meta.session ", "(id, user_id, token_hash, created_at, last_seen_at, expires_at, absolute_expires_at, ip, user_agent) ", "VALUES ($1, $2, $3, $4, $4, $5, $6, $7, $8) ", "RETURNING id, user_id, created_at, last_seen_at, expires_at, absolute_expires_at, ip, user_agent"),
        )
        .bind(new_id())
        .bind(s.user_id)
        .bind(s.token_hash)
        .bind(now)
        .bind(now + s.idle)
        .bind(now + s.absolute)
        .bind(s.ip)
        .bind(s.user_agent)
        .fetch_one(meta)
        .await,
    )?;
    Ok(row_session(&row))
}

/// 凭摘要找到的有效会话，顺带带出这个人的资料和角色。
#[derive(Debug, Clone)]
pub struct LoadedSession {
    pub session: Session,
    pub user_name: String,
    pub user_email: Option<String>,
    /// 账号被停用 = false
    pub active: bool,
    /// None = 已登录但不是这个空间的成员
    pub role: Option<Role>,
}

/// 没撤销、没过期（闲置与绝对期限都看）、账号没删，才算有效。
pub async fn load_session(
    meta: &PgPool,
    workspace_id: Uuid,
    token_hash: &str,
) -> Result<Option<LoadedSession>, AppError> {
    let row = sqlx::query(
        concat!("SELECT s.id, s.user_id, s.created_at, s.last_seen_at, s.expires_at, s.absolute_expires_at, ", "s.ip, s.user_agent, u.name, u.email, u.status, m.role ", "FROM mt_meta.session s ", "JOIN mt_meta.app_user u ON u.id = s.user_id ", "LEFT JOIN mt_meta.workspace_member m ON m.user_id = s.user_id AND m.workspace_id = $2 ", "WHERE s.token_hash = $1 AND s.revoked_at IS NULL ", "AND s.expires_at > now() AND s.absolute_expires_at > now() AND u.deleted_at IS NULL"),
    )
    .bind(token_hash)
    .bind(workspace_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.map(|r| {
        let status: String = r.get("status");
        LoadedSession {
            session: row_session(&r),
            user_name: r.get("name"),
            user_email: r.get("email"),
            active: status != "disabled",
            role: role_col(&r),
        }
    }))
}

/// 用了一下：`last_seen_at` 与闲置期限往后推。
pub async fn touch_session(meta: &PgPool, id: Uuid, idle: Duration) -> Result<(), AppError> {
    let now = Utc::now();
    sqlx::query(concat!(
        "UPDATE mt_meta.session SET last_seen_at = $2, expires_at = $3 ",
        "WHERE id = $1 AND revoked_at IS NULL"
    ))
    .bind(id)
    .bind(now)
    .bind(now + idle)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 撤销一条自己的会话；不是他的或已经没了 → false。
pub async fn revoke_session(meta: &PgPool, id: Uuid, user_id: Uuid) -> Result<bool, AppError> {
    let done = sqlx::query(concat!(
        "UPDATE mt_meta.session SET revoked_at = now() ",
        "WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL"
    ))
    .bind(id)
    .bind(user_id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}

/// 撤销某人除 `keep` 之外的全部会话（改密码后留当前这个；`None` = 全撤：停用账号）。
pub async fn revoke_sessions_except(
    meta: &PgPool,
    user_id: Uuid,
    keep: Option<Uuid>,
) -> Result<u64, AppError> {
    let done = sqlx::query(concat!(
        "UPDATE mt_meta.session SET revoked_at = now() ",
        "WHERE user_id = $1 AND revoked_at IS NULL AND ($2::uuid IS NULL OR id <> $2)"
    ))
    .bind(user_id)
    .bind(keep)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected())
}

/// 某人还有效的会话，新的在前。
pub async fn list_sessions(meta: &PgPool, user_id: Uuid) -> Result<Vec<Session>, AppError> {
    let rows = sqlx::query(
        concat!("SELECT id, user_id, created_at, last_seen_at, expires_at, absolute_expires_at, ip, user_agent ", "FROM mt_meta.session ", "WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now() AND absolute_expires_at > now() ", "ORDER BY created_at DESC, id"),
    )
    .bind(user_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(row_session).collect())
}

// ── 个人令牌 ──

#[derive(Debug, Clone)]
pub struct ApiToken {
    pub id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
}

/// 令牌的列都起 `t_` 前缀的别名：带出用户列（name、email…）的那张查询要区分开。
const TOKEN_COLS_T: &str = concat!(
    "t.id AS t_id, t.name AS t_name, t.scopes AS t_scopes, t.created_at AS t_created_at, ",
    "t.last_used_at AS t_last_used_at, t.expires_at AS t_expires_at"
);

fn row_token(r: &PgRow) -> ApiToken {
    ApiToken {
        id: r.get("id"),
        name: r.get("name"),
        scopes: r.get("scopes"),
        created_at: r.get("created_at"),
        last_used_at: r.get("last_used_at"),
        expires_at: r.get("expires_at"),
    }
}

fn row_token_t(r: &PgRow) -> ApiToken {
    ApiToken {
        id: r.get("t_id"),
        name: r.get("t_name"),
        scopes: r.get("t_scopes"),
        created_at: r.get("t_created_at"),
        last_used_at: r.get("t_last_used_at"),
        expires_at: r.get("t_expires_at"),
    }
}

pub struct NewApiToken {
    pub user_id: Uuid,
    pub name: String,
    pub token_hash: String,
    pub scopes: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

pub async fn create_token(meta: &PgPool, t: NewApiToken) -> Result<ApiToken, AppError> {
    let row = duplicate(
        "name",
        "令牌重复（不可能，重试即可）",
        sqlx::query(concat!(
            "INSERT INTO mt_meta.api_token (id, user_id, name, token_hash, scopes, expires_at) ",
            "VALUES ($1, $2, $3, $4, $5, $6) ",
            "RETURNING id, name, scopes, created_at, last_used_at, expires_at"
        ))
        .bind(new_id())
        .bind(t.user_id)
        .bind(t.name)
        .bind(t.token_hash)
        .bind(t.scopes)
        .bind(t.expires_at)
        .fetch_one(meta)
        .await,
    )?;
    Ok(row_token(&row))
}

pub async fn list_tokens(meta: &PgPool, user_id: Uuid) -> Result<Vec<ApiToken>, AppError> {
    let rows = sqlx::query(concat!(
        "SELECT id, name, scopes, created_at, last_used_at, expires_at FROM mt_meta.api_token ",
        "WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now() ",
        "ORDER BY created_at DESC, id"
    ))
    .bind(user_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(row_token).collect())
}

/// 凭摘要找到的有效令牌，带出这个人的资料和角色。
#[derive(Debug, Clone)]
pub struct LoadedToken {
    pub token: ApiToken,
    pub user_id: Uuid,
    pub user_name: String,
    pub user_email: Option<String>,
    /// 账号被停用 = false
    pub active: bool,
    /// None = 有账号但不是这个空间的成员
    pub role: Option<Role>,
}

pub async fn load_token(
    meta: &PgPool,
    workspace_id: Uuid,
    token_hash: &str,
) -> Result<Option<LoadedToken>, AppError> {
    let sql = format!("SELECT {TOKEN_COLS_T}, t.user_id, u.name, u.email, u.status, m.role ")
        + concat!(
            "FROM mt_meta.api_token t ",
            "JOIN mt_meta.app_user u ON u.id = t.user_id ",
            "LEFT JOIN mt_meta.workspace_member m ON m.user_id = t.user_id AND m.workspace_id = $2 ",
            "WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND t.expires_at > now() ",
            "AND u.deleted_at IS NULL"
        );
    let row = sqlx::query(&sql)
        .bind(token_hash)
        .bind(workspace_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(row.map(|r| {
        let status: String = r.get("status");
        LoadedToken {
            token: row_token_t(&r),
            user_id: r.get("user_id"),
            user_name: r.get("name"),
            user_email: r.get("email"),
            active: status != "disabled",
            role: role_col(&r),
        }
    }))
}

/// 用了一下（最多 5 分钟记一次，免得每个请求都写库）。
pub async fn touch_token(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query(concat!(
        "UPDATE mt_meta.api_token SET last_used_at = now() ",
        "WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')"
    ))
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub async fn revoke_token(meta: &PgPool, id: Uuid, user_id: Uuid) -> Result<bool, AppError> {
    let done = sqlx::query(concat!(
        "UPDATE mt_meta.api_token SET revoked_at = now() ",
        "WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL"
    ))
    .bind(id)
    .bind(user_id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}
