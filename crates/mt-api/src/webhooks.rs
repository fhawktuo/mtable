//! 出站 Webhook（合同 docs/API-M3.md §3）：/tables/:id/webhooks、/webhooks/:id、/webhooks/:id/test、
//! /webhooks/:id/deliveries。发送本身在 worker，这里只管配置和日志。

use std::collections::HashMap;

use axum::{Json, extract::State, http::StatusCode};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::history::{Cursor, parse_limit};
use mt_core::webhook::{CreateWebhook, DeliveryStatus, PatchWebhook, Webhook, WebhookDelivery};
use mt_db::webhooks::{self, DeliveryQuery};
use serde::Serialize;
use serde_json::{Value, json};

use crate::identity::{Ident, Identity};
use crate::live::meta_changed;
use mt_core::live::Entity;

use crate::{
    error::ApiError,
    extract::{Body, Id, Params},
    scope,
    state::AppState,
};

/// 投递日志一页最多多少条（默认 50）。
const MAX_DELIVERY_LIMIT: u64 = 200;

/// 文字模板会读取关联名称和查找引用的目标字段。
pub(crate) async fn check_display_template_access(
    st: &AppState,
    ident: &Identity,
    table_id: uuid::Uuid,
    template: Option<&str>,
) -> Result<(), ApiError> {
    let Some(template) = template.filter(|t| t.contains("{{")) else {
        return Ok(());
    };
    let schema = mt_db::tables::load_schema(&st.pools.meta, table_id).await?;
    let source_scope = scope::for_table(st, ident, table_id).await?;
    for field in &schema.fields {
        let target = field
            .link_options()
            .map(|(table, _, _)| (table, None))
            .or_else(|| {
                mt_core::export::lookup_target(&schema, field).map(|(table, id)| (table, Some(id)))
            });
        let Some((target, target_field)) = target else {
            continue;
        };
        let used = template
            .split("{{")
            .skip(1)
            .filter_map(|s| s.split_once("}}").map(|(key, _)| key.trim()))
            .any(|key| {
                key.rsplit('.').next() == Some(field.id.to_string().as_str())
                    || (key.contains(".rows.")
                        && key.rsplit('.').next() == Some(field.name.as_str()))
                    || key == "trigger.rows"
                    || (key.starts_with("steps.") && key.ends_with(".rows"))
                    || (key.contains(".rows.")
                        && key
                            .rsplit('.')
                            .next()
                            .is_some_and(|s| s.parse::<usize>().is_ok()))
                    || (key.starts_with("steps.") && key.split('.').count() == 2)
            });
        if !used {
            continue;
        }
        let target_scope = scope::for_table(st, ident, target).await?;
        let target_schema = mt_db::tables::load_schema(&st.pools.meta, target).await?;
        if source_scope.hides(field.id)
            || target_scope.no_rows
            || target_scope.row_filter.is_some()
            || target_field
                .or_else(|| target_schema.primary().map(|primary| primary.id))
                .is_some_and(|id| target_scope.hides(id))
        {
            return Err(
                AppError::new(ErrorCode::Forbidden, "字段名称模板需要目标数据的读取权限").into(),
            );
        }
    }
    Ok(())
}

/// 投递日志的一页（合同 §3.5）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryPage {
    pub deliveries: Vec<WebhookDelivery>,
    pub next_cursor: Option<String>,
}

pub async fn list(State(st): State<AppState>, Id(table_id): Id) -> Result<Json<Value>, ApiError> {
    let items = webhooks::list(&st.pools.meta, table_id).await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Body(input): Body<CreateWebhook>,
) -> Result<(StatusCode, Json<Webhook>), ApiError> {
    let cfg = input.into_config(st.webhook_allow_private())?;
    check_display_template_access(&st, &ident, table_id, cfg.body_template.as_deref()).await?;
    let hook = webhooks::create(&st.pools.meta, table_id, ident.user_id, cfg).await?;
    meta_changed(&st, &ident, Entity::Webhook, "create", hook.id).await;
    Ok((StatusCode::CREATED, Json(hook)))
}

pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchWebhook>,
) -> Result<Json<Webhook>, ApiError> {
    let updated = if input.disable_only() {
        webhooks::disable(&st.pools.meta, id).await?
    } else {
        let cur = webhooks::get(&st.pools.meta, id).await?;
        let cfg = input.apply(&cur, st.webhook_allow_private())?;
        check_display_template_access(&st, &ident, cur.table_id, cfg.body_template.as_deref())
            .await?;
        webhooks::patch(&st.pools.meta, id, cfg).await?
    };
    meta_changed(&st, &ident, Entity::Webhook, "update", updated.id).await;
    Ok(Json(updated))
}

pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    webhooks::delete(&st.pools.meta, id).await?;
    meta_changed(&st, &ident, Entity::Webhook, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 发送测试：排一条立即投递的记录，返回投递 id；前端拿它去 /deliveries 里看结果。
pub async fn test(
    State(st): State<AppState>,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let delivery = webhooks::enqueue_test(&st.pools.meta, id).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "deliveryId": delivery })),
    ))
}

pub async fn deliveries(
    State(st): State<AppState>,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<DeliveryPage>, ApiError> {
    reject_unknown(&p)?;
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        50,
        MAX_DELIVERY_LIMIT,
        "limit",
    )? as i64;
    let cursor = match p
        .get("cursor")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(Cursor::decode(raw).map_err(|mut e| {
            if let Some(Value::Object(d)) = &mut e.details {
                d.insert("field".into(), json!("cursor"));
            }
            ApiError(e)
        })?),
    };
    let status = match p
        .get("status")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(DeliveryStatus::parse(raw).ok_or_else(|| {
            ApiError(invalid(
                "status",
                "必须是 pending、sending、success、failed 或 skipped",
            ))
        })?),
    };
    // 不存在的 Webhook → 404（日志是按 Webhook 取的，没有「空列表」的歧义）
    webhooks::get(&st.pools.meta, id).await?;
    let (items, next) = webhooks::deliveries(
        &st.pools.meta,
        id,
        &DeliveryQuery {
            limit,
            cursor,
            status,
        },
    )
    .await?;
    Ok(Json(DeliveryPage {
        deliveries: items,
        next_cursor: next,
    }))
}

fn reject_unknown(p: &HashMap<String, String>) -> Result<(), ApiError> {
    match p
        .keys()
        .find(|k| !["limit", "cursor", "status"].contains(&k.as_str()))
    {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}
