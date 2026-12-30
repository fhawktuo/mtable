//! 仅供上层 crate 的测试用（feature = "testing"）：把账号相关的表收拾成已知状态、直接造账号。
//!
//! 只在测试里用：它绕过接口直接写库，删数据不手软。

use mt_core::error::AppError;
use sqlx::PgPool;
use uuid::Uuid;

use crate::bootstrap::{DEFAULT_USER_ID, DEFAULT_WORKSPACE_ID};
use crate::error::db_error;

/// 把账号相关表收拾成「刚装好」：默认用户没设邮箱密码、没有别的成员、没有会话 / 令牌 / 邀请。
pub async fn reset_auth_for_tests(meta: &PgPool) -> Result<(), AppError> {
    for sql in [
        "DELETE FROM mt_meta.api_token",
        "DELETE FROM mt_meta.session",
        "DELETE FROM mt_meta.invite",
        // 评论 / 关注 / 通知引用着账号：别的账号要删，先把这些清掉
        "DELETE FROM mt_meta.comment_reaction",
        "DELETE FROM mt_meta.record_comment",
        "DELETE FROM mt_meta.record_watch",
        // 行列权限按角色生效，不清会漏到别的用例的 editor / viewer 身份上（例如回收站恢复被判为需要完整数据权限）
        "DELETE FROM mt_meta.table_policy",
    ] {
        sqlx::query(sql).execute(meta).await.map_err(db_error)?;
    }
    // 引用 app_user 的表都要先清（外键是 NO ACTION，留着就删不掉账号）：
    // 任务记着 requested_by、附件记着 created_by、MCP key 记着 user_id
    for sql in [
        "DELETE FROM mt_meta.mcp_token WHERE user_id <> $2",
        "DELETE FROM mt_meta.job WHERE requested_by <> $2",
        "DELETE FROM mt_meta.file WHERE created_by <> $2",
    ] {
        sqlx::query(sql)
            .bind(DEFAULT_WORKSPACE_ID)
            .bind(DEFAULT_USER_ID)
            .execute(meta)
            .await
            .map_err(db_error)?;
    }
    for sql in [
        "DELETE FROM mt_meta.workspace_member WHERE workspace_id = $1 AND user_id <> $2",
        "DELETE FROM mt_meta.notification WHERE user_id <> $2",
        "DELETE FROM mt_meta.app_user WHERE id <> $2",
    ] {
        sqlx::query(sql)
            .bind(DEFAULT_WORKSPACE_ID)
            .bind(DEFAULT_USER_ID)
            .execute(meta)
            .await
            .map_err(db_error)?;
    }
    sqlx::query(concat!(
        "UPDATE mt_meta.app_user SET email = NULL, name = 'owner', password_hash = NULL,",
        " status = 'active', updated_at = now() WHERE id = $1"
    ))
    .bind(DEFAULT_USER_ID)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 测试里造的一个账号。`role` 为 None：账号在，但不是默认空间的成员。
pub struct TestUser<'a> {
    pub email: &'a str,
    pub name: &'a str,
    pub password: Option<&'a str>,
    pub role: Option<&'a str>,
}

/// 在默认空间里直接插一个账号（密码照常哈希），返回 user id。
pub async fn add_user_for_tests(meta: &PgPool, u: TestUser<'_>) -> Result<Uuid, AppError> {
    let hash = match u.password {
        Some(p) => Some(mt_auth::hash_password(p)?),
        None => None,
    };
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO mt_meta.app_user (id, email, name, password_hash, status, created_at, updated_at) VALUES (gen_random_uuid(), $1, $2, $3, 'active', now(), now()) RETURNING id",
    )
    .bind(u.email)
    .bind(u.name)
    .bind(hash)
    .fetch_one(meta)
    .await
    .map_err(db_error)?;
    if let Some(role) = u.role {
        sqlx::query(
            "INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role, created_at) VALUES ($1, $2, $3, now())",
        )
        .bind(DEFAULT_WORKSPACE_ID)
        .bind(id)
        .bind(role)
        .execute(meta)
        .await
        .map_err(db_error)?;
    }
    Ok(id)
}

/// 把一个导出 / 导入任务的结果文件到期时间改到昨天（测清理：worker 该删文件、行留着）。
pub async fn expire_job_file_for_tests(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.job SET expires_at = now() - interval '1 day', file_deleted_at = NULL WHERE id = $1",
    )
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 把一条软删的东西往回拨几天（回收站到期清理用）。
pub async fn age_trash_for_tests(
    pools: &crate::Pools,
    kind: mt_core::trash::TrashKind,
    id: Uuid,
    days: i64,
) {
    let table = match kind {
        mt_core::trash::TrashKind::Record => "mt_data.record",
        mt_core::trash::TrashKind::Field => "mt_meta.field",
        mt_core::trash::TrashKind::View => "mt_meta.view_def",
        mt_core::trash::TrashKind::Table => "mt_meta.table_def",
        mt_core::trash::TrashKind::Base => "mt_meta.base",
    };
    // make_interval 的 days 是 integer，绑成小数会报「函数不存在」
    let n = sqlx::query(&format!(
        "UPDATE {table} SET deleted_at = deleted_at - make_interval(days => $2::int4) WHERE id = $1"
    ))
    .bind(id)
    .bind(i32::try_from(days).expect("天数别溢出"))
    .execute(&pools.meta)
    .await
    .expect("往回拨删除时间")
    .rows_affected();
    assert!(n > 0, "回收站测试：要往回拨的那一行不在（{kind:?} {id}）");
}

/// 回收站测试用：数一数这条记录的评论、这张表的记录与字段定义还剩几行。
pub async fn row_counts_for_tests(
    pools: &crate::Pools,
    record_id: Uuid,
    table_id: Uuid,
) -> (i64, i64, i64) {
    let comments = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM mt_meta.record_comment WHERE record_id = $1",
    )
    .bind(record_id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    let records =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mt_data.record WHERE table_id = $1")
            .bind(table_id)
            .fetch_one(&pools.data)
            .await
            .unwrap();
    let fields =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mt_meta.field WHERE table_id = $1")
            .bind(table_id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    (comments, records, fields)
}

/// LDAP 测试用：查一个账号绑的目录 DN（None = 没绑）。
pub async fn ldap_dn_for_tests(meta: &PgPool, email: &str) -> Result<Option<String>, AppError> {
    let dn: Option<Option<String>> =
        sqlx::query_scalar("SELECT ldap_dn FROM mt_meta.app_user WHERE email = $1")
            .bind(crate::normalize_email(email))
            .fetch_optional(meta)
            .await
            .map_err(db_error)?;
    Ok(dn.flatten())
}

/// LDAP 测试用：把账号改成停用 / 改来源（看登录时怎么处理）。
pub async fn set_user_status_for_tests(
    meta: &PgPool,
    email: &str,
    status: &str,
) -> Result<(), AppError> {
    sqlx::query("UPDATE mt_meta.app_user SET status = $2, updated_at = now() WHERE email = $1")
        .bind(crate::normalize_email(email))
        .bind(status)
        .execute(meta)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 系统设置测试用：把那行和修改记录清掉，回到「还没设置过」。
/// 修改记录在审计链上：删之前先登记 release，校验时算「已释放」而不是「行不见了」。
pub async fn clear_settings_for_tests(meta: &PgPool) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM mt_meta.app_setting_log")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::audit::release_rows(&mut *tx, "app_setting_log", &ids).await?;
    for sql in [
        "DELETE FROM mt_meta.app_setting_log",
        "DELETE FROM mt_meta.app_setting",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

/// 存储任务测试用：把没跑完的系统任务清掉（测试里没有 worker，排队的会一直留着）。
pub async fn clear_system_jobs_for_tests(meta: &PgPool) -> Result<(), AppError> {
    sqlx::query("DELETE FROM mt_meta.job WHERE base_id IS NULL")
        .execute(meta)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 系统设置测试用：库里那份文档原样拿出来（密钥字段还是密文）。
pub async fn setting_doc_for_tests(meta: &PgPool) -> Result<Option<serde_json::Value>, AppError> {
    sqlx::query_scalar("SELECT doc FROM mt_meta.app_setting WHERE id = 1")
        .fetch_optional(meta)
        .await
        .map_err(db_error)
}
