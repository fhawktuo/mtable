//! 三个连接池的建立与启动期校验（技术方案 §6、D3）。

use std::time::Duration;

use mt_core::error::{AppError, ErrorCode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgPool};

use crate::config::DbConfig;

/// PostgreSQL 16.0 的 `server_version_num`。低于它直接拒绝启动（D3）。
pub const PG_MIN_VERSION_NUM: i32 = 160000;

const META_TIMEOUT_MS: i32 = 5_000;
const DATA_TIMEOUT_MS: i32 = 20_000;

/// 单次探针的超时。
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct Pools {
    pub meta: PgPool,
    pub data: PgPool,
    pub ddl: PgPool,
    pub server_version_num: i32,
    pub server_version: String,
    pub max_connections: i32,
}

impl Pools {
    /// 连接 + 校验，顺序：
    /// 1. 一条探测连接：读版本号，< 16 → `POSTGRES_VERSION_TOO_OLD`；
    /// 2. 容量校验：`(6 + 20 + 2 + 2) × 实例数 > max_connections - 5` → `CONFIG_INVALID`（否则多副本会把 PG 打穿）；
    /// 3. 建三个池并各探一次 `SELECT 1`。
    pub async fn connect(cfg: &DbConfig) -> Result<Self, AppError> {
        let base = cfg.pg_options()?;

        let mut probe = sqlx::PgConnection::connect_with(&base).await.map_err(|e| {
            AppError::new(ErrorCode::DatabaseUnavailable, "连不上 PostgreSQL").with_source(e)
        })?;
        let (version_num, version, max_conn): (i32, String, i32) = sqlx::query_as(
            "SELECT current_setting('server_version_num')::int4, current_setting('server_version'), current_setting('max_connections')::int4",
        )
        .fetch_one(&mut probe)
        .await
        .map_err(|e| AppError::new(ErrorCode::DatabaseUnavailable, "读取 PostgreSQL 版本失败").with_source(e))?;
        probe.close().await.ok();

        if version_num < PG_MIN_VERSION_NUM {
            return Err(AppError::new(
                ErrorCode::PostgresVersionTooOld,
                format!("需要 PostgreSQL 16+，当前是 {version}"),
            )
            .with_details(
                serde_json::json!({ "found": version_num, "required": PG_MIN_VERSION_NUM }),
            ));
        }

        let needed = cfg.needed_connections();
        let budget = max_conn - DbConfig::RESERVE;
        if needed as i32 > budget {
            return Err(AppError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "连接数预算不足：全部实例最多需要 {needed} 条，而 max_connections({max_conn}) - {} = {budget}",
                    DbConfig::RESERVE
                ),
            )
            .with_details(serde_json::json!({
                "needed": needed,
                "budget": budget,
                "max_connections": max_conn,
                "instances": cfg.instances,
            })));
        }

        let meta = open(&base, cfg.meta_max, Some(META_TIMEOUT_MS)).await?;
        let data = open(&base, cfg.data_max, Some(DATA_TIMEOUT_MS)).await?;
        let ddl = open(&base, cfg.ddl_max, None).await?;
        for (name, pool) in [("meta", &meta), ("data", &data), ("ddl", &ddl)] {
            sqlx::query_scalar::<_, i32>("SELECT 1")
                .fetch_one(pool)
                .await
                .map_err(|e| {
                    AppError::new(
                        ErrorCode::DatabaseUnavailable,
                        format!("连接池 {name} 探测失败"),
                    )
                    .with_source(e)
                })?;
        }
        tracing::info!(pg = %version, max_connections = max_conn, needed = needed, "postgres pools ready");

        Ok(Self {
            meta,
            data,
            ddl,
            server_version_num: version_num,
            server_version: version,
            max_connections: max_conn,
        })
    }

    /// 就绪探测：三个池各 `SELECT 1` 一次，单池 2s 超时。
    pub async fn probe(&self) -> Result<(), AppError> {
        for (name, pool) in [
            ("meta", &self.meta),
            ("data", &self.data),
            ("ddl", &self.ddl),
        ] {
            ping(pool).await.map_err(|e| {
                AppError::new(e.code, format!("就绪探测失败：{name}"))
                    .with_details(serde_json::json!({ "pool": name }))
                    .retryable()
            })?;
        }
        Ok(())
    }

    /// 测试专用（feature = "testing"）：三个永远连不上的池，用来验证失败路径。
    #[cfg(feature = "testing")]
    pub fn unreachable_for_tests() -> Self {
        use std::str::FromStr;
        let opts =
            sqlx::postgres::PgConnectOptions::from_str("postgres://nobody:nope@127.0.0.1:1/none")
                .expect("valid url");
        let pool = || {
            PgPoolOptions::new()
                .max_connections(1)
                // sqlx 0.8 没有单独的 connect_timeout：建连也受 acquire_timeout 约束。
                .acquire_timeout(Duration::from_millis(500))
                .connect_lazy_with(opts.clone())
        };
        Self {
            meta: pool(),
            data: pool(),
            ddl: pool(),
            server_version_num: 0,
            server_version: String::new(),
            max_connections: 0,
        }
    }
}

/// 探一个池：`SELECT 1`，2s 超时。失败 → `DATABASE_UNAVAILABLE`（可重试）。
pub async fn ping(pool: &PgPool) -> Result<(), AppError> {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(
            AppError::new(ErrorCode::DatabaseUnavailable, "数据库探测失败")
                .with_source(e)
                .retryable(),
        ),
        Err(_) => Err(AppError::new(ErrorCode::DatabaseUnavailable, "数据库探测超时").retryable()),
    }
}

/// 读实例 ID（`mt_meta.instance` 单行表）；表不存在 / 读失败 → `DATABASE_UNAVAILABLE`。
pub async fn instance_id(meta: &PgPool) -> Result<uuid::Uuid, AppError> {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT instance_id FROM mt_meta.instance")
            .fetch_one(meta),
    )
    .await
    {
        Ok(Ok(id)) => Ok(id),
        Ok(Err(e)) => Err(
            AppError::new(ErrorCode::DatabaseUnavailable, "读取实例信息失败")
                .with_source(e)
                .retryable(),
        ),
        Err(_) => {
            Err(AppError::new(ErrorCode::DatabaseUnavailable, "读取实例信息超时").retryable())
        }
    }
}

/// 建一个池。`statement_timeout_ms = None` 表示不设限（ddl 池）。
impl Pools {
    /// 角色拆分（方案 D9）：把 meta / data 两个池换成用应用角色连的；ddl 池保持 owner。
    /// 在 [crate::role_split::bootstrap] 之后调用——角色、授权都要先就位。换完各探一次 `SELECT 1`。
    pub async fn switch_to_app_role(&mut self, cfg: &DbConfig) -> Result<(), AppError> {
        let app = cfg.app_pg_options()?;
        let meta = open(&app, cfg.meta_max, Some(META_TIMEOUT_MS)).await?;
        let data = open(&app, cfg.data_max, Some(DATA_TIMEOUT_MS)).await?;
        for (name, pool) in [("meta", &meta), ("data", &data)] {
            sqlx::query("SELECT 1").fetch_one(pool).await.map_err(|e| {
                AppError::new(
                    ErrorCode::ConfigInvalid,
                    format!(
                        "应用角色连不上库（{name} 池）：检查 MT_DB_APP_ROLE / MT_DB_APP_PASSWORD"
                    ),
                )
                .with_source(e)
            })?;
        }
        self.meta = meta;
        self.data = data;
        Ok(())
    }
}

async fn open(
    base: &PgConnectOptions,
    max: u32,
    statement_timeout_ms: Option<i32>,
) -> Result<PgPool, AppError> {
    let opts = match statement_timeout_ms {
        // PG 的 startup 参数 options=-c name=value；在第一条查询之前就已生效，不需要额外往返。
        Some(ms) => base
            .clone()
            .options([("statement_timeout", ms.to_string())]),
        None => base.clone(),
    };
    let pool = PgPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(opts)
        .await
        .map_err(|e| {
            AppError::new(ErrorCode::DatabaseUnavailable, "建立连接池失败").with_source(e)
        })?;
    Ok(pool)
}
