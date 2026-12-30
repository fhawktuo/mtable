//! 写操作的上下文 → 会话变量：变更捕获的触发器（迁移 0004）从这里读「谁、什么性质、来源」。
//!
//! 每个写记录的事务在 BEGIN 之后、第一条写语句之前调一次 [set_write_context]。
//! 用 `set_config(…, true)`（等价于 SET LOCAL）：事务结束自动失效，连接还回池里不会带着上一次的身份。
//! 没经过这里的事务，触发器按 `system` 记。

use mt_core::error::AppError;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::bootstrap::Actor;
use crate::error::db_error;

/// 一次写操作的上下文。
#[derive(Debug, Clone)]
pub struct WriteCtx {
    pub actor: Actor,
    pub access: Option<(mt_core::scope::Scope, chrono_tz::Tz)>,
    /// 元数据操作的连带修改（删选项时清掉记录里的值）：历史里标 isCascade，不与用户编辑混在一起
    pub cascade: bool,
    /// 批量写的批次 id：同一次批量里的各条变更共享
    pub bulk_id: Option<Uuid>,
    /// 事件的来源（合同 §1.2 的 `source`），如 `{"formViewId":"…"}`
    pub source: Option<Value>,
    /// 可撤销事务的 id（C1）：登录用户的交互写入由接口层签发；捕获触发器按它把本事务的全部
    /// 捕获行（含双向镜像 / 摘链的连带行）标成一组，提交前据此登记撤销明细。其它写入为 None。
    pub txn_id: Option<Uuid>,
}

impl From<Actor> for WriteCtx {
    fn from(actor: Actor) -> Self {
        Self {
            actor,
            access: None,
            cascade: false,
            bulk_id: None,
            source: None,
            txn_id: None,
        }
    }
}

impl WriteCtx {
    pub fn scoped(mut self, scope: &mt_core::scope::Scope, tz: chrono_tz::Tz) -> Self {
        self.access = Some((scope.clone(), tz));
        self
    }
    pub fn cascade(mut self) -> Self {
        self.cascade = true;
        self
    }

    pub fn with_bulk_id(mut self, id: Uuid) -> Self {
        self.bulk_id = Some(id);
        self
    }

    pub fn with_source(mut self, source: Value) -> Self {
        self.source = Some(source);
        self
    }

    /// 把这次写入登记为可撤销事务（C1）。镜像 / 摘链的连带上下文继承它：同一事务、同一组。
    pub fn in_transaction(mut self, id: Uuid) -> Self {
        self.txn_id = Some(id);
        self
    }
}

/// 把上下文写进本事务的会话变量。必须在事务里调（事务外调了也只活一条语句）。
pub async fn set_write_context(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &WriteCtx,
) -> Result<(), AppError> {
    sqlx::query(
        "SELECT set_config('mt.actor_id', $1, true), set_config('mt.actor_kind', $2, true),
                set_config('mt.is_cascade', $3, true), set_config('mt.bulk_id', $4, true),
                set_config('mt.source', $5, true)",
    )
    .bind(ctx.actor.user_id.to_string())
    .bind(ctx.actor.kind.as_str())
    .bind(if ctx.cascade { "on" } else { "" })
    .bind(ctx.bulk_id.map(|i| i.to_string()).unwrap_or_default())
    .bind(
        ctx.source
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_default(),
    )
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)?;
    if let Some(id) = ctx.txn_id {
        // 只设不清：同一事务里后面的镜像上下文再设一次也是同一个值
        sqlx::query("SELECT set_config('mt.txn_id', $1, true)")
            .bind(id.to_string())
            .execute(&mut **tx)
            .await
            .map(|_| ())
            .map_err(db_error)?;
    }
    Ok(())
}
