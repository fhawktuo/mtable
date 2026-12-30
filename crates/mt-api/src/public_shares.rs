//! S1 视图公开链接（合同 docs/API-M11.md）。
//!
//! 两类接口：
//! - 管理（admin，只认会话）：创建 / 列表 / 轮换 / 撤销。token 原文只在创建与轮换的响应里出现一次，
//!   库里只有摘要；审计记链接 id、操作、版本，不记 token 与密码。
//! - 访客（匿名）：用 token（+ 密码）换短期授权，再凭授权取 meta / rows / stats。每个请求都重验
//!   时效、撤销、目标视图、发布人**此刻**的权限；范围 = 发布时快照 AND 发布人当前范围 AND 视图筛选 AND 请求内收窄。

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, Utc};
use mt_core::{
    error::{AppError, ErrorCode},
    field::{FieldDef, FieldType, invalid},
    meta::{View, ViewKind},
    query::{
        FilterGroup, FilterNode, Maybe, QueryCtx, RecordQuery, SelectSql, SortItem, compile_filter,
    },
    record::TableSchema,
    role::Role,
    scope::{Scope, ScopeKey},
    share::{self, GRANT_PREFIX, GrantClaims, MAX_PUBLIC_COLUMNS},
    stats::{Aggregate, StatsQuery},
};
use mt_db::{
    DEFAULT_WORKSPACE_ID,
    error::not_found,
    members::member_get,
    permissions,
    public_shares::{self, NewPublicShare, PublicShare},
    tables::{get_view, load_schema},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body, Id},
    identity::{ClientIp, Ident},
    scope,
    state::AppState,
};

// ══ 管理 ══

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateLink {
    /// 要公开的字段；空数组、超过 [MAX_PUBLIC_COLUMNS]、重复都拒绝。
    field_ids: Vec<Uuid>,
    #[serde(default)]
    filter_ids: Vec<Uuid>,
    /// 可选密码（4–64 字符）；空串 = 不设。
    password: Option<String>,
    /// 可选有效期（RFC3339，必须在未来且不超过 365 天）。
    expires_at: Option<chrono::DateTime<Utc>>,
}

fn link_info(s: &PublicShare, creator: Option<&str>) -> Value {
    json!({
        "id": s.id,
        "viewId": s.target_id,
        "version": s.version,
        "fieldIds": s.field_ids,
        "hasPassword": s.password_hash.is_some(),
        "expiresAt": s.expires_at,
        "createdAt": s.created_at,
        "updatedAt": s.updated_at,
        "createdBy": { "id": s.created_by, "name": creator },
    })
}

/// `POST /views/{id}/public-links`：发布一条链接。只有网格视图；视图筛选不能含「当前用户」；
/// 字段必须是发布人此刻看得见、且类型允许公开的。
pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(body): Body<CreateLink>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !body.filter_ids.is_empty() {
        return Err(invalid("filterIds", "仅仪表盘可设置公开筛选").into());
    }
    let view = get_view(&st.pools.meta, view_id).await?;
    if view.visible_roles.is_some() {
        return Err(invalid("visibleRoles", "受限视图不能创建公开链接").into());
    }
    validate_projection(&view, |id| body.field_ids.contains(&id))?;
    if body
        .field_ids
        .iter()
        .any(|id| view.config.hidden_field_ids.contains(id))
    {
        return Err(invalid("fieldIds", "请先在视图中显示要公开的字段").into());
    }
    if share::has_dynamic_value(view.config.filter.as_ref()) {
        return Err(invalid("filter", "视图筛选里有「当前用户」这类动态条件，不能发布").into());
    }
    let schema = load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    if sc.no_rows {
        return Err(invalid("view", "当前权限下一行都不可见，没有可公开的内容").into());
    }
    check_columns(&body.field_ids, &schema, &sc, true)?;
    let mut related = std::collections::BTreeMap::new();
    for target in body
        .field_ids
        .iter()
        .filter_map(|id| schema.get(*id))
        .filter_map(|field| field.link_options().map(|options| options.0))
        .collect::<std::collections::BTreeSet<_>>()
    {
        related.insert(target, scope::for_table(&st, &ident, target).await?);
    }
    let password = body.password.as_deref().filter(|p| !p.is_empty());
    share::validate_password(password)?;
    share::validate_expiry(body.expires_at, Utc::now())?;
    let password_hash = match password {
        Some(p) => Some(mt_auth::hash_password(p)?),
        None => None,
    };
    let token = mt_auth::random_token()?;
    let created = public_shares::create_target(
        &st.pools.meta,
        NewPublicShare {
            target_id: view_id,
            created_by: ident.user_id,
            field_ids: body.field_ids,
            filter: view.config.filter.clone(),
            scope: sc,
            token_hash: mt_auth::token_hash(&token),
            password_hash,
            expires_at: body.expires_at,
        },
        &view.name,
        "view",
        Some(json!({"relatedScopes":related})),
    )
    .await?;
    let mut out = link_info(&created, Some(&ident.name));
    out["token"] = json!(token);
    Ok((StatusCode::CREATED, Json(out)))
}

fn validate_projection(view: &View, published: impl Fn(Uuid) -> bool) -> Result<(), AppError> {
    let config = &view.config;
    let valid = match view.kind {
        ViewKind::Grid => true,
        ViewKind::Kanban => config.group_field_id.is_some_and(published),
        ViewKind::Calendar => {
            config.start_field_id.is_some_and(&published)
                && config.end_field_id.is_none_or(published)
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(invalid(
            "view",
            "支持网格、公开分组字段的看板，以及公开起止字段的日历",
        ))
    }
}

/// 白名单里的每个字段：存在、类型可公开、发布人此刻看得见——按**可见 schema** 判定，
/// 依赖隐藏列的公式列也算看不见（否则发布时能勾上、读时又被静默剔除）。
fn column_publishable(ty: FieldType, view: bool) -> bool {
    share::column_publishable(ty) || (view && (ty.is_link() || ty.is_file()))
}

fn check_columns(
    field_ids: &[Uuid],
    schema: &TableSchema,
    sc: &Scope,
    view: bool,
) -> Result<(), AppError> {
    if field_ids.is_empty() {
        return Err(invalid("fieldIds", "至少选一个要公开的字段"));
    }
    if field_ids.len() > MAX_PUBLIC_COLUMNS {
        return Err(invalid(
            "fieldIds",
            format!("一条链接最多公开 {MAX_PUBLIC_COLUMNS} 个字段"),
        ));
    }
    let visible = sc.visible_schema(schema);
    let mut seen = std::collections::BTreeSet::new();
    for id in field_ids {
        if !seen.insert(*id) {
            return Err(invalid("fieldIds", "字段重复"));
        }
        let Some(f) = schema.get(*id) else {
            return Err(invalid("fieldIds", format!("字段不存在：{id}")));
        };
        if !column_publishable(f.ty, view) {
            return Err(invalid(
                "fieldIds",
                format!("字段「{}」的类型不能公开", f.name),
            ));
        }
        if visible.get(*id).is_none() {
            return Err(invalid(
                "fieldIds",
                format!("字段「{}」对你不可见或依赖你看不见的字段，不能公开", f.name),
            ));
        }
    }
    Ok(())
}

/// `GET /views/{id}/public-links`：未撤销的链接（包含过期记录），新的在前。不含 token。
pub async fn list(
    State(st): State<AppState>,
    _ident: Ident,
    Id(view_id): Id,
) -> Result<Json<Value>, ApiError> {
    get_view(&st.pools.meta, view_id).await?;
    let shares = public_shares::list_active(&st.pools.meta, view_id).await?;
    let members = mt_db::members::member_list(&st.pools.meta, DEFAULT_WORKSPACE_ID).await?;
    let items: Vec<Value> = shares
        .iter()
        .map(|s| {
            let name = members
                .iter()
                .find(|m| m.user_id == s.created_by)
                .map(|m| m.name.as_str());
            link_info(s, name)
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// `POST /public-links/{id}/rotate`：换 token、版本 +1。旧链接与旧授权立即失效。
pub async fn rotate(
    State(st): State<AppState>,
    _ident: Ident,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let share = public_shares::get(&st.pools.meta, id).await?;
    // 不要求视图还在：进了回收站的视图，链接照样要能轮换 / 撤销（管理权限与 Base 归属由路由层按链接回查）
    let view_name = if share.kind == "view" {
        public_shares::view_name(&st.pools.meta, share.target_id).await?
    } else {
        share.kind.clone()
    };
    let token = mt_auth::random_token()?;
    let rotated =
        public_shares::rotate(&st.pools.meta, id, &mt_auth::token_hash(&token), &view_name).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": rotated.id, "version": rotated.version, "token": token })),
    ))
}

/// `DELETE /public-links/{id}`：撤销（幂等）。
pub async fn revoke(
    State(st): State<AppState>,
    _ident: Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let share = public_shares::get(&st.pools.meta, id).await?;
    let view_name = if share.kind == "view" {
        public_shares::view_name(&st.pools.meta, share.target_id).await?
    } else {
        share.kind.clone()
    };
    public_shares::revoke(&st.pools.meta, id, &view_name).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ══ 访客 ══

/// 公开接口的成功与错误响应一律 `Cache-Control: no-store`：授权与数据不能进共享缓存，
/// 错误体里也带着分享的状态（关闭 / 需要密码）。挂在四条访客路由上（lib.rs）。
pub async fn no_store_layer(_req: Request, next: Next) -> Response {
    let mut res = next.run(_req).await;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// 成功响应的壳：同样是 no-store。
type NoStore = ([(header::HeaderName, &'static str); 1], Json<Value>);

fn no_store(v: Value) -> NoStore {
    ([(header::CACHE_CONTROL, "no-store")], Json(v))
}

/// 链接本身不可用（撤销 / 到期 / 目标没了 / 发布人不在 / 策略重建不了 / 没有可看的列）。
fn closed(reason: &str) -> AppError {
    AppError::new(ErrorCode::ViewShareClosed, "分享已关闭或失效")
        .with_details(json!({ "reason": reason }))
}

/// 链接在，但这次请求没资格看（缺密码 / 密码错 / 授权缺或失效）。
fn restricted(reason: &str) -> AppError {
    let message = match reason {
        "password_required" => "这个分享需要密码",
        "password_invalid" => "密码不对",
        "grant_missing" => "请先打开分享链接",
        "grant_expired" => "授权已过期，请重新打开分享链接",
        _ => "授权无效，请重新打开分享链接",
    };
    AppError::new(ErrorCode::ViewShareRestricted, message).with_details(json!({ "reason": reason }))
}

/// 访客此刻能看的东西：重验过的链接、目标视图、交集后的范围、公开列（白名单 ∩ 此刻可见）。
struct Live {
    share: PublicShare,
    view: View,
    schema: TableSchema,
    scope: Scope,
    columns: Vec<FieldDef>,
    publisher: (Uuid, Role),
}

/// 发布人**此刻**的范围（和登录用户走同一套判定；测试里的策略函数也照用）。
async fn current_scope(
    st: &AppState,
    user_id: Uuid,
    role: Role,
    table_id: Uuid,
) -> Result<Scope, AppError> {
    if let Some(policy) = &st.policy {
        let base_id = mt_db::tables::base_of(&st.pools.meta, table_id).await?;
        let mut sc = policy(&ScopeKey {
            workspace_id: DEFAULT_WORKSPACE_ID,
            user_id,
            role: Some(role),
            base_id,
            table_id: Some(table_id),
        });
        sc.user_id = Some(user_id);
        return Ok(sc);
    }
    permissions::for_table(&st.pools.meta, user_id, role, table_id).await
}

fn columns_of(share: &PublicShare, schema: &TableSchema, scope: &Scope) -> Vec<FieldDef> {
    let visible = scope.visible_schema(schema);
    share
        .field_ids
        .iter()
        .filter_map(|id| visible.get(*id))
        .filter(|f| column_publishable(f.ty, share.kind == "view"))
        .cloned()
        .collect()
}

/// 重验一条链接此刻是否可用；可用就给出上下文。`open` 与之后每个访客请求都走这里。
async fn load(st: &AppState, share: PublicShare, now: DateTime<Utc>) -> Result<Live, AppError> {
    if share.revoked_at.is_some() {
        return Err(closed("revoked"));
    }
    if share.expires_at.is_some_and(|t| t <= now) {
        return Err(closed("expired"));
    }
    if share.kind != "view" {
        return Err(closed("target_gone"));
    }
    let view = get_view(&st.pools.meta, share.target_id)
        .await
        .map_err(|_| closed("target_gone"))?;
    let schema = load_schema(&st.pools.meta, view.table_id).await?;
    let Some(publisher) =
        member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, share.created_by).await?
    else {
        return Err(closed("publisher_removed"));
    };
    if view.visible_roles.is_some() {
        return Err(closed("view_restricted"));
    }
    let current = current_scope(st, publisher.user_id, publisher.role, view.table_id).await?;
    let scope = Scope::intersect(&share.scope, &current);
    // 视图当前筛选含「当前用户」等动态值：创建时已经拒绝，但发布后管理员可能把视图改成这样。
    // 访客没有身份，这条筛选重建不了 → 按 policy_invalid 关闭；服务端日志写明原因，方便管理员排查是视图筛选所致
    if share::has_dynamic_value(view.config.filter.as_ref()) {
        tracing::warn!(
            share_id = %share.id,
            view_id = %view.id,
            "公开链接关闭（policy_invalid）：视图筛选含当前用户等动态值，发布后不可重建"
        );
        return Err(closed("policy_invalid"));
    }
    // 策略 / 筛选要能在当前 schema 上为访客重建：行级条件（快照 AND 当前）、发布时筛选、视图当前筛选
    // 任何一条引用了已删除的字段或不可筛的类型 → 拒绝，而不是让访客拿到 400 或半截数据
    scope
        .resolved_filter(&schema, view.config.filter.as_ref())
        .map_err(|_| closed("policy_invalid"))?;
    let ctx = QueryCtx {
        now,
        tz: st.default_tz(),
    };
    for g in [
        scope.row_filter.as_ref(),
        share.filter.as_ref(),
        view.config.filter.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let mut probe = SelectSql {
            where_sql: String::new(),
            order_sql: String::new(),
            params: Vec::new(),
        };
        let mut out = String::new();
        compile_filter(&schema, g, &ctx, &mut probe, &mut out)
            .map_err(|_| closed("policy_invalid"))?;
    }
    let columns: Vec<_> = columns_of(&share, &schema, &scope)
        .into_iter()
        .filter(|field| !view.config.hidden_field_ids.contains(&field.id))
        .collect();
    if columns.is_empty() {
        return Err(closed("columns_hidden"));
    }
    validate_projection(&view, |id| columns.iter().any(|field| field.id == id))
        .map_err(|_| closed("columns_hidden"))?;
    Ok(Live {
        share,
        view,
        schema,
        scope,
        columns,
        publisher: (publisher.user_id, publisher.role),
    })
}

fn grant_of(headers: &HeaderMap) -> Result<String, AppError> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .filter(|g| g.starts_with(GRANT_PREFIX))
        .map(str::to_string)
        .ok_or_else(|| restricted("grant_missing"))
}

/// 凭授权取上下文：先解码拿链接 id → 取链接 → 用链接的 token 摘要验签 → 版本 / 时效 → 重验。
async fn live(st: &AppState, headers: &HeaderMap) -> Result<Live, AppError> {
    let grant = grant_of(headers)?;
    let claims = share::decode_grant(&grant)?;
    let share = public_shares::get(&st.pools.meta, claims.share_id)
        .await
        .map_err(|_| closed("target_gone"))?;
    share::verify_grant(&share.token_hash, &grant)?;
    if claims.version != share.version {
        return Err(closed("rotated"));
    }
    let now = Utc::now();
    if claims.is_expired(now) {
        return Err(restricted("grant_expired"));
    }
    load(st, share, now).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Open {
    token: String,
    password: Option<String>,
}

/// `POST /public/shares/open`：token（+ 密码）→ 短期授权。token 不存在 404；撤销 / 到期 VIEW_SHARE_CLOSED；
/// 密码错 VIEW_SHARE_RESTRICTED 并限速。响应、日志、错误文本都不含 token 与密码哈希。
pub async fn open(
    State(st): State<AppState>,
    ClientIp(ip): ClientIp,
    Body(body): Body<Open>,
) -> Result<NoStore, ApiError> {
    let now = Utc::now();
    let share =
        match public_shares::by_token_hash(&st.pools.meta, &mt_auth::token_hash(&body.token))
            .await?
        {
            Some(s) => s,
            None => {
                // 跟有密码时花一样的时间，别从响应时间猜 token 是否存在；但这条路径会白烧一次 argon2，
                // 按 IP 限速（和密码错误限速同机制、独立的键），别被当成免费的算力消耗口
                let ip_key = (ip.clone().unwrap_or_default(), "unknown-token".to_string());
                if st.share_open_throttle.blocked(&ip_key) {
                    return Err(AppError::new(
                        ErrorCode::RateLimitExceeded,
                        "尝试次数过多，请稍后再试",
                    )
                    .into());
                }
                st.share_open_throttle.record(ip_key);
                if let Some(p) = body.password.as_deref() {
                    mt_auth::burn_a_hash(p);
                }
                return Err(not_found("分享").into());
            }
        };
    if share.revoked_at.is_some() {
        return Err(closed("revoked").into());
    }
    if !share.is_live(now) {
        return Err(closed("expired").into());
    }
    let key = (ip.unwrap_or_default(), share.id.to_string());
    if let Some(hash) = share.password_hash.as_deref() {
        let Some(pw) = body.password.as_deref().filter(|p| !p.is_empty()) else {
            return Err(restricted("password_required").into());
        };
        if st.share_throttle.blocked(&key) {
            return Err(AppError::new(
                ErrorCode::RateLimitExceeded,
                "密码错误次数过多，请稍后再试",
            )
            .into());
        }
        if !mt_auth::verify_password(pw, hash) {
            st.share_throttle.record(key);
            return Err(restricted("password_invalid").into());
        }
    }
    // 链接此刻还能用吗（目标在、发布人还在、策略能重建、有列可看）：不能就别发票据
    if share.kind == "view" {
        load(&st, share.clone(), now).await?;
    }
    let claims = GrantClaims::new(share.id, share.version, now);
    st.share_throttle.clear(&key);
    let grant = share::issue_grant(&share.token_hash, &claims);
    Ok(no_store(json!({
        "grant": grant,
        "expiresAt": claims.expires_at(),
        "kind": share.kind,
        "shareId": share.id,
        "version": share.version,
    })))
}

fn summaries_of(live: &Live) -> Vec<Aggregate> {
    live.view
        .config
        .summaries
        .iter()
        .flatten()
        .filter(|(id, _)| {
            live.columns
                .iter()
                .any(|c| c.id == **id && share::column_publishable(c.ty))
        })
        .map(|(field_id, func)| Aggregate {
            field_id: *field_id,
            func: *func,
        })
        .collect()
}

/// `GET /public/shares/meta`：标题、公开列（只带展示要用的选项）、列底统计定义。
pub async fn meta(State(st): State<AppState>, headers: HeaderMap) -> Result<NoStore, ApiError> {
    let live = live(&st, &headers).await?;
    let columns: Vec<Value> = live
        .columns
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "name": f.name,
                "type": f.ty,
                "primary": f.is_primary,
                "options": share::public_options(f.ty, &f.options),
            })
        })
        .collect();
    let summaries: Vec<Value> = summaries_of(&live)
        .iter()
        .map(|a| json!({ "fieldId": a.field_id, "fn": a.func }))
        .collect();
    Ok(no_store(json!({
        "share": {
            "id": live.share.id,
            "kind": "view",
            "version": live.share.version,
            "expiresAt": live.share.expires_at,
        },
        "title": live.view.name,
        "viewType": live.view.kind,
        "groupFieldId": live.view.config.group_field_id.filter(|id| live.view.kind == ViewKind::Kanban && live.columns.iter().any(|c| c.id == *id)),
        "columns": columns,
        "summaries": summaries,
    })))
}

pub async fn events(
    State(st): State<AppState>,
    headers: HeaderMap,
    Body(q): Body<mt_core::events::EventsQuery>,
) -> Result<NoStore, ApiError> {
    let live = live(&st, &headers).await?;
    if live.view.kind != ViewKind::Calendar {
        return Err(closed("target_gone").into());
    }
    let narrowing = match &q.filter {
        Maybe::Set(filter) => filter.as_ref(),
        Maybe::Skip => None,
    };
    check_filter(narrowing, &live.columns)?;
    let mut view = live.view.clone();
    view.config.filter = effective_filter(&live, narrowing);
    view.config.daily_summaries = None;
    let published = |id: Uuid| {
        live.columns
            .iter()
            .any(|field| field.id == id && share::column_publishable(field.ty))
    };
    let title_ids = view.config.title_field_ids.take().unwrap_or_default();
    view.config.title_field_ids = Some(title_ids.into_iter().filter(|id| published(*id)).collect());
    // An explicit fallback keeps the event logic from choosing a private primary field.
    view.config.display_field_id = view
        .config
        .display_field_id
        .filter(|id| published(*id))
        .or_else(|| live.columns.iter().find(|f| f.is_primary).map(|f| f.id))
        .or_else(|| {
            live.columns
                .iter()
                .find(|f| share::column_publishable(f.ty))
                .map(|f| f.id)
        })
        .or(Some(Uuid::nil()));
    let request = mt_core::events::EventsQuery {
        filter: Maybe::Skip,
        ..q
    };
    let (events, truncated) = mt_db::views::events_in(
        &st.pools.data,
        &live.schema,
        &view,
        &request,
        st.default_tz(),
        &live.scope,
    )
    .await?;
    Ok(no_store(json!({"events":events.iter().map(|event| json!({
        "title":event.title,"start":event.start,"end":event.end,"allDay":event.all_day
    })).collect::<Vec<_>>(),"truncated":truncated})))
}

/// 请求里的收窄条件只能碰公开列：碰到了就 400，不扩大也不泄露有没有这个字段。
fn check_narrowing(g: &FilterGroup, columns: &[FieldDef]) -> Result<(), AppError> {
    for node in &g.children {
        match node {
            FilterNode::Group(sub) => check_narrowing(sub, columns)?,
            FilterNode::Rule(r) => {
                if !columns
                    .iter()
                    .any(|c| c.id.to_string() == r.field_id && share::column_publishable(c.ty))
                {
                    return Err(AppError::new(
                        ErrorCode::FilterFieldUnknown,
                        "公开分享只能按已公开的字段筛选",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_filter(filter: Option<&FilterGroup>, columns: &[FieldDef]) -> Result<(), AppError> {
    if let Some(f) = filter {
        if share::has_dynamic_value(Some(f)) {
            return Err(invalid("filter", "公开分享不能用「当前用户」这类动态条件"));
        }
        check_narrowing(f, columns)?;
    }
    Ok(())
}

/// 生效的筛选 = 发布时快照 AND 视图当前保存的筛选 AND 请求内收窄（行级条件在 search_in 里再 AND）。
fn effective_filter(live: &Live, request: Option<&FilterGroup>) -> Option<FilterGroup> {
    FilterGroup::intersect([
        live.share.filter.clone(),
        live.view.config.filter.clone(),
        request.cloned(),
    ])
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rows {
    limit: Option<u64>,
    cursor: Option<String>,
    filter: Option<FilterGroup>,
    sort: Option<Vec<SortItem>>,
    time_zone: Option<String>,
}

/// `POST /public/shares/rows`：只读投影。只收分页与白名单内的收窄；游标绑定链接 id + 版本。
pub async fn rows(
    State(st): State<AppState>,
    headers: HeaderMap,
    Body(q): Body<Rows>,
) -> Result<NoStore, ApiError> {
    let live = live(&st, &headers).await?;
    if live.view.kind == ViewKind::Calendar {
        return Err(closed("target_gone").into());
    }
    check_filter(q.filter.as_ref(), &live.columns)?;
    let mut sort: Vec<SortItem> = Vec::new();
    for s in q.sort.iter().flatten() {
        if !live
            .columns
            .iter()
            .any(|c| c.id.to_string() == s.field_id && share::column_publishable(c.ty))
        {
            return Err(AppError::new(
                ErrorCode::SortFieldUnknown,
                "公开分享只能按已公开的字段排序",
            )
            .into());
        }
        sort.push(s.clone());
    }
    if sort.is_empty() {
        // 沿用视图保存的排序，但只认公开列
        sort = live
            .view
            .config
            .sort
            .iter()
            .filter(|s| {
                live.columns
                    .iter()
                    .any(|c| c.id.to_string() == s.field_id && share::column_publishable(c.ty))
            })
            .cloned()
            .collect();
    }
    let cursor = match &q.cursor {
        Some(c) => Some(share::unwrap_cursor(live.share.id, live.share.version, c)?),
        None => None,
    };
    let query = RecordQuery {
        filter: Maybe::Skip,
        sort: Maybe::Set(Some(sort)),
        limit: q.limit,
        cursor,
        time_zone: q.time_zone,
        group_by: mt_core::stats::GroupByParam(None),
    };
    let page = mt_db::records::search_in(
        &st.pools.data,
        &live.schema,
        &query,
        effective_filter(&live, q.filter.as_ref()),
        Vec::new(),
        st.default_tz(),
        &live.scope,
    )
    .await?;
    let related = related_labels(&st, &live, &page.records).await?;
    let records: Vec<Value> = page
        .records
        .iter()
        .map(|r| {
            let mut cells = serde_json::Map::new();
            for f in &live.columns {
                let key = f.id.to_string();
                // 系统列不在 data 里（解码时才填），这里按登录用户看到的同一格式给
                let v = match f.ty {
                    FieldType::CreatedAt => Some(Value::String(mt_core::time::fmt(r.created_at))),
                    FieldType::UpdatedAt => Some(Value::String(mt_core::time::fmt(r.updated_at))),
                    FieldType::Attachment => Some(
                        json!(r.data[&key].as_array().into_iter().flatten().filter_map(|item| {
                        Some(json!({"id": item["id"].as_str()?, "name":item["name"].as_str()?}))
                    }).collect::<Vec<_>>()),
                    ),
                    _ if f.ty.is_link() => Some(json!(
                        r.data[&key]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|item| {
                                related
                                    .get(&f.id)?
                                    .get(&Uuid::parse_str(item.as_str()?).ok()?)
                            })
                            .collect::<Vec<_>>()
                    )),
                    _ if f.ty.is_derived() => r.derived.as_ref().and_then(|d| d.get(&key)).cloned(),
                    _ => r.data.get(&key).cloned(),
                };
                cells.insert(key, v.unwrap_or(Value::Null));
            }
            json!({ "id": r.id, "cells": cells })
        })
        .collect();
    let next = page
        .next_cursor
        .map(|c| share::wrap_cursor(live.share.id, live.share.version, &c));
    Ok(no_store(json!({
        "records": records,
        "page": { "limit": page.limit, "nextCursor": next, "total": page.total },
    })))
}

async fn related_labels(
    st: &AppState,
    live: &Live,
    records: &[mt_core::record::Record],
) -> Result<std::collections::HashMap<Uuid, std::collections::HashMap<Uuid, String>>, AppError> {
    let related: std::collections::BTreeMap<Uuid, Scope> = live
        .share
        .definition
        .as_ref()
        .and_then(|definition| definition.get("relatedScopes"))
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| closed("policy_invalid"))?
        .unwrap_or_default();
    let mut labels = std::collections::HashMap::new();
    for field in &live.columns {
        let Some((table, _, _)) = field.link_options() else {
            continue;
        };
        let Some(pinned) = related.get(&table) else {
            continue;
        };
        let schema = match load_schema(&st.pools.meta, table).await {
            Ok(schema) => schema,
            Err(e) if e.code == ErrorCode::ResourceNotFound => continue,
            Err(e) => return Err(e),
        };
        let current = current_scope(st, live.publisher.0, live.publisher.1, table).await?;
        let key = field.id.to_string();
        let ids = records
            .iter()
            .flat_map(|record| record.data[&key].as_array().into_iter().flatten())
            .filter_map(|value| value.as_str().and_then(|id| Uuid::parse_str(id).ok()))
            .collect::<std::collections::BTreeSet<_>>();
        let found = mt_db::links::record_labels(
            &st.pools.data,
            &schema,
            &Scope::intersect(pinned, &current),
            &ids.into_iter().collect::<Vec<_>>(),
            st.default_tz(),
        )
        .await?;
        labels.insert(field.id, found.into_iter().collect());
    }
    Ok(labels)
}

pub async fn attachment(
    State(st): State<AppState>,
    headers: HeaderMap,
    Id(id): Id,
) -> Result<Response, ApiError> {
    let live = live(&st, &headers).await?;
    let hidden = || not_found("附件");
    if live.view.kind == ViewKind::Calendar {
        return Err(hidden().into());
    }
    let file = mt_db::files::get_live(&st.pools.meta, id).await?;
    let row_id = file
        .attached_record_id
        .filter(|_| file.table_id == live.view.table_id)
        .ok_or_else(hidden)?;
    let filter = effective_filter(&live, None);
    let mut scope = live.scope;
    scope.row_filter = FilterGroup::intersect([scope.row_filter, filter]);
    let record = mt_db::records::get_in(
        &st.pools.data,
        &live.schema,
        row_id,
        &scope,
        st.default_tz(),
    )
    .await?;
    if !live
        .columns
        .iter()
        .filter(|field| field.ty.is_file())
        .any(|field| {
            record.data[field.id.to_string()]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["id"] == id.to_string()))
        })
    {
        return Err(hidden().into());
    }
    crate::files::stream_file(&st, &file, false).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stats {
    filter: Option<FilterGroup>,
    time_zone: Option<String>,
}

/// `POST /public/shares/stats`：视图配置的列底统计（∩ 公开列）与可见行数。不收任意聚合。
pub async fn stats(
    State(st): State<AppState>,
    headers: HeaderMap,
    Body(q): Body<Stats>,
) -> Result<NoStore, ApiError> {
    let live = live(&st, &headers).await?;
    if live.view.kind == ViewKind::Calendar {
        return Err(closed("target_gone").into());
    }
    check_filter(q.filter.as_ref(), &live.columns)?;
    let aggs = summaries_of(&live);
    let sq = StatsQuery {
        aggregates: aggs.clone(),
        group_by: Vec::new(),
        filter: Maybe::Skip,
        time_zone: q.time_zone,
    };
    let groups = mt_db::stats::stats_in(
        &st.pools.data,
        &live.schema,
        &sq,
        effective_filter(&live, q.filter.as_ref()),
        st.default_tz(),
        &live.scope,
    )
    .await?;
    let first = groups.first();
    let items: Vec<Value> = aggs
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let value = first
                .and_then(|g| g.values.get(&i.to_string()))
                .cloned()
                .flatten();
            json!({ "fieldId": a.field_id, "fn": a.func, "value": value })
        })
        .collect();
    Ok(no_store(json!({
        "items": items,
        "count": first.map(|g| g.count),
    })))
}

pub async fn report_links(State(st): State<AppState>, Id(id): Id) -> Result<Json<Value>, ApiError> {
    let items: Vec<_> = public_shares::list_active(&st.pools.meta, id)
        .await?
        .iter()
        .filter(|s| s.kind != "view")
        .map(|s| link_info(s, None))
        .collect();
    Ok(Json(json!({"items":items})))
}
pub async fn publish_record(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(body): Body<CreateLink>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    publish(&st, &ident, id, body, "record").await
}
pub async fn publish_dashboard(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(body): Body<CreateLink>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    publish(&st, &ident, id, body, "dashboard").await
}
async fn publish(
    st: &AppState,
    ident: &crate::identity::Identity,
    id: Uuid,
    body: CreateLink,
    kind: &str,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let ids = &body.field_ids;
    if ids.is_empty()
        || ids.len() > MAX_PUBLIC_COLUMNS
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err(invalid("fieldIds", "请选择不重复的公开项").into());
    }
    let password = body.password.as_deref().filter(|p| !p.is_empty());
    share::validate_password(password)?;
    share::validate_expiry(body.expires_at, Utc::now())?;
    let (sc, definition) = if kind == "record" {
        if !body.filter_ids.is_empty() {
            return Err(invalid("filterIds", "仅仪表盘可设置公开筛选").into());
        }
        let schema = mt_db::records::schema_of(&st.pools.meta, id).await?;
        let base = mt_db::tables::base_of(&st.pools.meta, schema.table_id).await?;
        mt_db::bases::get(&st.pools.meta, base).await?;
        let sc = scope::for_table(st, ident, schema.table_id).await?;
        check_columns(ids, &schema, &sc, false)?;
        mt_db::records::get_in(&st.pools.data, &schema, id, &sc, st.default_tz()).await?;
        (sc, None)
    } else {
        let dash = mt_db::dashboards::get(&st.pools.meta, id).await?;
        mt_db::bases::get(&st.pools.meta, dash.base_id).await?;
        let sc = scope::for_base(st, ident, dash.base_id).await?;
        let (def, _) = mt_db::dashboards::report(
            &st.pools.meta,
            &st.pools.data,
            id,
            ids,
            st.default_tz(),
            &sc,
            mt_db::dashboards::ReportOptions {
                public_filters: Some(&body.filter_ids),
                ..Default::default()
            },
        )
        .await?;
        (sc, Some(def))
    };
    let token = mt_auth::random_token()?;
    let link = public_shares::create_target(
        &st.pools.meta,
        NewPublicShare {
            target_id: id,
            created_by: ident.user_id,
            field_ids: body.field_ids,
            filter: None,
            scope: sc,
            token_hash: mt_auth::token_hash(&token),
            password_hash: password.map(mt_auth::hash_password).transpose()?,
            expires_at: body.expires_at,
        },
        kind,
        kind,
        definition,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":link.id,"token":token})),
    ))
}

pub async fn report(State(st): State<AppState>, headers: HeaderMap) -> Result<NoStore, ApiError> {
    report_with_selections(&st, &headers, None).await
}

type PublicSelections = std::collections::BTreeMap<Uuid, usize>;

pub async fn filter_report(
    State(st): State<AppState>,
    headers: HeaderMap,
    Body(selections): Body<PublicSelections>,
) -> Result<NoStore, ApiError> {
    if selections.len() > 8 {
        return Err(invalid("selections", "最多选择八项").into());
    }
    report_with_selections(&st, &headers, Some(&selections)).await
}

async fn report_with_selections(
    st: &AppState,
    headers: &HeaderMap,
    selections: Option<&PublicSelections>,
) -> Result<NoStore, ApiError> {
    let grant = grant_of(headers)?;
    let claims = share::decode_grant(&grant)?;
    let link = public_shares::get(&st.pools.meta, claims.share_id)
        .await
        .map_err(|_| closed("target_gone"))?;
    share::verify_grant(&link.token_hash, &grant)?;
    if claims.is_expired(Utc::now()) {
        return Err(restricted("grant_expired").into());
    }
    if !link.is_live(Utc::now()) || claims.version != link.version || link.kind == "view" {
        return Err(closed("target_gone").into());
    }
    if selections.is_some() && link.kind != "dashboard" {
        return Err(closed("target_gone").into());
    }
    let result = read_report(st, &link, selections)
        .await
        .map_err(|_| closed("target_gone"))?;
    Ok(no_store(result))
}
async fn read_report(
    st: &AppState,
    link: &PublicShare,
    selections: Option<&PublicSelections>,
) -> Result<Value, AppError> {
    let publisher = member_get(&st.pools.meta, DEFAULT_WORKSPACE_ID, link.created_by)
        .await?
        .filter(|m| m.role >= Role::Admin)
        .ok_or_else(|| closed("publisher_removed"))?;
    let id = link.target_id;
    if link.kind == "record" {
        let schema = mt_db::records::schema_of(&st.pools.meta, id).await?;
        let base = mt_db::tables::base_of(&st.pools.meta, schema.table_id).await?;
        mt_db::bases::get(&st.pools.meta, base).await?;
        let sc = Scope::intersect(
            &link.scope,
            &current_scope(st, publisher.user_id, publisher.role, schema.table_id).await?,
        );
        let rec = mt_db::records::get_in(&st.pools.data, &schema, id, &sc, st.default_tz()).await?;
        let rows: Vec<_> = columns_of(link, &schema, &sc)
            .iter()
            .map(|f| {
                let key = f.id.to_string();
                let val = match f.ty {
                    FieldType::CreatedAt => json!(mt_core::time::fmt(rec.created_at)),
                    FieldType::UpdatedAt => json!(mt_core::time::fmt(rec.updated_at)),
                    _ if f.ty.is_derived() => rec
                        .derived
                        .as_ref()
                        .and_then(|m| m.get(&key))
                        .cloned()
                        .unwrap_or_default(),
                    _ => rec.data[&key].clone(),
                };
                json!({"label":f.name,"value":mt_core::export::cell(f,&val).text()})
            })
            .collect();
        if rows.is_empty() {
            return Err(closed("target_gone"));
        }
        Ok(json!({"cards":[{"title":"记录详情","rows":rows}]}))
    } else {
        let dash = mt_db::dashboards::get(&st.pools.meta, id).await?;
        mt_db::bases::get(&st.pools.meta, dash.base_id).await?;
        let mut current = Scope {
            user_id: Some(publisher.user_id),
            role: Some(publisher.role),
            ..Scope::all()
        };
        for table in mt_db::tables::list_by_base(&st.pools.meta, dash.base_id).await? {
            current.tables.insert(
                table.id,
                current_scope(st, publisher.user_id, publisher.role, table.id).await?,
            );
        }
        let pinned = link
            .definition
            .as_ref()
            .ok_or_else(|| closed("target_gone"))?;
        let public_filters: Option<Vec<Uuid>> = pinned
            .get("publicFilters")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| closed("target_gone"))?;
        Ok(mt_db::dashboards::report(
            &st.pools.meta,
            &st.pools.data,
            id,
            &link.field_ids,
            st.default_tz(),
            &Scope::intersect(&link.scope, &current),
            mt_db::dashboards::ReportOptions {
                pinned: Some(pinned),
                public_filters: public_filters.as_deref(),
                selections,
            },
        )
        .await?
        .1)
    }
}
