//! 仪表盘：/bases/{id}/dashboards、/dashboards/{id}、/dashboards/{id}/widgets、/widgets/{id}。

use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use mt_core::dashboard::{
    CreateDashboard, CreateWidget, Dashboard, LayoutItem, PatchDashboard, PatchWidget, Widget,
    WidgetData,
};
use mt_core::dashboard_filter::{DashboardFilter, FilterInput, FilterPatch};
use mt_db::{dashboard_filters, dashboards};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::live::meta_changed;
use crate::{
    error::ApiError,
    extract::{Body, Id, LastText, Params},
    identity::Ident,
    scope,
    state::AppState,
};
use mt_core::live::Entity;

/// PUT /dashboards/:id/layout 的请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutRequest {
    pub layout: Vec<LayoutItem>,
}

pub async fn list(State(st): State<AppState>, Id(base_id): Id) -> Result<Json<Value>, ApiError> {
    let items = dashboards::list(&st.pools.meta, base_id).await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
    Body(input): Body<CreateDashboard>,
) -> Result<(StatusCode, Json<Dashboard>), ApiError> {
    let dash = dashboards::create(&st.pools.meta, base_id, ident.user_id, input).await?;
    meta_changed(&st, &ident, Entity::Dashboard, "create", dash.id).await;
    Ok((StatusCode::CREATED, Json(dash)))
}

/// 仪表盘 + 它的全部组件（进页面一次拿全；数据另起 /data）。
pub async fn get(State(st): State<AppState>, Id(id): Id) -> Result<Json<Value>, ApiError> {
    let dashboard = dashboards::get(&st.pools.meta, id).await?;
    let widgets = dashboards::list_widgets(&st.pools.meta, id).await?;
    let filters = dashboard_filters::list(&st.pools.meta, id).await?;
    Ok(Json(
        json!({ "dashboard": dashboard, "widgets": widgets, "filters": filters }),
    ))
}

pub async fn options(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(state): Body<dashboard_filters::FilterState>,
) -> Result<Json<Value>, ApiError> {
    let base = dashboards::get(&st.pools.meta, id).await?.base_id;
    let scope = scope::for_base(&st, &ident, base).await?;
    let filters = dashboard_filters::list(&st.pools.meta, id).await?;
    let names = dashboard_filters::select_names(&st.pools.meta, &filters, &scope).await?;
    let ctx = dashboard_filters::FilterContext {
        data: &st.pools.data,
        filters: &filters,
        state: &state,
        names: &names,
        tz: st.default_tz(),
        scope: &scope,
    };
    let mut result = json!({});
    for f in filters.iter().filter(|f| f.parent_id.is_some()) {
        result[f.id.to_string()] =
            json!(dashboard_filters::cascade_options(&st.pools.meta, &ctx, f).await?);
    }
    Ok(Json(result))
}

pub async fn list_filters(State(st): State<AppState>, Id(id): Id) -> Result<Json<Value>, ApiError> {
    dashboards::get(&st.pools.meta, id).await?;
    let items = dashboard_filters::list(&st.pools.meta, id).await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create_filter(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<FilterInput>,
) -> Result<(StatusCode, Json<DashboardFilter>), ApiError> {
    let filter = dashboard_filters::create(&st.pools.meta, id, input).await?;
    meta_changed(&st, &ident, Entity::Dashboard, "update", id).await;
    Ok((StatusCode::CREATED, Json(filter)))
}

pub async fn patch_filter(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<FilterPatch>,
) -> Result<Json<DashboardFilter>, ApiError> {
    let filter = dashboard_filters::patch(&st.pools.meta, id, input).await?;
    meta_changed(
        &st,
        &ident,
        Entity::Dashboard,
        "update",
        filter.dashboard_id,
    )
    .await;
    Ok(Json(filter))
}

pub async fn delete_filter(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let filter = dashboard_filters::delete(&st.pools.meta, id).await?;
    meta_changed(
        &st,
        &ident,
        Entity::Dashboard,
        "update",
        filter.dashboard_id,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchDashboard>,
) -> Result<Json<Dashboard>, ApiError> {
    let updated = dashboards::patch(&st.pools.meta, id, input).await?;
    meta_changed(&st, &ident, Entity::Dashboard, "update", updated.id).await;
    Ok(Json(updated))
}

/// 连同组件一起软删除。
pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    dashboards::delete(&st.pools.meta, id).await?;
    meta_changed(&st, &ident, Entity::Dashboard, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_widget(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(dashboard_id): Id,
    Body(input): Body<CreateWidget>,
) -> Result<(StatusCode, Json<Widget>), ApiError> {
    let w = dashboards::create_widget(&st.pools.meta, dashboard_id, input).await?;
    meta_changed(&st, &ident, Entity::Widget, "create", w.id).await;
    Ok((StatusCode::CREATED, Json(w)))
}

/// 改组件：标题 / 数据源 / 位置，传什么改什么；类型不能改。
pub async fn patch_widget(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchWidget>,
) -> Result<Json<Widget>, ApiError> {
    let updated = dashboards::patch_widget(&st.pools.meta, id, input).await?;
    meta_changed(&st, &ident, Entity::Widget, "update", updated.id).await;
    Ok(Json(updated))
}

pub async fn delete_widget(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    dashboards::delete_widget(&st.pools.meta, id).await?;
    meta_changed(&st, &ident, Entity::Widget, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 整体保存布局（拖拽缩放后防抖调用）。
pub async fn set_layout(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(dashboard_id): Id,
    Body(req): Body<LayoutRequest>,
) -> Result<Json<Value>, ApiError> {
    let items = dashboards::set_layout(&st.pools.meta, dashboard_id, req.layout).await?;
    meta_changed(&st, &ident, Entity::Dashboard, "update", dashboard_id).await;
    Ok(Json(json!({ "items": items })))
}

/// 全部组件的数据：`[{id,data}|{id,error}]`，单项失败不影响其它。
/// `?timeZone=` 决定相对筛选（本月）和周桶按哪个时区算，不传用服务端默认时区。
pub async fn data(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<Value>, ApiError> {
    let tz = mt_core::time::parse_tz(p.get("timeZone").map(String::as_str), st.default_tz())?;
    let base_id = dashboards::get(&st.pools.meta, id).await?.base_id;
    let sc = scope::for_base(&st, &ident, base_id).await?;
    let state = if let Some(encoded) = p.get("f") {
        let invalid = || mt_core::field::invalid("f", "筛选状态格式不正确");
        if encoded.len() > 32768 {
            return Err(invalid().into());
        }
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
        serde_json::from_slice::<dashboard_filters::FilterState>(&bytes).map_err(|_| invalid())?
    } else {
        dashboard_filters::FilterState::new()
    };
    let widgets: Vec<WidgetData> =
        dashboards::data_with_filters(&st.pools.meta, &st.pools.data, id, tz, &sc, &state).await?;
    Ok(Json(json!({ "widgets": widgets })))
}

#[allow(dead_code)]
fn _assert_deserialize<T: DeserializeOwned>() {}
#[allow(dead_code)]
fn _id(_: Uuid) {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Subscription {
    zone: String,
    time: String,
    widget_ids: Vec<Uuid>,
    email: bool,
    #[serde(default)]
    attach_pdf: bool,
    enabled: bool,
}

pub async fn daily_pdf(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
    LastText(day): LastText,
) -> Result<impl IntoResponse, ApiError> {
    let day = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d")
        .map_err(|_| mt_core::field::invalid("day", "日期格式应为 YYYY-MM-DD"))?;
    let pdf = mt_db::reports::pdf(&st.pools.meta, id, me.user_id, day).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=dashboard-report.pdf",
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        pdf,
    ))
}
pub async fn subscribe(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
    Body(input): Body<Subscription>,
) -> Result<StatusCode, ApiError> {
    use mt_core::field::invalid;
    let pool = &st.pools.meta;
    if !input.enabled {
        mt_db::reports::pause(pool, id, me.user_id).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let (_, scope) = mt_db::reports::access(pool, id, me.user_id).await?;
    let tz = input
        .zone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| invalid("zone", "时区无效"))?;
    let time = chrono::NaiveTime::parse_from_str(&input.time, "%H:%M")
        .map_err(|_| invalid("time", "时间无效"))?;
    if input.email
        && (!st.settings().notifications.smtp.enabled
            || me.email.is_none()
            || mt_notify::report_origin().is_none())
    {
        return Err(invalid("email", "请先设置 SMTP、账号邮箱和 MT_REPORT_ORIGIN").into());
    }
    if input.widget_ids.is_empty()
        || input.widget_ids.len() > 32
        || input
            .widget_ids
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != input.widget_ids.len()
    {
        return Err(invalid("widgetIds", "请选择 1–32 个图表").into());
    }
    dashboards::snapshot_widgets(pool, &st.pools.data, id, &input.widget_ids, tz, &scope).await?;
    mt_db::reports::save(
        pool,
        id,
        me.user_id,
        tz,
        time,
        input.widget_ids,
        (input.email, input.email && input.attach_pdf),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn daily(
    State(st): State<AppState>,
    Ident(me): Ident,
    Id(id): Id,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let pool = &st.pools.meta;
    mt_db::reports::access(pool, id, me.user_id).await?;
    let (row, issues) = mt_db::reports::history(pool, id, me.user_id).await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"subscription":row,"issues":issues})),
    )
        .into_response())
}
