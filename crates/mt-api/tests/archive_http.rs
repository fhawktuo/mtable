//! 按前端的实际请求格式往返，避免只验证库内的清单限制。
mod common;
use common::{call, server};
use serde_json::json;

#[tokio::test]
async fn restore_accepts_large_manifest_without_raising_other_json_limits() {
    let Some(app) = server().await else { return };
    let name = uuid::Uuid::now_v7().to_string();
    let (status, base) = call(&app, "POST", "/api/v1/bases", Some(json!({"name":name}))).await;
    assert!(status.is_success(), "{base}");
    let root = format!("/api/v1/bases/{}", base["id"].as_str().unwrap());
    let (_, table) = call(
        &app,
        "POST",
        &format!("{root}/tables"),
        Some(json!({
            "name":"迁移测试","primaryFieldName":"行名","fields":[{"name":"内容","type":"longText"}]
        })),
    )
    .await;
    let field = |name: &str| {
        table["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let path = format!(
        "/api/v1/tables/{}/records/bulk",
        table["id"].as_str().unwrap()
    );
    let title = field("行名");
    let content = field("内容");
    let rows: Vec<_> = (0..60)
        .map(
            |i| json!({"data":{(title.clone()):i.to_string(),(content.clone()):"x".repeat(19000)}}),
        )
        .collect();
    for _ in 0..2 {
        let (status, _) = call(&app, "POST", &path, Some(json!({"inserts":rows}))).await;
        assert!(status.is_success(), "{status}");
    }
    let (status, archive) = call(&app, "GET", &format!("{root}/archive"), None).await;
    assert!(status.is_success());
    assert!(archive["manifest"].as_str().unwrap().len() > common::MAX);
    let name = format!("恢复{name}");
    let (status, _) = call(&app, "POST", &path, Some(archive.clone())).await;
    assert_eq!(status, 413);
    for commit in [false, true] {
        let (status, out) = call(
            &app,
            "POST",
            "/api/v1/archives/restore",
            Some(json!({
                "archive":archive,"name":name,"commit":commit,"memberMap":{}
            })),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(out["counts"]["mt_data.record"], 120);
    }
}
