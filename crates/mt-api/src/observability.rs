//! 请求观测（方案 docs/LLM调用数据与日志方案.md §4.2 b / c）：
//! request id 贯穿（X-Request-Id 合法就用，否则生成；开 span 包住整个请求，响应头带回）+ HTTP 访问日志。
//! 访问日志只记 method / 路由模板 / status / ms / bytes，不记 query 和请求体；MT_ACCESS_LOG=0 关。
use std::{
    pin::Pin,
    sync::OnceLock,
    task::{Context, Poll},
    time::Instant,
};

use axum::{
    body::Body,
    extract::{MatchedPath, Request},
    http::{HeaderValue, Method, header},
    middleware::Next,
    response::Response,
};
use bytes::Bytes;
use tokio_stream::Stream;
use tracing::Instrument;

/// 访问日志开关：MT_ACCESS_LOG=0 关，默认开（进程内读一次）。
fn access_log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("MT_ACCESS_LOG")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// 客户端带来的 X-Request-Id 要能用：长度 16–64、仅 [A-Za-z0-9_-]；不合规就当没有。
pub fn valid_request_id(raw: &str) -> bool {
    (16..=64).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// SSE 的 body：流结束时补一行「关」（span 还用请求那个，request_id 对得上）。
struct SseBody {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>,
    span: tracing::Span,
    method: Method,
    path: String,
    open_ms: u64,
    closed: bool,
}

impl Stream for SseBody {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(None) => {
                this.log_close();
                Poll::Ready(None)
            }
            other => other,
        }
    }
}

impl Drop for SseBody {
    fn drop(&mut self) {
        self.log_close();
    }
}

impl SseBody {
    fn log_close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let _guard = self.span.enter();
        tracing::info!(
            method = %self.method,
            path = %self.path,
            status = 200,
            ms = self.open_ms,
            sse = true,
            "http close"
        );
    }
}

/// 这次请求的 id（也放进 extensions）：里层的中间件要用同一个——操作日志的 `requestId` 得能和访问日志对上。
#[derive(Debug, Clone)]
pub struct RequestId(pub String);

/// 最外层中间件：给每个请求一个 request_id 并记访问日志。
pub async fn request_id(mut req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| valid_request_id(v))
        .map(str::to_owned)
        .unwrap_or_else(|| mt_core::new_id().to_string());
    let method = req.method().clone();
    let raw_path = req.uri().path().to_owned();
    // 路由模板（/tables/{id} 而不是 /tables/uuid）：没匹配上就退到原始路径，404 本来也没有业务值
    let matched = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_owned());
    let path = matched.clone().unwrap_or_else(|| raw_path.clone());
    let span = tracing::info_span!(
        "request",
        request_id = %id,
        method = %method,
        path = %path,
        user_id = tracing::field::Empty
    );
    req.extensions_mut().insert(RequestId(id.clone()));
    async move {
        let start = Instant::now();
        let mut res = next.run(req).await;
        let ms = start.elapsed().as_millis() as u64;
        if let Ok(value) = HeaderValue::from_str(&id) {
            res.headers_mut().insert("x-request-id", value);
        }
        if access_log_on() && raw_path.starts_with("/api/") {
            let status = res.status().as_u16();
            if raw_path == "/api/v1/events" && status == 200 {
                tracing::info!(method = %method, path = %path, status, ms, sse = true, "http open");
                let body = std::mem::replace(res.body_mut(), Body::empty()).into_data_stream();
                *res.body_mut() = Body::from_stream(SseBody {
                    inner: Box::pin(body),
                    span: tracing::Span::current(),
                    method,
                    path: path.clone(),
                    open_ms: ms,
                    closed: false,
                });
            } else {
                let bytes = res
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok());
                tracing::info!(method = %method, path = %path, status, ms, bytes, "http");
            }
        }
        res
    }
    .instrument(span)
    .await
}

#[cfg(test)]
mod tests {
    use super::valid_request_id;

    #[test]
    fn request_id_must_be_16_to_64_url_safe_chars() {
        assert!(valid_request_id("0123456789abcdef"));
        assert!(valid_request_id(&"a".repeat(64)));
        assert!(!valid_request_id("short-123"));
        assert!(!valid_request_id(&"a".repeat(65)));
        assert!(!valid_request_id("has space in it..1234"));
        assert!(!valid_request_id("has/slash/in/it/1234"));
    }
}
