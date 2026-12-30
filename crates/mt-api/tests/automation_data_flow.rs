//! 文件和记录变更通过同一自动化节点链运行。
mod common;

use axum::Router;
use serde_json::{Value, json};
use std::sync::Arc;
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
        "--{boundary}\r\nContent-Disposition: form-data; name=\"baseId\"\r\n\r\n{base}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"bank.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n"
    );
    let ct = format!("multipart/form-data; boundary={boundary}");
    let r = common::send(app, "POST", "/api/v1/imports", Some(&ct), body).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text);
    r.json
}
const SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const SETTLE_POLL: std::time::Duration = std::time::Duration::from_millis(20);
const PENDING: [mt_core::automation::RunStatus; 2] = [
    mt_core::automation::RunStatus::Queued,
    mt_core::automation::RunStatus::Running,
];
async fn once(pools: &mt_db::Pools) {
    mt_worker::run_once(
        pools,
        &reqwest::Client::new(),
        chrono_tz::UTC,
        20,
        Default::default(),
    )
    .await
    .unwrap();
}

/// 跑一轮 worker，并等这条运行离开 queued / running。
/// 同一文件里的测试并行、共用一个库，claim_due 又是全局认领：别的测试那轮 tick 可能先把
/// 这条运行认领走，自己这轮 run_once 立刻返回时它还在 running（CI run 1058 实录），所以要看状态等它落地。
async fn tick(pools: &mt_db::Pools, automation: &str, run: &str) {
    let (automation, run) = (
        Uuid::parse_str(automation).unwrap(),
        Uuid::parse_str(run).unwrap(),
    );
    once(pools).await;
    let deadline = tokio::time::Instant::now() + SETTLE_TIMEOUT;
    loop {
        let status = mt_db::automations::get_run(&pools.meta, automation, run)
            .await
            .unwrap()
            .status;
        if !PENDING.contains(&status) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "运行 {run} 一直停在 {}",
            status.as_str()
        );
        tokio::time::sleep(SETTLE_POLL).await;
        if status == mt_core::automation::RunStatus::Queued {
            once(pools).await;
        }
    }
}

/// 把这条自动化排队中的运行都跑完。事件触发的运行由 drain 入队，手上没有 runId 可等；
/// claim_due 每轮每条自动化只认领一条，所以要反复跑到没有 queued / running 为止。
async fn settle(pools: &mt_db::Pools, automation: &str) {
    let automation = Uuid::parse_str(automation).unwrap();
    let deadline = tokio::time::Instant::now() + SETTLE_TIMEOUT;
    loop {
        once(pools).await;
        let pending = mt_db::automations::list_runs(
            &pools.meta,
            automation,
            &mt_db::automations::RunQuery {
                limit: 100,
                cursor: None,
                status: None,
            },
        )
        .await
        .unwrap()
        .0
        .into_iter()
        .filter(|r| PENDING.contains(&r.status))
        .count();
        if pending == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "自动化 {automation} 还有 {pending} 条运行没落地"
        );
        tokio::time::sleep(SETTLE_POLL).await;
    }
}
async fn records(app: &Router, table: &Value) -> Vec<Value> {
    let table = ok(app, "GET", &format!("/api/v1/tables/{}", id(table)), None).await;
    let view = table["views"][0]["id"].as_str().unwrap();
    ok(
        app,
        "POST",
        &format!("/api/v1/views/{view}/records/search"),
        Some(json!({"limit":100})),
    )
    .await
    .get("records")
    .unwrap()
    .as_array()
    .unwrap()
    .clone()
}

#[tokio::test]
async fn review_shows_linked_message_text_for_trigger_and_search_rows() {
    let blocked = Arc::new(std::sync::RwLock::new(None::<Uuid>));
    let policy_blocked = blocked.clone();
    let Some((app, pools)) = common::server_scoped(Arc::new(move |key| {
        if key.table_id.is_some() && key.table_id == *policy_blocked.read().unwrap() {
            mt_core::scope::Scope::nothing()
        } else {
            mt_core::scope::Scope::all()
        }
    }))
    .await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("消息核对 {}", Uuid::now_v7())})),
    )
    .await;
    let tables = format!("/api/v1/bases/{}/tables", id(&base));
    let messages = ok(
        &app,
        "POST",
        &tables,
        Some(json!({"name":"消息","primaryFieldName":"正文","fields":[]})),
    )
    .await;
    let source = ok(
        &app,
        "POST",
        &tables,
        Some(json!({"name":"来源","primaryFieldName":"名称","fields":[{"name":"新消息","type":"singleLineText"}]})),
    )
    .await;
    let target = ok(&app, "POST", &tables, Some(json!({"name":"目标","primaryFieldName":"名称","fields":[{"name":"原始消息","type":"singleLineText"}]}))).await;
    let link = ok(&app, "POST", &format!("/api/v1/tables/{}/fields", id(&source)), Some(json!({
        "name":"原始消息","type":"link","options":{"tableId":id(&messages),"multiple":false,"bidirectional":false}
    }))).await;
    let message = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&messages)),
        Some(json!({"data":{field(&messages,"正文"):"支付成功，金额 28 元"}})),
    )
    .await;
    let record = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&source)),
        Some(json!({"data":{field(&source,"名称"):"流水", field(&source,"新消息"):"退款成功", id(&link):[id(&message)]}})),
    )
    .await;
    let plan = json!({"tableId":id(&target),"mappings":[{"source":"原始消息","fieldId":field(&target,"原始消息")}],
        "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"});
    let mut pending_path = String::new();
    for search in [false, true] {
        let (trigger, steps, input) = if search {
            (
                json!({"type":"manual","config":{}}),
                json!([
                    {"key":"find","type":"find_records","config":{"tableId":id(&source),"limit":10}},
                    {"key":"write","type":"import_records","config":{"input":"{{steps.find.rows}}","plan":plan}}
                ]),
                json!({}),
            )
        } else {
            (
                json!({"type":"record_created","config":{}}),
                json!([
                    {"key":"write","type":"import_records","config":{"input":"{{trigger.rows}}","plan":plan}}
                ]),
                json!({"recordId":id(&record)}),
            )
        };
        let flow = ok(
            &app,
            "POST",
            &format!("/api/v1/bases/{}/automations", id(&base)),
            Some(json!({
                "tableId":id(&source),"name":"核对消息","trigger":trigger,"steps":steps
            })),
        )
        .await;
        let path = format!("/api/v1/automations/{}", id(&flow));
        ok(&app, "POST", &format!("{path}/publish"), None).await;
        let run = ok(&app, "POST", &format!("{path}/run"), Some(input)).await;
        let run_id = run["runId"].as_str().unwrap();
        tick(&pools, id(&flow), run_id).await;
        let preview_path = format!("{path}/runs/{run_id}/preview");
        let preview = ok(&app, "GET", &preview_path, None).await;
        assert_eq!(
            preview["rows"][0]["cells"]["原始消息"], "支付成功，金额 28 元",
            "{preview}"
        );
        assert_eq!(
            preview["rows"][0]["data"][field(&target, "原始消息")],
            "支付成功，金额 28 元"
        );
        let query: String = "支付成功"
            .as_bytes()
            .iter()
            .map(|b| format!("%{b:02X}"))
            .collect();
        let searched = ok(&app, "GET", &format!("{preview_path}?q={query}"), None).await;
        assert_eq!(searched["matched"], 1, "{searched}");
        if search {
            ok(
                &app,
                "POST",
                &format!("{path}/runs/{run_id}/approve"),
                Some(json!({})),
            )
            .await;
            tick(&pools, id(&flow), run_id).await;
            let written = records(&app, &target).await;
            assert_eq!(
                written[0]["data"][field(&target, "原始消息")],
                "支付成功，金额 28 元"
            );
        }
        if !search {
            pending_path = preview_path.clone();
            // 模拟升级前已暂停的预览，正文仍可显示，原始检查点保持不变。
            let run_uuid = Uuid::parse_str(run_id).unwrap();
            let (_, checkpoint) = mt_db::automations::flow_input(&pools.meta, run_uuid)
                .await
                .unwrap();
            let mut checkpoint = checkpoint.unwrap();
            checkpoint["rows"][0]["cells"]["原始消息"] = json!(id(&message));
            checkpoint["rows"][0]["data"][field(&target, "原始消息")] = json!(id(&message));
            checkpoint["rows"][0]["matchData"][field(&target, "原始消息")] = json!(id(&message));
            mt_db::automations::flow_checkpoint(&pools.meta, run_uuid, checkpoint)
                .await
                .unwrap();
            let legacy = ok(&app, "GET", &format!("{preview_path}?q={query}"), None).await;
            assert_eq!(
                legacy["rows"][0]["displayCells"]["原始消息"], "支付成功，金额 28 元",
                "{legacy}"
            );
            assert_eq!(legacy["rows"][0]["cells"]["原始消息"], id(&message));
            let (_, stored) = mt_db::automations::flow_input(&pools.meta, run_uuid)
                .await
                .unwrap();
            assert_eq!(
                stored.unwrap()["rows"][0]["data"][field(&target, "原始消息")],
                id(&message)
            );
            // 目标记录不存在时，核对页仍不把内部 ID 当正文显示。
            let (_, stored) = mt_db::automations::flow_input(&pools.meta, run_uuid)
                .await
                .unwrap();
            let mut missing = stored.unwrap();
            let missing_id = Uuid::now_v7().to_string();
            missing["rows"][0]["cells"]["原始消息"] = json!(missing_id);
            mt_db::automations::flow_checkpoint(&pools.meta, run_uuid, missing)
                .await
                .unwrap();
            let unavailable = ok(&app, "GET", &preview_path, None).await;
            assert_eq!(
                unavailable["rows"][0]["displayCells"]["原始消息"],
                "记录不可用"
            );
            assert_eq!(unavailable["rows"][0]["cells"]["原始消息"], missing_id);
        }
    }
    assert_eq!(record["data"][id(&link)], json!([id(&message)]));

    // 更新已有记录时，核对页的「原值」也应显示关联消息的正文。
    let target_link = ok(&app, "POST", &format!("/api/v1/tables/{}/fields", id(&target)), Some(json!({
        "name":"关联消息","type":"link","options":{"tableId":id(&messages),"multiple":false,"bidirectional":false}
    }))).await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&target)),
        Some(json!({
            "data":{field(&target,"名称"):"流水",id(&target_link):[id(&message)]}
        })),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&messages)),
        Some(json!({
            "data":{field(&messages,"正文"):"退款成功"}
        })),
    )
    .await;
    let update = ok(&app, "POST", &format!("/api/v1/bases/{}/automations", id(&base)), Some(json!({
        "tableId":id(&source),"name":"核对原值","trigger":{"type":"record_created","config":{}},
        "steps":[{"key":"write","type":"import_records","config":{"input":"{{trigger.rows}}","plan":{
            "tableId":id(&target),"mappings":[{"source":"名称","fieldId":field(&target,"名称")},{"source":"新消息","fieldId":id(&target_link)}],
            "steps":[],"matchGroups":[[field(&target,"名称")]],"onMatch":"update","onMissing":"review",
            "updateFields":[id(&target_link)],"executionMode":"confirm"
        }}}]
    }))).await;
    let path = format!("/api/v1/automations/{}", id(&update));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"recordId":id(&record)})),
    )
    .await;
    let run_id = run["runId"].as_str().unwrap();
    tick(&pools, id(&update), run_id).await;
    let preview = ok(&app, "GET", &format!("{path}/runs/{run_id}/preview"), None).await;
    assert_eq!(
        preview["rows"][0]["before"]["新消息"], "支付成功，金额 28 元",
        "{preview}"
    );

    *blocked.write().unwrap() = Some(Uuid::parse_str(id(&messages)).unwrap());
    let (status, _) = common::call(&app, "GET", &pending_path, None).await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn file_nodes_review_and_record_change_snapshots() {
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("数据流 {}",Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name":"账本","primaryFieldName":"流水号","fields":[
                {"name":"分类","type":"singleLineText"}
            ]
        })),
    )
    .await;
    let key = field(&table, "流水号");
    let category = field(&table, "分类");
    let flow = ok(&app, "POST", &format!("/api/v1/bases/{}/automations", id(&base)), Some(json!({
        "tableId":id(&table),"name":"文件分类导入","trigger":{"type":"file_uploaded","config":{}},
        "steps":[
            {"key":"classify","type":"process_data","config":{"input":"{{trigger.rows}}","operations":[
                {"id":"classify","type":"rules","output":"分类","rules":[
                    {"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"}
                ]},
                {"id":"group","type":"rules","output":"大类","fallback":"其他","rules":[
                    {"conditions":{"any":false,"rules":[{"field":"分类","op":"equals","value":"交通"}]},"value":"出行"}
                ]}
            ]}},
            {"key":"import1","type":"import_records","config":{"input":"{{steps.classify.rows}}","plan":{
                "tableId":id(&table),"mappings":[{"source":"流水号","fieldId":key},{"source":"分类","fieldId":category}],
                "steps":[],"matchGroups":[[key]],"onMatch":"skip","onMissing":"create","updateFields":[],
                "executionMode":"confirm","createLinkedRecords":false
            }}}
        ]
    }))).await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let file = upload(&app, id(&base), "编号,摘要\nA,滴滴出行\nB,其他\nC,未分类").await;
    // 对同一个已分析的上传并发提交，只允许一次成功并生成一个快照。
    let endpoint = format!("{path}/run");
    let payload =
        json!({"importId":id(&file),"sheet":0,"bindings":{"流水号":"编号","摘要":"摘要"}});
    let submit = || common::call(&app, "POST", &endpoint, Some(payload.clone()));
    let (mut first, mut second) = tokio::join!(submit(), submit());
    if second.0.is_success() {
        std::mem::swap(&mut first, &mut second);
    }
    assert_eq!(first.0.as_u16(), 202, "{first:?} / {second:?}");
    assert!(matches!(second.0.as_u16(), 400 | 404 | 409), "{second:?}");
    let run = first.1;
    let run_path = format!("{path}/runs/{}", run["runId"].as_str().unwrap());
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert_eq!(preview["counts"]["ready"], 1, "{preview}");
    assert_eq!(preview["counts"]["review"], 2, "{preview}");
    assert_eq!(preview["rows"][0]["cells"]["分类"], "交通");
    // 同一个节点里第二个操作直接用第一个的输出列
    assert_eq!(preview["rows"][0]["cells"]["大类"], "出行", "{preview}");
    // 出错的行写明是哪个节点、哪条规则没命中；后面的操作照常处理（大类按兜底算出来）
    let issue = &preview["rows"][1]["issue"];
    assert_eq!(issue["step"], "classify", "{preview}");
    assert_eq!(issue["column"], "分类", "{preview}");
    assert!(
        issue["message"]
            .as_str()
            .unwrap()
            .contains("规则未命中：「摘要 包含 滴滴」不成立"),
        "{preview}"
    );
    assert!(
        preview["rows"][1]["reason"]
            .as_str()
            .unwrap()
            .starts_with("节点「classify」：规则未命中"),
        "{preview}"
    );
    assert_eq!(preview["rows"][1]["cells"]["大类"], "其他", "{preview}");
    // 核对页按目标字段列出来
    let columns: Vec<&str> = preview["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(columns, vec!["流水号", "分类"], "{preview}");
    assert!(
        preview["stepName"].is_null(),
        "没起名的节点没有 stepName：{preview}"
    );
    assert!(records(&app, &table).await.is_empty());
    let (status, _) = common::call(
        &app,
        "POST",
        &format!("{run_path}/approve"),
        Some(json!({})),
    )
    .await;
    assert!(!status.is_success());
    ok(
        &app,
        "PATCH",
        &format!("{run_path}/preview/2"),
        Some(json!({
            "cells":{"流水号":"B","编号":"B","摘要":"其他","分类":"其他"},"action":"create"
        })),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("{run_path}/preview/3/skip"),
        Some(json!({})),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("{run_path}/approve"),
        Some(json!({})),
    )
    .await;
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let done = ok(&app, "GET", &run_path, None).await;
    assert_eq!(done["status"], "success", "{done}");
    assert_eq!(records(&app, &table).await.len(), 2);

    let old = ok(&app, "POST", &format!("/api/v1/bases/{}/import-plans", id(&base)), Some(json!({
        "name":"旧方案","config":{"tableId":id(&table),"mappings":[{"source":"流水号","fieldId":key}],
        "steps":[{"id":"trim","type":"transform","input":["流水号"],"output":"流水号","action":"trim","argument":"","replacement":""}],
        "matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"}
    }))).await;
    let migrate = format!("/api/v1/import-plans/{}/automation", id(&old));
    let migrated = ok(&app, "POST", &migrate, Some(json!({}))).await;
    let again = ok(&app, "POST", &migrate, Some(json!({}))).await;
    assert_eq!(id(&migrated), id(&again));
    assert_eq!(migrated["trigger"]["type"], "file_uploaded");
    assert_eq!(migrated["steps"][0]["type"], "process_data");
    assert_eq!(
        migrated["steps"][0]["config"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(migrated["steps"][1]["type"], "import_records");
    assert_eq!(migrated["steps"][1]["config"]["input"], "{{steps.p1.rows}}");
    assert!(migrated["publishedAt"].is_null());

    let source = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name":"来源","primaryFieldName":"名称","fields":[{"name":"数量","type":"number"}]
        })),
    )
    .await;
    let source_name = field(&source, "名称");
    let source_qty = field(&source, "数量");
    let record = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&source)),
        Some(json!({"data":{source_name:"变更",source_qty:1}})),
    )
    .await;
    while mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    let event_flow = ok(&app, "POST", &format!("/api/v1/bases/{}/automations", id(&base)), Some(json!({
        "tableId":id(&source),"name":"变更导入","trigger":{"type":"record_updated","config":{"watchFieldIds":[source_qty],"condition":null}},
        "steps":[{"key":"import1","type":"import_records","config":{"input":"{{trigger.rows}}","plan":{
            "tableId":id(&source),"mappings":[{"source":"名称","fieldId":source_name},{"source":"数量","fieldId":source_qty}],
            "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"automatic"
        }}}]
    }))).await;
    let event_path = format!("/api/v1/automations/{}", id(&event_flow));
    ok(&app, "POST", &format!("{event_path}/publish"), None).await;
    ok(&app, "PATCH", &event_path, Some(json!({"active":true}))).await;
    for n in [2, 3] {
        ok(
            &app,
            "PATCH",
            &format!("/api/v1/records/{}", id(&record)),
            Some(json!({"data":{source_qty:n}})),
        )
        .await;
    }
    while mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    settle(&pools, id(&event_flow)).await;
    let rows = records(&app, &source).await;
    let mut quantities: Vec<_> = rows
        .iter()
        .map(|r| {
            r["data"][source_qty]
                .as_f64()
                .unwrap_or_else(|| panic!("数量格式不对：{r}")) as i64
        })
        .collect();
    quantities.sort();
    assert_eq!(quantities, vec![2, 3, 3], "每次变更应使用各自的快照");

    let customers = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({"name":"客户","primaryFieldName":"名称","fields":[]})),
    )
    .await;
    let contracts = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({"name":"合同","primaryFieldName":"名称","fields":[]})),
    )
    .await;
    let link = ok(&app, "POST", &format!("/api/v1/tables/{}/fields", id(&contracts)), Some(json!({
        "name":"客户","type":"link","options":{"tableId":id(&customers),"multiple":false,"bidirectional":false}
    }))).await;
    let linked_flow = ok(&app, "POST", &format!("/api/v1/bases/{}/automations", id(&base)), Some(json!({
        "tableId":id(&contracts),"name":"关联导入","trigger":{"type":"file_uploaded","config":{}},
        "steps":[{"key":"import1","type":"import_records","config":{"input":"{{trigger.rows}}","plan":{
            "tableId":id(&contracts),"mappings":[{"source":"名称","fieldId":field(&contracts,"名称")},{"source":"客户","fieldId":id(&link)}],
            "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm","createLinkedRecords":false
        }}}]
    }))).await;
    let linked_path = format!("/api/v1/automations/{}", id(&linked_flow));
    ok(&app, "POST", &format!("{linked_path}/publish"), None).await;
    for (create, change_options) in [(false, false), (true, true), (true, false)] {
        let file = upload(&app, id(&base), "名称,客户\n合同甲,客户甲").await;
        let run = ok(
            &app,
            "POST",
            &format!("{linked_path}/run"),
            Some(json!({
                "importId":id(&file),"sheet":0,"createLinkedRecords":{"import1":create}
            })),
        )
        .await;
        let run_path = format!("{linked_path}/runs/{}", run["runId"].as_str().unwrap());
        tick(&pools, id(&linked_flow), run["runId"].as_str().unwrap()).await;
        let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
        if create {
            assert_eq!(
                preview["rows"][0]["plannedLinks"][0]["name"], "客户甲",
                "{preview}"
            );
            assert!(records(&app, &customers).await.is_empty());
            if change_options {
                // 预览之后从单条改成多条，已保存的核对行不能按新语义重新解释。
                ok(
                    &app,
                    "PATCH",
                    &format!("/api/v1/fields/{}", id(&link)),
                    Some(json!({
                        "options":{"tableId":id(&customers),"multiple":true,"bidirectional":false}
                    })),
                )
                .await;
            }
            ok(
                &app,
                "POST",
                &format!("{run_path}/approve"),
                Some(json!({})),
            )
            .await;
            tick(&pools, id(&linked_flow), run["runId"].as_str().unwrap()).await;
            if change_options {
                let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
                assert_eq!(preview["counts"]["review"], 1, "{preview}");
                assert!(records(&app, &customers).await.is_empty());
                assert!(records(&app, &contracts).await.is_empty());
                continue;
            }
            assert_eq!(records(&app, &customers).await.len(), 1);
            assert_eq!(records(&app, &contracts).await.len(), 1);
        } else {
            assert_eq!(preview["counts"]["review"], 1, "{preview}");
            assert!(records(&app, &customers).await.is_empty());
        }
    }
}

#[tokio::test]
async fn trigger_variables_fill_templates_at_run_time() {
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("变量 {}",Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name":"账本","primaryFieldName":"流水号","fields":[
                {"name":"分类","type":"singleLineText"},
                {"name":"备注","type":"singleLineText"}
            ]
        })),
    )
    .await;
    let key = field(&table, "流水号");
    let category = field(&table, "分类");
    let note = field(&table, "备注");
    let variables = json!([
        {"key":"category","description":"没命中规则时的分类","required":true},
        {"key":"tag","required":false,"default":"默认标签"}
    ]);
    let rules = json!([
        {"id":"classify","type":"rules","output":"分类","fallback":"{{vars.category}}","rules":[
            {"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"}
        ]},
    ]);
    let operations = json!([
        {"id":"tag","type":"transform","input":[],"output":"备注","action":"constant","argument":"标签：{{vars.tag}}","replacement":""}
    ]);
    // 没声明的变量在保存时就被拒绝
    let (status, value) = common::call(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(json!({
            "tableId":id(&table),"name":"变量分类","trigger":{"type":"file_uploaded","config":{"variables":[{"key":"category"}]}},
            "steps":[{"key":"p1","type":"process_data","config":{"input":"{{trigger.rows}}","operations":rules}},
                     {"key":"p2","type":"process_data","config":{"input":"{{steps.p1.rows}}","operations":operations}}]
        })),
    )
    .await;
    assert!(!status.is_success(), "{status} {value}");
    assert!(
        value
            .to_string()
            .contains("变量 {{vars.tag}} 没有在触发器里定义"),
        "{value}"
    );
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(json!({
            "tableId":id(&table),"name":"变量分类","trigger":{"type":"file_uploaded","config":{"variables":variables}},
            "steps":[
                {"key":"p1","type":"process_data","config":{"input":"{{trigger.rows}}","operations":rules}},
                {"key":"p2","type":"process_data","config":{"input":"{{steps.p1.rows}}","operations":operations}},
                {"key":"import1","type":"import_records","config":{"input":"{{steps.p2.rows}}","plan":{
                    "tableId":id(&table),
                    "mappings":[{"source":"流水号","fieldId":key},{"source":"分类","fieldId":category},{"source":"备注","fieldId":note}],
                    "steps":[],"matchGroups":[[key]],"onMatch":"skip","onMissing":"create","updateFields":[],
                    "executionMode":"confirm","createLinkedRecords":false
                }}}
            ]
        })),
    )
    .await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let file = upload(&app, id(&base), "编号,摘要\nA,滴滴出行\nB,其他").await;
    let run_body =
        json!({"importId":id(&file),"sheet":0,"bindings":{"流水号":"编号","摘要":"摘要"}});
    // 必填变量没填、填了没声明的变量，都不给跑
    let (status, value) =
        common::call(&app, "POST", &format!("{path}/run"), Some(run_body.clone())).await;
    assert!(!status.is_success(), "{status} {value}");
    assert!(
        value.to_string().contains("请填写变量：category"),
        "{value}"
    );
    let (status, value) = common::call(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&file),"sheet":0,"bindings":{"流水号":"编号","摘要":"摘要"},"vars":{"category":"x","nope":"1"}})),
    )
    .await;
    assert!(!status.is_success(), "{status} {value}");
    assert!(
        value.to_string().contains("变量 nope 没有在触发器里定义"),
        "{value}"
    );
    // 运行时填的变量进规则兜底值；没填的用默认值
    let mut body = run_body;
    body["vars"] = json!({"category":"其他支出"});
    let run = ok(&app, "POST", &format!("{path}/run"), Some(body)).await;
    let run_path = format!("{path}/runs/{}", run["runId"].as_str().unwrap());
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert_eq!(preview["counts"]["ready"], 2, "{preview}");
    assert_eq!(preview["rows"][0]["cells"]["分类"], "交通", "{preview}");
    assert_eq!(preview["rows"][1]["cells"]["分类"], "其他支出", "{preview}");
    assert_eq!(
        preview["rows"][0]["cells"]["备注"], "标签：默认标签",
        "{preview}"
    );
}

#[tokio::test]
async fn review_preview_lists_choices_and_original_values() {
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("核对 {}",Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({"name":"账本","primaryFieldName":"编号","fields":[
            {"name":"分类","type":"singleSelect","options":{"choices":[{"name":"交通"},{"name":"餐饮"}]}},
            {"name":"备注","type":"singleLineText"}
        ]})),
    )
    .await;
    let key = field(&table, "编号");
    let category = field(&table, "分类");
    let note = field(&table, "备注");
    let traffic = table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "分类")
        .unwrap()["options"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "交通")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // 目标表里已经有一条 A：分类「交通」、备注「旧备注」
    ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&table)),
        Some(json!({"data":{key:"A",category:traffic,note:"旧备注"}})),
    )
    .await;
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(json!({
            "tableId":id(&table),"name":"更新导入","trigger":{"type":"file_uploaded","config":{}},
            "steps":[{"key":"write","type":"import_records","config":{"input":"{{trigger.rows}}","plan":{
                "tableId":id(&table),
                "mappings":[{"source":"编号","fieldId":key},{"source":"分类","fieldId":category},{"source":"备注","fieldId":note}],
                "steps":[],"matchGroups":[[key]],"onMatch":"update","onMissing":"review",
                "updateFields":[category,note],"executionMode":"confirm","createLinkedRecords":false
            }}}]
        })),
    )
    .await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let file = upload(
        &app,
        id(&base),
        "编号,分类,备注\nA,餐饮,  新备注  \nB,不存在,bbb",
    )
    .await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&file),"sheet":0})),
    )
    .await;
    let run_path = format!("{path}/runs/{}", run["runId"].as_str().unwrap());
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let preview = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert!(preview["canUpdate"].as_bool().unwrap(), "{preview}");
    assert_eq!(preview["writeCounts"]["update"], 1, "{preview}");
    assert_eq!(preview["counts"]["review"], 1, "{preview}");
    // 单选 / 多选列带上选项名，核对页用下拉选；别的列是空
    let column = |name: &str| {
        preview["columns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(
        column("分类")["options"],
        json!(["交通", "餐饮"]),
        "{preview}"
    );
    assert_eq!(column("备注")["options"], json!([]), "{preview}");
    // 匹配上的 A 按更新：before 是那条记录现在的值，按源列名给显示文本
    assert_eq!(preview["rows"][0]["action"], "update", "{preview}");
    assert_eq!(preview["rows"][0]["before"]["分类"], "交通", "{preview}");
    assert_eq!(preview["rows"][0]["before"]["备注"], "旧备注", "{preview}");
    // B 的分类不在选项里：转换就被拦下，原因带字段名；没有匹配对象所以 before 为空
    assert_eq!(preview["rows"][1]["status"], "review", "{preview}");
    assert_eq!(preview["rows"][1]["before"], json!({}), "{preview}");
    // 手打的值不在选项里：错误说清是哪一列、哪个值
    let (status, value) = common::call(
        &app,
        "PATCH",
        &format!("{run_path}/preview/2"),
        Some(json!({"cells":{"编号":"B","分类":"不存在","备注":"bbb"},"action":"create"})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("分类：没有这个选项：不存在"),
        "{value}"
    );
    // 换成列表里的选项就能存；返回的行和预览同一形状
    let saved = ok(
        &app,
        "PATCH",
        &format!("{run_path}/preview/2"),
        Some(json!({"cells":{"编号":"B","分类":"餐饮","备注":"bbb"},"action":"create"})),
    )
    .await;
    assert_eq!(saved["status"], "ready", "{saved}");
    assert_eq!(saved["before"], json!({}), "{saved}");
    assert_eq!(saved["retryable"], false, "{saved}");
    let updated_preview = ok(
        &app,
        "GET",
        &format!("{run_path}/preview?status=review"),
        None,
    )
    .await;
    assert_eq!(
        updated_preview["writeCounts"]["create"], 1,
        "{updated_preview}"
    );
    assert_eq!(
        updated_preview["writeCounts"]["update"], 1,
        "{updated_preview}"
    );
    // 选「更新」但没有匹配到记录：告诉用户能怎么办
    let (status, value) = common::call(
        &app,
        "PATCH",
        &format!("{run_path}/preview/2"),
        Some(json!({"cells":{"编号":"C","分类":"餐饮","备注":"ccc"},"action":"update"})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("没有匹配到记录"),
        "{value}"
    );
    ok(
        &app,
        "POST",
        &format!("{run_path}/approve"),
        Some(json!({})),
    )
    .await;
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let rows = records(&app, &table).await;
    let data = |k: &str| {
        rows.iter()
            .find(|r| r["data"][key] == k)
            .unwrap_or_else(|| panic!("{rows:?}"))["data"]
            .clone()
    };
    let a = data("A");
    let b = data("B");
    assert_eq!(a[note], "  新备注  ", "{a}");
    assert_eq!(b[note], "bbb", "{b}");
    // 两行的分类都是「餐饮」（存的是选项 id）
    let food = table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "分类")
        .unwrap()["options"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "餐饮")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(a[category], food, "{a}");
    assert_eq!(b[category], food, "{b}");
    assert_eq!(rows.len(), 2, "{rows:?}");
}

#[tokio::test]
async fn review_batch_edit_skip_unskip_and_search() {
    let Some((app, pools)) =
        common::server_scoped(Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("批量 {}",Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({"name":"账本","primaryFieldName":"编号","fields":[
            {"name":"分类","type":"singleSelect","options":{"choices":[{"name":"交通"},{"name":"餐饮"}]}},
            {"name":"备注","type":"singleLineText"}
        ]})),
    )
    .await;
    let key = field(&table, "编号");
    let category = field(&table, "分类");
    let note = field(&table, "备注");
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(json!({
            "tableId":id(&table),"name":"批量核对","trigger":{"type":"file_uploaded","config":{}},
            "steps":[{"key":"write","type":"import_records","config":{"input":"{{trigger.rows}}","plan":{
                "tableId":id(&table),
                "mappings":[{"source":"编号","fieldId":key},{"source":"分类","fieldId":category},{"source":"备注","fieldId":note}],
                "steps":[],"matchGroups":[[key]],"onMatch":"review","onMissing":"create",
                "updateFields":[category,note],"executionMode":"confirm","createLinkedRecords":false
            }}}]
        })),
    )
    .await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let file = upload(
        &app,
        id(&base),
        "编号,分类,备注\nA,不存在,aaa\nB,不存在,bbb\nC,交通,ccc",
    )
    .await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&file),"sheet":0})),
    )
    .await;
    let run_path = format!("{path}/runs/{}", run["runId"].as_str().unwrap());
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    // 检查点里的运行版本损坏时不能确认或修改预览。
    let run_id = Uuid::parse_str(run["runId"].as_str().unwrap()).unwrap();
    let (_, checkpoint) = mt_db::automations::flow_input(&pools.meta, run_id)
        .await
        .unwrap();
    let checkpoint = checkpoint.unwrap();
    let mut stale = checkpoint.clone();
    stale["definition"] = json!({"changed":true});
    mt_db::automations::flow_checkpoint(&pools.meta, run_id, stale)
        .await
        .unwrap();
    for (suffix, body) in [
        ("approve", json!({})),
        ("preview/1/skip", json!({})),
        ("preview/batch/skip", json!({"numbers":[1]})),
    ] {
        let (status, value) =
            common::call(&app, "POST", &format!("{run_path}/{suffix}"), Some(body)).await;
        assert!(!status.is_success(), "{suffix}: {value}");
        assert!(value.to_string().contains("运行版本损坏"), "{value}");
    }
    mt_db::automations::flow_checkpoint(&pools.meta, run_id, checkpoint)
        .await
        .unwrap();
    // 筛选和搜索都在整份预览上做：counts 还是整份的，matched 是筛完的行数
    let review = ok(
        &app,
        "GET",
        &format!("{run_path}/preview?status=review"),
        None,
    )
    .await;
    assert_eq!(review["matched"], 2, "{review}");
    assert_eq!(review["rows"].as_array().unwrap().len(), 2, "{review}");
    assert_eq!(review["counts"]["ready"], 1, "{review}");
    let found = ok(&app, "GET", &format!("{run_path}/preview?q=BBB"), None).await;
    assert_eq!(found["matched"], 1, "{found}");
    assert_eq!(found["rows"][0]["number"], 2, "{found}");
    // 重复行号会让检查点的数组重复插入，必须拒绝整批请求。
    let (status, value) = common::call(
        &app,
        "PATCH",
        &format!("{run_path}/preview/batch"),
        Some(json!({"rows":[
            {"number":1,"cells":{"编号":"A","分类":"餐饮","备注":"aaa"},"action":"create"},
            {"number":1,"cells":{"编号":"A","分类":"餐饮","备注":"bbb"},"action":"create"}
        ]})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    assert!(value.to_string().contains("行号不能重复"), "{value}");
    // 批量保存有一行不对就整批不存：错误带行号，另一行也保持待核对
    let (status, value) = common::call(
        &app,
        "PATCH",
        &format!("{run_path}/preview/batch"),
        Some(json!({"rows":[
            {"number":1,"cells":{"编号":"A","分类":"餐饮","备注":"aaa"},"action":"create"},
            {"number":2,"cells":{"编号":"B","分类":"还是没有","备注":"bbb"},"action":"create"}
        ]})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    let message = value["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("第 2 行") && message.contains("分类：没有这个选项：还是没有"),
        "{value}"
    );
    let review = ok(
        &app,
        "GET",
        &format!("{run_path}/preview?status=review"),
        None,
    )
    .await;
    assert_eq!(review["matched"], 2, "整批不保存：{review}");
    // 都合法就一次存两行，返回更新后的行
    let saved = ok(
        &app,
        "PATCH",
        &format!("{run_path}/preview/batch"),
        Some(json!({"rows":[
            {"number":1,"cells":{"编号":"A","分类":"餐饮","备注":"aaa"},"action":"create"},
            {"number":2,"cells":{"编号":"B","分类":"餐饮","备注":"bbb"},"action":"create"}
        ]})),
    )
    .await;
    assert_eq!(saved["rows"].as_array().unwrap().len(), 2, "{saved}");
    assert_eq!(saved["rows"][1]["status"], "ready", "{saved}");
    let all = ok(&app, "GET", &format!("{run_path}/preview"), None).await;
    assert_eq!(all["counts"]["review"].as_u64().unwrap_or(0), 0, "{all}");
    assert_eq!(all["counts"]["ready"], 3, "{all}");
    // 批量跳过：手动跳过的行带 canUnskip
    let (status, _) = common::call(
        &app,
        "POST",
        &format!("{run_path}/preview/batch/skip"),
        Some(json!({"numbers":[1,3]})),
    )
    .await;
    assert!(status.is_success());
    let skipped = ok(
        &app,
        "GET",
        &format!("{run_path}/preview?status=skip"),
        None,
    )
    .await;
    assert_eq!(skipped["matched"], 2, "{skipped}");
    assert_eq!(skipped["rows"][0]["number"], 1, "{skipped}");
    assert_eq!(skipped["rows"][0]["reason"], "手动跳过", "{skipped}");
    assert_eq!(skipped["rows"][0]["canUnskip"], true, "{skipped}");
    // 撤销跳过：回到跳之前的待写入；没跳过的行撤不了
    let back = ok(
        &app,
        "POST",
        &format!("{run_path}/preview/1/unskip"),
        Some(json!({})),
    )
    .await;
    assert_eq!(back["status"], "ready", "{back}");
    assert_eq!(back["cells"]["分类"], "餐饮", "{back}");
    let (status, value) = common::call(
        &app,
        "POST",
        &format!("{run_path}/preview/2/unskip"),
        Some(json!({})),
    )
    .await;
    assert!(!status.is_success(), "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("不是手动跳过"),
        "{value}"
    );
    ok(
        &app,
        "POST",
        &format!("{run_path}/approve"),
        Some(json!({})),
    )
    .await;
    tick(&pools, id(&flow), run["runId"].as_str().unwrap()).await;
    let rows = records(&app, &table).await;
    let keys: Vec<&str> = rows
        .iter()
        .map(|r| r["data"][key].as_str().unwrap())
        .collect();
    // 1 撤销了跳过、2 本来就好、3 还跳着：写进去 A 和 B
    assert_eq!(keys, vec!["A", "B"], "{rows:?}");

    // 确认前另一人新增了 D，E 已写入而 D 返回核对。C 仍能撤销手动跳过。
    let file = upload(
        &app,
        id(&base),
        "编号,分类,备注\nC,交通,ccc\nD,交通,ddd\nE,交通,eee",
    )
    .await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&file),"sheet":0})),
    )
    .await;
    let rid = run["runId"].as_str().unwrap();
    let run_path = format!("{path}/runs/{rid}");
    let preview = format!("{run_path}/preview");
    tick(&pools, id(&flow), rid).await;
    ok(&app, "POST", &format!("{preview}/1/skip"), None).await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&table)),
        Some(json!({"data":{key:"D"}})),
    )
    .await;
    ok(&app, "POST", &format!("{run_path}/approve"), None).await;
    tick(&pools, id(&flow), rid).await;
    let pending = ok(&app, "GET", &preview, None).await;
    assert_eq!(pending["counts"]["review"], 1, "{pending}");
    assert_eq!(pending["counts"]["created"], 1, "{pending}");
    assert_eq!(pending["rows"][0]["canUnskip"], true, "{pending}");
    let back = ok(&app, "POST", &format!("{preview}/1/unskip"), None).await;
    assert_eq!(back["status"], "ready", "{back}");
    assert_eq!(back["action"], "create", "{back}");
    assert_eq!(back["reason"], Value::Null, "{back}");
    assert_eq!(back["canUnskip"], false, "{back}");
}

#[tokio::test]
async fn import_outputs_survive_retry_and_review_keeps_original_version() {
    let blocked = Arc::new(std::sync::RwLock::new(None::<Uuid>));
    let policy_blocked = blocked.clone();
    let Some((app, pools)) = common::server_scoped(Arc::new(move |key| {
        if key.table_id.is_some() && key.table_id == *policy_blocked.read().unwrap() {
            mt_core::scope::Scope::nothing()
        } else {
            mt_core::scope::Scope::all()
        }
    }))
    .await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("快照 {}", Uuid::now_v7())})),
    )
    .await;
    let tables = format!("/api/v1/bases/{}/tables", id(&base));
    let orders = ok(
        &app,
        "POST",
        &tables,
        Some(json!({"name":"订单","primaryFieldName":"标题","fields":[]})),
    )
    .await;
    let delivery = ok(
        &app,
        "POST",
        &tables,
        Some(json!({"name":"派送","primaryFieldName":"标题","fields":[]})),
    )
    .await;
    let receipts = ok(&app,"POST",&tables,Some(json!({
        "name":"回执","primaryFieldName":"标题","fields":[{"type":"singleLineText","name":"编号","isUnique":true}]
    }))).await;
    let title = field(&receipts, "标题");
    let code = field(&receipts, "编号");
    let conflict = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&receipts)),
        Some(json!({"data":{title:"旧回执",code:"001"}})),
    )
    .await;
    let write = |table: &Value, key: &str, input: &str| {
        json!({
            "key":key,"type":"import_records","config":{"input":input,"plan":{
                "tableId":id(table),"mappings":[{"source":"标题","fieldId":field(table,"标题")}],
                "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create",
                "updateFields":[],"executionMode":"confirm","createLinkedRecords":false
            }}
        })
    };
    let mut definition = json!({
        "tableId":id(&orders),"name":"订单派送","trigger":{"type":"file_uploaded","config":{}},
        "steps":[write(&orders, "orders", "{{trigger.rows}}"),
            {"key":"receipt","type":"create_record","config":{"tableId":id(&receipts),"fields":{title:"新回执",code:"001"}}},
            write(&delivery, "delivery", "{{steps.orders.rows}}")]
    });
    let flow = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/automations", id(&base)),
        Some(definition.clone()),
    )
    .await;
    let path = format!("/api/v1/automations/{}", id(&flow));
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    let file = upload(&app, id(&base), "标题\n甲\n乙\n丙\n丁\n").await;
    let run = ok(
        &app,
        "POST",
        &format!("{path}/run"),
        Some(json!({"importId":id(&file),"sheet":0})),
    )
    .await;
    let rid = run["runId"].as_str().unwrap();
    let run_path = format!("{path}/runs/{rid}");
    let preview = format!("{run_path}/preview");
    let approve = format!("{run_path}/approve");
    tick(&pools, id(&flow), rid).await;
    ok(&app, "POST", &format!("{preview}/1/skip"), None).await;
    ok(&app, "POST", &format!("{preview}/1/unskip"), None).await;
    ok(
        &app,
        "POST",
        &format!("{preview}/batch/skip"),
        Some(json!({"numbers":[2,3]})),
    )
    .await;
    ok(&app, "POST", &approve, None).await;
    tick(&pools, id(&flow), rid).await;
    let failed = ok(&app, "GET", &run_path, None).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["error"]["step"], "receipt", "{failed}");
    assert_eq!(failed["steps"][0]["detail"]["skipped"], 2);
    assert_eq!(records(&app, &orders).await.len(), 2);
    let checkpoint =
        mt_db::automations::execution_checkpoint(&pools.meta, Uuid::parse_str(rid).unwrap())
            .await
            .unwrap()
            .unwrap();
    let output = &checkpoint.completed["orders"]["output"];
    assert_eq!(output["skippedRows"][0]["number"], 2, "{output}");
    assert_eq!(output["skippedRows"][1]["number"], 3, "{output}");
    assert_eq!(output["rows"], json!([{"标题":"甲"},{"标题":"丁"}]));

    // 清除冲突后续跑应沿用已完成节点的有效输出。
    ok(
        &app,
        "DELETE",
        &format!("/api/v1/records/{}", id(&conflict)),
        None,
    )
    .await;
    ok(&app, "POST", &format!("{run_path}/resume"), None).await;
    tick(&pools, id(&flow), rid).await;
    let pending = ok(&app, "GET", &preview, None).await;
    assert_eq!(pending["previousVersion"], false);
    assert_eq!(pending["counts"]["ready"], 2, "{pending}");
    assert!(records(&app, &delivery).await.is_empty());

    // 新版删除了后续节点。原预览仍使用旧目标，权限也必须针对这个目标复查。
    definition["steps"].as_array_mut().unwrap().truncate(1);
    ok(&app, "PUT", &path, Some(definition)).await;
    ok(&app, "POST", &format!("{path}/publish"), None).await;
    *blocked.write().unwrap() = Some(Uuid::parse_str(id(&delivery)).unwrap());
    for (method, url) in [("GET", &preview), ("POST", &approve)] {
        let (status, error) = common::call(&app, method, url, None).await;
        assert_eq!(status, 403, "{error}");
    }
    *blocked.write().unwrap() = None;
    let pending = ok(&app, "GET", &preview, None).await;
    assert_eq!(pending["previousVersion"], true);
    assert_eq!(pending["tableId"], id(&delivery));
    assert_eq!(pending["stepKey"], "delivery");
    let (status, error) = common::call(&app, "POST", &format!("{run_path}/rerun"), None).await;
    assert_eq!(status, 409, "{error}");
    ok(&app, "POST", &approve, None).await;
    tick(&pools, id(&flow), rid).await;
    let done = ok(&app, "GET", &run_path, None).await;
    assert_eq!(done["status"], "success", "{done}");
    assert_eq!(records(&app, &receipts).await.len(), 1);
    for table in [&orders, &delivery] {
        let mut values: Vec<_> = records(&app, table)
            .await
            .into_iter()
            .map(|r| r["data"][field(table, "标题")].as_str().unwrap().to_owned())
            .collect();
        values.sort();
        assert_eq!(values, ["丁", "甲"]);
    }
}
