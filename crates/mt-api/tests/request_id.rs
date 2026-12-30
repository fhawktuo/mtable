//! 请求观测（方案 §4.2 b）：每个响应带 X-Request-Id；客户端给了合法的就原样带回。
mod common;

use axum::http::StatusCode;

#[tokio::test]
async fn every_response_carries_a_request_id() {
    let Some((app, _pools)) = common::server_anon().await else {
        return;
    };
    // 没带：服务端生成（UUIDv7，36 字符）
    let anonymous = common::send(&app, "GET", "/api/v1/auth/me", None, String::new()).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let generated = anonymous.request_id.expect("x-request-id");
    assert_eq!(generated.len(), 36, "{generated}");
    // 再来一次是另一个
    let again = common::send(&app, "GET", "/api/v1/auth/me", None, String::new()).await;
    assert_ne!(again.request_id.as_deref(), Some(generated.as_str()));
    // 带了合法的（16–64、仅字母数字 _ -）：原样带回
    let mine = "trace-0123456789abcdef-XYZ_";
    let echoed = common::send_h(
        &app,
        "GET",
        "/api/v1/auth/me",
        &[
            ("host", common::HOST),
            ("origin", common::ORIGIN),
            ("x-request-id", mine),
        ],
        None,
        String::new(),
    )
    .await;
    assert_eq!(echoed.request_id.as_deref(), Some(mine));
    // 不合法（太短 / 带空格）：当作没带，服务端生成
    for bad in ["abc", "has space in it..1234"] {
        let replaced = common::send_h(
            &app,
            "GET",
            "/api/v1/auth/me",
            &[
                ("host", common::HOST),
                ("origin", common::ORIGIN),
                ("x-request-id", bad),
            ],
            None,
            String::new(),
        )
        .await;
        assert_ne!(replaced.request_id.as_deref(), Some(bad), "{bad}");
        assert_eq!(replaced.request_id.as_deref().map(str::len), Some(36));
    }
    // 404 也带
    let missing = common::send(&app, "GET", "/api/v1/no-such-route", None, String::new()).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(missing.request_id.is_some());
}
