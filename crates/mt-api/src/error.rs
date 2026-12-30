//! 错误 → HTTP 响应。响应体永远 `{"error": {"code", "message", "details"}}`。
//!
//! AppError 定义在 mt-core、IntoResponse 定义在 axum，两边都是外来类型，孤儿规则不允许直接
//! impl IntoResponse for AppError——所以包一层 ApiError。handler 签名用 ApiError，业务代码照常返回 AppError，用 ? 自动转换。
use axum::{
    Json,
    extract::Request,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use mt_core::error::{AppError, ErrorCode};

/// HTTP 层的错误壳。
#[derive(Debug)]
pub struct ApiError(pub AppError);

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        // method / path / request_id 在请求 span 上；ms 和 status 在访问日志那一行
        if status.is_server_error() {
            tracing::error!(code = self.0.code.code(), error = %self.0.message, source = %self.0.source_chain(), "request failed");
        } else {
            // 4xx 是调用方的问题：warn 够了，别和 5xx 混在一起；不记 source
            tracing::warn!(code = self.0.code.code(), error = %self.0.message, "request rejected");
        }
        (
            status,
            Json(serde_json::json!({ "error": self.0.to_body() })),
        )
            .into_response()
    }
}

pub async fn route_not_found(uri: Uri) -> ApiError {
    ApiError(AppError::new(
        ErrorCode::RouteNotFound,
        format!("没有这个接口：{}", uri.path()),
    ))
}

/// axum 对「路径存在但方法不对」返回空体的 405；这里统一成带错误码的 JSON（保留 Allow 头）。
pub async fn map_method_not_allowed(req: Request, next: axum::middleware::Next) -> Response {
    let res = next.run(req).await;
    if res.status() != StatusCode::METHOD_NOT_ALLOWED {
        return res;
    }
    // 自己已经回了带错误码的 JSON（MCP 的 405 是 JSON-RPC 形状），别再包一层
    if res
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return res;
    }
    let mut out = ApiError(AppError::new(
        ErrorCode::MethodNotAllowed,
        "该接口不支持这个方法",
    ))
    .into_response();
    if let Some(allow) = res.headers().get("allow") {
        out.headers_mut().insert("allow", allow.clone());
    }
    out
}
