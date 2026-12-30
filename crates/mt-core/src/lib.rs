//! mt-core：领域模型 + 查询编译器 + 公式引擎。
//!
//! 约束（技术方案 §6）：**零 IO**——不依赖 tokio / sqlx / axum / 文件系统。
//! 只有本 crate 允许承载「业务语义」。

pub mod agg_formula;
pub mod audit;
pub mod automation;
pub mod automation_graph;
pub mod dashboard;
pub mod dashboard_filter;
pub mod dependency;
pub mod error;
pub mod events;
pub mod export;
pub mod field;
pub mod file;
pub mod formula;
pub mod history;
pub mod hook;
pub mod ics;
pub mod ids;
pub mod import;
pub mod import_plan;
pub mod live;
pub mod mcp;
pub mod meta;
pub mod notification;
pub mod query;
pub mod record;
pub mod role;
pub mod scope;
pub mod settings;
pub mod share;
pub mod stats;
pub mod text_format;
pub mod time;
pub mod trash;
pub mod undo;
pub mod webhook;
pub mod within;

pub use error::{AppError, ErrorCode};
pub use ids::{new_id, parse_id};
pub use live::{Entity, LiveEvent, Signal};
pub use record::{Record, TableSchema};
pub use role::Role;
pub use scope::{Policy, Scope, ScopeKey};
pub use settings::Settings;
