//! M4-C 权限钩子（合同 docs/API-M4.md §3；§3.1 第 1 条契约测试「恒假」）。
//!
//! 策略 [mt_core::scope::Policy] 是纯函数：这里用三种策略把同一份数据看三遍 ——
//! 一行都不给看、藏字段 + 只读字段、只看部分行。读写接口都走带范围的入口，漏掉哪个这里会红。

mod common;

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use common::{call, code, server, server_scoped};
use mt_core::{Scope, ScopeKey, query::FilterGroup, scope::Policy};
use serde_json::{Value, json};
use uuid::Uuid;

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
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

fn choice_id(table: &Value, field: &str, name: &str) -> String {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == field)
        .unwrap()["options"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("没有选项 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 一份样本：任务表（标题 / 状态 / 金额 / 截止日）四条记录，网格 + 看板 + 日历，
/// 仪表盘两个组件（金额合计、按状态数标题），一个没绑定的按钮字段。
struct Fix {
    base: String,
    table: String,
    title: String,
    status: String,
    amount: String,
    todo: String,
    grid: String,
    kanban: String,
    cal: String,
    dash: String,
    w_metric: String,
    w_bar: String,
    btn: String,
    /// 甲、乙、丙、丁
    rids: [String; 4],
}

async fn fixture(app: &axum::Router) -> Fix {
    let (_, b) = call(
        app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("M4C {}", &Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    let base = id(&b);
    let (st, t) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "任务",
            "primaryFieldName": "标题",
            "fields": [
                { "name": "状态", "type": "singleSelect", "options": { "choices": [
                    { "name": "待办" }, { "name": "进行中" }, { "name": "完成" } ] } },
                { "name": "金额", "type": "number" },
                { "name": "截止日", "type": "date" }
            ]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{t}");
    let table = id(&t);
    let (title, status, amount, due) = (
        field_id(&t, "标题"),
        field_id(&t, "状态"),
        field_id(&t, "金额"),
        field_id(&t, "截止日"),
    );
    let (todo, doing, done) = (
        choice_id(&t, "状态", "待办"),
        choice_id(&t, "状态", "进行中"),
        choice_id(&t, "状态", "完成"),
    );
    let rows: Vec<Value> = [
        ("甲", &todo, 10, "2026-11-05"),
        ("乙", &doing, 20, "2026-12-01"),
        ("丙", &todo, 30, "2026-12-15"),
        ("丁", &done, 5, "2027-02-05"),
    ]
    .into_iter()
    .map(|(name, s, a, d)| {
        json!({ "data": {
            title.clone(): name, status.clone(): s, amount.clone(): a, due.clone(): d } })
    })
    .collect();
    let (st, bulk) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/records/bulk"),
        Some(json!({ "inserts": rows })),
    )
    .await;
    assert_eq!(st, OK, "{bulk}");
    let inserted = bulk["inserted"].as_array().unwrap();
    let rids = std::array::from_fn(|i| id(&inserted[i]));

    let (_, grid) = call(
        app,
        "GET",
        &format!("/api/v1/views/{}", id(&t["views"][0])),
        None,
    )
    .await;
    let (_, kanban) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/views"),
        Some(json!({ "type": "kanban", "name": "看板" })),
    )
    .await;
    let (_, cal) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/views"),
        Some(json!({ "type": "calendar", "name": "日历" })),
    )
    .await;

    let (_, d) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/dashboards"),
        Some(json!({ "name": "看板" })),
    )
    .await;
    let dash = id(&d);
    let (st, w1) = call(
        app,
        "POST",
        &format!("/api/v1/dashboards/{dash}/widgets"),
        Some(json!({ "type": "metric", "title": "总额", "source": {
            "tableId": table, "aggregate": { "fieldId": amount, "fn": "sum" } } })),
    )
    .await;
    assert_eq!(st, CREATED, "{w1}");
    let (st, w2) = call(
        app,
        "POST",
        &format!("/api/v1/dashboards/{dash}/widgets"),
        Some(json!({ "type": "bar", "source": {
            "tableId": table, "groupBy": { "fieldId": status }, "aggregate": { "fieldId": title, "fn": "count" } } })),
    )
    .await;
    assert_eq!(st, CREATED, "{w2}");
    let (st, btn) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/fields"),
        Some(json!({ "name": "完成", "type": "button", "options": { "label": "完成", "color": "green" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{btn}");

    Fix {
        base,
        table,
        title,
        status,
        amount,
        todo,
        grid: id(&grid),
        kanban: id(&kanban),
        cal: id(&cal),
        dash,
        w_metric: id(&w1),
        w_bar: id(&w2),
        btn: id(&btn),
        rids,
    }
}

/// 测试用的策略：只对样本所在的 Base 生效（库里还有别的测试留下的数据，照常全开）。
#[derive(Clone, Default)]
struct Plan {
    base: Option<Uuid>,
    deny: bool,
    hidden: Vec<String>,
    read_only: Vec<String>,
    row_filter: Option<Value>,
}

fn policy(plan: Arc<Mutex<Plan>>) -> Policy {
    Arc::new(move |key: &ScopeKey| {
        let p = plan.lock().unwrap().clone();
        if p.base != Some(key.base_id) {
            return Scope::all();
        }
        if p.deny {
            return Scope::nothing();
        }
        let ids = |v: &[String]| v.iter().filter_map(|s| s.parse().ok()).collect();
        Scope {
            hidden: ids(&p.hidden),
            read_only: ids(&p.read_only),
            row_filter: p
                .row_filter
                .as_ref()
                .map(|v| serde_json::from_value::<FilterGroup>(v.clone()).unwrap()),
            ..Scope::all()
        }
    })
}

fn titles(page: &Value, title: &str) -> Vec<String> {
    page["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["data"][title].as_str().unwrap_or("").to_string())
        .collect()
}

async fn drop_base(app: &axum::Router, f: &Fix) {
    let (st, _) = call(app, "DELETE", &format!("/api/v1/bases/{}", f.base), None).await;
    assert_eq!(st, NO_CONTENT, "清理样本");
}

/// §3.1 第 1 条：策略换成「一行都看不见」，每个读接口都得是空的或 404，按 id 的写也得 404。
#[tokio::test]
async fn deny_all_blanks_every_read() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let f = fixture(&app).await;
    let plan = Arc::new(Mutex::new(Plan {
        base: Some(f.base.parse().unwrap()),
        deny: true,
        ..Plan::default()
    }));
    let Some((scoped, _)) = server_scoped(policy(plan)).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };

    // 结构照常看得见（权限只管数据，不管表和字段的存在）
    let (st, list) = call(
        &scoped,
        "GET",
        &format!("/api/v1/bases/{}/tables", f.base),
        None,
    )
    .await;
    assert_eq!(st, OK, "{list}");
    assert_eq!(list["items"][0]["fields"].as_array().unwrap().len(), 5);
    let (st, t) = call(&scoped, "GET", &format!("/api/v1/tables/{}", f.table), None).await;
    assert_eq!(st, OK, "{t}");
    assert_eq!(t["fields"].as_array().unwrap().len(), 5, "{t}");

    // 记录：三条查询入口都是空的
    for (method, path) in [
        ("POST", format!("/api/v1/views/{}/records/search", f.grid)),
        ("GET", format!("/api/v1/views/{}/records", f.grid)),
        ("POST", format!("/api/v1/tables/{}/records/search", f.table)),
    ] {
        let (st, page) = call(
            &scoped,
            method,
            &path,
            if method == "POST" {
                Some(json!({}))
            } else {
                None
            },
        )
        .await;
        assert_eq!(st, OK, "{method} {path}: {page}");
        assert!(
            page["records"].as_array().unwrap().is_empty(),
            "{method} {path}: {page}"
        );
    }
    let (st, r) = call(
        &scoped,
        "GET",
        &format!("/api/v1/records/{}", f.rids[0]),
        None,
    )
    .await;
    assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");

    // 汇总、看板、事件：空的（分组键照常给）
    let (st, s) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/stats", f.grid),
        Some(
            json!({ "groupBy": [f.status], "aggregates": [{ "fieldId": f.title, "fn": "count" }] }),
        ),
    )
    .await;
    assert_eq!(st, OK, "{s}");
    let total: i64 = s["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["count"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(total, 0, "{s}");
    let (_, kb) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/kanban", f.kanban),
        Some(json!({})),
    )
    .await;
    assert!(
        kb["stacks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["records"].as_array().unwrap().is_empty()),
        "{kb}"
    );
    let (_, ev) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/events", f.cal),
        Some(json!({ "from": "2026-01-01", "to": "2027-12-31" })),
    )
    .await;
    assert!(ev["events"].as_array().unwrap().is_empty(), "{ev}");

    // 仪表盘：按 Base 判定，一样什么都取不到
    let (st, d) = call(
        &scoped,
        "GET",
        &format!("/api/v1/dashboards/{}/data", f.dash),
        None,
    )
    .await;
    assert_eq!(st, OK, "{d}");
    let ws = d["widgets"].as_array().unwrap();
    let metric = ws.iter().find(|w| w["id"] == f.w_metric).unwrap();
    assert!(
        metric["data"]["value"].is_null() || metric["data"]["value"] == json!(0),
        "{metric}"
    );

    // 历史、事件流：看不见的记录，历史和不存在的记录一样是空列表
    let (st, h) = call(
        &scoped,
        "GET",
        &format!("/api/v1/records/{}/history", f.rids[0]),
        None,
    )
    .await;
    assert_eq!(st, OK, "{h}");
    assert!(h["revisions"].as_array().unwrap().is_empty(), "{h}");
    let (st, e) = call(
        &scoped,
        "GET",
        &format!("/api/v1/tables/{}/events", f.table),
        None,
    )
    .await;
    assert_eq!(st, OK, "{e}");
    assert!(e["events"].as_array().unwrap().is_empty(), "{e}");

    // 按 id 的写：改、删、点按钮都是 404（不泄露这条记录在不在）
    let (st, r) = call(
        &scoped,
        "PATCH",
        &format!("/api/v1/records/{}", f.rids[0]),
        Some(json!({ "data": { f.title.clone(): "改不动" } })),
    )
    .await;
    assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");
    let (st, r) = call(
        &scoped,
        "DELETE",
        &format!("/api/v1/records/{}", f.rids[0]),
        None,
    )
    .await;
    assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");
    let (st, r) = call(
        &scoped,
        "POST",
        &format!("/api/v1/records/{}/buttons/{}/click", f.rids[0], f.btn),
        None,
    )
    .await;
    assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");

    // 新增也必须符合行条件，失败时整笔回滚
    let (st, r) = call(
        &scoped,
        "POST",
        &format!("/api/v1/tables/{}/records", f.table),
        Some(json!({ "data": { f.title.clone(): "看不见的人加的" } })),
    )
    .await;
    assert_eq!(st, FORBIDDEN, "{r}");

    // 数据一点没动：换回没有策略的应用再看
    let (_, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({})),
    )
    .await;
    assert_eq!(titles(&page, &f.title).len(), 4, "{page}");
    let (st, r) = call(&app, "GET", &format!("/api/v1/records/{}", f.rids[0]), None).await;
    assert_eq!(st, OK, "{r}");
    assert_eq!(r["data"][f.title.as_str()], "甲", "{r}");
    drop_base(&app, &f).await;
}

/// 藏掉金额、状态只读：看不见的字段 = 不存在；只读的字段读得到、改不了。
#[tokio::test]
async fn hidden_and_read_only_fields() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let f = fixture(&app).await;
    let plan = Arc::new(Mutex::new(Plan {
        base: Some(f.base.parse().unwrap()),
        hidden: vec![f.amount.clone()],
        read_only: vec![f.status.clone()],
        ..Plan::default()
    }));
    let Some((scoped, _)) = server_scoped(policy(plan)).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let names = |t: &Value| {
        t["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };

    // 表列表、表详情里都没有金额
    let (_, list) = call(
        &scoped,
        "GET",
        &format!("/api/v1/bases/{}/tables", f.base),
        None,
    )
    .await;
    assert!(
        !names(&list["items"][0]).contains(&"金额".to_string()),
        "{list}"
    );
    let (_, t) = call(&scoped, "GET", &format!("/api/v1/tables/{}", f.table), None).await;
    assert_eq!(names(&t), vec!["标题", "状态", "截止日", "完成"], "{t}");

    // 记录里抹掉金额，状态还在
    let (_, page) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        titles(&page, &f.title),
        vec!["甲", "乙", "丙", "丁"],
        "{page}"
    );
    for r in page["records"].as_array().unwrap() {
        assert!(r["data"][f.amount.as_str()].is_null(), "{r}");
        assert!(r["data"][f.status.as_str()].is_string(), "{r}");
    }
    let (_, r) = call(
        &scoped,
        "GET",
        &format!("/api/v1/records/{}", f.rids[0]),
        None,
    )
    .await;
    assert!(r["data"][f.amount.as_str()].is_null(), "{r}");
    let (st, h) = call(
        &scoped,
        "GET",
        &format!("/api/v1/records/{}/history", f.rids[0]),
        None,
    )
    .await;
    assert_eq!(st, OK, "{h}");
    let (_, kb) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/kanban", f.kanban),
        Some(json!({})),
    )
    .await;
    for s in kb["stacks"].as_array().unwrap() {
        for r in s["records"].as_array().unwrap() {
            assert!(r["data"][f.amount.as_str()].is_null(), "{r}");
        }
    }

    // 按看不见的字段筛选、排序、分组：和字段不存在一个待遇
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({ "filter": { "conj": "and", "children": [
            { "fieldId": f.amount, "op": "gt", "value": 6 } ] } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "FILTER_FIELD_UNKNOWN"), "{e}");
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({ "sort": [{ "fieldId": f.amount, "direction": "asc" }] })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "SORT_FIELD_UNKNOWN"), "{e}");
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/stats", f.grid),
        Some(json!({ "groupBy": [f.amount] })),
    )
    .await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("groupBy.fieldId")),
        "{e}"
    );

    // 写：带不可见字段 / 改只读字段都是 403，指出是哪个字段
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/tables/{}/records", f.table),
        Some(json!({ "data": { f.title.clone(): "新的", f.amount.clone(): 1 } })),
    )
    .await;
    assert_eq!(st, FORBIDDEN, "{e}");
    assert_eq!(code(&e), "FORBIDDEN", "{e}");
    assert_eq!(
        e["error"]["details"]["field"],
        format!("data.{}", f.amount),
        "{e}"
    );
    let (st, e) = call(
        &scoped,
        "PATCH",
        &format!("/api/v1/records/{}", f.rids[0]),
        Some(json!({ "data": { f.status.clone(): f.todo } })),
    )
    .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
    assert_eq!(
        e["error"]["details"]["field"],
        format!("data.{}", f.status),
        "{e}"
    );
    // 批量：错误标到具体那条
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/tables/{}/records/bulk", f.table),
        Some(json!({ "inserts": [
            { "data": { f.title.clone(): "批量一" } },
            { "data": { f.title.clone(): "批量二", f.amount.clone(): 5 } } ] })),
    )
    .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
    assert_eq!(
        e["error"]["details"]["field"],
        format!("inserts[1].data.{}", f.amount),
        "{e}"
    );
    // 没碰不可见 / 只读字段的写照常：新增、改标题；回给调用方的记录也不带金额
    let (st, r) = call(
        &scoped,
        "POST",
        &format!("/api/v1/tables/{}/records", f.table),
        Some(json!({ "data": { f.title.clone(): "加一条" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{r}");
    assert!(r["data"][f.amount.as_str()].is_null(), "{r}");
    assert!(
        r["data"][f.status.as_str()].is_null(),
        "没写的只读字段是空的：{r}"
    );
    let (st, r) = call(
        &scoped,
        "PATCH",
        &format!("/api/v1/records/{}", f.rids[1]),
        Some(json!({ "data": { f.title.clone(): "乙改" } })),
    )
    .await;
    assert_eq!(st, OK, "{r}");
    // 看不见的字段没被写坏：用普通应用核对库里的值
    let (_, r) = call(&app, "GET", &format!("/api/v1/records/{}", f.rids[1]), None).await;
    assert_eq!(r["data"][f.amount.as_str()], 20, "{r}");

    // 看得见的按钮：记录可见，往下走，得到的是「没绑定自动化」
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/records/{}/buttons/{}/click", f.rids[0], f.btn),
        None,
    )
    .await;
    assert_eq!((st.as_u16(), code(&e)), (409, "BUTTON_UNBOUND"), "{e}");

    // 仪表盘：引用金额的组件报错，另一个照常
    let (st, d) = call(
        &scoped,
        "GET",
        &format!("/api/v1/dashboards/{}/data", f.dash),
        None,
    )
    .await;
    assert_eq!(st, OK, "{d}");
    let ws = d["widgets"].as_array().unwrap();
    let metric = ws.iter().find(|w| w["id"] == f.w_metric).unwrap();
    let bar = ws.iter().find(|w| w["id"] == f.w_bar).unwrap();
    assert!(!metric["error"].is_null(), "{metric}");
    assert!(bar["error"].is_null(), "{bar}");
    let total: i64 = bar["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["count"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(total, 5, "{bar}");
    drop_base(&app, &f).await;
}

/// 行级条件（标题 = 甲）：列表只剩甲；别人的记录取、改、删、历史都是 404；事件流也只剩甲的。
#[tokio::test]
async fn row_filter_hides_other_rows() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let f = fixture(&app).await;
    // 先让历史落表（worker 的活儿，测试里手动跑一次）
    let plan = Arc::new(Mutex::new(Plan {
        base: Some(f.base.parse().unwrap()),
        row_filter: Some(json!({ "conj": "and", "children": [
            { "fieldId": f.title, "op": "eq", "value": "甲" } ] })),
        ..Plan::default()
    }));
    let Some((scoped, pools)) = server_scoped(policy(plan)).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap();

    let (_, page) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({})),
    )
    .await;
    assert_eq!(titles(&page, &f.title), vec!["甲"], "{page}");
    // 用户自己的筛选和行级条件是 AND
    let (_, page) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({ "filter": { "conj": "and", "children": [
            { "fieldId": f.title, "op": "eq", "value": "乙" } ] } })),
    )
    .await;
    assert!(page["records"].as_array().unwrap().is_empty(), "{page}");
    let (_, s) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/stats", f.grid),
        Some(json!({ "aggregates": [{ "fieldId": f.title, "fn": "count" }] })),
    )
    .await;
    let total: i64 = s["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["count"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(total, 1, "{s}");

    for rid in &f.rids[1..] {
        let (st, r) = call(&scoped, "GET", &format!("/api/v1/records/{rid}"), None).await;
        assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");
        let (st, r) = call(
            &scoped,
            "PATCH",
            &format!("/api/v1/records/{rid}"),
            Some(json!({ "data": { f.title.clone(): "改不动" } })),
        )
        .await;
        assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");
        let (st, r) = call(&scoped, "DELETE", &format!("/api/v1/records/{rid}"), None).await;
        assert_eq!((st, code(&r)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{r}");
        let (st, h) = call(
            &scoped,
            "GET",
            &format!("/api/v1/records/{rid}/history"),
            None,
        )
        .await;
        assert_eq!(st, OK, "{h}");
        assert!(h["revisions"].as_array().unwrap().is_empty(), "{h}");
    }
    let (st, h) = call(
        &scoped,
        "GET",
        &format!("/api/v1/records/{}/history", f.rids[0]),
        None,
    )
    .await;
    assert_eq!(st, OK, "{h}");
    assert!(!h["revisions"].as_array().unwrap().is_empty(), "{h}");

    // 事件流：只留看得见的那条记录的事件
    let (st, e) = call(
        &scoped,
        "GET",
        &format!("/api/v1/tables/{}/events", f.table),
        None,
    )
    .await;
    assert_eq!(st, OK, "{e}");
    let events = e["events"].as_array().unwrap();
    assert!(!events.is_empty(), "{e}");
    assert!(events.iter().all(|x| x["recordId"] == f.rids[0]), "{e}");

    // 修改后不满足条件，整笔回滚
    let (st, r) = call(
        &scoped,
        "PATCH",
        &format!("/api/v1/records/{}", f.rids[0]),
        Some(json!({ "data": { f.title.clone(): "甲改" } })),
    )
    .await;
    assert_eq!(st, FORBIDDEN, "{r}");
    let (_, page) = call(
        &scoped,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({})),
    )
    .await;
    assert_eq!(page["records"][0]["data"][&f.title], "甲", "{page}");
    // 批量里改别人的记录：标到具体那条
    let (st, e) = call(
        &scoped,
        "POST",
        &format!("/api/v1/tables/{}/records/bulk", f.table),
        Some(json!({ "updates": [
            { "id": f.rids[2], "data": { f.title.clone(): "丙改" } } ] })),
    )
    .await;
    assert_eq!(st, NOT_FOUND, "{e}");
    assert_eq!(e["error"]["details"]["field"], "updates[0].id", "{e}");

    // 数据都在：换回没有策略的应用
    let (_, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{}/records/search", f.grid),
        Some(json!({})),
    )
    .await;
    assert_eq!(titles(&page, &f.title).len(), 4, "{page}");
    drop_base(&app, &f).await;
}

#[tokio::test]
async fn link_name_templates_require_read_access_to_target() {
    let blocked = Arc::new(Mutex::new(None::<Uuid>));
    let policy_blocked = blocked.clone();
    let Some((app, _)) = common::server_scoped(Arc::new(move |key| {
        if key.table_id.is_some() && key.table_id == *policy_blocked.lock().unwrap() {
            Scope::nothing()
        } else {
            Scope::all()
        }
    }))
    .await
    else {
        return;
    };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("模板 {}", Uuid::now_v7()) })),
    )
    .await;
    let base = id(&base);
    let (_, target) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({ "name": "客户", "fields": [] })),
    )
    .await;
    let target = id(&target);
    let (_, source) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({ "name": "订单", "fields": [] })),
    )
    .await;
    let source = id(&source);
    let (st, link) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{source}/fields"),
        Some(json!({ "name": "客户", "type": "link", "options": { "tableId": target } })),
    )
    .await;
    assert_eq!(st, CREATED, "{link}");
    let template = format!("客户 {{{{{}}}}}", id(&link));
    let path = format!("/api/v1/tables/{source}/webhooks");
    let body =
        json!({ "name": "通知", "url": "https://example.com/hook", "bodyTemplate": template });
    let (st, hook) = call(&app, "POST", &path, Some(body.clone())).await;
    assert_eq!(st, CREATED, "{hook}");
    *blocked.lock().unwrap() = Some(target.parse().unwrap());
    let (st, _) = call(&app, "POST", &path, Some(body)).await;
    assert_eq!(st, FORBIDDEN);
    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/webhooks/{}", id(&hook)),
        Some(json!({ "bodyTemplate": template })),
    )
    .await;
    assert_eq!(st, FORBIDDEN);
    let (st, _) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/automations"),
        Some(json!({
            "tableId": source, "name": "客户通知", "trigger": { "type": "record_created" },
            "steps": [{ "key": "n", "type": "send_notification", "config": {
                "to": { "kind": "base" }, "title": template
            }}]
        })),
    )
    .await;
    assert_eq!(st, FORBIDDEN);
}
