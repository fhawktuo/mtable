//! 成员与邀请的接口（合同 docs/API-M4.md §2）。门在 lib.rs 里分组：
//! 成员列表是 viewer；改角色、邀请的增 / 列 / 换 / 撤是 admin；移除成员本人也能调（= 退出空间）；
//! 链接信息与接受邀请是公开的。
//!
//! 「谁能动谁」在这里判：admin 只能动 admin 及以下，owner 才能动 owner、才能把人提成 owner；
//! 最后一个 owner 不能降级、不能移出。判角色一律用 [Identity::effective_role]（令牌最多按 editor）。

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::role::Role;
use mt_db::DEFAULT_WORKSPACE_ID;
use mt_db::members::{self, Accepted, NewInvite, Removal, RoleChange, Who};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::{check_email, check_name, check_password, me_of, start_session, with_cookie};
use crate::error::ApiError;
use crate::extract::{Body, Id, OptBody};
use crate::identity::{ClientIp, Ident, MaybeIdent, Via, external_origin};
use crate::state::AppState;

// ── 成员 ──

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberOut {
    pub user_id: Uuid,
    pub name: String,
    /// 只有 admin / owner 看得到，其它角色是 null
    pub email: Option<String>,
    pub role: Role,
    pub joined_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct MembersOut {
    pub members: Vec<MemberOut>,
}

fn member_out(m: members::MemberRow, see_email: bool) -> MemberOut {
    MemberOut {
        user_id: m.user_id,
        name: m.name,
        email: m.email.filter(|_| see_email),
        role: m.role,
        joined_at: m.joined_at,
    }
}

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
) -> Result<Json<MembersOut>, ApiError> {
    let see_email = ident.effective_role().is_some_and(|r| r >= Role::Admin);
    let rows = members::member_list(&st.pools.meta, DEFAULT_WORKSPACE_ID).await?;
    Ok(Json(MembersOut {
        members: rows.into_iter().map(|m| member_out(m, see_email)).collect(),
    }))
}

#[derive(Deserialize)]
pub struct RoleIn {
    pub role: Role,
}

pub async fn set_role(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(user_id): Id,
    Body(body): Body<RoleIn>,
) -> Result<Json<MemberOut>, ApiError> {
    let me = ident.effective_role();
    let target = members::member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, user_id)
        .await?
        .ok_or_else(not_member)?;
    // admin 只能动 admin 及以下；把人提成 owner 也只有 owner 能做
    if (target.role == Role::Owner || body.role == Role::Owner) && me != Some(Role::Owner) {
        return Err(ApiError(AppError::new(
            ErrorCode::AdminRequired,
            "只有所有者能管理所有者",
        )));
    }
    match members::set_member_role(&st.pools.meta, DEFAULT_WORKSPACE_ID, user_id, body.role).await?
    {
        RoleChange::NotMember => return Err(ApiError(not_member())),
        RoleChange::LastOwner => return Err(ApiError(last_owner())),
        RoleChange::Done => {}
    }
    let row = members::member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, user_id)
        .await?
        .ok_or_else(not_member)?;
    Ok(Json(member_out(row, true)))
}

/// 移出空间；路径里是自己 = 自己退出（任何角色都行）。
pub async fn remove(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(user_id): Id,
) -> Result<StatusCode, ApiError> {
    let me = ident.effective_role();
    if user_id != ident.user_id {
        let Some(me) = me.filter(|r| *r >= Role::Admin) else {
            return Err(ApiError(AppError::new(
                ErrorCode::Forbidden,
                format!("需要{}权限", Role::Admin.label()),
            )));
        };
        let target = members::member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, user_id)
            .await?
            .ok_or_else(not_member)?;
        if target.role == Role::Owner && me < Role::Owner {
            return Err(ApiError(AppError::new(
                ErrorCode::AdminRequired,
                "只有所有者能管理所有者",
            )));
        }
    }
    match members::remove_member(&st.pools.meta, DEFAULT_WORKSPACE_ID, user_id).await? {
        Removal::NotMember => Err(ApiError(not_member())),
        Removal::LastOwner => Err(ApiError(last_owner())),
        Removal::Done => Ok(StatusCode::NO_CONTENT),
    }
}

fn not_member() -> AppError {
    AppError::new(ErrorCode::ResourceNotFound, "这个人不是空间成员")
}

fn last_owner() -> AppError {
    AppError::new(ErrorCode::LastOwner, "空间至少要留一个所有者")
}

// ── 邀请 ──

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteOut {
    pub id: Uuid,
    pub role: Role,
    pub email: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// 只在创建和 rotate 时出现（库里只存摘要，列不出来）
    pub url: Option<String>,
}

#[derive(Serialize)]
pub struct InvitesOut {
    pub items: Vec<InviteOut>,
}

fn invite_out(i: members::Invite, url: Option<String>) -> InviteOut {
    InviteOut {
        id: i.id,
        role: i.role,
        email: i.email,
        created_at: i.created_at,
        expires_at: i.expires_at,
        accepted_at: i.accepted_at,
        revoked_at: i.revoked_at,
        url,
    }
}

/// 链接：`<对外的来源>/invite/<令牌>`。取不到对外来源（直连、没有 Host）就只给路径，前端自己补。
fn invite_url(headers: &HeaderMap, raw: &str) -> String {
    format!(
        "{}/invite/{raw}",
        external_origin(headers).unwrap_or_default()
    )
}

pub async fn list_invites(
    State(st): State<AppState>,
    Ident(_ident): Ident,
) -> Result<Json<InvitesOut>, ApiError> {
    let rows = members::list_invites(&st.pools.meta, DEFAULT_WORKSPACE_ID).await?;
    Ok(Json(InvitesOut {
        items: rows.into_iter().map(|i| invite_out(i, None)).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteIn {
    pub role: Role,
    /// 可选：填了，接受的人必须是这个邮箱
    pub email: Option<String>,
    /// 1–30 天，默认 7
    pub expires_in_days: Option<i32>,
}

pub async fn create_invite(
    State(st): State<AppState>,
    Ident(ident): Ident,
    headers: HeaderMap,
    Body(body): Body<InviteIn>,
) -> Result<Response, ApiError> {
    if body.role == Role::Owner && ident.effective_role() != Some(Role::Owner) {
        return Err(ApiError(AppError::new(
            ErrorCode::AdminRequired,
            "只有所有者能邀请所有者",
        )));
    }
    let email = match body.email.as_deref().map(str::trim) {
        Some(e) if !e.is_empty() => {
            check_email(e)?;
            Some(mt_db::normalize_email(e))
        }
        _ => None,
    };
    let days = body.expires_in_days.unwrap_or(7);
    if !(1..=30).contains(&days) {
        return Err(ApiError(invalid("expiresInDays", "有效期要 1–30 天")));
    }
    let raw = mt_auth::random_token()?;
    let invite = members::create_invite(
        &st.pools.meta,
        NewInvite {
            workspace_id: DEFAULT_WORKSPACE_ID,
            role: body.role,
            email,
            token_hash: &mt_auth::token_hash(&raw),
            created_by: ident.user_id,
            valid_for: Duration::days(days as i64),
        },
    )
    .await?;
    let out = invite_out(invite, Some(invite_url(&headers, &raw)));
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

pub async fn rotate_invite(
    State(st): State<AppState>,
    Ident(ident): Ident,
    headers: HeaderMap,
    Id(id): Id,
) -> Result<Json<InviteOut>, ApiError> {
    let old = members::invite_by_id(&st.pools.meta, DEFAULT_WORKSPACE_ID, id)
        .await?
        .ok_or_else(invite_gone)?;
    if old.role == Role::Owner && ident.effective_role() != Some(Role::Owner) {
        return Err(ApiError(AppError::new(
            ErrorCode::AdminRequired,
            "只有所有者能管理所有者",
        )));
    }
    // 新链接按原来的天数重新算
    let days = (old.expires_at - old.created_at).num_days().clamp(1, 30);
    let raw = mt_auth::random_token()?;
    let invite = members::rotate_invite(
        &st.pools.meta,
        DEFAULT_WORKSPACE_ID,
        id,
        &mt_auth::token_hash(&raw),
        Duration::days(days),
    )
    .await?
    .ok_or_else(invite_gone)?;
    Ok(Json(invite_out(invite, Some(invite_url(&headers, &raw)))))
}

pub async fn revoke_invite(State(st): State<AppState>, Id(id): Id) -> Result<StatusCode, ApiError> {
    match members::revoke_invite(&st.pools.meta, DEFAULT_WORKSPACE_ID, id).await? {
        Some(_) => Ok(StatusCode::NO_CONTENT),
        None => Err(ApiError(invite_gone())),
    }
}

fn invite_gone() -> AppError {
    mt_db::error::not_found("邀请")
}

// ── 公开：链接信息、接受邀请 ──

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteInfoOut {
    pub workspace_name: String,
    pub role: Role,
    pub email: Option<String>,
    pub expires_at: DateTime<Utc>,
}

/// 链接不存在 / 过期 / 撤销 / 用过，四种不区分。
fn unavailable() -> AppError {
    AppError::new(
        ErrorCode::InviteUnavailable,
        "这条邀请链接不存在、已过期或已经用过",
    )
}

pub async fn invite_info(
    State(st): State<AppState>,
    Path(token): Path<String>,
) -> Result<Json<InviteInfoOut>, ApiError> {
    let hash = mt_auth::token_hash(&token);
    let invite = members::invite_by_token(&st.pools.meta, &hash)
        .await?
        .ok_or_else(unavailable)?;
    let ws = mt_db::auth::workspace_by_id(&st.pools.meta, invite.workspace_id)
        .await?
        .ok_or_else(unavailable)?;
    Ok(Json(InviteInfoOut {
        workspace_name: ws.name,
        role: invite.role,
        email: invite.email,
        expires_at: invite.expires_at,
    }))
}

#[derive(Deserialize)]
pub struct AcceptIn {
    pub name: String,
    pub email: String,
    pub password: String,
}

enum Plan {
    /// 新建账号再加入
    New {
        name: String,
        email: String,
        password: String,
    },
    /// 已登录的账号加入
    Join(Uuid),
}

pub async fn accept_invite(
    State(st): State<AppState>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    MaybeIdent(maybe): MaybeIdent,
    Path(token): Path<String>,
    OptBody(body): OptBody<AcceptIn>,
) -> Result<Response, ApiError> {
    let hash = mt_auth::token_hash(&token);
    let invite = members::invite_by_token(&st.pools.meta, &hash)
        .await?
        .ok_or_else(unavailable)?;
    // 链接是给浏览器用的：只有 Cookie 会话算「已登录」
    let session = maybe.filter(|i| matches!(i.via, Via::Session { .. }));
    let plan = match body {
        Some(b) => {
            check_email(&b.email)?;
            check_name(&b.name)?;
            check_password("password", &b.password)?;
            Plan::New {
                name: b.name.trim().to_string(),
                email: mt_db::normalize_email(&b.email),
                password: b.password,
            }
        }
        None => Plan::Join(session.as_ref().map(|i| i.user_id).ok_or_else(|| {
            AppError::new(
                ErrorCode::AuthenticationRequired,
                "请先登录，或者填写资料新建账号",
            )
        })?),
    };
    // 限定了邮箱的邀请：接受的人必须是这个邮箱
    if let Some(want) = invite.email.as_deref() {
        let mine = match (&plan, session.as_ref()) {
            (Plan::New { email, .. }, _) => Some(email.as_str()),
            (Plan::Join(_), Some(i)) => i.email.as_deref(),
            (Plan::Join(_), None) => None,
        };
        if mine != Some(want) {
            return Err(ApiError(invalid("email", "这条邀请是发给另一个邮箱的")));
        }
    }
    let accepted = match &plan {
        Plan::Join(user_id) => {
            members::accept_invite(&st.pools.meta, &hash, Who::Existing { user_id: *user_id }).await
        }
        Plan::New {
            name,
            email,
            password,
        } => {
            let password_hash = mt_auth::hash_password(password)?;
            members::accept_invite(
                &st.pools.meta,
                &hash,
                Who::New {
                    name,
                    email,
                    password_hash: &password_hash,
                },
            )
            .await
        }
    }
    .map_err(|e| {
        if e.code == ErrorCode::DuplicateValue {
            AppError::new(ErrorCode::AccountExists, "这个邮箱已有账号，登录后自动加入")
        } else {
            e
        }
    })?;
    let (user_id, created) = match accepted {
        Some(Accepted::Joined { user_id, created }) => (user_id, created),
        Some(Accepted::AlreadyMember { user_id }) => (user_id, false),
        None => return Err(ApiError(unavailable())),
    };
    // 新建的账号还没有会话：给他发一个
    if created {
        let (raw, session) = start_session(&st, &headers, ip, user_id).await?;
        let me = me_of(&st, user_id, Via::Session { id: session.id }).await?;
        return Ok(with_cookie(
            StatusCode::CREATED,
            &headers,
            &raw,
            Json(me).into_response(),
        ));
    }
    let via = session
        .map(|i| i.via)
        .unwrap_or(Via::Session { id: Uuid::nil() });
    let me = me_of(&st, user_id, via).await?;
    Ok(Json(me).into_response())
}
