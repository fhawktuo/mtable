//! 实时信号在数据库里的两头：发（pg_notify）和收（LISTEN）。合同 API-M4 §4.3。
//!
//! NOTIFY 随事务提交才发出，所以处理函数在写库的同一个事务里（或写完之后）调 [notify] 都行：
//! 订阅方拿到的信号一定是已经落库的变更。

use std::time::Duration;

use sqlx::postgres::{PgListener, PgPool};
use tokio::sync::mpsc;
use uuid::Uuid;

use mt_core::live::{CHANNEL, Entity, Signal};

/// 发一条信号。失败只记日志：实时是锦上添花，不能让写请求因为通知失败而失败。
pub async fn notify(pool: &PgPool, sig: &Signal) {
    let payload = sig.to_payload();
    if let Err(e) = sqlx::query("SELECT pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(payload)
        .execute(pool)
        .await
    {
        tracing::warn!(error = %e, "实时信号没发出去");
    }
}

/// 元数据变了（建表 / 建字段 / 改字段配置……）：找出它在哪个 Base、哪张表，广播 meta.changed。
/// 接口层的处理函数自己发（带身份）；worker 和导入这类不在请求里的写入用这个。
pub async fn meta_changed(
    meta: &PgPool,
    entity: Entity,
    op: &str,
    id: Uuid,
    actor_id: Option<Uuid>,
    actor_kind: mt_core::history::ActorKind,
) {
    let located = locate(meta, entity, id).await;
    let (base_id, table_id) = match located {
        Ok(Some(at)) => at,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(error = %e, "找不到元数据对象的位置，实时信号没发");
            return;
        }
    };
    notify(
        meta,
        &Signal::Meta {
            entity: entity.as_str().to_string(),
            op: op.to_string(),
            base_id,
            table_id,
            id,
            actor_id,
            actor_kind,
        },
    )
    .await;
}

/// LISTEN 任务交给聚合器的两种东西：一条信号，或者「刚连上」。
#[derive(Debug)]
pub enum Input {
    Signal(Signal),
    /// LISTEN 刚建立（含重连）：断线期间漏掉的信号找不回来，聚合器据此让所有客户端全量重取。
    Connected,
}

/// 每个实例一条 LISTEN 连接，收到的信号交给 tx；连接断了稍等重连（越连不上等越久，最多 30 秒）。永不返回。
pub async fn listen(pool: PgPool, tx: mpsc::Sender<Input>) {
    let mut failures: u32 = 0;
    loop {
        let mut listener = match PgListener::connect_with(&pool).await {
            Ok(l) => l,
            Err(e) => {
                failures += 1;
                tracing::warn!(error = %e, "LISTEN 连不上，稍后重试");
                tokio::time::sleep(delay(failures)).await;
                continue;
            }
        };
        if let Err(e) = listener.listen(CHANNEL).await {
            failures += 1;
            tracing::warn!(error = %e, "LISTEN 失败，稍后重试");
            tokio::time::sleep(delay(failures)).await;
            continue;
        }
        tracing::info!(channel = CHANNEL, "实时信号已接上");
        failures = 0;
        if tx.send(Input::Connected).await.is_err() {
            return;
        }
        loop {
            // recv() 会吞掉自动重连事件。try_recv() 在补订阅后返回 None，
            // 让聚合器重载断线期间可能变化的缓存。
            match listener.try_recv().await {
                Ok(None) => {
                    if tx.send(Input::Connected).await.is_err() {
                        return;
                    }
                }
                Ok(Some(n)) => {
                    let payload = n.payload();
                    match Signal::parse(payload) {
                        Some(sig @ Signal::ProfileChanged { .. }) => {
                            // 缓存失效信号不可丢弃，否则之后的心跳仍会使用旧名字。
                            if tx.send(Input::Signal(sig)).await.is_err() {
                                return;
                            }
                        }
                        Some(sig) => {
                            // 下游攒着合并，慢了就丢：丢了的靠 ready 全量重取追平
                            if tx.try_send(Input::Signal(sig)).is_err() {
                                tracing::warn!("实时信号积压，丢弃一条");
                            }
                        }
                        None => tracing::warn!(payload, "实时信号看不懂，丢弃"),
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "LISTEN 断了，稍后重连");
                    break;
                }
            }
        }
        failures += 1;
        tokio::time::sleep(delay(failures)).await;
    }
}

/// 第 n 次失败后等多久：1 秒起，每次翻倍，最多 30 秒。
fn delay(failures: u32) -> Duration {
    Duration::from_secs(1 << failures.min(5)).min(Duration::from_secs(30))
}

/// 一个元数据对象在哪个 Base（和哪张表）下面。软删除的也找得到：删除之后还要告诉前端。
/// 一次查询，按种类选表与连接，不做多次往返。
pub async fn locate(
    meta: &PgPool,
    entity: Entity,
    id: Uuid,
) -> Result<Option<(Uuid, Option<Uuid>)>, sqlx::Error> {
    // (FROM …, id 的表达式, base_id 的表达式, table_id 的表达式)
    let (from, id_expr, base_expr, table_expr) = match entity {
        Entity::Base => ("mt_meta.base", "id", "id", "NULL::uuid"),
        Entity::Table => ("mt_meta.table_def", "id", "base_id", "id"),
        Entity::Field => (
            "mt_meta.field f JOIN mt_meta.table_def t ON t.id = f.table_id",
            "f.id",
            "t.base_id",
            "f.table_id",
        ),
        Entity::View => (
            "mt_meta.view_def v JOIN mt_meta.table_def t ON t.id = v.table_id",
            "v.id",
            "t.base_id",
            "v.table_id",
        ),
        Entity::Dashboard => ("mt_meta.dashboard", "id", "base_id", "NULL::uuid"),
        Entity::Widget => (
            "mt_meta.dashboard_widget w JOIN mt_meta.dashboard d ON d.id = w.dashboard_id",
            "w.id",
            "d.base_id",
            "NULL::uuid",
        ),
        Entity::Automation => ("mt_meta.automation", "id", "base_id", "NULL::uuid"),
        Entity::Webhook => (
            "mt_meta.webhook h JOIN mt_meta.table_def t ON t.id = h.table_id",
            "h.id",
            "t.base_id",
            "h.table_id",
        ),
    };
    let sql = format!("SELECT {base_expr}, {table_expr} FROM {from} WHERE {id_expr} = $1");
    sqlx::query_as::<_, (Uuid, Option<Uuid>)>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
}

/// 用户现在的名字（在场头像、records.changed 的 actor 用）。
pub async fn user_name(meta: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT name FROM mt_meta.app_user WHERE id = $1")
        .bind(id)
        .fetch_optional(meta)
        .await
}
