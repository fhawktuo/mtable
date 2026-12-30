//! /views/{id}：视图本身、按视图查记录、汇总、看板、日历事件、表单分享；
//! 以及表的视图增删排（/tables/{id}/views）。

use axum::{Json, extract::State, http::StatusCode};
use mt_core::events::{
    DependenciesQuery, DependencyEdge, EventsQuery, KanbanQuery, PatchDependency,
};
use mt_core::field::invalid;
use mt_core::meta::{
    CreateView, DuplicateView, FormConfig, PatchView, SetViewLock, SetViewVisibility, View,
    ViewLockResponse, ViewOrder,
};
use mt_core::query::{Conj, FilterGroup, FilterNode, FilterOp, Maybe, RecordQuery, SortItem};
use mt_core::role::Role;
use mt_core::stats::{GroupByParam, StatsQuery};
use mt_db::{links, records, stats, tables, views};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::live::meta_changed;
use crate::{
    error::ApiError,
    extract::{Body, Id, Id2, Id3, Params, record_query},
    identity::Ident,
    records::page_json,
    scope,
    state::AppState,
};
use mt_core::live::Entity;

pub(crate) fn can_see(view: &View, ident: &crate::identity::Identity) -> bool {
    let Some(allowed) = &view.visible_roles else {
        return true;
    };
    ident
        .effective_role()
        .is_some_and(|role| role >= Role::Admin || allowed.contains(&role))
}

pub(crate) fn require_visible(
    view: &View,
    ident: &crate::identity::Identity,
) -> Result<(), ApiError> {
    if can_see(view, ident) {
        Ok(())
    } else {
        Err(ApiError(mt_core::error::AppError::new(
            mt_core::error::ErrorCode::ResourceNotFound,
            "视图不存在",
        )))
    }
}

pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<View>, ApiError> {
    let mut view = views::get_view(&st.pools.meta, id).await?;
    require_visible(&view, &ident)?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    if !sc.is_all() {
        let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
        view.share_token = None;
        view.config = view
            .config
            .normalize(view.kind, &sc.visible_schema(&schema));
    }
    Ok(Json(view))
}

/// `config` 是部分合并：只替换请求里出现的键。
pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchView>,
) -> Result<Json<View>, ApiError> {
    check_redirect_hosts(&st, &input.config)?;
    // 把字段配成甘特前置字段时后端要扫既有边；成环报错按这个身份的权限遮住看不见的记录
    let existing = tables::get_view(&st.pools.meta, id).await?;
    require_visible(&existing, &ident)?;
    let table_id = existing.table_id;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let tz = st.default_tz();
    tables::patch_view_scoped(&st.pools.meta, id, input, Some((&sc, tz))).await?;
    meta_changed(&st, &ident, Entity::View, "update", id).await;
    Ok(Json(views::get_view(&st.pools.meta, id).await?))
}

/// 建视图：没给的配置键取这一类视图的默认值。
pub async fn create_view(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Body(input): Body<CreateView>,
) -> Result<(StatusCode, Json<View>), ApiError> {
    check_redirect_hosts(&st, &input.config)?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let tz = st.default_tz();
    let view = views::create_view_scoped(
        &st.pools.meta,
        table_id,
        ident.user_id,
        input,
        Some((&sc, tz)),
    )
    .await?;
    meta_changed(&st, &ident, Entity::View, "create", view.id).await;
    Ok((StatusCode::CREATED, Json(view)))
}

/// V3 同表复制（合同 API-M2 §2.1.1）：权限按源视图所在的表算；来源不存在或已删 → 404。
/// 副件是新视图：不带公开链接，审计里记 copiedFrom 与带走的维度。
pub async fn duplicate(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<DuplicateView>,
) -> Result<(StatusCode, Json<View>), ApiError> {
    let source = tables::get_view(&st.pools.meta, id).await?;
    require_visible(&source, &ident)?;
    crate::identity::check_role(&ident, Some(Role::Editor), false)?;
    let table_id = source.table_id;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let tz = st.default_tz();
    let view =
        views::duplicate_view_scoped(&st.pools.meta, id, ident.user_id, input, Some((&sc, tz)))
            .await?;
    meta_changed(&st, &ident, Entity::View, "create", view.id).await;
    Ok((StatusCode::CREATED, Json(view)))
}

/// X2：跳转地址是 https 绝对地址时，域名必须在管理员允许名单里（站内路径不受限）。
/// 在写库之前挡：形状校验在 mt-core，名单是运行时设置，这一层才看得到。
fn check_redirect_hosts(
    st: &AppState,
    config: &Option<serde_json::Map<String, Value>>,
) -> Result<(), ApiError> {
    let Some(url) = config
        .as_ref()
        .and_then(|c| c.get("form"))
        .and_then(|f| f.get("redirectUrl"))
        .and_then(Value::as_str)
    else {
        return Ok(());
    };
    // 形状不对（//host、http:、奇形怪状的写法）交给事务里的 validate 报，文案一致；这里只管名单
    if FormConfig::normalize_redirect_url(url).is_err() {
        return Ok(());
    }
    if FormConfig::redirect_allowed(url, &st.form_redirect_hosts()) {
        return Ok(());
    }
    Err(ApiError(invalid(
        "config.form.redirectUrl",
        "跳转域名不在管理员允许的名单里，请改用站内路径或联系管理员",
    )))
}

pub async fn delete_view(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let view = tables::get_view(&st.pools.meta, id).await?;
    require_visible(&view, &ident)?;
    views::delete_view_by(&st.pools.meta, id, Some(ident.user_id)).await?;
    meta_changed(&st, &ident, Entity::View, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 调整顺序：请求体是这张表的全部视图 id。
pub async fn reorder(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Body(order): Body<ViewOrder>,
) -> Result<Json<Value>, ApiError> {
    let all = views::list_views(&st.pools.meta, table_id).await?;
    let visible: Vec<&View> = all.iter().filter(|view| can_see(view, &ident)).collect();
    let mut requested = order.view_ids.clone();
    let mut expected: Vec<Uuid> = visible.iter().map(|view| view.id).collect();
    requested.sort_unstable();
    expected.sort_unstable();
    if requested != expected {
        return Err(ApiError(invalid("viewIds", "必须恰好包含你可见的视图")));
    }
    let mut visible_iter = order.view_ids.into_iter();
    let full_order = all
        .iter()
        .map(|view| {
            if can_see(view, &ident) {
                visible_iter.next().unwrap_or(view.id)
            } else {
                view.id
            }
        })
        .collect();
    let items = views::reorder_views(
        &st.pools.meta,
        table_id,
        ViewOrder {
            view_ids: full_order,
        },
    )
    .await?;
    // 视图顺序是表的一部分：前端重取这张表
    meta_changed(&st, &ident, Entity::Table, "update", table_id).await;
    Ok(Json(
        json!({ "items": items.into_iter().filter(|view| can_see(view, &ident)).collect::<Vec<_>>() }),
    ))
}

/// 查记录的主入口。GET 把参数放查询串（filter / sort / groupBy 是 URL 编码的 JSON 串）。
pub async fn records_get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Params(p): Params,
) -> Result<Json<Value>, ApiError> {
    search(&st, &ident, view_id, record_query(&p)?).await
}

/// 与 GET 等价，参数放 JSON 体。
pub async fn records_search(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(q): Body<RecordQuery>,
) -> Result<Json<Value>, ApiError> {
    search(&st, &ident, view_id, q).await
}

async fn search(
    st: &AppState,
    ident: &crate::identity::Identity,
    view_id: Uuid,
    q: RecordQuery,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(st, ident, view.table_id).await?;
    let page = records::search_in(
        &st.pools.data,
        &schema,
        &q,
        view.config.filter.clone(),
        view.config.sort.clone(),
        st.default_tz(),
        &sc,
    )
    .await?;
    Ok(Json(page_json(page)))
}

/// 表查询没有视图默认值。drill 只用于仪表盘，不改变通用 RecordQuery 的筛选上限。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableRecordQuery {
    filter: Option<FilterGroup>,
    drill: Option<FilterGroup>,
    sort: Option<Vec<SortItem>>,
    limit: Option<u64>,
    cursor: Option<String>,
    time_zone: Option<String>,
    #[serde(default)]
    group_by: GroupByParam,
}

/// 下钻点按横轴、系列或透视行列的顺序取交集。双层环图内环只带横轴。
fn check_drill(drill: &FilterGroup, dimensions: &[Uuid]) -> Result<(), ApiError> {
    use FilterOp::*;
    let valid = drill.conj == Conj::And
        && !drill.children.is_empty()
        && drill.children.len() <= dimensions.len()
        && drill.children.iter().zip(dimensions).all(|(node, field)| {
            matches!(node, FilterNode::Rule(rule)
                if rule.field_id == field.to_string()
                && matches!(rule.op, Eq | Contains | IsBetween | IsEmpty | IsChecked | IsNotChecked))
        });
    if !valid {
        return Err(invalid("drill", "下钻条件必须与组件分组维度一致").into());
    }
    Ok(())
}

/// 不带视图默认值的查记录（仪表盘下钻、记录选择器）。
pub async fn records_search_table(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(table_id): Id,
    Params(p): Params,
    Body(input): Body<TableRecordQuery>,
) -> Result<Json<Value>, ApiError> {
    let schema = tables::load_schema(&st.pools.meta, table_id).await?;
    let sc = scope::for_table(&st, &ident, table_id).await?;
    let filter = if let Some(id) = p.get("widgetId") {
        use mt_core::dashboard::WidgetSource;
        let id = Uuid::parse_str(id).map_err(|_| invalid("widgetId", "必须是 UUID"))?;
        let widget = mt_db::dashboards::get_widget(&st.pools.meta, id).await?;
        let source = WidgetSource::parse(widget.ty, &widget.source)?;
        if source.table_id() != Some(table_id) {
            return Err(invalid("widgetId", "组件数据源与查询表不一致").into());
        }
        let (own, dimensions) = match source {
            WidgetSource::Chart {
                filter,
                group_by,
                series_by,
                ..
            } => (
                filter,
                std::iter::once(group_by.field_id)
                    .chain(series_by.into_iter().map(|g| g.field_id))
                    .collect(),
            ),
            WidgetSource::Pivot {
                filter,
                row_field_id,
                col_field_id,
                ..
            } => (filter, vec![row_field_id, col_field_id]),
            WidgetSource::Metric { filter, .. } | WidgetSource::Table { filter, .. } => {
                (filter, vec![])
            }
            WidgetSource::Text { .. } => (None, vec![]),
        };
        if let Some(drill) = &input.drill {
            check_drill(drill, &dimensions)?;
        }
        FilterGroup::intersect([own, input.filter, input.drill])
    } else {
        if input.drill.is_some() {
            return Err(invalid("drill", "下钻必须指定组件").into());
        }
        input.filter
    };
    let q = RecordQuery {
        filter: Maybe::Set(filter),
        sort: Maybe::Set(input.sort),
        limit: input.limit,
        cursor: input.cursor,
        time_zone: input.time_zone,
        group_by: input.group_by,
    };
    let page = records::search_in(
        &st.pools.data,
        &schema,
        &q,
        None,
        Vec::new(),
        st.default_tz(),
        &sc,
    )
    .await?;
    Ok(Json(page_json(page)))
}

/// 分组汇总（列底、分组标题、图表共用）。请求没带 filter 时用视图保存的筛选。
pub async fn stats(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(q): Body<StatsQuery>,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    let groups = stats::stats_in(
        &st.pools.data,
        &schema,
        &q,
        view.config.filter.clone(),
        st.default_tz(),
        &sc,
    )
    .await?;
    Ok(Json(json!({ "groups": groups })))
}

/// 看板：全部列 + 每列第一页。
pub async fn kanban(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(q): Body<KanbanQuery>,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    let stacks = views::kanban_in(&st.pools.data, &schema, &view, &q, st.default_tz(), &sc).await?;
    Ok(Json(json!({ "stacks": stacks })))
}

/// 日历 / 甘特共用：一段时间里的事件。
pub async fn events(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(q): Body<EventsQuery>,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    let result =
        views::events_data_in(&st.pools.data, &schema, &view, &q, st.default_tz(), &sc).await?;
    Ok(Json(json!(result)))
}

/// V2 甘特整表依赖（合同 §2.6）：不走日期窗口，按视图筛选取一页记录算连线与冲突。
pub async fn dependencies(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(q): Body<DependenciesQuery>,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    if view.kind != mt_core::meta::ViewKind::Gantt {
        return Err(mt_core::error::AppError::new(
            mt_core::error::ErrorCode::ResourceNotFound,
            "视图不存在",
        )
        .into());
    }
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    let result =
        views::dependencies_in(&st.pools.data, &schema, &view, &q, st.default_tz(), &sc).await?;
    Ok(Json(json!(result)))
}

/// 改一条依赖边的类型 / 缓冲（合同 API-M7 §1.7）：`kind` / `lagDays` 给哪个改哪个，没给的保留。
/// 边不存在（后继的前置里没有它）或任一端不可见 → 404；类型 / 缓冲非法 → 400。改类型不改方向，
/// 不会成环；成环的拒绝在写记录前置字段那一步（`DEPENDENCY_CYCLE` 400）。
pub async fn set_dependency(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Id2(from): Id2,
    Id3(to): Id3,
    Body(input): Body<PatchDependency>,
) -> Result<Json<DependencyEdge>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    let edge = links::set_dependency_edge(
        &st.pools.data,
        links::DependencyEdgeRef {
            view: &view,
            schema: &schema,
            from,
            to,
        },
        &sc,
        st.default_tz(),
        input,
        ident.user_id,
    )
    .await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok(Json(edge))
}

/// 把一条依赖边的类型 / 缓冲清回默认（FS / 0）。
pub async fn reset_dependency(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Id2(from): Id2,
    Id3(to): Id3,
) -> Result<StatusCode, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let schema = tables::load_schema(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    links::reset_dependency_edge(
        &st.pools.data,
        links::DependencyEdgeRef {
            view: &view,
            schema: &schema,
            from,
            to,
        },
        &sc,
        st.default_tz(),
    )
    .await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 生成（或取回）表单的分享 token：幂等。
pub async fn share(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let token = views::share(&st.pools.meta, view_id).await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok((StatusCode::CREATED, Json(json!({ "token": token }))))
}

/// 轮换：旧链接立刻失效。
pub async fn rotate_share(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    let token = views::rotate_share(&st.pools.meta, view_id).await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok((StatusCode::CREATED, Json(json!({ "token": token }))))
}

/// 收回分享（幂等）。
pub async fn revoke_share(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
) -> Result<StatusCode, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    require_visible(&view, &ident)?;
    views::revoke_share(&st.pools.meta, view_id).await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// V4：锁定 / 解锁视图（管理员会话，合同 API-M2 §2.1.2）。幂等；返回现在的锁与调用方能否改配置。
/// 锁变化走 meta_changed 广播，开着这张表的页面会重取视图、拿到新的 configVersion。
pub async fn set_lock(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(input): Body<SetViewLock>,
) -> Result<Json<ViewLockResponse>, ApiError> {
    let res = views::lock_view(&st.pools.meta, view_id, ident.user_id, input.mode).await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok(Json(res))
}

/// A3 管理面：读取视图可见角色。管理员即使未在普通可见角色中仍可恢复视图。
pub async fn get_visibility(
    State(st): State<AppState>,
    Id(view_id): Id,
) -> Result<Json<Value>, ApiError> {
    let view = tables::get_view(&st.pools.meta, view_id).await?;
    Ok(Json(json!({ "visibleRoles": view.visible_roles })))
}

/// A3 管理面：更改角色可见性；收紧且存在公开链接时要求显式确认撤销。
pub async fn set_visibility(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    Body(input): Body<SetViewVisibility>,
) -> Result<Json<View>, ApiError> {
    let roles = match input.visible_roles {
        Maybe::Skip => {
            return Err(ApiError(invalid("visibleRoles", "必须提供角色列表或 null")));
        }
        Maybe::Set(roles) => roles,
    };
    if roles.as_ref().is_some_and(|r| r.len() > Role::ALL.len()) {
        return Err(ApiError(invalid("visibleRoles", "角色列表无效")));
    }
    let view =
        views::set_view_visibility(&st.pools.meta, view_id, roles, input.revoke_public).await?;
    meta_changed(&st, &ident, Entity::View, "update", view_id).await;
    Ok(Json(view))
}
