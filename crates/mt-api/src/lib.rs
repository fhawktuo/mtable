//! mt-api：HTTP 接口层。
//!
//! 约束：不直接连库——所有数据访问经 `mt-db`；所有错误经 `mt_core::AppError` 统一出响应体。
//! 身份在 [identity]（每个请求认一次，按角色分组设门）；路由见 [router]；成员与邀请见 [members]；路径参数统一用 [extract::Id]，请求体统一用 [extract::Body]（拒绝时也是带错误码的 JSON）。

pub mod audit;
pub mod auth;
pub mod automations;
pub mod bases;
pub mod comments;
pub mod dashboards;
pub mod error;
pub mod exports;
pub mod extract;
pub mod files;
pub mod health;
pub mod history;
pub mod hook_endpoints;
pub mod identity;
pub mod import_plans;
pub mod imports;
pub mod live;
pub mod llm_calls;
pub mod mcp;
pub mod mcp_keys;
pub mod members;
pub mod model_connections;
pub mod notifications;
pub mod observability;
mod openapi;
pub mod public_forms;
pub mod public_shares;
pub mod records;
pub mod scope;
pub mod settings;
pub mod state;
pub mod tables;
pub mod trash;
pub mod views;
pub mod webhooks;

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, Uri},
    middleware::{from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
use tower::util::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

/// 全部路由。接口都在 `/api/v1` 下（合同 docs/API-M1.md、API-M4.md）；`/healthz`、`/readyz` 给编排器。
///
/// `/api/v1` 下按**最低角色**分成几组，每组套一层门（[identity]）——新加路由先想清楚放哪一组：
/// - 公开：不要登录（登录、首次设置、公开表单）。
/// - 登了录就行：`GET /auth/me`（令牌也行）；改资料 / 密码、管会话与令牌只认会话。
/// - viewer：看。用 POST 做的查询（search / stats / kanban / events）也在这一组。
///   自己的通知（标已读、删）只读成员也能动。
/// - editor：结构与数据的全部写操作（Base / 表 / 字段 / 视图 / 记录 / 仪表盘 / Webhook / 自动化）。
/// - admin：改成员角色、邀请的增 / 列 / 换 / 撤。移出成员放在「只认会话」那组：本人调用等于退出，任何角色都行。
///
/// 判定规则在 identity::check；这里的分组就是「哪个接口要什么角色」的唯一出处。
pub fn router(state: AppState) -> Router {
    // 上传导入文件 / 附件：正文上限放到设置允许的最大值 + 1 MB 的 multipart 余量——
    // 路由层只挡离谱的，真正的上限在接口里按当前设置判（页面上调大立即生效，不用重启）
    let import_body_limit = mt_core::settings::MAX_IMPORT_MB as usize * 1_048_576 + 1_048_576;
    let upload_body_limit = mt_core::settings::MAX_UPLOAD_BYTES as usize + 1_048_576;
    let public = Router::new()
        .route("/auth/status", get(auth::status))
        .route("/auth/setup", post(auth::setup))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/public/forms/{token}", get(public_forms::get))
        .route(
            "/public/forms/{token}/link-candidates",
            get(public_forms::link_candidates),
        )
        .route("/public/forms/{token}/submit", post(public_forms::submit))
        // X2 品牌图：只认当前配置里的 assetId，换图 / 收回分享后旧 URL 404
        .route(
            "/public/forms/{token}/assets/{slot}/{asset_id}",
            get(public_forms::asset),
        )
        // S1 访客（合同 API-M11 §2.2–2.5）：匿名，授权在 Authorization: Bearer ms1.…（不是登录凭据）；
        // 整组路由的成功与错误响应都 no-store
        .merge(
            Router::new()
                .route("/public/shares/open", post(public_shares::open))
                .route(
                    "/public/shares/report",
                    get(public_shares::report).post(public_shares::filter_report),
                )
                .route("/public/shares/meta", get(public_shares::meta))
                .route("/public/shares/rows", post(public_shares::rows))
                .route("/public/shares/events", post(public_shares::events))
                .route("/public/shares/files/{id}", get(public_shares::attachment))
                .route("/public/shares/stats", post(public_shares::stats))
                // T3 入站 Webhook（合同 API-M12 §3）：机器对机器，凭据在 Authorization 或签名头里，
                // 不看 Origin；成功与错误响应同样 no-store
                .route("/public/hooks/{endpointId}", post(hook_endpoints::receive))
                .layer(from_fn(public_shares::no_store_layer)),
        )
        .route("/public/invites/{token}", get(members::invite_info))
        .route(
            "/public/invites/{token}/accept",
            post(members::accept_invite),
        );

    let me = Router::new()
        .route("/auth/me", get(auth::me))
        .route_layer(from_fn_with_state(state.clone(), identity::signed_in));

    let account = Router::new()
        .route(
            "/auth/push",
            get(notifications::push_key).put(notifications::push),
        )
        .route("/auth/me", patch(auth::patch_me))
        .route("/auth/me/password", put(auth::change_password))
        .route("/auth/sessions", get(auth::sessions))
        .route("/auth/sessions/{id}", delete(auth::revoke_session))
        .route("/auth/tokens", get(auth::tokens).post(auth::create_token))
        .route("/auth/tokens/{id}", delete(auth::revoke_token))
        // 本人调用 = 退出空间；移出别人要 admin（在处理函数里判）
        .route("/members/{userId}", delete(members::remove))
        .route_layer(from_fn_with_state(
            state.clone(),
            identity::signed_in_session,
        ));

    let viewer = Router::new()
        .route("/bases", get(bases::list))
        .route("/bases/{id}", get(bases::get))
        .route("/bases/{id}/openapi.json", get(openapi::document))
        .route("/bases/{id}/tables", get(tables::list_by_base))
        .route("/tables/{id}", get(tables::get))
        .route(
            "/tables/{id}/records/search",
            post(views::records_search_table),
        )
        .route("/tables/{id}/link-candidates", get(tables::link_candidates))
        .route("/tables/{id}/record-labels", post(tables::record_labels))
        .route("/tables/{id}/events", get(history::table_events))
        .route("/tables/{id}/webhooks", get(webhooks::list))
        .route("/webhooks/{id}/deliveries", get(webhooks::deliveries))
        .route("/views/{id}", get(views::get))
        .route("/views/{id}/duplicate", post(views::duplicate))
        .route("/views/{id}/records", get(views::records_get))
        .route("/views/{id}/records/search", post(views::records_search))
        .route("/views/{id}/stats", post(views::stats))
        .route("/views/{id}/kanban", post(views::kanban))
        .route("/views/{id}/events", post(views::events))
        // V2 甘特整表依赖（合同 API-M2 §2.6）
        .route("/views/{id}/dependencies", post(views::dependencies))
        // 导出：只读成员也能导（合同 API-M5 §0.2）；看任务、下文件、列任务同组
        .route("/views/{id}/export", post(exports::create))
        .route("/exports/{id}", get(exports::get))
        .route("/exports/{id}/file", get(exports::file))
        .route("/bases/{id}/jobs", get(exports::jobs))
        // 回收站（合同 API-M5 §4）：不带 baseId = 工作台的回收站
        .route("/trash", get(trash::list))
        // 导入任务：看任务只读成员也行（合同 API-M5 §0.2）
        .route("/imports/{id}", get(imports::get))
        .route("/files/{id}", get(files::download))
        .route("/bases/{id}/dashboards", get(dashboards::list))
        .route("/dashboards/{id}", get(dashboards::get))
        .route("/dashboards/{id}/data", get(dashboards::data))
        .route("/dashboards/{id}/filter-options", post(dashboards::options))
        .route("/dashboards/{id}/filters", get(dashboards::list_filters))
        .route("/records/{id}", get(records::get))
        .route("/records/{id}/history", get(history::record_revisions))
        .route("/records/{id}/comments", get(comments::record_comments))
        .route("/records/{id}/watch", get(comments::watch_get))
        .route("/tables/{id}/comments", get(comments::table_comments))
        .route("/tables/{id}/comment-marks", get(comments::comment_marks))
        .route("/notifications", get(notifications::list))
        .route(
            "/notifications/unread-count",
            get(notifications::unread_count),
        )
        // 自己的通知：标已读、删掉——只读成员也能做
        .route("/notifications/read-all", post(notifications::read_all))
        .route("/notifications/{id}/read", post(notifications::read))
        .route("/notifications/{id}", delete(notifications::delete))
        .route("/bases/{id}/automations", get(automations::list))
        // MCP key 列表（合同 API-M6 §1.3）
        .route("/bases/{id}/mcp-keys", get(mcp_keys::list))
        .route("/automations/{id}", get(automations::get_one))
        .route("/automations/{id}/runs", get(automations::runs))
        .route("/automations/{id}/runs/{runId}", get(automations::run_one))
        .route(
            "/automations/{id}/runs/{runId}/deliveries",
            get(automations::run_deliveries),
        )
        .route(
            "/automations/{id}/runs/{runId}/deliveries/{deliveryId}/retry",
            post(automations::retry_delivery),
        )
        .route("/members", get(members::list))
        .route("/members/candidates", get(scope::candidates))
        .route_layer(from_fn_with_state(state.clone(), identity::require_viewer));

    let editor = Router::new()
        .route("/bases", post(bases::create))
        .route("/bases/{id}", patch(bases::patch).delete(bases::delete))
        .route("/trash/{kind}/{id}/restore", post(trash::restore))
        .route("/bases/{id}/tables", post(tables::create))
        .route("/tables/{id}", patch(tables::patch).delete(tables::delete))
        .route("/tables/{id}/views", post(views::create_view))
        .route("/tables/{id}/views/order", put(views::reorder))
        .route("/tables/{id}/fields", post(tables::add_field))
        .route("/views/{id}/move-record", post(records::move_record))
        .route("/tables/{id}/records", post(records::insert))
        .route("/tables/{id}/records/bulk", post(records::bulk))
        .route("/transactions/{id}/undo", post(records::undo))
        .route(
            "/fields/{id}",
            patch(tables::patch_field).delete(tables::delete_field),
        )
        .route(
            "/views/{id}",
            patch(views::patch).delete(views::delete_view),
        )
        // 甘特依赖边的类型 / 缓冲（合同 API-M7 §1.7）
        .route(
            "/views/{id}/dependencies/{from}/{to}",
            put(views::set_dependency).delete(views::reset_dependency),
        )
        .route(
            "/views/{id}/share",
            post(views::share).delete(views::revoke_share),
        )
        .route("/views/{id}/share/rotate", post(views::rotate_share))
        // V3 同表复制视图（合同 API-M2 §2.1.1）
        .route("/bases/{id}/dashboards", post(dashboards::create))
        .route(
            "/dashboards/{id}",
            patch(dashboards::patch).delete(dashboards::delete),
        )
        .route("/dashboards/{id}/widgets", post(dashboards::create_widget))
        .route("/dashboards/{id}/filters", post(dashboards::create_filter))
        .route(
            "/filters/{id}",
            patch(dashboards::patch_filter).delete(dashboards::delete_filter),
        )
        .route("/dashboards/{id}/layout", put(dashboards::set_layout))
        .route(
            "/widgets/{id}",
            patch(dashboards::patch_widget).delete(dashboards::delete_widget),
        )
        .route(
            "/records/{id}",
            patch(records::patch).delete(records::delete),
        )
        .route("/tables/{id}/webhooks", post(webhooks::create))
        .route(
            "/webhooks/{id}",
            patch(webhooks::patch).delete(webhooks::delete),
        )
        .route("/webhooks/{id}/test", post(webhooks::test))
        .route("/bases/{id}/automations", post(automations::create))
        .route(
            "/bases/{id}/import-plans",
            get(import_plans::list).post(import_plans::create),
        )
        .route(
            "/import-plans/{id}",
            get(import_plans::get)
                .patch(import_plans::save)
                .delete(import_plans::remove),
        )
        .route("/import-plans/{id}/publish", post(import_plans::publish))
        .route(
            "/import-plans/{id}/automation",
            post(import_plans::migrate_automation),
        )
        .route(
            "/import-plans/{id}/runs",
            get(import_plans::runs).post(import_plans::start),
        )
        .route("/import-plan-runs/{id}", get(import_plans::status))
        .route("/import-plan-runs/{id}/rows", get(import_plans::rows))
        .route(
            "/import-plan-runs/{id}/rows/{line}",
            patch(import_plans::edit_row),
        )
        .route(
            "/import-plan-runs/{id}/confirm",
            post(import_plans::confirm),
        )
        .route("/import-plan-runs/{id}/resume", post(import_plans::resume))
        .route("/import-plan-runs/{id}/reopen", post(import_plans::reopen))
        .route("/import-plan-runs/{id}/cancel", post(import_plans::cancel))
        .route("/model-connections", get(model_connections::list))
        .route(
            "/model-connections/{id}/test",
            post(model_connections::test),
        )
        // 建 / 撤销 MCP key：只认登录会话（在处理器里再判一次）
        .route("/bases/{id}/mcp-keys", post(mcp_keys::create))
        .route("/mcp-keys/{id}", delete(mcp_keys::revoke))
        // 最近调用（审计表 mcp_call，方案 §4.4）
        .route("/mcp-keys/{id}/calls", get(mcp_keys::calls))
        .route(
            "/automations/{id}",
            put(automations::replace)
                .patch(automations::patch)
                .delete(automations::delete),
        )
        .route("/automations/{id}/publish", post(automations::publish))
        // T3 入站 Webhook 端点的管理（合同 API-M12 §1–2）：凭据只在创建 / 轮换的响应里出现一次
        .route(
            "/automations/{id}/hook-endpoint",
            post(hook_endpoints::create)
                .get(hook_endpoints::get_one)
                .delete(hook_endpoints::disable),
        )
        .route(
            "/automations/{id}/hook-endpoint/rotate",
            post(hook_endpoints::rotate),
        )
        .route("/automations/{id}/draft", delete(automations::delete_draft))
        .route("/automations/{id}/run", post(automations::run))
        .route(
            "/automations/{id}/runs/{runId}/preview",
            get(automations::flow_preview),
        )
        .route(
            "/automations/{id}/runs/{runId}/approve",
            post(automations::approve_flow),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/{number}/skip",
            post(automations::skip_flow_row),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/{number}/retry",
            post(automations::retry_flow_row),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/{number}/unskip",
            post(automations::unskip_flow_row),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/batch",
            patch(automations::edit_flow_rows_handler),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/batch/skip",
            post(automations::skip_flow_rows_handler),
        )
        .route(
            "/automations/{id}/runs/{runId}/preview/{number}",
            patch(automations::edit_flow_row),
        )
        .route(
            "/automations/{id}/runs/{runId}/rerun",
            post(automations::rerun),
        )
        .route(
            "/automations/{id}/runs/{runId}/resume",
            post(automations::resume_run),
        )
        .route(
            "/records/{id}/buttons/{fieldId}/click",
            post(automations::click_button),
        )
        // 取消导出、删结果文件要 editor（合同 API-M5 §2.3）
        .route("/exports/{id}", delete(exports::delete))
        // 导入：上传、提交、丢弃 / 取消 / 删临时文件（合同 API-M5 §1）
        .route("/imports/{id}/commit", post(imports::commit))
        .route("/imports/{id}", delete(imports::delete))
        .merge(
            Router::new()
                .route("/imports", post(imports::upload))
                .layer(axum::extract::DefaultBodyLimit::max(import_body_limit)),
        )
        .merge(
            Router::new()
                .route("/tables/{id}/files", post(files::upload))
                .layer(axum::extract::DefaultBodyLimit::max(upload_body_limit)),
        )
        .route_layer(from_fn_with_state(state.clone(), identity::require_editor));

    // 实时：只认会话（EventSource 带不了令牌头）
    // 评论者就能写：评论、关注（合同 §0.2）
    let commenter = Router::new()
        .route("/records/{id}/comments", post(comments::create_comment))
        .route(
            "/records/{id}/watch",
            put(comments::watch_put).delete(comments::watch_delete),
        )
        .route(
            "/comments/{id}",
            patch(comments::patch_comment).delete(comments::delete_comment),
        )
        .route(
            "/comments/{id}/resolve",
            put(comments::resolve_comment).delete(comments::reopen_comment),
        )
        .route("/comments/{id}/reactions/{emoji}", put(comments::react))
        .route_layer(from_fn_with_state(
            state.clone(),
            identity::require_commenter,
        ));
    // MCP：认证在处理器里做（key 与个人令牌是两套），所以只能放公开组——
    // 处理器自己保证「没带 key 就 401 AUTHENTICATION_REQUIRED」，契约测试照样过。
    let mcp_router = Router::new()
        .route("/mcp", axum::routing::any(mcp::endpoint))
        .layer(axum::extract::DefaultBodyLimit::max(
            mcp::MAX_REQUEST_BYTES + 65_536,
        ));

    let live = Router::new()
        .route("/events", get(live::events))
        .route("/presence", put(live::presence).delete(live::leave))
        .route_layer(from_fn_with_state(
            state.clone(),
            identity::signed_in_session,
        ));

    let admin = Router::new()
        .route("/bases/{id}/archive", get(bases::archive))
        .merge(
            Router::new()
                .route("/archives/restore", post(bases::restore))
                .layer(axum::Extension(extract::JsonLimit(34 * 1024 * 1024))),
        )
        .route(
            "/dashboards/{id}/daily",
            get(dashboards::daily).put(dashboards::subscribe),
        )
        .route(
            "/dashboards/{id}/daily/{day}/pdf",
            get(dashboards::daily_pdf),
        )
        .route("/bases/{id}/permissions", get(scope::list).put(scope::save))
        .route("/bases/{id}/permissions/preview", post(scope::preview))
        .route("/model-connections", post(model_connections::create))
        .route("/model-connections/{id}", patch(model_connections::update))
        // LLM 调用记录：列表 / 按任务统计 / NDJSON 导出（方案 docs/LLM调用数据与日志方案.md §3.6）
        .route("/llm-calls", get(llm_calls::list))
        .route("/llm-calls/stats", get(llm_calls::stats))
        .route("/llm-calls/export", get(llm_calls::export))
        .route("/members/{userId}", patch(members::set_role))
        .route(
            "/invites",
            get(members::list_invites).post(members::create_invite),
        )
        .route("/invites/{id}", delete(members::revoke_invite))
        .route("/invites/{id}/rotate", post(members::rotate_invite))
        // S1 视图公开链接（合同 API-M11 §2）：admin 管理；访客端点在公开组
        .route(
            "/views/{id}/public-links",
            post(public_shares::create).get(public_shares::list),
        )
        .route(
            "/records/{id}/generate",
            get(records::ai_state).post(records::generate),
        )
        .route(
            "/records/{id}/public-links",
            get(public_shares::report_links).post(public_shares::publish_record),
        )
        .route(
            "/dashboards/{id}/public-links",
            get(public_shares::report_links).post(public_shares::publish_dashboard),
        )
        .route("/public-links/{id}/rotate", post(public_shares::rotate))
        .route("/public-links/{id}", delete(public_shares::revoke))
        // V4 视图锁定（合同 API-M2 §2.1.2）：admin 会话；锁着的视图谁都改不了，先解锁
        .route("/views/{id}/lock", put(views::set_lock))
        // A3 视图可见性：管理员可查看并恢复任何视图；收紧时公开链接同事务撤销
        .route(
            "/views/{id}/visibility",
            get(views::get_visibility).put(views::set_visibility),
        )
        // 彻底删除：admin，只认会话（和成员管理一样）
        .route("/trash/{kind}/{id}", delete(trash::purge))
        // 审计链（合同 API-M10 §1）：状态、立即校验、锚点列表
        .route("/audit/status", get(audit::status))
        .route("/audit/verify", get(audit::verify))
        .route("/audit/anchors", get(audit::anchors))
        .route("/audit/logs", get(audit::logs))
        .route_layer(from_fn_with_state(state.clone(), identity::require_admin))
        // 系统设置（合同 API-M9 §2）：admin 能看；改和测试连接在处理器里再判 owner
        // （同一路径的 GET / PUT 共用一个 method router，route_layer 会一起套上）
        .route("/settings", get(settings::get).put(settings::put))
        .route("/settings/storage/test", post(settings::storage_test))
        .route(
            "/settings/notifications/test",
            post(settings::notification_test),
        )
        .route("/settings/storage/jobs", get(settings::storage_jobs))
        .route("/settings/storage/migrate", post(settings::storage_migrate))
        .route("/settings/storage/cleanup", post(settings::storage_cleanup))
        .route(
            "/settings/storage/jobs/{id}/cancel",
            post(settings::storage_job_cancel),
        )
        .route_layer(from_fn_with_state(state.clone(), identity::require_admin));

    let api = public
        .merge(me)
        .merge(account)
        .merge(viewer)
        .merge(commenter)
        .merge(editor)
        .merge(admin)
        .merge(live)
        .merge(mcp_router);

    Router::new()
        .route("/healthz", get(health::live))
        .route("/readyz", get(health::ready))
        .nest("/api/v1", api)
        .fallback(fallback)
        // axum 默认的 405 是空响应体；统一成带错误码的 JSON。
        .layer(from_fn(error::map_method_not_allowed))
        // 操作日志的上下文（身份 + 来源）套在所有处理器外面：mt-db 的业务事务写 audit_log 时取用
        // （mt_db::audit::log）。要拿得到身份就得在 resolve 里层——后加的 layer 在外层，所以写在它前面。
        .layer(from_fn(audit::context))
        // 认身份（先挡跨站写请求）放在最外层：公开接口、静态文件也过同一道 Origin 检查
        .layer(from_fn_with_state(state.clone(), identity::resolve))
        // request id + 访问日志再往外一层：401 / 403 也带 request_id
        .layer(from_fn(observability::request_id))
        .with_state(state)
}

/// 没匹配上任何路由的路径：`/api` 开头的一律 JSON 404；
/// 其余路径有前端目录就回退 `index.html`（History 路由），没有也是 JSON 404。
async fn fallback(State(st): State<AppState>, uri: Uri, req: Request) -> Response {
    let is_api = uri.path() == "/api" || uri.path().starts_with("/api/");
    if !is_api && let Some(serve) = st.embedded_web {
        return serve(req.method(), uri.path());
    }
    let Some(dir) = st.web_dir.filter(|_| !is_api) else {
        return error::route_not_found(uri).await.into_response();
    };
    // 先按静态文件找，找不到再回退 index.html。
    // 不用 ServeDir 的 not_found_service：它会把回退响应的状态码强制成 404。
    let (mut parts, body) = req.into_parts();
    let res = ServeDir::new(&dir)
        .oneshot(Request::from_parts(parts.clone(), body))
        .await
        .unwrap_or_else(|e| match e {});
    if res.status() != StatusCode::NOT_FOUND {
        return res.map(axum::body::Body::new);
    }
    // 回退 index.html：请求体已经用掉了，按 GET 对待即可
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    ServeFile::new(dir.join("index.html"))
        .oneshot(Request::from_parts(parts, axum::body::Body::empty()))
        .await
        .unwrap_or_else(|e| match e {})
        .map(axum::body::Body::new)
}
