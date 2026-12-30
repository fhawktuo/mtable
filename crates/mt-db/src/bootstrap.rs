//! 启动引导：保证「默认空间 + 本地用户 + owner 成员」存在。
//!
//! M1 是单用户模式：没有登录，所有读写都算在这一个账号头上。M4 接上登录后，
//! 这里只负责留下空间，账号改由会话提供——所以 Actor 从第一天就是一个显式参数，
//! 而不是埋在各处写死。
//!
//! 主键是固定常量而不是随机值：引导必须幂等，换一个 UUID 再插一次就会多出一行。

use mt_core::error::AppError;
use mt_core::history::ActorKind;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::db_error;

pub const DEFAULT_WORKSPACE_ID: Uuid = Uuid::from_u128(0x0193_6d6d_7a11_7000_8000_0000_0000_0001);
pub const DEFAULT_USER_ID: Uuid = Uuid::from_u128(0x0193_6d6d_7a11_7000_8000_0000_0000_0002);

/// 一次操作「以谁的身份」做。记录的 createdBy / updated_by 都取自这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actor {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// 这个人是以什么身份在写：登录用户、公开表单的提交者、自动化。
    /// 它进变更历史和事件流（`actor.kind`）；自动化写入的事件不会再触发自动化。
    pub kind: ActorKind,
}

impl Actor {
    /// 同一个人、换一种身份。
    pub fn as_kind(self, kind: ActorKind) -> Self {
        Self { kind, ..self }
    }
}

pub const DEFAULT_ACTOR: Actor = Actor {
    workspace_id: DEFAULT_WORKSPACE_ID,
    user_id: DEFAULT_USER_ID,
    kind: ActorKind::User,
};

/// 建默认空间、本地用户、owner 成员三行；已存在则什么都不做。返回这后的固定身份。
pub async fn ensure_default_workspace(meta: &PgPool) -> Result<Actor, AppError> {
    sqlx::query!(
        "INSERT INTO mt_meta.workspace (id, name, slug) VALUES ($1, '我的空间', 'default')
         ON CONFLICT (slug) DO NOTHING",
        DEFAULT_WORKSPACE_ID
    )
    .execute(meta)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "INSERT INTO mt_meta.app_user (id, name) VALUES ($1, 'owner') ON CONFLICT (id) DO NOTHING",
        DEFAULT_USER_ID
    )
    .execute(meta)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'owner')
         ON CONFLICT (workspace_id, user_id) DO NOTHING",
        DEFAULT_WORKSPACE_ID,
        DEFAULT_USER_ID
    )
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(DEFAULT_ACTOR)
}
