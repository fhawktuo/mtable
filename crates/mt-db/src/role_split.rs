//! 角色拆分（方案 D9、§8）：应用平时用非 owner 的角色 `mt_app` 连库，DDL 池仍用 owner（迁移）。
//!
//! `mt_app` 有的：两张 schema 的 USAGE、所有表的 SELECT / INSERT / DELETE（`llm_call` 另有 UPDATE，只给 override 用）、
//! 所有函数的 EXECUTE、所有序列的 USAGE / SELECT；以后迁移新建的表 / 函数 / 序列通过默认权限自动拿到。
//! 没有的：审计表（链、链头、锚点、归档清单、操作日志、变更历史、设置日志、MCP 调用）的 UPDATE / DELETE
//! ——链只能靠 SECURITY DEFINER 函数追加；日志表的 DELETE 由迁移 0031 的触发器再拦一道（必须先登记 release）。
//! 更重要的是 `ALTER TABLE … DISABLE TRIGGER` 要表 owner：拿着应用连接串的人关不掉触发器。
//!
//! 启动顺序（mt-server）：owner 连接 → 迁移 → [bootstrap] → 把 meta / data 池换成 `mt_app`。
//! 拿着应用连接串的人仍然可以调用 release 函数再删（worker 的保留期清理也需要它）——删会在链上留下 release，
//! 锚点里仍有原行哈希；这是 §13 写明的边界，不是漏洞。

use mt_core::error::{AppError, ErrorCode};
use sqlx::PgPool;

/// 默认的应用角色名。
pub const DEFAULT_ROLE: &str = "mt_app";

/// 不许 UPDATE 的表（全部在 mt_meta；`llm_call` 不在其中：override 要改 `overridden` / `final_value`，触发器只放这两列）。
pub const NO_UPDATE: &[&str] = &[
    "audit_chain",
    "audit_chain_head",
    "audit_anchor",
    "audit_archive",
    "audit_log",
    "record_revision",
    "record_revision_field",
    "app_setting_log",
    "mcp_call",
];

/// 不许 DELETE 的表：只许追加的四种。
pub const NO_DELETE: &[&str] = &[
    "audit_chain",
    "audit_chain_head",
    "audit_anchor",
    "audit_archive",
];

/// 这些表只通过审计函数写入。应用角色不能直接插入伪造的链、锚点或清单。
pub const NO_INSERT: &[&str] = &[
    "audit_chain",
    "audit_chain_head",
    "audit_anchor",
    "audit_archive",
];

/// 从环境变量读：`MT_DB_ROLE_SPLIT=1` 才开；角色名 `MT_DB_APP_ROLE`（默认 mt_app）、口令 `MT_DB_APP_PASSWORD` 必填。
pub fn from_env() -> Result<Option<(String, String)>, AppError> {
    let on = std::env::var("MT_DB_ROLE_SPLIT")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if !on {
        return Ok(None);
    }
    let role = std::env::var("MT_DB_APP_ROLE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_ROLE.to_string());
    let password = std::env::var("MT_DB_APP_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigInvalid,
                "开了 MT_DB_ROLE_SPLIT 就必须给 MT_DB_APP_PASSWORD（应用角色的口令）",
            )
        })?;
    check_role_name(&role)?;
    Ok(Some((role, password)))
}

/// 角色名只认小写字母、数字、下划线，以免拼进 DDL 时出问题。
pub fn check_role_name(role: &str) -> Result<(), AppError> {
    let ok = !role.is_empty()
        && role.len() <= 63
        && role
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && role
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::ConfigInvalid,
            format!("应用角色名只能是 小写字母 / 数字 / 下划线：{role:?}"),
        ))
    }
}

/// 建角色（已存在就改口令）+ 授权 + 收权。幂等，每次启动都跑；必须在迁移之后（表都在了）。
pub async fn bootstrap(ddl: &PgPool, role: &str, password: &str) -> Result<(), AppError> {
    check_role_name(role)?;
    let mut tx = ddl.begin().await.map_err(crate::db_error)?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1)")
            .bind(role)
            .fetch_one(&mut *tx)
            .await
            .map_err(crate::db_error)?;
    // DDL 不能绑参数：角色名已经校验过字符集，口令转义单引号
    let quoted = password.replace('\'', "''");
    let sql = if exists {
        format!("ALTER ROLE {role} WITH LOGIN PASSWORD '{quoted}'")
    } else {
        format!("CREATE ROLE {role} WITH LOGIN PASSWORD '{quoted}'")
    };
    sqlx::query(&sql)
        .execute(&mut *tx)
        .await
        .map_err(crate::db_error)?;

    let owner: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *tx)
        .await
        .map_err(crate::db_error)?;
    for schema in ["mt_meta", "mt_data"] {
        for stmt in [
            format!("GRANT USAGE ON SCHEMA {schema} TO {role}"),
            format!(
                "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO {role}"
            ),
            format!("GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {schema} TO {role}"),
            format!("GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema} TO {role}"),
            // 以后迁移建的表 / 函数 / 序列自动授权（以 owner 身份建的）
            format!(
                "ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO {role}"
            ),
            format!(
                "ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                 GRANT EXECUTE ON FUNCTIONS TO {role}"
            ),
            format!(
                "ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                 GRANT USAGE, SELECT ON SEQUENCES TO {role}"
            ),
        ] {
            sqlx::query(&stmt)
                .execute(&mut *tx)
                .await
                .map_err(crate::db_error)?;
        }
    }
    for table in NO_UPDATE {
        sqlx::query(&format!("REVOKE UPDATE ON mt_meta.{table} FROM {role}"))
            .execute(&mut *tx)
            .await
            .map_err(crate::db_error)?;
    }
    for table in NO_DELETE {
        sqlx::query(&format!("REVOKE DELETE ON mt_meta.{table} FROM {role}"))
            .execute(&mut *tx)
            .await
            .map_err(crate::db_error)?;
    }
    for table in NO_INSERT {
        sqlx::query(&format!("REVOKE INSERT ON mt_meta.{table} FROM {role}"))
            .execute(&mut *tx)
            .await
            .map_err(crate::db_error)?;
    }
    tx.commit().await.map_err(crate::db_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_name_is_an_identifier() {
        assert!(check_role_name("mt_app").is_ok());
        assert!(check_role_name("_x1").is_ok());
        for bad in ["", "Mt_App", "mt app", "mt;app", "mt--", "1abc"] {
            assert!(check_role_name(bad).is_err(), "{bad}");
        }
    }
}
