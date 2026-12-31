//! 保留 SQLx 查询 API 和编译期迁移，宏生成的代码通过 ::sqlx 访问这些导出。
pub use sqlx::*;
pub use sqlx_core::migrate;
pub use sqlx_macros::migrate;
