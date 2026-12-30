//! 成员与邀请（合同 docs/API-M4.md §2）。全部用运行时查询（原因见 dashboards.rs）。
//!
//! 角色挂在空间成员上（空间级）。改角色、移出、接受邀请都在一个事务里做，并先把相关的行锁住：
//! 「最后一个 owner 不能降级 / 移出」「一条链接只能用一次」在并发下也要成立。

use chrono::{DateTime, Duration, Utc};
use mt_core::error::AppError;
use mt_core::new_id;
use mt_core::role::Role;
use sqlx::Row;
use sqlx::postgres::{PgPool, PgRow};
use uuid::Uuid;

use crate::error::db_error;

// ── 成员 ──

/// 成员列表里的一位。
#[derive(Debug, Clone)]
pub struct MemberRow {
    pub user_id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    pub joined_at: DateTime<Utc>,
}

/// 查成员的 SELECT（`$1` = 空间）。要拼进 SQL 串，所以是宏不是常量（concat! 只认字面量）。
macro_rules! member_select {
    () => {
        concat!(
            "SELECT m.user_id, u.name, u.email, m.role, m.created_at AS joined_at",
            " FROM mt_meta.workspace_member m JOIN mt_meta.app_user u ON u.id = m.user_id",
            " WHERE m.workspace_id = $1 AND u.deleted_at IS NULL AND u.status = 'active'"
        )
    };
}

fn role_of(r: &PgRow, col: &str) -> Role {
    Role::parse(&r.get::<String, _>(col)).unwrap_or(Role::Viewer)
}

fn member_of(r: &PgRow) -> MemberRow {
    MemberRow {
        user_id: r.get("user_id"),
        name: r.get("name"),
        email: r.get("email"),
        role: role_of(r, "role"),
        joined_at: r.get("joined_at"),
    }
}

/// 成员选择器只加载需要的姓名，过滤和分页留给数据库。
pub async fn candidates(
    pool: &PgPool,
    workspace_id: Uuid,
    q: &str,
    ids: Option<Vec<Uuid>>,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as(
        "SELECT m.user_id, u.name FROM mt_meta.workspace_member m
         JOIN mt_meta.app_user u ON u.id=m.user_id
         WHERE m.workspace_id=$1 AND u.deleted_at IS NULL AND u.status='active'
           AND strpos(lower(u.name),lower($2))>0 AND ($3::uuid[] IS NULL OR m.user_id=ANY($3))
         ORDER BY m.created_at,m.user_id LIMIT $4 OFFSET $5",
    )
    .bind(workspace_id)
    .bind(q)
    .bind(ids)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

/// 空间里账号正常的全部成员（停用、已删的账号不算），按加入先后。
pub async fn member_list(meta: &PgPool, workspace_id: Uuid) -> Result<Vec<MemberRow>, AppError> {
    let rows = sqlx::query(concat!(
        member_select!(),
        " ORDER BY m.created_at, m.user_id"
    ))
    .bind(workspace_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(member_of).collect())
}

/// 一位成员；不是成员（或账号已停用 / 删除）→ None。
pub async fn member_get(
    meta: &PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<Option<MemberRow>, AppError> {
    let row = sqlx::query(concat!(member_select!(), " AND m.user_id = $2"))
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(row.as_ref().map(member_of))
}

/// 改角色、移出之前：锁住这个空间的全部成员行（到事务结束），并发时「还剩几个 owner」才数得准。
async fn lock_members(
    tx: &mut sqlx::PgConnection,
    workspace_id: Uuid,
) -> Result<Vec<(Uuid, Role)>, AppError> {
    let rows = sqlx::query(concat!(
        "SELECT user_id, role FROM mt_meta.workspace_member",
        " WHERE workspace_id = $1 ORDER BY user_id FOR UPDATE"
    ))
    .bind(workspace_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    Ok(rows
        .iter()
        .map(|r| (r.get("user_id"), role_of(r, "role")))
        .collect())
}

/// 改一个成员的角色。改同一个角色不算错，照常回 [RoleChange::Done]。
pub async fn set_member_role(
    meta: &PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
    role: Role,
) -> Result<RoleChange, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let members = lock_members(&mut tx, workspace_id).await?;
    let Some((_, old)) = members.iter().find(|(u, _)| *u == user_id) else {
        // 事务在这里被丢掉 = 回滚
        return Ok(RoleChange::NotMember);
    };
    if *old == Role::Owner && owners(&members) <= 1 {
        return Ok(RoleChange::LastOwner);
    }
    if *old != role {
        sqlx::query(
            "UPDATE mt_meta.workspace_member SET role = $3 WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(role.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        crate::audit::log(
            &mut tx,
            crate::audit::entry(
                crate::audit::action::ROLE_CHANGE,
                crate::audit::target::MEMBER,
            )
            .of_user(user_id)
            .before(serde_json::json!({ "role": old.as_str() }))
            .after(serde_json::json!({ "role": role.as_str() })),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(RoleChange::Done)
}

/// 把一个人移出空间。不删账号，也不动他建的数据。
pub async fn remove_member(
    meta: &PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<Removal, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let members = lock_members(&mut tx, workspace_id).await?;
    let Some((_, old)) = members.iter().find(|(u, _)| *u == user_id) else {
        return Ok(Removal::NotMember);
    };
    if *old == Role::Owner && owners(&members) <= 1 {
        return Ok(Removal::LastOwner);
    }
    sqlx::query("DELETE FROM mt_meta.workspace_member WHERE workspace_id = $1 AND user_id = $2")
        .bind(workspace_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    // 移出与本人退出使用同一条路径。离开空间即取消订阅，再加入也不自动恢复。
    sqlx::query(
        "DELETE FROM mt_meta.record_watch w
         USING mt_meta.table_def t, mt_meta.base b
         WHERE w.user_id = $2 AND w.table_id = t.id AND t.base_id = b.id AND b.workspace_id = $1",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::REVOKE, crate::audit::target::MEMBER)
            .of_user(user_id)
            .before(serde_json::json!({ "role": old.as_str() })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Removal::Done)
}

fn owners(members: &[(Uuid, Role)]) -> usize {
    members.iter().filter(|(_, r)| *r == Role::Owner).count()
}

/// [set_member_role] 的结果。
#[derive(Debug, PartialEq, Eq)]
pub enum RoleChange {
    Done,
    /// 这个人不是空间成员
    NotMember,
    /// 他是最后一个 owner，不能降级
    LastOwner,
}

/// [remove_member] 的结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    Done,
    /// 这个人不是空间成员
    NotMember,
    /// 他是最后一个 owner，不能移出
    LastOwner,
}

// ── 邀请 ──

/// 一条邀请链接。库里只有令牌的摘要，明文只在创建 / rotate 时出现一次。
#[derive(Debug, Clone)]
pub struct Invite {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub role: Role,
    /// 限定的邮箱；None = 谁拿到链接都能用
    pub email: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub accepted_by: Option<Uuid>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub rotated_at: Option<DateTime<Utc>>,
}

impl Invite {
    /// 还能用来加入：没被用过、没撤销、没过期。
    pub fn is_usable(&self) -> bool {
        self.accepted_at.is_none() && self.revoked_at.is_none() && self.expires_at > Utc::now()
    }
}

macro_rules! invite_cols {
    () => {
        "id, workspace_id, role, email, created_by, created_at, expires_at, accepted_at, accepted_by, revoked_at, rotated_at"
    };
}

/// 还能用的邀请满足的条件。
macro_rules! usable {
    () => {
        "accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()"
    };
}

fn row_invite(r: &PgRow) -> Invite {
    Invite {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        role: role_of(r, "role"),
        email: r.get("email"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        expires_at: r.get("expires_at"),
        accepted_at: r.get("accepted_at"),
        accepted_by: r.get("accepted_by"),
        revoked_at: r.get("revoked_at"),
        rotated_at: r.get("rotated_at"),
    }
}

pub struct NewInvite<'a> {
    pub workspace_id: Uuid,
    pub role: Role,
    pub email: Option<String>,
    pub token_hash: &'a str,
    pub created_by: Uuid,
    pub valid_for: Duration,
}

pub async fn create_invite(meta: &PgPool, n: NewInvite<'_>) -> Result<Invite, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = crate::error::duplicate(
        "token",
        "链接重复（不可能，重试即可）",
        sqlx::query(concat!(
            "INSERT INTO mt_meta.invite",
            " (id, workspace_id, role, email, token_hash, created_by, expires_at)",
            " VALUES ($1, $2, $3, $4, $5, $6, now() + $7)",
            " RETURNING ",
            invite_cols!(),
        ))
        .bind(new_id())
        .bind(n.workspace_id)
        .bind(n.role.as_str())
        .bind(n.email)
        .bind(n.token_hash)
        .bind(n.created_by)
        .bind(n.valid_for)
        .fetch_one(&mut *tx)
        .await,
    )?;
    let invite = row_invite(&row);
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::GRANT, crate::audit::target::MEMBER)
            .of(Some(invite.id))
            .named(
                invite
                    .email
                    .clone()
                    .unwrap_or_else(|| "（不限邮箱）".to_string()),
            )
            .after(serde_json::json!({ "role": invite.role.as_str(), "email": invite.email })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(invite)
}

/// 还能用的邀请，新的在前。
pub async fn list_invites(meta: &PgPool, workspace_id: Uuid) -> Result<Vec<Invite>, AppError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        invite_cols!(),
        " FROM mt_meta.invite",
        " WHERE workspace_id = $1 AND ",
        usable!(),
        " ORDER BY created_at DESC, id"
    ))
    .bind(workspace_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(row_invite).collect())
}

pub async fn invite_by_id(
    meta: &PgPool,
    workspace_id: Uuid,
    id: Uuid,
) -> Result<Option<Invite>, AppError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        invite_cols!(),
        " FROM mt_meta.invite WHERE id = $1 AND workspace_id = $2"
    ))
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.as_ref().map(row_invite))
}

/// 凭令牌明文的摘要找到还能用的那条邀请。
pub async fn invite_by_token(meta: &PgPool, token_hash: &str) -> Result<Option<Invite>, AppError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        invite_cols!(),
        " FROM mt_meta.invite WHERE token_hash = $1 AND ",
        usable!()
    ))
    .bind(token_hash)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.as_ref().map(row_invite))
}

/// 换一条新链接（新令牌的摘要、新的过期时间），旧的立即作废。
/// 没有这条邀请、或者它已经被用过 / 撤销 → None。
pub async fn rotate_invite(
    meta: &PgPool,
    workspace_id: Uuid,
    id: Uuid,
    token_hash: &str,
    valid_for: Duration,
) -> Result<Option<Invite>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = crate::error::duplicate(
        "token",
        "链接重复（不可能，重试即可）",
        sqlx::query(concat!(
            "UPDATE mt_meta.invite",
            " SET token_hash = $3, expires_at = now() + $4, rotated_at = now()",
            " WHERE id = $1 AND workspace_id = $2 AND accepted_at IS NULL AND revoked_at IS NULL",
            " RETURNING ",
            invite_cols!(),
        ))
        .bind(id)
        .bind(workspace_id)
        .bind(token_hash)
        .bind(valid_for)
        .fetch_optional(&mut *tx)
        .await,
    )?;
    if let Some(r) = &row {
        let invite = row_invite(r);
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::GRANT, crate::audit::target::MEMBER)
                .of(Some(invite.id))
                .named(invite.email.clone().unwrap_or_else(|| "（不限邮箱）".to_string()))
                .after(serde_json::json!({ "role": invite.role.as_str(), "email": invite.email, "rotated": true })),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(row.as_ref().map(row_invite))
}

/// 撤销邀请（已经撤销过的再撤销一次也无妨）。没有这条 → None。
pub async fn revoke_invite(
    meta: &PgPool,
    workspace_id: Uuid,
    id: Uuid,
) -> Result<Option<Invite>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = sqlx::query(concat!(
        "UPDATE mt_meta.invite SET revoked_at = COALESCE(revoked_at, now())",
        " WHERE id = $1 AND workspace_id = $2 RETURNING ",
        invite_cols!(),
    ))
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(r) = &row {
        let invite = row_invite(r);
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::REVOKE, crate::audit::target::MEMBER)
                .of(Some(invite.id))
                .named(invite.email.clone().unwrap_or_else(|| "（不限邮箱）".to_string()))
                .after(serde_json::json!({ "role": invite.role.as_str(), "email": invite.email, "revoked": true })),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(row.as_ref().map(row_invite))
}

/// 谁在接受邀请。
pub enum Who<'a> {
    /// 已登录的账号加入（库里已有这个账号）
    Existing { user_id: Uuid },
    /// 新建一个账号再加入
    New {
        name: &'a str,
        email: &'a str,
        password_hash: &'a str,
    },
}

/// [accept_invite] 的结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Accepted {
    Joined {
        user_id: Uuid,
        /// 账号是不是这次新建的
        created: bool,
    },
    /// 这个人已经是成员：什么都不改，角色保持现状
    AlreadyMember { user_id: Uuid },
}

/// 用一条链接加入空间。链接不可用（不存在 / 过期 / 撤销 / 用过）→ None；
/// 新建账号时邮箱已被占用 → [ErrorCode::DuplicateValue]。
///
/// 整个过程在一个事务里，先锁住邀请这一行：同一条链接被两个人同时打开，也只有一个能加入。
pub async fn accept_invite(
    meta: &PgPool,
    token_hash: &str,
    who: Who<'_>,
) -> Result<Option<Accepted>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = sqlx::query(concat!(
        "SELECT ",
        invite_cols!(),
        " FROM mt_meta.invite WHERE token_hash = $1 FOR UPDATE"
    ))
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(invite) = row.as_ref().map(row_invite).filter(|i| i.is_usable()) else {
        return Ok(None);
    };
    let (user_id, created) = match who {
        Who::Existing { user_id } => {
            let member: Option<(Uuid,)> = sqlx::query_as(
                "SELECT user_id FROM mt_meta.workspace_member WHERE workspace_id = $1 AND user_id = $2",
            )
            .bind(invite.workspace_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
            if member.is_some() {
                return Ok(Some(Accepted::AlreadyMember { user_id }));
            }
            (user_id, false)
        }
        Who::New {
            name,
            email,
            password_hash,
        } => {
            let id = new_id();
            let inserted = sqlx::query(concat!(
                "INSERT INTO mt_meta.app_user",
                " (id, email, name, password_hash, status, created_at, updated_at)",
                " VALUES ($1, $2, $3, $4, 'active', now(), now())"
            ))
            .bind(id)
            .bind(email)
            .bind(name)
            .bind(password_hash)
            .execute(&mut *tx)
            .await
            .map_err(db_error);
            // 邮箱已被占用时这里是 23505 → DUPLICATE_VALUE（事务已经坏了，直接报出去，
            // 由调用方翻译成「这个邮箱已有账号」）
            match inserted {
                Ok(_) => (id, true),
                Err(e) => return Err(e),
            }
        }
    };
    sqlx::query(concat!(
        "INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role, created_at)",
        " VALUES ($1, $2, $3, now())"
    ))
    .bind(invite.workspace_id)
    .bind(user_id)
    .bind(invite.role.as_str())
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query("UPDATE mt_meta.invite SET accepted_at = now(), accepted_by = $2 WHERE id = $1")
        .bind(invite.id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Some(Accepted::Joined { user_id, created }))
}
