//! 过滤、删列和从关联表读取多级分类候选。
mod common;

use std::sync::Arc;

use axum::Router;
use mt_core::import_plan::CategorySource;
use serde_json::{Value, json};
use uuid::Uuid;

async fn ok(app: &Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, value) = common::call(app, method, path, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {value}");
    value
}

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn field<'a>(table: &'a Value, name: &str) -> &'a str {
    id(table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap())
}

#[tokio::test]
async fn filters_columns_and_reads_cascaded_categories() {
    // 两个用例共用审计链。写入不能与下面归档导出的可重复读事务交错。
    let _turn = common::TURN.lock().await;
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("节点 {}", Uuid::now_v7())})),
    )
    .await;
    let tables = format!("/api/v1/bases/{}/tables", id(&base));
    let ledger = ok(
        &app,
        "POST",
        &tables,
        Some(json!({"name":"账本","primaryFieldName":"编号",
        "fields":[{"name":"金额","type":"number"},{"name":"备注","type":"singleLineText"}]})),
    )
    .await;
    let categories = ok(&app, "POST", &tables, Some(json!({"name":"一级分类"}))).await;
    let children = ok(&app, "POST", &tables, Some(json!({"name":"二级分类","primaryFieldName":"分类名",
        "fields":[{"name":"状态","type":"singleSelect","options":{"choices":[{"name":"启用"},{"name":"停用"}]}}]}))).await;
    let parent = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/fields", id(&children)),
        Some(json!({
            "name":"所属分类","type":"link","options":{"tableId":id(&categories),"multiple":false}
        })),
    )
    .await;
    let parent_a = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&categories)),
        Some(json!({"data":{field(&categories,"标题"):"交通"}})),
    )
    .await;
    let parent_b = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&categories)),
        Some(json!({"data":{field(&categories,"标题"):"餐饮"}})),
    )
    .await;
    for (name, p) in [("打车", &parent_a), ("外卖", &parent_b)] {
        ok(
            &app,
            "POST",
            &format!("/api/v1/tables/{}/records", id(&children)),
            Some(json!({"data":{
                field(&children,"分类名"):name, id(&parent):[id(p)]
            }})),
        )
        .await;
    }
    let source: CategorySource =
        serde_json::from_value(json!({"type":"linked_records","tableId":id(&children),
        "fieldIds":[id(&parent),field(&children,"分类名")],"parentOutputs":["一级"]}))
        .unwrap();
    let tables = mt_flow::categories::source_tables(&pools, &source)
        .await
        .unwrap();
    assert_eq!(tables.len(), 2);
    let candidates = mt_flow::categories::prepare(&pools, &source).await.unwrap();
    assert_eq!(
        candidates.paths(),
        [
            vec!["交通".to_string(), "打车".to_string()],
            vec!["餐饮".to_string(), "外卖".to_string()]
        ]
        .as_slice()
    );
    assert_eq!(candidates.labels(), ["打车", "外卖"].as_slice());
    let options: CategorySource = serde_json::from_value(
        json!({"type":"select_options","tableId":id(&children),"fieldId":field(&children,"状态")}),
    )
    .unwrap();
    assert_eq!(
        mt_flow::categories::prepare(&pools, &options)
            .await
            .unwrap()
            .paths()
            .len(),
        2
    );
    let values: CategorySource = serde_json::from_value(
        json!({"type":"field_values","tableId":id(&children),"fieldId":id(&parent)}),
    )
    .unwrap();
    assert_eq!(
        mt_flow::categories::prepare(&pools, &values)
            .await
            .unwrap()
            .paths()
            .len(),
        2
    );

    let flow = ok(&app, "POST", &format!("/api/v1/bases/{}/automations",id(&base)), Some(json!({
        "tableId":id(&ledger),"name":"筛选并删列","trigger":{"type":"file_uploaded","config":{}},
        "steps":[
            {"key":"unique","type":"deduplicate","config":{"input":"{{trigger.rows}}","keys":["编号"],"tableId":id(&categories),"sourceKeys":[field(&categories,"标题")]}},
            {"key":"related","type":"join_data","config":{"input":"{{steps.unique.rows}}","keys":["编号"],"sourceKeys":["编号"],"mappings":[{"source":"备注","output":"来源"}]}},
            {"key":"lookup","type":"join_data","config":{"input":"{{steps.related.rows}}","keys":["来源"],"tableId":id(&children),"sourceKeys":[field(&children,"分类名")],"mappings":[{"source":id(&parent),"output":"父类"}]}},
            {"key":"filter","type":"filter_data","config":{"input":"{{steps.lookup.rows}}","conditions":{"any":false,"rules":[{"field":"金额","op":"greater","value":"100"}]}}},
            {"key":"drop","type":"drop_columns","config":{"input":"{{steps.filter.rows}}","columns":["备注"]}},
            {"key":"write","type":"import_records","config":{"input":"{{steps.drop.rows}}","plan":{
              "tableId":id(&ledger),"mappings":[{"source":"编号","fieldId":field(&ledger,"编号")},{"source":"金额","fieldId":field(&ledger,"金额")}],
              "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"
            }}}
        ]
    }))).await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let boundary = "nodes-test-boundary";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"baseId\"\r\n\r\n{}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.csv\"\r\nContent-Type: text/csv\r\n\r\n编号,金额,备注\nA,50,一\nB,150,打车\nB,250,重复\n交通,300,已存在\nC,200,外卖\r\n--{boundary}--\r\n",
        id(&base)
    );
    let upload = common::send(
        &app,
        "POST",
        "/api/v1/imports",
        Some(&format!("multipart/form-data; boundary={boundary}")),
        body,
    )
    .await;
    assert!(upload.status.is_success(), "{}", upload.text);
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&upload.json),"sheet":0})),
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
    let preview = ok(
        &app,
        "GET",
        &format!("{path}/runs/{}/preview", run["runId"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(preview["counts"]["ready"], 2, "{preview}");
    assert!(preview["rows"][0]["cells"].get("备注").is_none());
    assert_eq!(preview["rows"][0]["cells"]["父类"], "交通");
    assert_eq!(preview["rows"][0]["cells"]["编号"], "B");
}

#[tokio::test]
async fn restored_lookup_steps_republish_and_keep_file_column_names() {
    let _turn = common::TURN.lock().await;
    let Some(app) = common::server().await else {
        return;
    };
    let name = Uuid::now_v7().to_string();
    let base = ok(&app, "POST", "/api/v1/bases", Some(json!({"name":name}))).await;
    let bp = format!("/api/v1/bases/{}", id(&base));
    let source=ok(&app,"POST",&format!("{bp}/tables"),Some(json!({
        "name":"来源","primaryFieldName":"编号","fields":[{"name":"地区","type":"singleLineText"}]
    }))).await;
    let orders = ok(
        &app,
        "POST",
        &format!("{bp}/tables"),
        Some(json!({"name":"订单"})),
    )
    .await;
    let key = field(&source, "编号");
    let area = field(&source, "地区");
    let upper_key = key.to_uppercase();
    let simple_area = area.replace('-', "");
    // 批内关联的列名刻意使用和来源字段相同的 UUID。
    let flow=ok(&app,"POST",&format!("{bp}/automations"),Some(json!({
        "name":"导入","tableId":id(&orders),"trigger":{"type":"file_uploaded","config":{}},
        "steps":[
            {"key":"unique","type":"deduplicate","config":{"input":"{{trigger.rows}}","keys":["编号"],"tableId":id(&source),"sourceKeys":[upper_key]}},
            {"key":"batch","type":"join_data","config":{"input":"{{steps.unique.rows}}","keys":["编号"],"sourceKeys":[key],"mappings":[{"source":area,"output":"批内地区"}]}},
            {"key":"lookup","type":"join_data","config":{"input":"{{steps.batch.rows}}","keys":["编号"],"tableId":id(&source),"sourceKeys":[upper_key],"mappings":[{"source":simple_area,"output":"来源地区"}]}},
            {"key":"write","type":"import_records","config":{"input":"{{steps.lookup.rows}}","plan":{
                "tableId":id(&orders),"mappings":[{"source":"来源地区","fieldId":field(&orders,"标题")}],
                "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"
            }}}
        ]
    }))).await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/automations/{}/publish", id(&flow)),
        None,
    )
    .await;
    let package = ok(&app, "GET", &format!("{bp}/archive"), None).await;
    let restored = ok(
        &app,
        "POST",
        "/api/v1/archives/restore",
        Some(json!({
            "archive":package,"name":format!("副本{name}"),"commit":true,"memberMap":{}
        })),
    )
    .await;
    let list = ok(
        &app,
        "GET",
        &format!(
            "/api/v1/bases/{}/automations",
            restored["baseId"].as_str().unwrap()
        ),
        None,
    )
    .await;
    let published = ok(
        &app,
        "POST",
        &format!("/api/v1/automations/{}/publish", id(&list["items"][0])),
        None,
    )
    .await;
    let steps = &published["steps"];
    assert_eq!(steps[1]["config"]["sourceKeys"], json!([key]));
    assert_eq!(steps[1]["config"]["mappings"][0]["source"], area);
    assert_ne!(steps[0]["config"]["sourceKeys"], json!([key]));
    assert_eq!(
        steps[0]["config"]["sourceKeys"],
        steps[2]["config"]["sourceKeys"]
    );
    assert_ne!(steps[2]["config"]["mappings"][0]["source"], area);
}
