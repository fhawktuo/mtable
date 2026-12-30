//! 模型连接管理接口。
use crate::{
    error::ApiError,
    extract::{Body, Id},
    state::AppState,
};
use axum::{Json, extract::State};
use mt_core::{AppError, ErrorCode};
use mt_db::import_plans::{self as db, ModelConnection};
use mt_flow::models::{classify, endpoint, seal};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelInput {
    name: String,
    endpoint: String,
    model: String,
    api_key: Option<String>,
}

async fn save(
    st: &AppState,
    id: Uuid,
    input: ModelInput,
    creating: bool,
) -> Result<ModelConnection, AppError> {
    let name = input.name.trim();
    let model = input.model.trim();
    if name.is_empty() || name.len() > 200 || model.is_empty() || model.len() > 200 {
        return Err(invalid("请填写有效的连接名称和模型名称"));
    }
    let url = endpoint(&input.endpoint)?;
    let secret = match input.api_key {
        Some(s) => Some(seal(&s)?),
        None if creating => Some(seal("")?),
        None => None,
    };
    db::save_model(
        &st.pools.meta,
        id,
        name,
        url.as_str().trim_end_matches('/'),
        model,
        secret,
    )
    .await
}

pub async fn list(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({ "items": db::models(&st.pools.meta).await? })))
}
pub async fn create(
    State(st): State<AppState>,
    Body(input): Body<ModelInput>,
) -> Result<Json<ModelConnection>, ApiError> {
    let (name, model) = (
        input.name.trim().to_string(),
        input.model.trim().to_string(),
    );
    let saved = save(&st, mt_core::new_id(), input, true).await?;
    audit_connection(&st, mt_db::audit::action::CREATE, saved.id, &name, &model).await?;
    Ok(Json(saved))
}
pub async fn update(
    State(st): State<AppState>,
    Id(id): Id,
    Body(input): Body<ModelInput>,
) -> Result<Json<ModelConnection>, ApiError> {
    let (name, model) = (
        input.name.trim().to_string(),
        input.model.trim().to_string(),
    );
    let saved = save(&st, id, input, false).await?;
    audit_connection(&st, mt_db::audit::action::UPDATE, saved.id, &name, &model).await?;
    Ok(Json(saved))
}

/// 模型连接的操作日志：名字和模型可以记，密钥永远不记。
async fn audit_connection(
    st: &AppState,
    action: &'static str,
    id: Uuid,
    name: &str,
    model: &str,
) -> Result<(), ApiError> {
    mt_db::audit::log_on(
        &st.pools.meta,
        mt_db::audit::entry(action, mt_db::audit::target::LLM_CONNECTION)
            .of(Some(id))
            .named(name)
            .after(serde_json::json!({ "name": name, "model": model })),
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestInput {
    input: std::collections::BTreeMap<String, String>,
    instructions: String,
    categories: Vec<String>,
}

/// 使用用户填写的样本测试分类，供方案编辑时核对。
pub async fn test(
    State(st): State<AppState>,
    Id(id): Id,
    Body(input): Body<TestInput>,
) -> Result<Json<Value>, ApiError> {
    let unique: std::collections::HashSet<_> = input.categories.iter().collect();
    if input.input.is_empty()
        || input.input.len() > 50
        || input
            .input
            .iter()
            .any(|(k, v)| k.len() > 200 || v.len() > 8_000)
        || input.input.values().map(String::len).sum::<usize>() > 32_000
        || input.instructions.len() > 8_000
        || input.categories.is_empty()
        || input.categories.len() > 100
        || unique.len() != input.categories.len()
        || input
            .categories
            .iter()
            .any(|v| v.trim().is_empty() || v.len() > 200)
    {
        return Err(invalid("请填写有效的样本、分类说明和允许类别").into());
    }
    // 连接测试也落一行（来路 connection_test），方便看这个连接最近好不好用
    let category = classify(
        &st.pools,
        id,
        json!(input.input),
        &input.instructions,
        &input.categories,
        &mt_flow::models::CallContext {
            origin: Some(mt_db::llm_calls::Origin::ConnectionTest),
            ..Default::default()
        },
        st.settings().model_policy(),
    )
    .await?;
    Ok(Json(json!({ "category": category })))
}
