//! 存活与就绪探针。
//!
//! - `/healthz`：进程活着就返回 200，**不碰数据库**（编排器据此重启，不要让它被数据库拖死）。
//! - `/readyz`：三个池各探一次 + 读一次 `mt_meta.instance`，证明可连、可读；失败 → 503 `DATABASE_UNAVAILABLE`。
//!   本 crate 不依赖 sqlx：探测全部经 `mt-db`。

use axum::{Json, extract::State};
use mt_db::{Pools, instance_id};
use serde_json::{Value, json};

use crate::{error::ApiError, state::AppState};

pub async fn live() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

pub async fn ready(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    st.pools.probe().await?;
    let instance_id = instance_id(&st.pools.meta).await?;
    let Pools {
        meta,
        data,
        ddl,
        server_version,
        max_connections,
        ..
    } = &*st.pools;
    Ok(Json(json!({
        "status": "ok",
        "postgres": {
            "version": server_version,
            "instance_id": instance_id,
            "max_connections": max_connections,
            "pools": { "meta": meta.size(), "data": data.size(), "ddl": ddl.size() },
        },
        "uptime_secs": st.started_at.elapsed().as_secs(),
    })))
}
