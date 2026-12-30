//! 路由层测试：不连库的部分用永远连不上的池；连库的部分需要 TEST_DATABASE_URL。

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use mt_api::{router, state::AppState};
use mt_db::{DbConfig, Pools, migrate};
use serde_json::Value;
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str) -> (StatusCode, Option<String>, Value) {
    // 带上同源的 Host / Origin：跨站防护排在路由之前，不带 Origin 的写请求会先被 403
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "mtable.test")
        .header("origin", "http://mtable.test")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let allow = res
        .headers()
        .get("allow")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, allow, json)
}

fn app(pools: Pools) -> Router {
    router(AppState::new(Arc::new(pools)))
}

#[tokio::test]
async fn live_never_touches_the_database() {
    let (status, _, json) = call(&app(Pools::unreachable_for_tests()), "GET", "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn unknown_route_is_json_404() {
    let (status, _, json) = call(&app(Pools::unreachable_for_tests()), "GET", "/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["error"]["code"], "ROUTE_NOT_FOUND");
}

#[tokio::test]
async fn wrong_method_is_json_405_with_allow() {
    let (status, allow, json) =
        call(&app(Pools::unreachable_for_tests()), "POST", "/healthz").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["error"]["code"], "METHOD_NOT_ALLOWED");
    assert!(allow.unwrap_or_default().contains("GET"), "Allow 头要保留");
}

#[tokio::test]
async fn ready_without_database_is_503() {
    let (status, _, json) = call(&app(Pools::unreachable_for_tests()), "GET", "/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["error"]["code"], "DATABASE_UNAVAILABLE");
}

#[tokio::test]
async fn ready_with_database_reports_instance() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let cfg = DbConfig::new(url, 3, 3, 1, 1).unwrap();
    let pools = Pools::connect(&cfg).await.unwrap();
    migrate::run(&pools.ddl).await.unwrap();
    migrate::ensure_instance(&pools.meta, "test").await.unwrap();
    let (status, _, json) = call(&app(pools), "GET", "/readyz").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "ok");
    assert!(json["postgres"]["instance_id"].is_string());
    assert!(json["postgres"]["version"].is_string());
}
