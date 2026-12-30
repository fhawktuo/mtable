//! 画布连线决定执行顺序，草稿和已发布版本各自保存。
mod common;

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;

async fn ok(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, value) = common::call(app, method, path, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {value}");
    value
}

#[tokio::test]
async fn graph_controls_published_execution_and_draft() {
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("画布 {}",Uuid::now_v7())})),
    )
    .await;
    let base_id = base["id"].as_str().unwrap();
    let table = ok(&app, "POST", &format!("/api/v1/bases/{base_id}/tables"), Some(json!({
        "name":"账本","primaryFieldName":"编号","fields":[{"name":"摘要","type":"singleLineText"},{"name":"分类","type":"singleLineText"}]
    }))).await;
    let table2 = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({
            "name":"其他表","fields":[]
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
    let graph = json!({
        "positions":{"__trigger":{"x":0,"y":0},"a":{"x":300,"y":0},"b":{"x":600,"y":0},"write":{"x":900,"y":0}},
        "edges":[{"source":"__trigger","target":"a"},{"source":"a","target":"b"},{"source":"b","target":"write"}]
    });
    let mut input = json!({
        "tableId":table["id"],"name":"画布流程","trigger":{"type":"file_uploaded","config":{}},
        "graph":graph,"steps":[
            {"key":"write","type":"import_records","config":{"input":"ignored","plan":{
                "tableId":table["id"],"mappings":[{"source":"编号","fieldId":field("编号")},{"source":"分类","fieldId":field("分类")}],
                "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"automatic"
            }}},
            {"key":"b","type":"process_data","config":{"input":"ignored","operation":{
                "id":"b","type":"rules","output":"分类","rules":[{"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"}]
            }}},
            {"key":"a","type":"process_data","config":{"input":"ignored","operation":{
                "id":"a","type":"transform","input":["摘要"],"output":"摘要","action":"trim"
            }}}
        ]
    });
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/automations"),
        Some(input.clone()),
    )
    .await;
    let id = flow["id"].as_str().unwrap();
    let path = format!("/api/v1/automations/{id}");
    assert_eq!(flow["steps"][0]["key"], "a");
    assert_eq!(flow["steps"][1]["config"]["input"], "{{steps.a.rows}}");
    ok(&app, "POST", &format!("{path}/publish"), None).await;

    input["tableId"] = table2["id"].clone();
    input["graph"]["edges"] = json!([
        {"source":"__trigger","target":"b"},{"source":"b","target":"a"},{"source":"a","target":"write"}
    ]);
    let draft = ok(&app, "PUT", &path, Some(input.clone())).await;
    assert_eq!(draft["tableId"], table2["id"]);
    assert_eq!(draft["steps"][0]["key"], "b");
    let live = mt_db::automations::get_live(&pools.meta, Uuid::parse_str(id).unwrap())
        .await
        .unwrap();
    assert_eq!(live.table_id.to_string(), table["id"].as_str().unwrap());
    assert_eq!(live.steps[0].key, "a");
    assert_eq!(live.graph, Some(serde_json::from_value(graph).unwrap()));
    input["graph"]["edges"] = json!([
        {"source":"b","target":"a"},{"source":"a","target":"b"},{"source":"a","target":"write"}
    ]);
    assert!(
        !common::call(&app, "PUT", &path, Some(input))
            .await
            .0
            .is_success()
    );

    // 草稿存在时仍按已发布的连线执行。
    let boundary = "canvas-test-boundary";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"baseId\"\r\n\r\n{base_id}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.csv\"\r\nContent-Type: text/csv\r\n\r\n编号,摘要\nA,滴滴出行\r\n--{boundary}--\r\n"
    );
    let ct = format!("multipart/form-data; boundary={boundary}");
    let upload = common::send(&app, "POST", "/api/v1/imports", Some(&ct), body).await;
    assert!(upload.status.is_success(), "{}", upload.text);
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":upload.json["id"],"sheet":0})),
    )
    .await;
    mt_worker::run_once(
        &pools,
        &reqwest::Client::new(),
        chrono_tz::UTC,
        20,
        Default::default(),
    )
    .await
    .unwrap();
    let result = ok(
        &app,
        "GET",
        &format!("{path}/runs/{}", run["runId"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["steps"][0]["key"], "a");

    let published = ok(&app, "POST", &format!("{path}/publish"), None).await;
    assert_eq!(published["tableId"], table2["id"]);
    let live = mt_db::automations::get_live(&pools.meta, Uuid::parse_str(id).unwrap())
        .await
        .unwrap();
    assert_eq!(live.steps[0].key, "b");
    assert_eq!(live.table_id.to_string(), table2["id"].as_str().unwrap());
}
