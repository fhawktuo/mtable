//! 旧标签页不能向已回收的表继续写入。
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::json;

#[tokio::test]
async fn recycled_table_and_base_hide_records_and_restore_exact_contents() {
    let _turn = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let c = owner(app).await;
    let (_, base) = c
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({"name":uuid::Uuid::now_v7().to_string()})),
        )
        .await;
    let b = base["id"].as_str().unwrap();
    let (_, table) = c
        .call(
            "POST",
            &format!("/api/v1/bases/{b}/tables"),
            Some(json!({"name":"测试","primaryFieldName":"标题"})),
        )
        .await;
    let t = table["id"].as_str().unwrap();
    let f = table["primaryFieldId"].as_str().unwrap();
    let records = format!("/api/v1/tables/{t}/records");
    let (_, row) = c
        .call("POST", &records, Some(json!({"data":{f:"甲"}})))
        .await;
    let path = format!("/api/v1/records/{}", row["id"].as_str().unwrap());
    for (kind, id) in [("table", t), ("base", b)] {
        assert_eq!(
            c.call("DELETE", &format!("/api/v1/{kind}s/{id}"), None)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        for (method, url, body) in [
            ("GET", path.clone(), None),
            ("DELETE", path.clone(), None),
            ("PATCH", path.clone(), Some(json!({"data":{f:"乙"}}))),
            ("POST", records.clone(), Some(json!({"data":{}}))),
            (
                "POST",
                format!("{records}/bulk"),
                Some(json!({"inserts":[{"data":{}}]})),
            ),
            ("POST", format!("{records}/search"), Some(json!({}))),
        ] {
            let (code, result) = c.call(method, &url, body).await;
            assert_eq!(
                code,
                StatusCode::NOT_FOUND,
                "{kind} {method} {url} {result}"
            );
        }
        assert_eq!(
            c.call("POST", &format!("/api/v1/trash/{kind}/{id}/restore"), None)
                .await
                .0,
            StatusCode::OK
        );
        let (_, result) = c
            .call("POST", &format!("{records}/search"), Some(json!({})))
            .await;
        assert_eq!(result["page"]["total"], 1);
        assert_eq!(result["records"][0]["data"][f], "甲");
    }
}
