//! 核对页手动重试：模型分类失败的那一行再调一次模型，成功后按导入方案重新预览。
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use uuid::Uuid;

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("id")
}
fn field<'a>(table: &'a Value, name: &str) -> &'a str {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
}
async fn ok(app: &Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, value) = common::call(app, method, path, body).await;
    assert!(status.is_success(), "{method} {path}: {status} {value}");
    value
}
async fn upload(app: &Router, base: &str, csv: &str) -> Value {
    let boundary = format!("mt{}", Uuid::now_v7().simple());
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"baseId\"\r\n\r\n{base}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"flow.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n"
    );
    let reply = common::send(
        app,
        "POST",
        "/api/v1/imports",
        Some(&format!("multipart/form-data; boundary={boundary}")),
        body,
    )
    .await;
    assert!(reply.status.is_success(), "{}", reply.text);
    reply.json
}
async fn tick(pools: &Arc<mt_db::Pools>) {
    mt_worker::run_once(
        pools,
        &reqwest::Client::new(),
        chrono_tz::UTC,
        20,
        mt_core::settings::ModelPolicy {
            allow_private: true,
            record: true,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn retries_a_failed_llm_classification_row() {
    // 这条用例要连本机的假模型服务：放开内网地址限制，并给模型密钥一个固定的实例密钥。
    // 本文件只有这一个用例，没有别的线程同时在读环境变量。
    unsafe {
        std::env::set_var(
            "MT_MODEL_SECRET_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        );
    }
    let Some((app, pools)) =
        common::server_scoped_with(Arc::new(|_| mt_core::scope::Scope::all()), |st| {
            st.with_model_policy(mt_core::settings::ModelPolicy {
                allow_private: true,
                record: true,
            })
        })
        .await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("重试 {}", Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({"name":"流水","primaryFieldName":"编号",
        "fields":[{"name":"分类","type":"singleLineText"}]})),
    )
    .await;
    // 假模型：第一次答非所问，之后给出候选里的类别
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let model = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            let content = if n == 0 {
                "不知道".to_string()
            } else {
                json!({"category":"交通"}).to_string()
            };
            async move { Json(json!({"choices":[{"message":{"content":content}}]})) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, model).await.unwrap();
    });
    let connection = ok(
        &app,
        "POST",
        "/api/v1/model-connections",
        Some(json!({"name":"假模型","endpoint":format!("http://{addr}/v1"),"model":"classifier","apiKey":"test"})),
    )
    .await;
    let plan = json!({
        "tableId":id(&table),
        "mappings":[{"source":"编号","fieldId":field(&table,"编号")},{"source":"分类","fieldId":field(&table,"分类")}],
        "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"
    });
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(json!({
            "tableId":id(&table),"name":"模型分类","trigger":{"type":"file_uploaded","config":{}},
            "steps":[
                {"key":"llm","type":"process_data","config":{"input":"{{trigger.rows}}","operations":[
                    {"id":"classify","type":"llm","input":["摘要"],"output":"分类","connectionId":id(&connection),
                     "instructions":"按摘要判断类别","categories":["交通","餐饮"]}
                ]}},
                {"key":"write","type":"import_records","config":{"input":"{{steps.llm.rows}}","plan":plan}}
            ]
        })),
    )
    .await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let upload = upload(&app, id(&base), "编号,摘要\nA,滴滴出行\nB,咖啡\n").await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&upload),"sheet":0})),
    )
    .await;
    let run_path = format!("{path}/runs/{}", run["runId"].as_str().unwrap());
    tick(&pools).await;

    let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert_eq!(preview["counts"]["ready"], 1, "{preview}");
    assert_eq!(preview["counts"]["review"], 1, "{preview}");
    assert_eq!(preview["rows"][0]["status"], "review", "{preview}");
    assert_eq!(preview["rows"][0]["issue"]["step"], "llm", "{preview}");
    assert!(
        preview["rows"][0]["issue"]["message"]
            .as_str()
            .unwrap()
            .contains("模型返回了允许范围外的类别"),
        "{preview}"
    );
    // 只有出错的模型分类步骤能重试；正常的行没有可重试的步骤
    assert_eq!(preview["rows"][0]["retryable"], true, "{preview}");
    assert_eq!(preview["rows"][1]["retryable"], false, "{preview}");
    // 每次真正发出去的调用落一行 llm_call：两行各一次，来路 = 自动化运行，第一行是 invalid 带稳定码
    let run_id = Uuid::parse_str(run["runId"].as_str().unwrap()).unwrap();
    let base_id = Uuid::parse_str(id(&base)).unwrap();
    let recorded = mt_db::llm_calls::list_for_run(&pools.meta, run_id)
        .await
        .unwrap();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_eq!(
        recorded
            .iter()
            .map(|c| (
                c.origin.as_str(),
                c.row_number,
                c.attempt,
                c.status.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("automation", Some(1), 1, "invalid"),
            ("automation", Some(2), 1, "success")
        ]
    );
    assert_eq!(
        recorded[0].error_code.as_deref(),
        Some("MODEL_OUT_OF_RANGE")
    );
    assert_eq!(recorded[0].raw_content.as_deref(), Some("不知道"));
    assert_eq!(recorded[1].category.as_deref(), Some("交通"));
    assert_eq!(recorded[1].category_path, Some(json!(["交通"])));
    assert_eq!(recorded[1].output_column, "分类");
    assert_eq!(recorded[1].step_id.as_deref(), Some("llm"));
    assert_eq!(recorded[1].base_id, Some(base_id));
    assert_eq!(recorded[1].prompt_variant, "plain");
    assert_eq!(
        recorded[1].candidates,
        json!([{"id":"交通","name":"交通","path":["交通"]},{"id":"餐饮","name":"餐饮","path":["餐饮"]}])
    );
    assert_eq!(recorded[1].input, json!({"摘要":"咖啡"}));
    assert_eq!(recorded[0].task_key, recorded[1].task_key);
    let (status, value) = common::call(
        &app,
        "POST",
        &format!("{run_path}/preview/2/retry"),
        Some(json!({})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("该行无法重试"),
        "{value}"
    );
    // 重试：再调一次模型，这一回有结果了，行按导入方案重新预览
    let row = ok(
        &app,
        "POST",
        &format!("{run_path}/preview/1/retry"),
        Some(json!({})),
    )
    .await;
    assert_eq!(row["status"], "ready", "{row}");
    assert_eq!(row["cells"]["分类"], "交通", "{row}");
    assert!(row["issue"].is_null(), "{row}");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    // 重试那一次也落一行：来路 automation_retry、attempt 2，旧行留着
    let recorded = mt_db::llm_calls::list_for_run(&pools.meta, run_id)
        .await
        .unwrap();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    let last = recorded.last().unwrap();
    assert_eq!(
        (last.origin.as_str(), last.row_number, last.attempt),
        ("automation_retry", Some(1), 2)
    );
    assert_eq!(last.category.as_deref(), Some("交通"));
    assert_eq!(last.step_id.as_deref(), Some("llm"));
    // 核对页把模型给的「交通」改成「餐饮」：最新一次 attempt 标 overridden + final_value，旧行不动
    let mut cells = row["cells"].clone();
    cells["分类"] = json!("餐饮");
    let edited = ok(
        &app,
        "PATCH",
        &format!("{run_path}/preview/1"),
        Some(json!({"cells": cells, "action": row["action"]})),
    )
    .await;
    assert_eq!(edited["cells"]["分类"], "餐饮", "{edited}");
    let recorded = mt_db::llm_calls::list_for_run(&pools.meta, run_id)
        .await
        .unwrap();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    assert!(!recorded[0].overridden);
    assert!(recorded[2].overridden);
    assert_eq!(recorded[2].final_value.as_deref(), Some("餐饮"));
    // admin 接口：列表（按运行）、统计、导出
    let list = ok(
        &app,
        "GET",
        &format!("/api/v1/llm-calls?runId={run_id}&limit=2"),
        None,
    )
    .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2, "{list}");
    let cursor = list["next"].as_str().unwrap();
    let rest = ok(
        &app,
        "GET",
        &format!("/api/v1/llm-calls?runId={run_id}&limit=2&cursor={cursor}"),
        None,
    )
    .await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert!(rest["next"].is_null());
    assert_eq!(rest["items"][0]["overridden"], true, "{rest}");
    assert_eq!(rest["items"][0]["finalValue"], "餐饮");
    let stats = ok(
        &app,
        "GET",
        &format!("/api/v1/llm-calls/stats?runId={run_id}"),
        None,
    )
    .await;
    let empty = ok(
        &app,
        "GET",
        &format!("/api/v1/llm-calls/stats?runId={}", uuid::Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(empty["total"]["calls"], 0);
    for key in ["promptTokens", "completionTokens"] {
        assert_eq!(empty["total"].get(key), Some(&Value::Null), "{empty}");
    }
    assert_eq!(stats["total"]["calls"], 3, "{stats}");
    assert_eq!(stats["total"]["success"], 2);
    assert_eq!(stats["total"]["overridden"], 1);
    assert_eq!(stats["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(stats["tasks"][0]["outputColumn"], "分类");
    let reply = common::send(
        &app,
        "GET",
        &format!("/api/v1/llm-calls/export?runId={run_id}"),
        None,
        String::new(),
    )
    .await;
    assert!(reply.status.is_success(), "{}", reply.text);
    assert!(
        reply
            .content_type
            .as_deref()
            .unwrap()
            .starts_with("application/x-ndjson"),
        "{}",
        reply.text
    );
    let lines: Vec<Value> = reply
        .text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // 默认只导 success：两行成功的，overridden 的带 finalValue
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["label"], "交通");
    assert_eq!(lines[0]["candidates"], json!(["交通", "餐饮"]));
    assert_eq!(lines[1]["overridden"], true);
    assert_eq!(lines[1]["finalValue"], "餐饮");
    // 导出使用与列表相同的人工纠正筛选。
    for (value, expected) in [("true", true), ("false", false)] {
        let reply = common::send(
            &app,
            "GET",
            &format!("/api/v1/llm-calls/export?runId={run_id}&overridden={value}"),
            None,
            String::new(),
        )
        .await;
        assert!(reply.status.is_success(), "{}", reply.text);
        let rows: Vec<Value> = reply
            .text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["overridden"], expected, "{rows:?}");
    }
    let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert_eq!(preview["counts"]["ready"], 2, "{preview}");
    assert!(preview["counts"].get("review").is_none(), "{preview}");
    assert_eq!(preview["rows"][0]["retryable"], false, "{preview}");

    ok(
        &app,
        "POST",
        &format!("{run_path}/approve"),
        Some(json!({})),
    )
    .await;
    tick(&pools).await;
    let done = ok(&app, "GET", &run_path, None).await;
    assert_eq!(done["status"], "success", "{done}");
    let view = ok(&app, "GET", &format!("/api/v1/tables/{}", id(&table)), None).await;
    let view = view["views"][0]["id"].as_str().unwrap();
    let records = ok(
        &app,
        "POST",
        &format!("/api/v1/views/{view}/records/search"),
        Some(json!({"limit":100})),
    )
    .await;
    let category = field(&table, "分类");
    let categories: Vec<&str> = records["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["data"][category].as_str().unwrap())
        .collect();
    // 第一行是核对页改过的「餐饮」，不是模型给的
    assert_eq!(categories, vec!["餐饮", "交通"], "{records}");
    server.abort();
}
