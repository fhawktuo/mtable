//! /tables/{id}/records、/records/{id}、/transactions/{id}/undo。

use std::collections::HashMap;

use axum::{
    Json,
    extract::State,
    http::{StatusCode, header::HeaderName},
    response::{IntoResponse, Response},
};
use mt_core::{
    new_id,
    record::{BulkRequest, PatchRecord, Record},
    undo::UndoResult,
};
use mt_db::{capture::WriteCtx, records, tables, undo};
use uuid::Uuid;

use crate::identity::{Ident, Identity, Via};

use crate::{
    error::ApiError,
    extract::{Body, Id, Params, expected_version},
    scope,
    state::AppState,
};

/// 一页记录的响应体（合同 §2.1）。分组查询多一个与 records 等长的 `recordGroups`。
pub fn page_json(page: records::Page) -> serde_json::Value {
    let mut v = serde_json::json!({
        "records": page.records,
        "page": {
            "limit": page.limit,
            "nextCursor": page.next_cursor,
            "total": page.total,
        }
    });
    if page.order_version != 0 {
        v["page"]["orderVersion"] = serde_json::json!(page.order_version);
    }
    if let Some(groups) = page.groups {
        v["recordGroups"] = serde_json::json!(groups);
    }
    v
}

/// 登录会话里的交互写入签发事务 id（C1 撤销的入场券）：成功响应以 X-MT-Transaction-Id 带回，
/// 前端压入撤销栈。令牌（API key / MCP）写入不签发；自动化、公开表单、导入不经过这里。
fn interactive(ident: &Identity) -> (WriteCtx, Option<Uuid>) {
    let ctx = WriteCtx::from(ident.actor());
    match ident.via {
        Via::Session { .. } => {
            let id = new_id();
            (ctx.in_transaction(id), Some(id))
        }
        Via::Token { .. } => (ctx, None),
    }
}

/// 成功响应带上事务 id（204 也带）。
fn with_txn(txn: Option<Uuid>, body: impl IntoResponse) -> Response {
    match txn {
        Some(id) => (
            [(
                HeaderName::from_static("x-mt-transaction-id"),
                id.to_string(),
            )],
            body.into_response(),
        )
            .into_response(),
        None => body.into_response(),
    }
}

/// 新建一条，加到末尾。
pub async fn insert(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Params(p): Params,
    Body(body): Body<PatchRecord>,
) -> Result<Response, ApiError> {
    let tz = query_tz(&st, &p)?;
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let (ctx, txn) = interactive(&ident);
    let rec = records::insert_in(&st.pools.data, &schema, ctx, body.data, &sc, tz).await?;
    Ok(with_txn(txn, (StatusCode::CREATED, Json(rec))))
}

/// 批量写入：一个事务，要么全成要么全败。
pub async fn bulk(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Params(p): Params,
    Body(req): Body<BulkRequest>,
) -> Result<Response, ApiError> {
    let tz = query_tz(&st, &p)?;
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    // 空批量什么都没写：不签发，免得栈里压一个撤无可撤的动作
    let empty = req.inserts.is_empty() && req.updates.is_empty() && req.deletes.is_empty();
    let (ctx, txn) = interactive(&ident);
    let txn = if empty { None } else { txn };
    let out = records::bulk_in(&st.pools.data, &schema, ctx, req, &sc, tz).await?;
    Ok(with_txn(txn, Json(out)))
}

async fn schema_of(st: &AppState, id: Uuid) -> Result<mt_core::record::TableSchema, ApiError> {
    Ok(records::schema_of(&st.pools.meta, id).await?)
}

/// 查询串里的可选 timeZone：与 search 同源（mt_core::time::parse_tz），非法 → 同形状的 400；
/// 没带或空串回落空间默认时区。
fn query_tz(st: &AppState, p: &HashMap<String, String>) -> Result<chrono_tz::Tz, ApiError> {
    mt_core::time::parse_tz(p.get("timeZone").map(String::as_str), st.default_tz())
        .map_err(ApiError)
}

pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<Record>, ApiError> {
    let tz = query_tz(&st, &p)?;
    let schema = schema_of(&st, id).await?;
    let sc = scope::for_record(&st, &ident, id).await?;
    Ok(Json(
        records::get_in(&st.pools.data, &schema, id, &sc, tz).await?,
    ))
}

/// 部分更新：只改 `data` 里出现的键，传 null 是清空。带了 expectedVersion 就做乐观锁。
pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
    Body(body): Body<PatchRecord>,
) -> Result<Response, ApiError> {
    let tz = query_tz(&st, &p)?;
    let schema = schema_of(&st, id).await?;
    let sc = scope::for_record(&st, &ident, id).await?;
    let (ctx, txn) = interactive(&ident);
    let rec = records::update_in(
        &st.pools.data,
        &schema,
        ctx,
        id,
        expected_version(&p)?,
        body.data,
        &sc,
        tz,
    )
    .await?;
    Ok(with_txn(txn, Json(rec)))
}

pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
) -> Result<Response, ApiError> {
    let schema = schema_of(&st, id).await?;
    let sc = scope::for_record(&st, &ident, id).await?;
    let (ctx, txn) = interactive(&ident);
    records::delete_in(
        &st.pools.data,
        &schema,
        ctx,
        id,
        expected_version(&p)?,
        &sc,
        st.default_tz(),
    )
    .await?;
    Ok(with_txn(txn, StatusCode::NO_CONTENT))
}

/// 撤销一次自己的交互写入（C1，合同 §2.6）：鉴权后锁动作、校验、逆序回填。
/// 重复请求返回首次的结果；任一明细校验不过整批 409；不是本人的按不存在处理。
pub async fn undo(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<UndoResult>, ApiError> {
    let table_id = undo::table_of(&st.pools.data, id, ident.user_id).await?;
    // 按 Base 取范围：明细里的连带行可能在同 Base 的另一张表（双向关联的对端），各表按各表的规则校验
    let base_id = tables::base_of(&st.pools.meta, table_id).await?;
    let sc = scope::for_base(&st, &ident, base_id).await?;
    let result = undo::apply(&st.pools.data, id, ident.actor(), &sc, st.default_tz()).await?;
    Ok(Json(result))
}

pub async fn move_record(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<records::MoveRecord>,
) -> Result<StatusCode, ApiError> {
    let view = tables::get_view(&st.pools.meta, id).await?;
    crate::views::require_visible(&view, &ident)?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    if !sc.is_all() {
        return Err(
            mt_core::AppError::new(mt_core::ErrorCode::Forbidden, "移动需要完整行列权限").into(),
        );
    }
    records::move_record(&st.pools.data, &view, input, ident.user_id).await?;
    crate::live::meta_changed(
        &st,
        &ident,
        mt_core::live::Entity::Table,
        "update",
        view.table_id,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Generate {
    field_id: Uuid,
    model_id: Uuid,
    inputs: Vec<Uuid>,
    prompt: String,
    expected_version: i32,
    #[serde(default)]
    remember: bool,
}

pub async fn ai_state(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
) -> Result<Json<std::collections::BTreeMap<Uuid, mt_db::ai_cells::CellState>>, ApiError> {
    let schema = schema_of(&st, id).await?;
    let scope = scope::for_record(&st, &me, id).await?;
    if !scope.is_all() {
        return Err(mt_core::AppError::new(
            mt_core::ErrorCode::Forbidden,
            "查看 AI 字段设置需要完整权限",
        )
        .into());
    }
    scope.check_export()?;
    let row = records::get_in(&st.pools.data, &schema, id, &scope, st.default_tz()).await?;
    Ok(Json(
        mt_db::ai_cells::state(&st.pools.data, &schema, &row).await?,
    ))
}
/// 只有显式操作可以写 AI 结果，模型不能指定其他列或操作。
pub async fn generate(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
    Body(req): Body<Generate>,
) -> Result<Json<Record>, ApiError> {
    use mt_core::{
        field::invalid,
        text_format::{TextFormat, text_format_of},
    };
    use serde_json::json;
    let config = mt_db::ai_cells::Config {
        model_id: req.model_id,
        inputs: req.inputs,
        prompt: req.prompt,
    };
    let schema = schema_of(&st, id).await?;
    let sc = scope::for_record(&st, &me, id).await?;
    let target = req.field_id;
    let check = |schema: &mt_core::record::TableSchema,
                 sc: &mt_core::scope::Scope|
     -> Result<(), mt_core::AppError> {
        if !sc.is_all()
            || !schema
                .get(target)
                .is_some_and(|f| text_format_of(f.ty, &f.options) == TextFormat::Ai)
            || config
                .inputs
                .iter()
                .any(|key| *key == target || schema.get(*key).is_none_or(|f| !f.model_input()))
        {
            return Err(invalid(
                "inputs",
                "需要完整权限、AI 结果列和可读的原值输入列",
            ));
        }
        sc.check_export()
    };
    check(&schema, &sc)?;
    let row = records::get_in(&st.pools.data, &schema, id, &sc, st.default_tz()).await?;
    if row.version != req.expected_version {
        return Err(mt_core::AppError::new(
            mt_core::ErrorCode::WriteConflict,
            "记录已变化，未调用模型",
        )
        .into());
    }
    let input = mt_db::ai_cells::input(&config, &schema, &row, target)?;
    let base = tables::base_of(&st.pools.meta, schema.table_id).await?;
    let ctx = mt_flow::models::CallContext {
        base_id: Some(base),
        actor_id: Some(me.user_id),
        ..Default::default()
    };
    let generated = mt_flow::models::generate(
        &st.pools,
        config.model_id,
        input.clone(),
        &config.prompt,
        &[],
        1024,
        (&ctx, st.settings().model_policy()),
    )
    .await?;
    let schema = schema_of(&st, id).await?;
    let sc = scope::for_record(&st, &me, id).await?;
    check(&schema, &sc)?;
    if mt_db::ai_cells::input(&config, &schema, &row, target)? != input {
        return Err(mt_core::AppError::new(
            mt_core::ErrorCode::WriteConflict,
            "AI 输入字段已变化，请重新生成",
        )
        .into());
    }
    let ctx = WriteCtx::from(me.actor()).with_source(
        json!({"modelId":config.model_id,"inputFieldIds":config.inputs,"sourceVersion":row.version}),
    );
    Ok(Json(
        records::update_ai(
            &st.pools.data,
            &schema,
            ctx,
            id,
            records::AiWrite {
                target,
                config: &config,
                remember: req.remember,
                version: row.version,
                value: generated,
            },
            &sc,
            st.default_tz(),
        )
        .await?,
    ))
}
