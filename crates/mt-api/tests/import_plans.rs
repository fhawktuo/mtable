//! 使用真实数据库和 HTTP 路由验证处理方案的预览、匹配与幂等写入。
mod common;

use axum::Router;
use common::call;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn field(table: &Value, name: &str) -> String {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
async fn ok(app: &Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let (s, v) = call(app, method, path, body).await;
    assert!(s.is_success(), "{method} {path}: {s} {v}");
    v
}
async fn upload(app: &Router, base: &str, csv: &str) -> String {
    let boundary = format!("mt{}", Uuid::now_v7().simple());
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"baseId\"\r\n\r\n{base}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"bank.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n"
    );
    let ct = format!("multipart/form-data; boundary={boundary}");
    let r = common::send(app, "POST", "/api/v1/imports", Some(&ct), body).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text);
    id(&r.json).into()
}
async fn wait_for(app: &Router, run: &str, statuses: &[&str]) -> Value {
    for _ in 0..200 {
        let v = ok(app, "GET", &format!("/api/v1/import-plan-runs/{run}"), None).await;
        if statuses.contains(&v["run"]["status"].as_str().unwrap()) {
            return v;
        }
        if !v["run"]["error"].is_null() {
            panic!("任务暂停：{v}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("等待运行超时");
}
async fn records(app: &Router, table: &str) -> Vec<Value> {
    let t = ok(app, "GET", &format!("/api/v1/tables/{table}"), None).await;
    let view = t["views"][0]["id"].as_str().unwrap();
    let r = ok(
        app,
        "POST",
        &format!("/api/v1/views/{view}/records/search"),
        Some(json!({"limit":100})),
    )
    .await;
    r["records"].as_array().unwrap().clone()
}

#[tokio::test]
async fn plan_preview_review_write_and_update() {
    let Some(app) = common::server().await else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("方案测试 {}", Uuid::now_v7())})),
    )
    .await;
    let table = ok(&app, "POST", &format!("/api/v1/bases/{}/tables", id(&base)), Some(json!({
        "name":"账本", "primaryFieldName":"流水号", "fields":[
            {"name":"摘要","type":"singleLineText"},
            {"name":"金额","type":"number","options":{"precision":2}},
            {"name":"分类","type":"singleSelect","options":{"choices":[{"name":"交通"},{"name":"餐饮"}]}}
        ]
    }))).await;
    let key = field(&table, "流水号");
    let desc = field(&table, "摘要");
    let amount = field(&table, "金额");
    let category = field(&table, "分类");
    let cfg = json!({
        "tableId":id(&table),
        "mappings":[{"source":"流水号","fieldId":key},{"source":"摘要","fieldId":desc},{"source":"金额","fieldId":amount},{"source":"分类","fieldId":category}],
        "steps":[{"id":"classify","type":"rules","output":"分类","rules":[
            {"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"滴滴"}]},"value":"交通"},
            {"conditions":{"any":false,"rules":[{"field":"摘要","op":"contains","value":"星巴克"}]},"value":"餐饮"}
        ]}],
        "matchGroups":[[key]],"onMatch":"update","onMissing":"create","updateFields":[amount,category],"executionMode":"confirm"
    });
    let plan = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/import-plans", id(&base)),
        Some(json!({"name":"银行流水","config":cfg})),
    )
    .await;
    let plan_id = id(&plan);
    let plan = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{plan_id}/publish"),
        Some(json!({"revision":plan["revision"]})),
    )
    .await;
    assert_eq!(plan["version"], 1);

    let csv = "流水号,交易说明,金额\nA,滴滴出行,12.50\nB,星巴克,20\nA,滴滴重复,13";
    let job = upload(&app, id(&base), csv).await;
    // 对同一个已分析的上传并发提交，只允许一次成功并生成一个快照。
    let endpoint = format!("/api/v1/import-plans/{plan_id}/runs");
    let payload = json!({"importId": job, "sheet":0,"bindings":{"流水号":"流水号","摘要":"交易说明","金额":"金额"}});
    let submit = || common::call(&app, "POST", &endpoint, Some(payload.clone()));
    let (mut first, mut second) = tokio::join!(submit(), submit());
    if second.0.is_success() {
        std::mem::swap(&mut first, &mut second);
    }
    assert_eq!(first.0.as_u16(), 202, "{first:?} / {second:?}");
    assert!(matches!(second.0.as_u16(), 400 | 404 | 409), "{second:?}");
    let run = first.1;
    let run_id = id(&run);
    let status = wait_for(&app, run_id, &["review"]).await;
    assert_eq!(status["counts"]["ready"], 2, "{status}");
    assert_eq!(status["counts"]["review"], 1, "{status}");
    assert!(records(&app, id(&table)).await.is_empty(), "预览不能写入");
    let rows = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{run_id}/rows"),
        None,
    )
    .await;
    let filtered = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{run_id}/rows?status=review"),
        None,
    )
    .await;
    assert_eq!(filtered["items"].as_array().unwrap().len(), 1);
    let rows = rows["items"].as_array().unwrap();
    assert_eq!(rows[0]["result"]["cells"]["分类"], "交通");
    assert_eq!(rows[1]["result"]["cells"]["分类"], "餐饮");
    assert_eq!(rows[0]["result"]["trace"][0]["rule"], 1);
    assert_eq!(rows[1]["result"]["trace"][0]["rule"], 2);
    let (s, _) = call(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{run_id}/confirm"),
        None,
    )
    .await;
    assert!(!s.is_success(), "有待核对行时不能确认");
    let row = &rows[2];
    ok(
        &app,
        "PATCH",
        &format!(
            "/api/v1/import-plan-runs/{run_id}/rows/{}",
            row["rowNumber"]
        ),
        Some(json!({
            "cells":row["result"]["cells"],"action":"skip"
        })),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{run_id}/confirm"),
        None,
    )
    .await;
    let status = wait_for(&app, run_id, &["done", "partial"]).await;
    assert_eq!(status["run"]["status"], "done", "{status}");
    assert_eq!(status["counts"]["created"], 2, "{status}");
    assert_eq!(records(&app, id(&table)).await.len(), 2);
    let (s, _) = call(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{run_id}/confirm"),
        None,
    )
    .await;
    assert!(!s.is_success(), "重复确认必须拒绝");

    let job = upload(&app, id(&base), "流水号,摘要,金额\nA,滴滴出行,99").await;
    let run = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{plan_id}/runs"),
        Some(json!({"importId":job,"sheet":0})),
    )
    .await;
    let run_id = id(&run);
    let status = wait_for(&app, run_id, &["review"]).await;
    assert_eq!(status["counts"]["ready"], 1, "{status}");
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{run_id}/confirm"),
        None,
    )
    .await;
    let status = wait_for(&app, run_id, &["done", "partial"]).await;
    assert_eq!(status["counts"]["updated"], 1, "{status}");
    let rows = records(&app, id(&table)).await;
    assert_eq!(rows.len(), 2);
    let a = rows.iter().find(|r| r["data"][&key] == "A").unwrap();
    assert_eq!(a["data"][&amount].as_f64(), Some(99.0));
    assert_eq!(a["data"][&desc], "滴滴出行");
}

async fn add_link(app: &Router, table: &str, name: &str, options: Value) -> Value {
    ok(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/fields"),
        Some(json!({"name":name,"type":"link","options":options})),
    )
    .await
}

#[tokio::test]
async fn linked_creation_checks_inherited_city_and_target_filter() {
    let Some(app) = common::server().await else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":Uuid::now_v7()})),
    )
    .await;
    let bp = format!("/api/v1/bases/{}", id(&base));
    let table = async |name: &str| {
        ok(
            &app,
            "POST",
            &format!("{bp}/tables"),
            Some(json!({"name":name,"primaryFieldName":"名称"})),
        )
        .await
    };
    let provinces = table("省份").await;
    let cities = table("城市").await;
    let streets = table("街道").await;
    let shops = table("门店").await;
    let link = async |from: &Value, name: &str, to: &Value, filter: Value| {
        let f = add_link(
            &app,
            id(from),
            name,
            json!({
                "tableId":id(to),"multiple":false,"bidirectional":false,"filter":filter
            }),
        )
        .await;
        id(&f).to_owned()
    };
    let owner = link(&cities, "所属省", &provinces, Value::Null).await;
    let province = link(&streets, "省", &provinces, Value::Null).await;
    let city = link(
        &streets,
        "市",
        &cities,
        json!({"sourceFieldId":province,"targetFieldId":owner}),
    )
    .await;
    let p = link(&shops, "省", &provinces, Value::Null).await;
    let c = link(
        &shops,
        "市",
        &cities,
        json!({"sourceFieldId":p,"targetFieldId":owner}),
    )
    .await;
    let s = link(
        &shops,
        "街道",
        &streets,
        json!({"sourceFieldId":c,"targetFieldId":city}),
    )
    .await;
    let insert = async |t: &Value, data: Value| {
        let r = ok(
            &app,
            "POST",
            &format!("/api/v1/tables/{}/records", id(t)),
            Some(json!({"data":data})),
        )
        .await;
        id(&r).to_owned()
    };
    let a = insert(&provinces, json!({field(&provinces,"名称"):"甲省"})).await;
    let b = insert(&provinces, json!({field(&provinces,"名称"):"乙省"})).await;
    let town = insert(
        &cities,
        json!({field(&cities,"名称"):"城",owner.as_str():[a]}),
    )
    .await;
    let key = field(&shops, "名称");
    insert(&shops, json!({key.as_str():"店",p:[a],c:[town]})).await;
    let cfg = json!({
        "tableId":id(&shops),"mappings":[{"source":"门店","fieldId":key},{"source":"街道","fieldId":s}],
        "steps":[],"matchGroups":[[key]],"onMatch":"update","onMissing":"create","updateFields":[s],"executionMode":"confirm"
    });
    let plan = ok(
        &app,
        "POST",
        &format!("{bp}/import-plans"),
        Some(json!({"name":"门店街道","config":cfg})),
    )
    .await;
    let path = format!("/api/v1/import-plans/{}", id(&plan));
    ok(
        &app,
        "POST",
        &format!("{path}/publish"),
        Some(json!({"revision":plan["revision"]})),
    )
    .await;
    let preview = async |street: &str, expected: &str| {
        let job = upload(&app, id(&base), &format!("门店,街道\n店,{street}")).await;
        let run = ok(
            &app,
            "POST",
            &format!("{path}/runs"),
            Some(json!({"importId":job,"sheet":0,"createLinkedRecords":true})),
        )
        .await;
        let state = wait_for(&app, id(&run), &["review"]).await;
        assert_eq!(state["counts"][expected], 1, "{state}");
        id(&run).to_owned()
    };
    let confirm = async |rid: &str, expected: &str| {
        ok(
            &app,
            "POST",
            &format!("/api/v1/import-plan-runs/{rid}/confirm"),
            None,
        )
        .await;
        let state = wait_for(&app, rid, &["done", "partial"]).await;
        assert_eq!(state["counts"][expected], 1, "{state}");
    };
    let city_path = format!("/api/v1/fields/{city}");
    let original = preview("东街", "ready").await;
    ok(&app, "PATCH", &city_path, Some(json!({"name":"所属城市"}))).await;
    confirm(&original, "updated").await;
    let rows = records(&app, id(&streets)).await;
    assert_eq!(rows[0]["data"][&province], json!([a]));
    assert_eq!(rows[0]["data"][&city], json!([town]));
    let stale = preview("西街", "ready").await;
    let move_city = async |to: &str| {
        ok(
            &app,
            "PATCH",
            &format!("/api/v1/records/{town}"),
            Some(json!({"data":{owner.as_str():[to]}})),
        )
        .await;
    };
    move_city(&b).await;
    confirm(&stale, "review").await;
    preview("西街", "review").await;
    move_city(&a).await;
    let changed = preview("西街", "ready").await;
    ok(
        &app,
        "PATCH",
        &city_path,
        Some(json!({
            "options":{"tableId":id(&cities),"multiple":false,"bidirectional":false,"filter":null}
        })),
    )
    .await;
    confirm(&changed, "review").await;
    assert_eq!(records(&app, id(&streets)).await, rows);
    assert_eq!(
        records(&app, id(&shops)).await[0]["data"][&s],
        json!([id(&rows[0])])
    );
}

#[tokio::test]
async fn linked_creation_is_opt_in_and_transactional() {
    let Some(app) = common::server().await else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("级联方案 {}",Uuid::now_v7())})),
    )
    .await;
    let make_table = |name: &str| json!({"name":name,"primaryFieldName":"名称","fields":[]});
    let customers = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(make_table("客户")),
    )
    .await;
    let projects = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(make_table("项目")),
    )
    .await;
    let contracts = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(make_table("合同")),
    )
    .await;
    let owner = add_link(
        &app,
        id(&projects),
        "所属客户",
        json!({"tableId":id(&customers),"multiple":false,"bidirectional":false}),
    )
    .await;
    let customer = add_link(
        &app,
        id(&contracts),
        "客户",
        json!({"tableId":id(&customers),"multiple":false,"bidirectional":false}),
    )
    .await;
    let project = add_link(
        &app,
        id(&contracts),
        "项目",
        json!({
            "tableId":id(&projects),"multiple":false,"bidirectional":false,
            "filter":{"sourceFieldId":id(&customer),"targetFieldId":id(&owner)}
        }),
    )
    .await;
    let cfg = json!({
        "tableId":id(&contracts),
        "mappings":[{"source":"名称","fieldId":field(&contracts,"名称")},
                    {"source":"项目","fieldId":id(&project)},{"source":"客户","fieldId":id(&customer)}],
        "steps":[],"matchGroups":[],"onMatch":"skip","onMissing":"create","updateFields":[],"executionMode":"confirm"
    });
    let plan = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/import-plans", id(&base)),
        Some(json!({"name":"合同导入","config":cfg})),
    )
    .await;
    let pid = id(&plan);
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/publish"),
        Some(json!({"revision":plan["revision"]})),
    )
    .await;
    let csv = "名称,项目,客户\n  合同甲  , 项目甲 , 客户甲 \n合同乙,项目甲,客户甲";
    let job = upload(&app, id(&base), csv).await;
    let run = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/runs"),
        Some(json!({"importId":job,"sheet":0})),
    )
    .await;
    let status = wait_for(&app, id(&run), &["review"]).await;
    assert_eq!(status["counts"]["review"], 2, "{status}");
    assert!(records(&app, id(&customers)).await.is_empty());
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{}/cancel", id(&run)),
        None,
    )
    .await;

    let job = upload(&app, id(&base), csv).await;
    let run = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/runs"),
        Some(json!({"importId":job,"sheet":0,"createLinkedRecords":true})),
    )
    .await;
    let rid = id(&run);
    let status = wait_for(&app, rid, &["review"]).await;
    assert_eq!(status["counts"]["ready"], 2, "{status}");
    let rows = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{rid}/rows"),
        None,
    )
    .await;
    assert_eq!(
        rows["items"][0]["result"]["plannedLinks"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{rows}"
    );
    assert!(records(&app, id(&customers)).await.is_empty());
    assert!(records(&app, id(&projects)).await.is_empty());
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{rid}/confirm"),
        None,
    )
    .await;
    let status = wait_for(&app, rid, &["done", "partial"]).await;
    assert_eq!(status["run"]["status"], "done", "{status}");
    let customers_rows = records(&app, id(&customers)).await;
    let projects_rows = records(&app, id(&projects)).await;
    let contracts_rows = records(&app, id(&contracts)).await;
    assert_eq!(customers_rows.len(), 1);
    assert_eq!(projects_rows.len(), 1);
    assert_eq!(contracts_rows.len(), 2);
    assert_eq!(
        customers_rows[0]["data"][field(&customers, "名称")],
        "客户甲"
    );
    assert_eq!(projects_rows[0]["data"][field(&projects, "名称")], "项目甲");
    assert_eq!(
        contracts_rows[0]["data"][field(&contracts, "名称")],
        "  合同甲  "
    );
    assert_eq!(
        projects_rows[0]["data"][id(&owner)],
        json!([id(&customers_rows[0])])
    );
    assert_eq!(
        contracts_rows[0]["data"][id(&project)],
        json!([id(&projects_rows[0])])
    );

    // 更新只允许改项目。文件中的新客户不能被写入，也不能替换合同现有的客户参与筛选。
    let mut updates = cfg.clone();
    updates["matchGroups"] = json!([[field(&contracts, "名称")]]);
    updates["onMatch"] = json!("update");
    updates["updateFields"] = json!([id(&project)]);
    let updates = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/import-plans", id(&base)),
        Some(json!({"name":"变更项目","config":updates})),
    )
    .await;
    let endpoint = format!("/api/v1/import-plans/{}", id(&updates));
    ok(
        &app,
        "POST",
        &format!("{endpoint}/publish"),
        Some(json!({"revision":updates["revision"]})),
    )
    .await;
    let preview = async |csv: &str, auto_create: bool| {
        let job = upload(&app, id(&base), csv).await;
        let run = ok(
            &app,
            "POST",
            &format!("{endpoint}/runs"),
            Some(json!({"importId":job,"sheet":0,"createLinkedRecords":auto_create})),
        )
        .await;
        let rid = id(&run);
        let status = wait_for(&app, rid, &["review"]).await;
        assert_eq!(status["counts"]["ready"], 1, "{status}");
        rid.to_string()
    };
    let confirm = async |rid: &str, outcome: &str| {
        ok(
            &app,
            "POST",
            &format!("/api/v1/import-plan-runs/{rid}/confirm"),
            None,
        )
        .await;
        let status = wait_for(&app, rid, &["done", "partial"]).await;
        assert_eq!(status["counts"][outcome], 1, "{status}");
    };
    let rid = preview("名称,项目,客户\n合同乙,项目乙,新客户", true).await;
    let rows = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{rid}/rows"),
        None,
    )
    .await;
    let result = &rows["items"][0]["result"];
    assert_eq!(result["plannedLinks"].as_array().unwrap().len(), 1);
    assert_eq!(result["plannedLinks"][0]["name"], "项目乙");
    assert!(result["data"].get(id(&customer)).is_none());
    let project_path = format!("/api/v1/fields/{}", id(&project));
    ok(
        &app,
        "PATCH",
        &project_path,
        Some(json!({"name":"关联项目"})),
    )
    .await;
    confirm(&rid, "updated").await;
    assert_eq!(records(&app, id(&customers)).await.len(), 1);
    let projects_now = records(&app, id(&projects)).await;
    let new_project = projects_now
        .iter()
        .find(|r| r["data"][field(&projects, "名称")] == "项目乙")
        .unwrap();
    assert_eq!(
        new_project["data"][id(&owner)],
        json!([id(&customers_rows[0])])
    );
    let contracts_now = records(&app, id(&contracts)).await;
    let changed = contracts_now
        .iter()
        .find(|r| r["data"][field(&contracts, "名称")] == "合同乙")
        .unwrap();
    assert_eq!(
        changed["data"][id(&customer)],
        json!([id(&customers_rows[0])])
    );
    assert_eq!(changed["data"][id(&project)], json!([id(new_project)]));

    // 不自动新增时，文件未填上级也能按现有客户匹配项目。
    let rid = preview("名称,项目,客户\n合同乙,项目甲,", false).await;
    confirm(&rid, "updated").await;
    let current = records(&app, id(&contracts)).await;
    let changed = current
        .iter()
        .find(|r| r["data"][field(&contracts, "名称")] == "合同乙")
        .unwrap();
    assert_eq!(
        changed["data"][id(&project)],
        json!([id(&projects_rows[0])])
    );

    // 合同本身没改，但项目乙已离开客户甲。不能继续用旧 ID，也不能另建一个同名项目。
    let csv = "名称,项目,客户\n合同乙,项目乙,";
    let without_create = preview(csv, false).await;
    let with_create = preview(csv, true).await;
    ok(
        &app,
        "PATCH",
        &format!("/api/v1/records/{}", id(new_project)),
        Some(json!({"data":{id(&owner):[]}})),
    )
    .await;
    for rid in [without_create, with_create] {
        confirm(&rid, "review").await;
    }
    assert_eq!(records(&app, id(&contracts)).await, current);
    assert_eq!(records(&app, id(&projects)).await.len(), 2);

    // 核对期间去掉筛选，不能静默把客户乙的合同关联到客户甲的同名项目。
    let rid = preview("名称,项目,客户\n合同丙,项目甲,客户乙", true).await;
    ok(
        &app,
        "PATCH",
        &project_path,
        Some(json!({"options":{
            "tableId":id(&projects),"multiple":false,"bidirectional":false,"filter":null
        }})),
    )
    .await;
    confirm(&rid, "review").await;
    let rows = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{rid}/rows"),
        None,
    )
    .await;
    assert!(
        rows["items"][0]["result"]["reason"]
            .as_str()
            .unwrap()
            .contains("关联配置"),
        "{rows}"
    );
    assert_eq!(records(&app, id(&customers)).await.len(), 1);
    assert_eq!(records(&app, id(&projects)).await.len(), 2);
    assert_eq!(records(&app, id(&contracts)).await.len(), 2);

    // 同一格既有拟新增又有已匹配项。后者的名称被另一记录接手时，要连同前者一起回滚。
    ok(
        &app,
        "PATCH",
        &project_path,
        Some(json!({"options":{
            "tableId":id(&projects),"multiple":true,"bidirectional":false
        }})),
    )
    .await;
    let csv = "名称,项目,客户\n合同乙,新项目|项目甲,";
    let rid = preview(csv, true).await;
    for (record, name) in [(&projects_rows[0], "旧项目"), (new_project, "项目甲")] {
        ok(
            &app,
            "PATCH",
            &format!("/api/v1/records/{}", id(record)),
            Some(json!({"data":{field(&projects,"名称"):name}})),
        )
        .await;
    }
    confirm(&rid, "review").await;
    assert_eq!(records(&app, id(&projects)).await.len(), 2);
    assert_eq!(records(&app, id(&contracts)).await, current);

    // 重新预览后允许绑定新 ID，拟新增项已被另一行创建时沿用它。
    let rid = preview(csv, true).await;
    let created = ok(
        &app,
        "POST",
        &format!("/api/v1/tables/{}/records", id(&projects)),
        Some(json!({"data":{field(&projects,"名称"):"新项目"}})),
    )
    .await;
    confirm(&rid, "updated").await;
    assert_eq!(records(&app, id(&projects)).await.len(), 3);
    let rows = records(&app, id(&contracts)).await;
    let updated = rows.iter().find(|r| id(r) == id(changed)).unwrap();
    assert_eq!(
        updated["data"][id(&project)],
        json!([id(&created), id(new_project)])
    );
}

#[tokio::test]
async fn published_snapshot_automatic_and_conflict_recovery() {
    let Some((app, pools)) =
        common::server_scoped(std::sync::Arc::new(|_| mt_core::scope::Scope::all())).await
    else {
        return;
    };
    let base = ok(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("恢复测试 {}",Uuid::now_v7())})),
    )
    .await;
    let table = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name":"账本","primaryFieldName":"流水号","fields":[{"name":"金额","type":"number"}]
        })),
    )
    .await;
    let key = field(&table, "流水号");
    let amount = field(&table, "金额");
    let cfg = json!({
        "tableId":id(&table),"mappings":[{"source":"流水号","fieldId":key},{"source":"金额","fieldId":amount}],
        "matchGroups":[[key]],"onMatch":"update","onMissing":"create","updateFields":[amount],"executionMode":"automatic"
    });
    let plan = ok(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/import-plans", id(&base)),
        Some(json!({"name":"自动","config":cfg})),
    )
    .await;
    let pid = id(&plan);
    let published = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/publish"),
        Some(json!({"revision":plan["revision"]})),
    )
    .await;
    let mut draft = cfg.clone();
    draft["executionMode"] = json!("confirm");
    ok(
        &app,
        "PATCH",
        &format!("/api/v1/import-plans/{pid}"),
        Some(json!({"name":"自动","config":draft,"revision":published["revision"]})),
    )
    .await;
    let job = upload(&app, id(&base), "流水号,金额\nA,10\nB,11").await;
    let run = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/runs"),
        Some(json!({"importId":job,"sheet":0})),
    )
    .await;
    let status = wait_for(&app, id(&run), &["done", "partial"]).await;
    assert_eq!(status["run"]["planVersion"], 1);
    assert_eq!(status["counts"]["created"], 2, "{status}");
    let record = records(&app, id(&table))
        .await
        .into_iter()
        .find(|r| r["data"][&key] == "A")
        .unwrap();

    let current = ok(&app, "GET", &format!("/api/v1/import-plans/{pid}"), None).await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/publish"),
        Some(json!({"revision":current["revision"]})),
    )
    .await;
    let job = upload(&app, id(&base), "流水号,金额\nA,20\nB,21\nC,30").await;
    let run = ok(
        &app,
        "POST",
        &format!("/api/v1/import-plans/{pid}/runs"),
        Some(json!({"importId":job,"sheet":0})),
    )
    .await;
    let rid = id(&run);
    wait_for(&app, rid, &["review"]).await;
    ok(
        &app,
        "PATCH",
        &format!("/api/v1/records/{}", id(&record)),
        Some(json!({"data":{amount.clone():15}})),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{rid}/confirm"),
        None,
    )
    .await;
    let status = wait_for(&app, rid, &["partial", "done"]).await;
    assert_eq!(status["counts"]["review"], 1, "{status}");
    assert_eq!(status["counts"]["updated"], 1, "{status}");
    assert_eq!(status["counts"]["created"], 1, "{status}");
    let unchanged = records(&app, id(&table))
        .await
        .into_iter()
        .find(|r| r["data"][&key] == "A")
        .unwrap();
    assert_eq!(unchanged["data"][&amount], 15);
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{rid}/reopen"),
        None,
    )
    .await;
    // 仅 A 待核对。已更新的 B 和已新增的 C 都不能通过编辑、跳过或直接更新预览改写结果。
    let result_path = format!("/api/v1/import-plan-runs/{rid}/rows");
    let all = ok(&app, "GET", &result_path, None).await;
    for (key_value, status) in [("B", "updated"), ("C", "created")] {
        let row = all["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["result"]["cells"]["流水号"] == key_value)
            .unwrap();
        assert_eq!(row["result"]["status"], status);
        let line = row["rowNumber"].as_i64().unwrap();
        for action in ["create", "skip"] {
            let (status, error) = call(
                &app,
                "PATCH",
                &format!("{result_path}/{line}"),
                Some(json!({"cells":{"流水号":"修改","金额":"99"},"action":action})),
            )
            .await;
            assert!(
                status.is_client_error() && error.to_string().contains("已写入"),
                "{error}"
            );
        }
        assert!(
            mt_db::import_plans::edit_review(
                &pools.meta,
                Uuid::parse_str(rid).unwrap(),
                line,
                json!({"status":"skip"})
            )
            .await
            .is_err()
        );
    }
    let rows = ok(
        &app,
        "GET",
        &format!("/api/v1/import-plan-runs/{rid}/rows?status=review"),
        None,
    )
    .await;
    let row = &rows["items"][0];
    ok(
        &app,
        "PATCH",
        &format!("/api/v1/import-plan-runs/{rid}/rows/{}", row["rowNumber"]),
        Some(json!({
            "cells":row["result"]["cells"],"action":"update"
        })),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("/api/v1/import-plan-runs/{rid}/confirm"),
        None,
    )
    .await;
    let status = wait_for(&app, rid, &["done", "partial"]).await;
    assert_eq!(status["counts"]["updated"], 2, "{status}");
    assert_eq!(status["counts"]["created"], 1, "{status}");
    let actual = records(&app, id(&table)).await;
    assert_eq!(actual.len(), 3);
    for (number, value) in [("A", 20.0), ("B", 21.0), ("C", 30.0)] {
        let row = actual.iter().find(|r| r["data"][&key] == number).unwrap();
        assert_eq!(row["data"][&amount].as_f64(), Some(value));
    }
}
