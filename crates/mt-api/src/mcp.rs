//! POST /api/v1/mcp：MCP 服务端（合同 docs/API-M6.md §1）。
//!
//! 无状态、一个请求一次响应：不提供 SSE 流，非 POST 一律 405 + JSON-RPC 错误体。
//! 认证只认两种头：`X-API-Key: mtk_…` 与 `Authorization: Bearer mtk_…`。
//! 一个 key 绑死一个 Base —— 工具参数里根本没有 baseId。

use axum::{
    Json,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::FieldType;
use mt_core::history::ActorKind;
use mt_core::mcp::{self, ItemError, RpcError};
use mt_core::meta::{Table, View};
use mt_core::query::{Conj, FilterGroup, FilterNode, Maybe};
use mt_core::record::{Record, TableSchema};
use mt_core::role::Role;
use mt_db::{DEFAULT_WORKSPACE_ID, records, stats, tables};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::error::ApiError;
use crate::identity::{Identity, Via};
use crate::state::AppState;
use crate::{live::meta_changed_by, scope};

mod protocol;

/// MCP key 的明文前缀。`mt_` 开头的是个人令牌，两套互不认。
pub const KEY_PREFIX: &str = "mtk_";
/// 一次请求体的上限：工具参数都很小，1 MB 足够。
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// 认证通过的上下文。
struct Ctx {
    st: AppState,
    key_id: Uuid,
    base_id: Uuid,
    write: bool,
    ident: Identity,
}

/// 唯一入口：`any(mcp::endpoint)`（合同 §1.1 的 D1）。
pub async fn endpoint(State(st): State<AppState>, req: Request) -> Response {
    if req.method() != Method::POST {
        return method_not_allowed();
    }
    // MCP 的 Origin 检查独立于浏览器 Cookie 的跨站防护，显式凭据也要校验来源。
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let allowed = origin.to_str().ok().is_some_and(|origin| {
            crate::identity::external_origin(req.headers())
                .is_some_and(|own| own.eq_ignore_ascii_case(origin))
                || st.allowed_origins().iter().any(|o| o == origin)
        });
        if !allowed {
            return ApiError(AppError::new(
                ErrorCode::OriginRejected,
                "MCP 请求来源不允许",
            ))
            .into_response();
        }
    }
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    let Some(raw) = api_key(&headers) else {
        return ApiError(AppError::new(
            ErrorCode::AuthenticationRequired,
            "缺少 MCP key（X-API-Key 或 Authorization: Bearer mtk_…）",
        ))
        .into_response();
    };
    let ctx = match authenticate(&st, &raw).await {
        Ok(c) => c,
        Err(e) => return ApiError(e).into_response(),
    };
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let essence = v
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            essence == "application/json"
                || (essence.starts_with("application/") && essence.ends_with("+json"))
        });
    if !json_type {
        return ApiError(AppError::new(
            ErrorCode::UnsupportedMediaType,
            "Content-Type 必须是 application/json",
        ))
        .into_response();
    }
    // 每个 key 一个桶（合同 §1.7）：超了 429，不进入工具
    if !st.mcp_throttle.allow(ctx.key_id) {
        return ApiError(
            AppError::new(ErrorCode::RateLimitExceeded, "调用太频繁，请稍后再试").retryable(),
        )
        .into_response();
    }
    let bytes = match to_bytes(body, MAX_REQUEST_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError(AppError::new(
                ErrorCode::PayloadTooLarge,
                format!("请求体超过 {} MB", MAX_REQUEST_BYTES / 1024 / 1024),
            ))
            .into_response();
        }
    };
    let reply = handle(&ctx, &headers, &bytes).await;
    let status = match &reply {
        Reply::Json(_) => StatusCode::OK,
        Reply::HttpError(status, _) => *status,
        Reply::Accepted => StatusCode::ACCEPTED,
    };
    match reply {
        Reply::Json(v) => (status, Json(v)).into_response(),
        Reply::HttpError(_, v) => (status, Json(v)).into_response(),
        Reply::Accepted => status.into_response(),
    }
}

fn method_not_allowed() -> Response {
    let mut res = (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({
            "jsonrpc": "2.0",
            "error": { "code": -32000, "message": "Method not allowed." },
            "id": null,
        })),
    )
        .into_response();
    res.headers_mut()
        .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
    res
}

/// 从请求头取 key：`X-API-Key` 优先，其次 `Authorization: Bearer mtk_…`。
fn api_key(headers: &HeaderMap) -> Option<String> {
    if let Some(v) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = raw.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    token.starts_with(KEY_PREFIX).then(|| token.to_string())
}

/// 认 key：不对 / 过期 / 撤销 / 创建人停用 / Base 进了回收站 → 401 MCP_KEY_INVALID。
async fn authenticate(st: &AppState, raw: &str) -> Result<Ctx, AppError> {
    let hash = mt_auth::token_hash(raw);
    let found = mt_db::mcp_keys::load(&st.pools.meta, DEFAULT_WORKSPACE_ID, &hash).await?;
    let Some(k) = found else {
        return Err(invalid_key("这个 key 不存在、已撤销或已过期"));
    };
    if !k.active {
        return Err(invalid_key("key 的创建人已被停用"));
    }
    if !k.base_alive {
        return Err(invalid_key("key 绑定的数据空间已在回收站里"));
    }
    if k.role.is_none() {
        return Err(invalid_key("key 的创建人已不在空间中"));
    }
    let key_id = k.key.id;
    let pool = st.pools.meta.clone();
    tokio::spawn(async move {
        let _ = mt_db::mcp_keys::touch(&pool, key_id).await;
    });
    let write = k.key.scopes.iter().any(|s| s == "write")
        && k.role.is_some_and(|role| role >= Role::Editor);
    Ok(Ctx {
        st: st.clone(),
        key_id,
        base_id: k.key.base_id,
        write,
        ident: Identity {
            user_id: k.key.created_by,
            name: k.key.created_by_name.clone(),
            email: None,
            role: k.role,
            // 令牌最多按 editor 算（与个人令牌同一规矩）
            via: Via::Token { id: key_id, write },
        },
    })
}

fn invalid_key(message: &str) -> AppError {
    AppError::new(ErrorCode::McpKeyInvalid, message)
}

enum Reply {
    Json(Value),
    HttpError(StatusCode, Value),
    /// `notifications/initialized`：通知不需要响应体。
    Accepted,
}

/// 分派 JSON-RPC 方法（合同 §1.1 的 D2）。
async fn handle(ctx: &Ctx, headers: &HeaderMap, bytes: &[u8]) -> Reply {
    let req = match mcp::Request::parse(bytes) {
        Ok(r) => r,
        Err(e) => return Reply::Json(e.to_json()),
    };
    let modern = match protocol::validate(headers, &req) {
        Ok(modern) => modern,
        Err(e) => return Reply::HttpError(e.status, e.body),
    };
    // 通知永远不执行工具，避免无响应的写操作。
    if req.is_notification() {
        return Reply::Accepted;
    }
    let id = req.id.clone().unwrap_or(Value::Null);
    let result = |value| {
        mcp::result_json(
            id.clone(),
            if modern {
                protocol::complete(value)
            } else {
                value
            },
        )
    };
    match req.method.as_str() {
        "server/discover" if modern => Reply::Json(mcp::result_json(id, mcp::discover_result())),
        "initialize" if !modern => {
            let requested = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            Reply::Json(result(mcp::initialize_result(requested)))
        }
        "ping" => Reply::Json(result(json!({}))),
        "tools/list" => {
            if req.params.as_ref().and_then(|p| p.get("cursor")).is_some() {
                return Reply::Json(RpcError::invalid_params(id, "工具目录不使用游标").to_json());
            }
            let mut list = json!({ "tools": mcp::available_tools(ctx.write) });
            if modern {
                list["ttlMs"] = json!(60000);
                list["cacheScope"] = json!("private");
            }
            Reply::Json(result(list))
        }
        "tools/call" => {
            let mut reply = call_tool(ctx, id, req.params.as_ref()).await;
            if modern && reply.get("result").is_some() {
                reply["result"] = protocol::complete(reply["result"].clone());
            }
            Reply::Json(reply)
        }
        other if modern => Reply::HttpError(
            StatusCode::NOT_FOUND,
            RpcError::method_not_found(id, other).to_json(),
        ),
        other => Reply::Json(RpcError::method_not_found(id, other).to_json()),
    }
}

/// 一次工具调用。工具级失败一律进 `result.isError`，不走 JSON-RPC error。
async fn call_tool(ctx: &Ctx, id: Value, params: Option<&Value>) -> Value {
    let Some(name) = params
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return RpcError::invalid_params(id, "tools/call 缺少 name").to_json();
    };
    if !mcp::is_tool(&name) {
        return RpcError::invalid_params(id, format!("没有这个工具：{name}")).to_json();
    }
    let args = params.and_then(|p| p.get("arguments"));
    let started = std::time::Instant::now();
    let result = run_tool(ctx, &name, args).await;
    let ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    match result {
        Ok(v) => {
            let bytes = v.to_string().len() as i32;
            audit(ctx, &name, true, None, ms, Some(bytes)).await;
            tracing::info!(key = %ctx.key_id, base = %ctx.base_id, tool = %name, ms, bytes, "MCP 工具调用");
            mcp::result_json(id, mcp::ok_result(v))
        }
        Err(e) => {
            audit(ctx, &name, false, Some(e.code.code()), ms, None).await;
            tracing::warn!(key = %ctx.key_id, base = %ctx.base_id, tool = %name, code = %e.code, ms, "MCP 工具调用失败");
            mcp::result_json(id, mcp::err_result(&e))
        }
    }
}

/// 落一行 mcp_call（方案 §4.4）。只记工具名与度量，不记参数值；写失败只 warn。
async fn audit(
    ctx: &Ctx,
    tool: &str,
    success: bool,
    code: Option<&str>,
    ms: i32,
    result_bytes: Option<i32>,
) {
    let key_id = ctx.key_id;
    let base_id = ctx.base_id;
    let user_id = ctx.ident.user_id;
    let res = mt_db::mcp_calls::insert(
        &ctx.st.pools.meta,
        &mt_db::mcp_calls::NewCall {
            key_id,
            base_id,
            user_id,
            tool: tool.to_string(),
            success,
            code: code.map(str::to_string),
            ms,
            result_bytes,
        },
    )
    .await;
    if let Err(e) = res {
        tracing::warn!(key = %key_id, base = %base_id, tool, error = %e, "MCP 调用审计写入失败");
    }
}
/// 工具实现。每个工具都先解析参数，再走与 REST 相同的权限与仓储入口。
async fn run_tool(ctx: &Ctx, name: &str, args: Option<&Value>) -> Result<Value, AppError> {
    if mcp::needs_write(name) && !ctx.write {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            format!("{name} 需要 write 权限和编辑者角色"),
        ));
    }
    mcp::validate_arguments(name, args)?;
    match name {
        "getBaseInfo" => base_info(ctx).await,
        "listTables" => list_tables(ctx).await,
        "getTableSchema" => table_schema(ctx, args).await,
        "listViews" => list_views(ctx, args).await,
        "queryRecords" => query_records(ctx, args).await,
        "getRecord" => get_record(ctx, args).await,
        "countRecords" => count_records(ctx, args).await,
        "aggregate" => aggregate(ctx, args).await,
        "createRecords" => create_records(ctx, args).await,
        "updateRecords" => update_records(ctx, args).await,
        "deleteRecords" => delete_records(ctx, args).await,
        "createTable" => create_table(ctx, args).await,
        "updateTable" => update_table(ctx, args).await,
        "createField" => create_field(ctx, args).await,
        "updateField" => update_field(ctx, args).await,
        other => Err(AppError::internal(format!("工具没有实现：{other}"))),
    }
}

/// 表名或表 id → 表。表必须在这个 key 绑的 Base 里，否则 404 MCP_BASE_MISMATCH。
async fn find_table(ctx: &Ctx, raw: &str) -> Result<mt_core::meta::Table, AppError> {
    let all = tables::list_by_base(&ctx.st.pools.meta, ctx.base_id).await?;
    let found = if let Ok(id) = Uuid::parse_str(raw) {
        all.iter().find(|t| t.id == id)
    } else {
        all.iter().find(|t| t.name == raw)
    };
    match found {
        Some(t) => {
            let mut table = t.clone();
            table.views.retain(|v| crate::views::can_see(v, &ctx.ident));
            Ok(table)
        }
        None => {
            // 表存在但在别的 Base 里 → 明确说「越界」，而不是「不存在」
            if let Ok(id) = Uuid::parse_str(raw)
                && tables::get(&ctx.st.pools.meta, id).await.is_ok()
            {
                return Err(AppError::new(
                    ErrorCode::McpBaseMismatch,
                    format!("表 {raw} 不在此密钥绑定的数据空间里"),
                ));
            }
            Err(AppError::new(
                ErrorCode::ResourceNotFound,
                format!("没有这张表：{raw}"),
            ))
        }
    }
}

async fn base_info(ctx: &Ctx) -> Result<Value, AppError> {
    let base = mt_db::bases::get(&ctx.st.pools.meta, ctx.base_id).await?;
    let list = tables::list_by_base(&ctx.st.pools.meta, ctx.base_id).await?;
    let items: Vec<Value> = list
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "primaryFieldId": t.primary_field_id,
                "fieldCount": t.fields.len(),
            })
        })
        .collect();
    Ok(json!({
        "base": { "id": base.id, "name": base.name, "icon": base.icon },
        "tables": items,
    }))
}

async fn list_tables(ctx: &Ctx) -> Result<Value, AppError> {
    let list = tables::list_by_base(&ctx.st.pools.meta, ctx.base_id).await?;
    let items: Vec<Value> = list
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "description": t.description,
                "primaryFieldId": t.primary_field_id,
                "viewCount": t.views.iter().filter(|v| crate::views::can_see(v, &ctx.ident)).count(),
            })
        })
        .collect();
    Ok(json!({ "tables": items }))
}

async fn table_schema(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw).await?;
    visible_table_json(ctx, table).await
}

async fn visible_table_json(ctx: &Ctx, mut table: mt_core::meta::Table) -> Result<Value, AppError> {
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    table.fields = sc.visible_schema(&table.schema()).fields;
    table.views.retain(|v| crate::views::can_see(v, &ctx.ident));
    Ok(table_json(&table))
}

fn table_json(table: &mt_core::meta::Table) -> Value {
    let views: Vec<Value> = table
        .views
        .iter()
        .map(|v| json!({ "id": v.id, "name": v.name, "kind": v.kind }))
        .collect();
    json!({
        "table": { "id": table.id, "name": table.name, "description": table.description,
                   "primaryFieldId": table.primary_field_id },
        "fields": table.fields,
        "views": views,
    })
}

fn input<T: serde::de::DeserializeOwned>(
    value: Option<&Value>,
    field: &str,
) -> Result<T, AppError> {
    let value = value.ok_or_else(|| mt_core::field::invalid(field, "必填"))?;
    serde_json::from_value(value.clone()).map_err(|e| mt_core::field::invalid(field, e))
}

async fn create_table(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    mt_db::permissions::require_full(
        &ctx.st.pools.meta,
        ctx.ident
            .effective_role()
            .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有操作权限"))?,
        Some(ctx.base_id),
    )
    .await?;
    let input = input(args, "arguments")?;
    let table = tables::create(
        &ctx.st.pools.meta,
        &ctx.st.pools.ddl,
        ctx.base_id,
        ctx.ident.user_id,
        input,
    )
    .await?;
    meta_changed_by(
        &ctx.st,
        &ctx.ident,
        ActorKind::Mcp,
        mt_core::live::Entity::Table,
        "create",
        table.id,
    )
    .await;
    visible_table_json(ctx, table).await
}

async fn update_table(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    mt_db::permissions::require_full(
        &ctx.st.pools.meta,
        ctx.ident
            .effective_role()
            .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有操作权限"))?,
        Some(ctx.base_id),
    )
    .await?;
    let table = find_table(ctx, &mcp::parse_table_arg(args)?).await?;
    let changes = input(args.and_then(|a| a.get("changes")), "changes")?;
    let updated = tables::patch(&ctx.st.pools.meta, table.id, changes).await?;
    meta_changed_by(
        &ctx.st,
        &ctx.ident,
        ActorKind::Mcp,
        mt_core::live::Entity::Table,
        "update",
        updated.id,
    )
    .await;
    visible_table_json(ctx, updated).await
}

async fn create_field(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    mt_db::permissions::require_full(
        &ctx.st.pools.meta,
        ctx.ident
            .effective_role()
            .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有操作权限"))?,
        Some(ctx.base_id),
    )
    .await?;
    let table = find_table(ctx, &mcp::parse_table_arg(args)?).await?;
    let field = input(args.and_then(|a| a.get("field")), "field")?;
    let field = tables::add_field(&ctx.st.pools.meta, table.id, ctx.ident.user_id, field).await?;
    meta_changed_by(
        &ctx.st,
        &ctx.ident,
        ActorKind::Mcp,
        mt_core::live::Entity::Field,
        "create",
        field.id,
    )
    .await;
    Ok(json!({ "field": field }))
}

async fn update_field(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    mt_db::permissions::require_full(
        &ctx.st.pools.meta,
        ctx.ident
            .effective_role()
            .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有操作权限"))?,
        Some(ctx.base_id),
    )
    .await?;
    let table = find_table(ctx, &mcp::parse_table_arg(args)?).await?;
    let raw = args
        .and_then(|a| a.get("field"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| mt_core::field::invalid("field", "必填"))?;
    let schema = table.schema();
    let field = mcp::find_field(&schema, raw)?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    if sc.hides(field.id) || sc.freezes(field.id) {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "没有修改这个字段的权限",
        ));
    }
    let changes = input(args.and_then(|a| a.get("changes")), "changes")?;
    let updated = tables::patch_field(&ctx.st.pools.data, field.id, changes, actor_of(ctx)).await?;
    meta_changed_by(
        &ctx.st,
        &ctx.ident,
        ActorKind::Mcp,
        mt_core::live::Entity::Field,
        "update",
        updated.id,
    )
    .await;
    Ok(json!({ "field": updated }))
}

async fn list_views(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw).await?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let visible = sc.visible_schema(&table.schema());
    let names: std::collections::HashMap<Uuid, &str> = table
        .fields
        .iter()
        .filter(|f| visible.get(f.id).is_some())
        .map(|f| (f.id, f.name.as_str()))
        .collect();
    let views: Vec<Value> = table
        .views
        .iter()
        .map(|v| {
            let visible_fields: Vec<&str> = v
                .config
                .field_order
                .iter()
                .filter(|id| !v.config.hidden_field_ids.contains(id))
                .filter_map(|id| names.get(id).copied())
                .collect();
            let filter_visible = v
                .config
                .filter
                .as_ref()
                .is_none_or(|f| filter_visible(f, &visible));
            let sort: Vec<_> = v
                .config
                .sort
                .iter()
                .filter(|s| visible.get_str(&s.field_id).is_some())
                .collect();
            json!({
                "id": v.id,
                "name": v.name,
                "kind": v.kind,
                "filter": if filter_visible { v.config.filter.as_ref() } else { None },
                "sort": sort,
                "visibleFields": visible_fields,
            })
        })
        .collect();
    Ok(json!({ "views": views }))
}

fn filter_visible(group: &FilterGroup, schema: &TableSchema) -> bool {
    group.children.iter().all(|node| match node {
        FilterNode::Rule(rule) => schema.get_str(&rule.field_id).is_some(),
        FilterNode::Group(group) => filter_visible(group, schema),
    })
}

/// 视图只在指定表中查找，保存的筛选始终与请求筛选合并。
fn requested_view<'a>(
    table: &'a Table,
    schema: &TableSchema,
    args: Option<&Value>,
) -> Result<Option<&'a View>, AppError> {
    let Some(raw) = args.and_then(|a| a.get("view")).and_then(Value::as_str) else {
        return Ok(None);
    };
    let mut matches = table
        .views
        .iter()
        .filter(|v| v.name == raw || v.id.to_string() == raw);
    let view = matches.next().ok_or_else(|| {
        AppError::new(ErrorCode::ResourceNotFound, format!("没有这个视图：{raw}"))
    })?;
    if matches.next().is_some() {
        return Err(mcp::bad_args("视图名称不唯一，请使用视图 id"));
    }
    if view
        .config
        .filter
        .as_ref()
        .is_some_and(|f| !filter_visible(f, schema))
        || view
            .config
            .sort
            .iter()
            .any(|s| schema.get_str(&s.field_id).is_none())
    {
        return Err(AppError::new(ErrorCode::Forbidden, "视图引用了不可见字段"));
    }
    Ok(Some(view))
}

fn with_view_filter(filter: Option<FilterGroup>, view: Option<&View>) -> Option<FilterGroup> {
    let saved = view.and_then(|v| v.config.filter.clone());
    match (saved, filter) {
        (Some(saved), Some(filter)) => Some(FilterGroup {
            conj: Conj::And,
            children: vec![FilterNode::Group(saved), FilterNode::Group(filter)],
        }),
        (saved, filter) => saved.or(filter),
    }
}

fn names_requested(args: Option<&Value>) -> bool {
    args.and_then(|a| a.get("valueFormat"))
        .and_then(Value::as_str)
        == Some("names")
}

/// 一条记录 → `{id, version, createdAt, updatedAt, fields:{字段名:值}}`（合同 §1.4）。
fn record_json(schema: &TableSchema, rec: &Record, only: Option<&[Uuid]>, names: bool) -> Value {
    let mut fields = Map::new();
    let data = rec.data.as_object();
    for f in &schema.fields {
        if let Some(only) = only
            && !only.contains(&f.id)
        {
            continue;
        }
        let mut v = if f.ty.is_derived() {
            rec.derived.as_ref().and_then(|m| m.get(&f.id.to_string()))
        } else {
            data.and_then(|m| m.get(&f.id.to_string()))
        }
        .cloned()
        .unwrap_or(Value::Null);
        if names {
            let choice_name = |v: &Value| {
                v.as_str()
                    .and_then(|id| f.choices().iter().find(|c| c.id == id))
                    .map(|c| Value::String(c.name.clone()))
                    .unwrap_or_else(|| v.clone())
            };
            match f.ty {
                FieldType::SingleSelect => v = choice_name(&v),
                FieldType::MultiSelect => {
                    if let Some(items) = v.as_array() {
                        v = Value::Array(items.iter().map(choice_name).collect());
                    }
                }
                _ => {}
            }
        }
        fields.insert(f.name.clone(), v);
    }
    json!({
        "id": rec.id,
        "version": rec.version,
        "createdAt": rec.created_at,
        "updatedAt": rec.updated_at,
        "fields": fields,
    })
}

async fn query_records(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    // 先看 table 参数（解析器要 schema 才能翻字段名，所以先取表）
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let schema = sc.visible_schema(&table.schema());
    let mut parsed = mcp::parse_query_args(&schema, args)?;
    let view = requested_view(&table, &schema, args)?;
    if let Some(view) = view {
        parsed.query.filter =
            Maybe::Set(with_view_filter(parsed.query.filter.into_opt(), Some(view)));
        if args.and_then(|a| a.get("sort")).is_none() {
            parsed.query.sort = Maybe::Set(Some(view.config.sort.clone()));
        }
    }
    let mut truncated = false;
    loop {
        let page = records::search_in(
            &ctx.st.pools.data,
            &schema,
            &parsed.query,
            None,
            Vec::new(),
            ctx.st.default_tz(),
            &sc,
        )
        .await?;
        let records: Vec<Value> = page
            .records
            .iter()
            .map(|r| record_json(&schema, r, parsed.fields.as_deref(), names_requested(args)))
            .collect();
        let result = json!({ "records": records, "page": { "limit": page.limit,
            "nextCursor": page.next_cursor, "total": page.total }, "truncated": truncated });
        if result.to_string().len() <= mcp::MAX_RESULT_BYTES {
            return Ok(result);
        }
        // 重新查询较小的一页，让游标指向最后一条实际返回的记录。
        let count = result["records"].as_array().map_or(0, Vec::len);
        if count <= 1 {
            return Err(AppError::new(
                ErrorCode::PayloadTooLarge,
                "单条记录过大，请用 fields 选择需要的字段",
            ));
        }
        parsed.query.limit = Some((count / 2) as u64);
        truncated = true;
    }
}

async fn get_record(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let (raw_table, id) = mcp::parse_record_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let schema = table.schema();
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let rec = records::get_in(&ctx.st.pools.data, &schema, id, &sc, ctx.st.default_tz()).await?;
    if rec.table_id != table.id {
        return Err(AppError::new(
            ErrorCode::ResourceNotFound,
            "这条记录不在这个表里",
        ));
    }
    let visible = sc.visible_schema(&schema);
    let fields = mcp::parse_projection(&visible, args)?;
    Ok(json!({ "record": record_json(&visible, &rec, fields.as_deref(), names_requested(args)) }))
}

async fn count_records(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let schema = sc.visible_schema(&table.schema());
    let (_, filter) = mcp::parse_count_args(&schema, args)?;
    let filter = with_view_filter(filter, requested_view(&table, &schema, args)?);
    let mut q = mt_core::query::RecordQuery {
        limit: Some(1),
        ..Default::default()
    };
    q.filter = mt_core::query::Maybe::Set(filter);
    let page = records::search_in(
        &ctx.st.pools.data,
        &schema,
        &q,
        None,
        Vec::new(),
        ctx.st.default_tz(),
        &sc,
    )
    .await?;
    Ok(json!({ "count": page.total.unwrap_or(0) }))
}

async fn aggregate(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let schema = sc.visible_schema(&table.schema());
    let (_, mut q) = mcp::parse_aggregate_args(&schema, args)?;
    q.filter = Maybe::Set(with_view_filter(
        q.filter.into_opt(),
        requested_view(&table, &schema, args)?,
    ));
    let groups = stats::stats_in(
        &ctx.st.pools.data,
        &schema,
        &q,
        None,
        ctx.st.default_tz(),
        &sc,
    )
    .await?;
    // 汇总项按下标对齐（合同 §1.4 的 values 是「字段名 + fn」）
    let out: Vec<Value> = groups
        .iter()
        .map(|g| {
            let mut values = Map::new();
            for (i, agg) in q.aggregates.iter().enumerate() {
                let name = schema
                    .get(agg.field_id)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| agg.field_id.to_string());
                values.insert(
                    format!("{}#{}", name, agg.func.as_str()),
                    g.values
                        .get(&i.to_string())
                        .cloned()
                        .flatten()
                        .unwrap_or(Value::Null),
                );
            }
            let key = if q.group_by.is_empty() {
                Value::Null
            } else {
                g.label
                    .clone()
                    .map(Value::String)
                    .unwrap_or_else(|| g.value.clone())
            };
            json!({ "key": key, "count": g.count, "values": values })
        })
        .collect();
    Ok(json!({ "groups": out }))
}
async fn create_records(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let schema = table.schema();
    let (_, items) = mcp::parse_create_args(&schema, args)?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let actor = actor_of(ctx);
    let mut created = Vec::with_capacity(items.len());
    let mut errors: Vec<Value> = Vec::new();
    for (i, data) in items.into_iter().enumerate() {
        let data = match data {
            Ok(data) => data,
            Err(e) => {
                errors.push(ItemError::from_err(i, &e).to_json());
                continue;
            }
        };
        let body = Value::Object(data);
        match records::insert_in(
            &ctx.st.pools.data,
            &schema,
            actor,
            body,
            &sc,
            ctx.st.default_tz(),
        )
        .await
        {
            Ok(rec) => created.push(json!({ "id": rec.id, "version": rec.version })),
            Err(e) => errors.push(ItemError::from_err(i, &e).to_json()),
        }
    }
    let mut out = json!({ "created": created });
    if !errors.is_empty() {
        let all_failed = out["created"].as_array().is_some_and(|a| a.is_empty());
        out["errors"] = Value::Array(errors);
        if all_failed {
            return Err(AppError::new(
                ErrorCode::ValidationFailed,
                "所有记录都没写进去，看 errors",
            )
            .with_details(out));
        }
    }
    Ok(out)
}

async fn update_records(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let schema = table.schema();
    let (_, items) = mcp::parse_update_args(&schema, args)?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let actor = actor_of(ctx);
    let mut updated = Vec::with_capacity(items.len());
    let mut errors: Vec<Value> = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        let item = match item {
            Ok(item) => item,
            Err(e) => {
                errors.push(ItemError::from_err(i, &e).to_json());
                continue;
            }
        };
        let body = Value::Object(item.fields);
        match records::update_in(
            &ctx.st.pools.data,
            &schema,
            actor,
            item.id,
            item.expected_version,
            body,
            &sc,
            ctx.st.default_tz(),
        )
        .await
        {
            Ok(rec) => updated.push(json!({ "id": rec.id, "version": rec.version })),
            Err(e) => errors.push(ItemError::from_err(i, &e).to_json()),
        }
    }
    let mut out = json!({ "updated": updated });
    if !errors.is_empty() {
        let all_failed = out["updated"].as_array().is_some_and(|a| a.is_empty());
        out["errors"] = Value::Array(errors);
        if all_failed {
            return Err(AppError::new(
                ErrorCode::ValidationFailed,
                "所有记录都没改成功，看 errors",
            )
            .with_details(out));
        }
    }
    Ok(out)
}

async fn delete_records(ctx: &Ctx, args: Option<&Value>) -> Result<Value, AppError> {
    let raw_table = mcp::parse_table_arg(args)?;
    let table = find_table(ctx, &raw_table).await?;
    let schema = table.schema();
    let (_, items) = mcp::parse_delete_args(args)?;
    let sc = scope::for_table(&ctx.st, &ctx.ident, table.id)
        .await
        .map_err(|e| e.0)?;
    let actor = actor_of(ctx);
    let mut deleted = Vec::with_capacity(items.len());
    let mut errors: Vec<Value> = Vec::new();
    for (i, (id, expected)) in items.into_iter().enumerate() {
        match records::delete_in(
            &ctx.st.pools.data,
            &schema,
            actor,
            id,
            expected,
            &sc,
            ctx.st.default_tz(),
        )
        .await
        {
            Ok(()) => deleted.push(json!(id)),
            Err(e) => errors.push(ItemError::from_err(i, &e).to_json()),
        }
    }
    let mut out = json!({ "deleted": deleted });
    if !errors.is_empty() {
        let all_failed = out["deleted"].as_array().is_some_and(|a| a.is_empty());
        out["errors"] = Value::Array(errors);
        if all_failed {
            return Err(
                AppError::new(ErrorCode::ValidationFailed, "一条都没删掉，看 errors")
                    .with_details(out),
            );
        }
    }
    Ok(out)
}

/// 写操作算在 key 的创建人头上，但种类记「智能体」（合同 §1.7）。
fn actor_of(ctx: &Ctx) -> mt_db::Actor {
    mt_db::Actor {
        workspace_id: DEFAULT_WORKSPACE_ID,
        user_id: ctx.ident.user_id,
        kind: ActorKind::Mcp,
    }
}
