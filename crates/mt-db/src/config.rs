//! 数据库配置：全部来自环境变量；缺省值即技术方案 §6 的三个连接池。

use std::str::FromStr;

use mt_core::error::{AppError, ErrorCode};
use sqlx::postgres::PgConnectOptions;

#[derive(Debug, Clone)]
pub struct DbConfig {
    /// 连接串。只认 `DATABASE_URL` 一个来源（不读 PG* 变量族），避免两套真相。
    pub url: String,
    pub meta_max: u32,
    pub data_max: u32,
    pub ddl_max: u32,
    /// 预期最大实例数：多副本时据此校验 `max_connections` 够不够。
    pub instances: u32,
    /// 角色拆分（方案 D9）：Some((角色名, 口令)) 时 meta / data 池用这个非 owner 角色连，ddl 池仍用 owner。
    /// 启动时先按 owner 连、跑迁移、建角色授权，再 [Pools::switch_to_app_role]。
    pub role_split: Option<(String, String)>,
}

impl Default for DbConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            meta_max: 6,
            data_max: 20,
            ddl_max: 2,
            instances: 1,
            role_split: None,
        }
    }
}

impl DbConfig {
    pub const POOL_META_MAX: u32 = 6;
    pub const POOL_DATA_MAX: u32 = 20;
    pub const POOL_DDL_MAX: u32 = 2;
    /// 池外常驻连接数：LISTEN 一条、迁移看门狗一条。
    pub const STANDALONE: u32 = 2;
    /// 给超级用户预留的连接数（PG 默认 superuser_reserved_connections = 3，取整留 5）。
    pub const RESERVE: i32 = 5;

    pub fn from_env() -> Result<Self, AppError> {
        let url = std::env::var("DATABASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::ConfigInvalid,
                    "缺少环境变量 DATABASE_URL（例：postgres://user:pass@host:5432/db）",
                )
            })?;
        Self::new(
            url,
            env_u32("MT_POOL_META_MAX")?.unwrap_or(Self::POOL_META_MAX),
            env_u32("MT_POOL_DATA_MAX")?.unwrap_or(Self::POOL_DATA_MAX),
            env_u32("MT_POOL_DDL_MAX")?.unwrap_or(Self::POOL_DDL_MAX),
            env_u32("MT_INSTANCES")?.unwrap_or(1),
        )?
        .with_role_split(crate::role_split::from_env()?)
    }

    pub fn new(
        url: String,
        meta_max: u32,
        data_max: u32,
        ddl_max: u32,
        instances: u32,
    ) -> Result<Self, AppError> {
        PgConnectOptions::from_str(&url).map_err(|e| {
            AppError::new(ErrorCode::ConfigInvalid, "DATABASE_URL 无法解析").with_source(e)
        })?;
        if meta_max == 0 || data_max == 0 || ddl_max == 0 {
            return Err(AppError::new(
                ErrorCode::ConfigInvalid,
                "三个连接池的上限都必须 > 0（迁移要跑在 ddl 池上）",
            ));
        }
        if instances == 0 {
            return Err(AppError::new(
                ErrorCode::ConfigInvalid,
                "MT_INSTANCES 必须 > 0",
            ));
        }
        Ok(Self {
            url,
            meta_max,
            data_max,
            ddl_max,
            instances,
            role_split: None,
        })
    }

    /// 开 / 关角色拆分。
    pub fn with_role_split(mut self, rs: Option<(String, String)>) -> Result<Self, AppError> {
        if let Some((role, _)) = &rs {
            crate::role_split::check_role_name(role)?;
        }
        self.role_split = rs;
        Ok(self)
    }

    /// 应用角色连库的参数：owner 的连接串换用户名和口令（同一台库、同一个库）。
    pub fn app_pg_options(&self) -> Result<PgConnectOptions, AppError> {
        let (role, password) = self
            .role_split
            .as_ref()
            .ok_or_else(|| AppError::new(ErrorCode::ConfigInvalid, "没有开角色拆分"))?;
        Ok(self.pg_options()?.username(role).password(password))
    }

    /// 全部实例加起来最多会占用的连接数（含池外常驻连接）。
    pub fn needed_connections(&self) -> u32 {
        (self.meta_max + self.data_max + self.ddl_max + Self::STANDALONE) * self.instances
    }

    pub fn pg_options(&self) -> Result<PgConnectOptions, AppError> {
        PgConnectOptions::from_str(&self.url).map_err(|e| {
            AppError::new(ErrorCode::ConfigInvalid, "DATABASE_URL 无法解析").with_source(e)
        })
    }
}

fn env_u32(key: &str) -> Result<Option<u32>, AppError> {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => v.trim().parse::<u32>().map(Some).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigInvalid,
                format!("环境变量 {key} 必须是非负整数"),
            )
            .with_details(serde_json::json!({ "key": key, "value": v }))
        }),
        _ => Ok(None),
    }
}
