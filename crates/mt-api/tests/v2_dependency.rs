//! V2 甘特依赖走真实 HTTP（合同 docs/API-M2.md §2.5 events、docs/API-M7.md §1.7）：
//! 写前置成环 400 DEPENDENCY_CYCLE 并点名记录、events 响应带 dependencies / conflicts（两端可见才给、
//! 隐藏的不泄露 ID）、边类型 / 缓冲的就地读写端点（部分合并、非法值 400、边不存在或任一端不可见 404）。
//! 需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{call, code, server, server_scoped};
use mt_core::{Scope, ScopeKey, query::FilterGroup, scope::Policy};
use serde_json::{Value, json};
use uuid::Uuid;

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field_id(table: &Value, name: &str) -> String {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

struct Rig {
    app: axum::Router,
    base: String,
    table: Value,
    view: String,
    title: String,
    pre: String,
    /// 甲 1/5、乙 1/6、丙 1/7
    tasks: [String; 3],
}

/// 一个 Base、一张任务表（标题 / 截止日 / 前置 = 本表多条单向 link）、三条任务、配好前置字段的甘特视图。
async fn rig() -> Option<Rig> {
    let app = server().await?;
    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let (_, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("V2 {tag}") })),
    )
    .await;
    let base = id(&b);
    let (st, mut table) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "任务", "primaryFieldName": "标题",
            "fields": [{ "name": "截止日", "type": "date" }]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{table}");
    let tid = id(&table);
    let (st, pre) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/fields"),
        Some(json!({ "name": "前置", "type": "link",
                      "options": { "tableId": tid, "bidirectional": false } })),
    )
    .await;
    assert_eq!(st, CREATED, "{pre}");
    let (st, t) = call(&app, "GET", &format!("/api/v1/tables/{tid}"), None).await;
    assert_eq!(st, OK);
    table = t;
    let title = field_id(&table, "标题");
    let pre = field_id(&table, "前置");
    let due = field_id(&table, "截止日");
    let mut tasks = Vec::new();
    for (name, day) in [
        ("甲", "2026-01-05"),
        ("乙", "2026-01-06"),
        ("丙", "2026-01-07"),
    ] {
        let (st, r) = call(
            &app,
            "POST",
            &format!("/api/v1/tables/{tid}/records"),
            Some(json!({ "data": { &title: name, &due: day } })),
        )
        .await;
        assert_eq!(st, CREATED, "{r}");
        tasks.push(id(&r));
    }
    let (st, v) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "gantt", "name": "甘特",
                      "config": { "startFieldId": due, "endFieldId": due, "predecessorFieldId": pre } })),
    )
    .await;
    assert_eq!(st, CREATED, "{v}");
    Some(Rig {
        app,
        base,
        table,
        view: id(&v),
        title,
        pre,
        tasks: [tasks[0].clone(), tasks[1].clone(), tasks[2].clone()],
    })
}

impl Rig {
    fn path(&self, suffix: &str) -> String {
        format!("/api/v1{suffix}")
    }

    async fn set_pre(&self, record: &str, preds: &[&str]) -> (StatusCode, Value) {
        call(
            &self.app,
            "PATCH",
            &self.path(&format!("/records/{record}")),
            Some(json!({ "data": { &self.pre: preds } })),
        )
        .await
    }

    async fn events(&self) -> Value {
        let (st, ev) = call(
            &self.app,
            "POST",
            &self.path(&format!("/views/{}/events", self.view)),
            Some(json!({ "from": "2026-01-01", "to": "2026-01-31" })),
        )
        .await;
        assert_eq!(st, OK, "{ev}");
        ev
    }

    /// 再建一条任务（默认在窗口里）。
    async fn add_task(&self, name: &str, day: &str) -> String {
        let (st, r) = call(
            &self.app,
            "POST",
            &self.path(&format!("/tables/{}/records", id(&self.table))),
            Some(json!({ "data": { &self.title: name, &field_id(&self.table, "截止日"): day } })),
        )
        .await;
        assert_eq!(st, CREATED, "{r}");
        id(&r)
    }

    fn hide(&self, title: &str) -> Policy {
        policy(
            self.base.clone(),
            vec![],
            Some(json!({ "conj": "and", "children": [
                { "fieldId": self.title, "op": "neq", "value": title } ] })),
        )
    }
}

/// 前置字段不能是单值 link：建视图时 400，details.field 指向配置键。
#[tokio::test]
async fn predecessor_field_must_be_a_multi_value_one_way_link() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let tid = id(&r.table);
    let (st, single) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{tid}/fields"),
        Some(json!({ "name": "单值前置", "type": "link",
                      "options": { "tableId": tid, "bidirectional": false, "multiple": false } })),
    )
    .await;
    assert_eq!(st, CREATED, "{single}");
    let (st, e) = call(
        &r.app,
        "PATCH",
        &r.path(&format!("/views/{}", r.view)),
        Some(json!({ "config": { "predecessorFieldId": id(&single) } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "config.predecessorFieldId");
    // 改到别的表的 link 也不行
    let (_, other) = call(
        &r.app,
        "POST",
        &format!("/api/v1/bases/{}/tables", r.base),
        Some(json!({ "name": "别的表", "primaryFieldName": "名称", "fields": [] })),
    )
    .await;
    let (st, foreign) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{tid}/fields"),
        Some(json!({ "name": "外部", "type": "link",
                      "options": { "tableId": id(&other), "bidirectional": false } })),
    )
    .await;
    assert_eq!(st, CREATED, "{foreign}");
    let (st, e) = call(
        &r.app,
        "PATCH",
        &r.path(&format!("/views/{}", r.view)),
        Some(json!({ "config": { "predecessorFieldId": id(&foreign) } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
}

#[tokio::test]
async fn closing_a_cycle_over_http_is_400_and_names_the_records() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, c] = &r.tasks;
    assert_eq!(r.set_pre(b, &[a]).await.0, OK);
    assert_eq!(r.set_pre(c, &[b]).await.0, OK);
    let (st, e) = r.set_pre(a, &[c]).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "DEPENDENCY_CYCLE"), "{e}");
    assert_eq!(e["error"]["message"], "会形成循环依赖：甲 → 乙 → 丙 → 甲");
    assert_eq!(e["error"]["details"]["field"], format!("data.{}", r.pre));
    assert_eq!(e["error"]["details"]["reason"], "dependency_cycle");
    let (_, rec) = call(&r.app, "GET", &r.path(&format!("/records/{a}")), None).await;
    assert!(
        rec["data"][&r.pre].is_null() || rec["data"][&r.pre] == json!([]),
        "被拒的写入一行都不留：{}",
        rec["data"][&r.pre]
    );
    let (st, e) = r.set_pre(a, &[a]).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "DEPENDENCY_CYCLE"));
    assert_eq!(e["error"]["message"], "任务不能以自己为前置");

    // 批量替换按最终边集判：同一批里先成环后拆开，能提交
    let (st, res) = call(
        &r.app,
        "POST",
        &r.path(&format!("/tables/{}/records/bulk", id(&r.table))),
        Some(json!({ "updates": [
            { "id": a, "data": { &r.pre: [c] } },
            { "id": b, "data": { &r.pre: [] } },
        ] })),
    )
    .await;
    assert_eq!(st, OK, "{res}");
    let ev = r.events().await;
    let lines: Vec<(String, String)> = ev["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["fromRecordId"].as_str().unwrap().to_string(),
                d["toRecordId"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(lines, vec![(c.clone(), a.clone()), (b.clone(), c.clone())]);
}

#[tokio::test]
async fn events_carry_lines_and_conflicts_and_edges_can_be_edited_in_place() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, _c] = &r.tasks;
    let ev = r.events().await;
    assert!(
        ev.get("dependencies").is_none() && ev.get("conflicts").is_none(),
        "{ev}"
    );
    assert_eq!(r.set_pre(b, &[a]).await.0, OK);

    let ev = r.events().await;
    assert_eq!(ev["dependencies"].as_array().unwrap().len(), 1);
    assert_eq!(ev["dependencies"][0]["kind"], "FS");
    assert_eq!(ev["dependencies"][0]["lagDays"], 0);
    assert!(ev["dependencies"][0].get("truncated").is_none());
    assert!(ev.get("conflicts").is_none(), "乙在前置结束次日：不冲突");

    // 改缓冲 2 天：乙 1/6 开始，最早 1/7 → 冲突出现，只提示不改期
    let edge = r.path(&format!("/views/{}/dependencies/{a}/{b}", r.view));
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "lagDays": 2 }))).await;
    assert_eq!(st, OK, "{e}");
    assert_eq!(e["kind"], "FS", "没给 kind 保留原值");
    assert_eq!(e["lagDays"], 2);
    assert_eq!(e["fieldId"], r.pre);
    let ev = r.events().await;
    assert_eq!(ev["conflicts"][0]["earliest"], "2026-01-07");
    assert_eq!(ev["conflicts"][0]["actual"], "2026-01-06");
    assert_eq!(ev["conflicts"][0]["kind"], "FS");
    assert_eq!(ev["dependencies"][0]["lagDays"], 2);
    let (_, rec) = call(&r.app, "GET", &r.path(&format!("/records/{b}")), None).await;
    assert_eq!(
        rec["data"][&field_id(&r.table, "截止日")],
        "2026-01-06",
        "不自动改期"
    );

    // 只改类型：缓冲保留；SS 改比开始日，甲 1/5 开始 + 2 → 乙最早 1/7，1/6 仍冲突
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "kind": "SS" }))).await;
    assert_eq!(st, OK, "{e}");
    assert_eq!(
        (e["kind"].as_str().unwrap(), e["lagDays"].as_i64().unwrap()),
        ("SS", 2)
    );
    let ev = r.events().await;
    assert_eq!(ev["dependencies"][0]["kind"], "SS");
    assert_eq!(ev["conflicts"][0]["kind"], "SS");
    assert_eq!(ev["conflicts"][0]["earliest"], "2026-01-07");
    // 缓冲改成 1：乙 1/6 开始刚好卡在最早日 → 不冲突（含当日）
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "lagDays": 1 }))).await;
    assert_eq!(st, OK, "{e}");
    assert_eq!(e["kind"], "SS", "没给 kind 保留原值");
    let ev = r.events().await;
    assert!(ev.get("conflicts").is_none(), "{ev}");

    // 非法值：400，原值不动
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "lagDays": 366 }))).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "lagDays");
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "kind": "XX" }))).await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    let ev = r.events().await;
    assert_eq!(
        (
            ev["dependencies"][0]["kind"].as_str().unwrap(),
            ev["dependencies"][0]["lagDays"].as_i64().unwrap()
        ),
        ("SS", 1),
        "非法值被拒后原值不动"
    );

    // 清回默认
    let (st, _) = call(&r.app, "DELETE", &edge, None).await;
    assert_eq!(st, NO_CONTENT);
    let ev = r.events().await;
    assert_eq!(
        (
            ev["dependencies"][0]["kind"].as_str().unwrap(),
            ev["dependencies"][0]["lagDays"].as_i64().unwrap()
        ),
        ("FS", 0)
    );

    // 边不存在（丙没有前置）：404；反向也不存在
    let [_, _, c] = &r.tasks;
    let (st, e) = call(
        &r.app,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/{a}/{c}", r.view)),
        Some(json!({ "lagDays": 1 })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    let (st, e) = call(
        &r.app,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/{b}/{a}", r.view)),
        Some(json!({ "lagDays": 1 })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    // 不是甘特视图 / 没配前置字段：404
    let (st, grid) = call(
        &r.app,
        "GET",
        &r.path(&format!("/views/{}", id(&r.table["views"][0]))),
        None,
    )
    .await;
    assert_eq!(st, OK);
    let (st, e) = call(
        &r.app,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/{a}/{b}", id(&grid))),
        Some(json!({ "lagDays": 1 })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    // 路径参数不是 UUID：400
    let (st, e) = call(
        &r.app,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/nope/{b}", r.view)),
        Some(json!({ "lagDays": 1 })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
}

/// 测试用的策略：只对本测试的 Base 生效。
fn policy(base: String, hidden: Vec<String>, row_filter: Option<Value>) -> Policy {
    Arc::new(move |key: &ScopeKey| {
        if key.base_id != base.parse::<Uuid>().unwrap() {
            return Scope::all();
        }
        Scope {
            hidden: hidden.iter().filter_map(|s| s.parse().ok()).collect(),
            row_filter: row_filter
                .as_ref()
                .map(|v| serde_json::from_value::<FilterGroup>(v.clone()).unwrap()),
            ..Scope::all()
        }
    })
}

/// 甘特整表依赖：不走日期窗口，与甘特条形同一集合；被筛掉的前置给 truncated "from"，
/// 隐藏的前置整条不给；不是甘特视图 → 404。
#[tokio::test]
async fn whole_table_dependencies_follow_the_view_filter_and_permissions() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, _c] = &r.tasks;
    let path = r.path(&format!("/views/{}/dependencies", r.view));
    let (st, d) = call(
        &r.app,
        "POST",
        &path,
        Some(json!({ "timeZone": "Asia/Shanghai" })),
    )
    .await;
    assert_eq!(st, OK, "{d}");
    assert_eq!(d["fieldId"], r.pre);
    assert_eq!(d["dependencies"], json!([]));
    assert_eq!(d["conflicts"], json!([]));
    assert_eq!(d["truncated"], false);

    assert_eq!(r.set_pre(b, &[a]).await.0, OK);
    let (st, _) = call(
        &r.app,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/{a}/{b}", r.view)),
        Some(json!({ "kind": "FF", "lagDays": 1 })),
    )
    .await;
    assert_eq!(st, OK);
    let (_, d) = call(&r.app, "POST", &path, Some(json!({}))).await;
    assert_eq!(d["dependencies"].as_array().unwrap().len(), 1);
    let edge = &d["dependencies"][0];
    assert_eq!(
        (
            edge["kind"].as_str().unwrap(),
            edge["lagDays"].as_i64().unwrap()
        ),
        ("FF", 1)
    );
    assert!(edge.get("truncated").is_none());

    // 请求筛选把甲筛掉：乙还在（它匹配），线只剩「从边缘来」的截断线
    let (_, d) = call(
        &r.app,
        "POST",
        &path,
        Some(json!({ "filter": { "conj": "and", "children": [
            { "fieldId": r.title, "op": "neq", "value": "甲" } ] } })),
    )
    .await;
    assert_eq!(d["dependencies"][0]["fromRecordId"], a.as_str());
    assert_eq!(d["dependencies"][0]["truncated"], "from");
    // 甲不可见（行级权限）：整条不给，ID 也不出现
    let Some((scoped, _)) = server_scoped(policy(
        r.base.clone(),
        vec![],
        Some(json!({ "conj": "and", "children": [
            { "fieldId": r.title, "op": "neq", "value": "甲" } ] })),
    ))
    .await
    else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, d) = call(&scoped, "POST", &path, Some(json!({}))).await;
    assert_eq!(st, OK, "{d}");
    assert_eq!(d["dependencies"], json!([]), "{d}");
    assert!(!d.to_string().contains(a));
    // 前置字段本身被藏起来：当没配
    let Some((scoped, _)) = server_scoped(policy(r.base.clone(), vec![r.pre.clone()], None)).await
    else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, d) = call(&scoped, "POST", &path, Some(json!({}))).await;
    assert_eq!(st, OK, "{d}");
    assert_eq!(d["dependencies"], json!([]));
    // review-v2 MINOR-3：前置字段对当前身份不可见 → fieldId 为 null（与 GET /views 同一口径），不泄漏隐藏字段的 id
    assert!(d["fieldId"].is_null(), "{}", d);
    assert!(!d.to_string().contains(&r.pre));
    // 网格视图没有依赖：404
    let (st, e) = call(
        &r.app,
        "POST",
        &r.path(&format!("/views/{}/dependencies", id(&r.table["views"][0]))),
        Some(json!({})),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
}

#[tokio::test]
async fn hidden_endpoints_are_404_and_events_never_leak_hidden_ids() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, _c] = &r.tasks;
    assert_eq!(r.set_pre(b, &[a]).await.0, OK);
    // 行级权限：甲不可见
    let Some((scoped, _)) = server_scoped(policy(
        r.base.clone(),
        vec![],
        Some(json!({ "conj": "and", "children": [{ "fieldId": r.title, "op": "neq", "value": "甲" }] })),
    ))
    .await
    else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, ev) = call(
        &scoped,
        "POST",
        &r.path(&format!("/views/{}/events", r.view)),
        Some(json!({ "from": "2026-01-01", "to": "2026-01-31" })),
    )
    .await;
    assert_eq!(st, OK, "{ev}");
    assert!(ev.get("dependencies").is_none(), "以甲为端的线整条不给");
    assert!(!ev.to_string().contains(a), "甲的 ID 一个都不出现");
    let (st, e) = call(
        &scoped,
        "PUT",
        &r.path(&format!("/views/{}/dependencies/{a}/{b}", r.view)),
        Some(json!({ "kind": "SS" })),
    )
    .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    // 成环错误里也不能点名看不见的记录
    let [_, _, c] = &r.tasks;
    assert_eq!(
        call(
            &scoped,
            "PATCH",
            &r.path(&format!("/records/{c}")),
            Some(json!({ "data": { &r.pre: [b] } })),
        )
        .await
        .0,
        OK
    );
    let (st, e) = call(
        &scoped,
        "PATCH",
        &r.path(&format!("/records/{b}")),
        Some(json!({ "data": { &r.pre: [c] } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "DEPENDENCY_CYCLE"), "{e}");
    assert!(!e.to_string().contains(a), "错误体里没有甲的 ID：{e}");
}

/// review-v2 HIGH-1：环经过被行级权限隐藏的记录（丁）→ 400 的消息里用占位、details.records 与整个响应体
/// 都不含丁的 ID 和名字；events / 整表端点对同一个身份也不泄露丁。
#[tokio::test]
async fn cycle_through_a_row_hidden_record_leaks_neither_name_nor_id() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, c] = &r.tasks;
    let d = r.add_task("丁", "2026-01-08").await;
    // 环体 甲 → 丁 → 乙 → 丙（丁以甲为前置、乙以丁、丙以乙），只差 丙 → 甲
    assert_eq!(r.set_pre(&d, &[a]).await.0, OK);
    assert_eq!(r.set_pre(b, &[&d]).await.0, OK);
    assert_eq!(r.set_pre(c, &[b]).await.0, OK);
    let Some((scoped, _)) = server_scoped(r.hide("丁")).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, e) = call(
        &scoped,
        "PATCH",
        &r.path(&format!("/records/{a}")),
        Some(json!({ "data": { &r.pre: [c] } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "DEPENDENCY_CYCLE"), "{e}");
    let msg = e["error"]["message"].as_str().unwrap();
    assert!(!msg.contains('丁'), "被藏记录的名字不进消息：{msg}");
    assert!(msg.contains("（无权查看的记录）"), "{msg}");
    let records: Vec<&str> = e["error"]["details"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for shown in [a, b, c] {
        assert!(records.contains(&shown.as_str()), "可见段保留：{records:?}");
    }
    assert!(
        !e.to_string().contains(&d) && !e.to_string().contains('丁'),
        "整个错误体不含丁：{e}"
    );
    // 甲的前置没动（被拒的写入一行都不留）
    let (st, rec) = call(&scoped, "GET", &r.path(&format!("/records/{a}")), None).await;
    assert_eq!(st, OK);
    assert!(
        rec["data"][&r.pre].is_null() || rec["data"][&r.pre] == json!([]),
        "{}",
        rec
    );

    // 同一个身份：整表依赖里以丁为端的线整条不给
    let (st, dep) = call(
        &scoped,
        "POST",
        &r.path(&format!("/views/{}/dependencies", r.view)),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, OK, "{dep}");
    let lines: Vec<(String, String)> = dep["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["fromRecordId"].as_str().unwrap().to_string(),
                x["toRecordId"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(lines, vec![(b.clone(), c.clone())], "{dep}");
    assert!(!dep.to_string().contains(&d), "丁的 ID 一个都不出现：{dep}");
    // events 同样
    let (st, ev) = call(
        &scoped,
        "POST",
        &r.path(&format!("/views/{}/events", r.view)),
        Some(json!({ "from": "2026-01-01", "to": "2026-01-31" })),
    )
    .await;
    assert_eq!(st, OK);
    assert_eq!(ev["dependencies"].as_array().unwrap().len(), 1, "{ev}");
    assert!(
        !ev.to_string().contains(&d) && !ev.to_string().contains('丁'),
        "{ev}"
    );
    // 不带身份的拥有者：照常点名丁
    let (st, e) = call(
        &r.app,
        "PATCH",
        &r.path(&format!("/records/{a}")),
        Some(json!({ "data": { &r.pre: [c] } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "DEPENDENCY_CYCLE"), "{e}");
    assert!(
        e["error"]["message"].as_str().unwrap().contains('丁'),
        "{e}"
    );
}

/// review-v2 MINOR-4：前置字段对某身份只读 → 边属性的 PUT / DELETE 都是 404（与隐藏一致）；
/// 改前置列表本身是 403；线在 events 里照常可见（只读 ≠ 隐藏）。顺带 LOW-8：属性行记下是谁写的。
#[tokio::test]
async fn read_only_predecessor_field_cannot_edit_edges_and_edges_record_author() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let [a, b, _c] = &r.tasks;
    assert_eq!(r.set_pre(b, &[a]).await.0, OK);
    let read_only = |base: String, field: String| {
        Arc::new(move |key: &ScopeKey| {
            if key.base_id != base.parse::<Uuid>().unwrap() {
                return Scope::all();
            }
            Scope {
                read_only: [field.parse::<Uuid>().unwrap()].into_iter().collect(),
                ..Scope::all()
            }
        }) as Policy
    };
    let Some((ro, pools)) = server_scoped(read_only(r.base.clone(), r.pre.clone())).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let edge = r.path(&format!("/views/{}/dependencies/{a}/{b}", r.view));
    let (st, e) = call(&ro, "PUT", &edge, Some(json!({ "kind": "SS" }))).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    let (st, e) = call(&ro, "DELETE", &edge, None).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    let (st, e) = call(
        &ro,
        "PATCH",
        &r.path(&format!("/records/{b}")),
        Some(json!({ "data": { &r.pre: [] } })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    let (st, ev) = call(
        &ro,
        "POST",
        &r.path(&format!("/views/{}/events", r.view)),
        Some(json!({ "from": "2026-01-01", "to": "2026-01-31" })),
    )
    .await;
    assert_eq!(st, OK, "{ev}");
    assert_eq!(
        ev["dependencies"].as_array().unwrap().len(),
        1,
        "只读身份看得见线"
    );

    // 拥有者改边属性：属性行记下是谁写的（created_by），不会被后来的 COALESCE 抹掉
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "lagDays": 1 }))).await;
    assert_eq!(st, OK, "{e}");
    let (_, rec) = call(&r.app, "GET", &r.path(&format!("/records/{b}")), None).await;
    let by: String = sqlx::query_scalar(
        "SELECT created_by::text FROM mt_data.dependency_edge WHERE from_record_id = $1 AND to_record_id = $2",
    )
    .bind(a.parse::<Uuid>().unwrap())
    .bind(b.parse::<Uuid>().unwrap())
    .fetch_one(&pools.data)
    .await
    .unwrap();
    assert_eq!(
        by,
        rec["createdBy"].as_str().unwrap(),
        "created_by 是改边的用户"
    );
    let (st, e) = call(&r.app, "PUT", &edge, Some(json!({ "lagDays": 2 }))).await;
    assert_eq!(st, OK, "{e}");
    let by2: String = sqlx::query_scalar(
        "SELECT created_by::text FROM mt_data.dependency_edge WHERE from_record_id = $1 AND to_record_id = $2",
    )
    .bind(a.parse::<Uuid>().unwrap())
    .bind(b.parse::<Uuid>().unwrap())
    .fetch_one(&pools.data)
    .await
    .unwrap();
    assert_eq!(by2, by, "已有属性行保留最初的创建者");
}
