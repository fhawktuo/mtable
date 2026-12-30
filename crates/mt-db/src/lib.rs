//! mt-db：PostgreSQL 访问层。全 workspace **唯一**声明 sqlx 的 crate（技术方案 §6）。
//!
//! 三个连接池（§6）：
//! - `meta`：读元数据，max 6，`statement_timeout 5s`
//! - `data`：读写记录，max 20，`statement_timeout 20s`
//! - `ddl`：建索引 / 迁移等结构操作，max 2，不设超时，由每步自己 `SET LOCAL`
//!
//! 另有两条池外常驻连接（LISTEN、迁移看门狗）在对应功能落地时再加，容量预算里已为它们留位。

//!
//! 业务读写按资源分模块：`bases`（Base）、`tables`（表 / 字段 / 视图）、`records`（记录）、
//! `views`（视图的增删排与表单分享）、`stats`（汇总 / 透视）、`dashboards`（仪表盘）、
//! `history`（变更历史与事件流：捕获缓冲的 drain、读取、过期清理）、
//! `jobs` / `exports`（导入导出任务行与导出的执行，结果文件走 mt-storage）、
//! `llm_calls`（LLM 分类调用记录：训练数据与业务日志，方案 docs/LLM调用数据与日志方案.md）。
//! `capture` 负责把「谁在写」写进会话变量，变更捕获的触发器从那里读。
//! 字段短键、自动编号、软删这些存储细节都收在这里，上层只看 `mt-core` 的类型。

pub mod ai_cells;
pub mod archive;
pub mod audit;
pub mod auth;
pub mod automations;
pub mod bases;
pub mod bootstrap;
pub mod capture;
pub mod comments;
pub mod config;
pub mod dashboard_filters;
pub mod dashboards;
pub mod error;
pub mod exports;
pub mod files;
pub mod form_receipts;
pub mod history;
pub mod hook_endpoints;
pub mod import_plans;
pub mod imports;
pub mod jobs;
pub mod links;
pub mod live;
pub mod llm_calls;
pub mod mcp_calls;
pub mod mcp_keys;
pub mod members;
pub mod migrate;
pub mod notification_deliveries;
pub mod notifications;
pub mod permissions;
pub mod pools;
pub mod public_shares;
pub mod records;
pub mod reports;
pub mod role_split;
pub mod rollup;
pub mod settings;
pub mod stats;
pub mod tables;
#[cfg(feature = "testing")]
pub mod testing;
pub mod trash;
pub mod undo;
pub mod views;
pub mod webhooks;

// 连接池的类型从这里再导出：mt-worker、mt-api 不直接声明 sqlx 依赖（§6 的依赖方向）
pub use auth::normalize_email;
pub use bootstrap::{
    Actor, DEFAULT_ACTOR, DEFAULT_USER_ID, DEFAULT_WORKSPACE_ID, ensure_default_workspace,
};
pub use config::DbConfig;
pub use error::db_error;
pub use pools::{Pools, instance_id, ping};
pub use records::Page;
pub use sqlx::PgPool;
