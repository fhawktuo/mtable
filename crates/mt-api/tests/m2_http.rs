//! M2 合同（docs/API-M2.md）走一遍真实 HTTP：
//! 建视图 → 分组 / 汇总 → 看板 → 日历 → 表单分享与公开提交 → 仪表盘。
//! 连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use axum::http::StatusCode;
use common::{call, code, enc, server};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const UNPROCESSABLE_ENTITY: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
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

#[tokio::test]
async fn m2_contract_over_http() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };

    // ───────────── 样本：任务表 + 四条记录 ─────────────
    let (_, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("M2 {}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
    )
    .await;
    let bid = id(&b);
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/tables"),
        Some(json!({
            "name": "任务",
            "primaryFieldName": "标题",
            "fields": [
                { "name": "状态", "type": "singleSelect", "options": { "choices": [
                    { "name": "待办" }, { "name": "进行中" }, { "name": "完成" } ] } },
                { "name": "金额", "type": "number" },
                { "name": "截止日", "type": "date", "isRequired": true },
                { "name": "标签", "type": "multiSelect", "options": { "choices": [
                    { "name": "急" }, { "name": "重要" } ] } }
            ]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{t}");
    let tid = id(&t);
    let (title, status, amount, due, tags) = (
        field_id(&t, "标题"),
        field_id(&t, "状态"),
        field_id(&t, "金额"),
        field_id(&t, "截止日"),
        field_id(&t, "标签"),
    );
    let (todo, doing, done) = (
        choice_id(&t, "状态", "待办"),
        choice_id(&t, "状态", "进行中"),
        choice_id(&t, "状态", "完成"),
    );
    let (ji, zhong) = (choice_id(&t, "标签", "急"), choice_id(&t, "标签", "重要"));
    let rows: Vec<Value> = [
        ("甲", &todo, 10, "2026-11-05", json!([ji.as_str(), zhong.as_str()])),
        ("乙", &doing, 20, "2026-12-01", json!([ji.as_str()])),
        ("丙", &todo, 30, "2026-12-15", Value::Null),
        ("丁", &done, 5, "2027-02-05", json!([zhong.as_str()])),
    ]
    .into_iter()
    .map(|(name, s, a, d, g)| {
        json!({ "data": {
            title.clone(): name, status.clone(): s, amount.clone(): a, due.clone(): d, tags.clone(): g } })
    })
    .collect();
    let (st, bulk) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/records/bulk"),
        Some(json!({ "inserts": rows })),
    )
    .await;
    assert_eq!(st, OK, "{bulk}");
    assert_eq!(bulk["inserted"].as_array().unwrap().len(), 4);

    // 公开表单可配置关联字段，并只暴露目标记录的主字段候选。
    let (st, target_table) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/tables"),
        Some(json!({ "name": "关联目标", "primaryFieldName": "名称" })),
    )
    .await;
    assert_eq!(st, CREATED, "{target_table}");
    let target_table_id = id(&target_table);
    let target_primary = field_id(&target_table, "名称");
    let (st, target_record) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{target_table_id}/records"),
        Some(json!({ "data": { target_primary.clone(): "示例项目" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{target_record}");
    let target_record_id = id(&target_record);
    let (st, link_field) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/fields"),
        Some(json!({
            "name": "关联项目", "type": "link",
            "options": { "tableId": target_table_id, "bidirectional": false }
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{link_field}");
    let link_field_id = id(&link_field);

    // ───────────── 视图 ─────────────
    // 不认识的类型在解析请求体时就是 400
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "gallery" })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");

    let (_, grid) = call(
        &app,
        "GET",
        &format!("/api/v1/views/{}", id(&t["views"][0])),
        None,
    )
    .await;
    assert_eq!(grid["type"], "grid");
    let grid_id = id(&grid);

    let (st, kanban) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "kanban", "name": "看板" })),
    )
    .await;
    assert_eq!(st, CREATED, "{kanban}");
    assert_eq!(
        kanban["config"]["groupFieldId"], status,
        "看板默认按第一个单选分组"
    );
    // 网格才有的键对看板没有意义：要么没有，要么是空的
    assert!(
        kanban["config"]["fieldOrder"]
            .as_array()
            .is_none_or(|a| a.is_empty()),
        "{}",
        kanban["config"]
    );
    let kanban_id = id(&kanban);

    let (st, cal) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "calendar", "name": "日历" })),
    )
    .await;
    assert_eq!(st, CREATED, "{cal}");
    assert_eq!(cal["config"]["startFieldId"], due);
    let cal_id = id(&cal);

    let (st, form) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/views"),
        Some(json!({ "type": "form", "name": "报名" })),
    )
    .await;
    assert_eq!(st, CREATED, "{form}");
    let form_id = id(&form);
    assert_eq!(form["config"]["form"]["title"], "报名");
    assert_eq!(
        form["config"]["form"]["fields"].as_array().unwrap().len(),
        6,
        "四个自定义字段 + 标题 + 关联字段"
    );

    // 排序：给全部视图
    let order = json!([form_id, kanban_id, cal_id, grid_id]);
    let (st, r) = call(
        &app,
        "PUT",
        &format!("/api/v1/tables/{tid}/views/order"),
        Some(json!({ "viewIds": order })),
    )
    .await;
    assert_eq!(st, OK, "{r}");
    let got: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        got,
        vec![
            form_id.as_str(),
            kanban_id.as_str(),
            cal_id.as_str(),
            grid_id.as_str()
        ]
    );
    let (st, e) = call(
        &app,
        "PUT",
        &format!("/api/v1/tables/{tid}/views/order"),
        Some(json!({ "viewIds": [form_id] })),
    )
    .await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("viewIds")),
        "{e}"
    );

    // 改配置：只动传的键；塞错键指出是哪个
    let (st, v) = call(
        &app,
        "PATCH",
        &format!("/api/v1/views/{kanban_id}"),
        Some(json!({ "config": { "stackFieldId": amount, "stackFn": "sum" } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["config"]["groupFieldId"], status);
    assert_eq!(v["config"]["stackFn"], "sum");
    let (st, e) = call(
        &app,
        "PATCH",
        &format!("/api/v1/views/{kanban_id}"),
        Some(json!({ "config": { "rowHeight": 56 } })),
    )
    .await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("config.rowHeight")),
        "{e}"
    );

    // ───────────── 看板 ─────────────
    let (st, kb) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{kanban_id}/kanban"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, OK, "{kb}");
    let stacks = kb["stacks"].as_array().unwrap();
    let shape: Vec<(&str, i64, usize)> = stacks
        .iter()
        .map(|s| {
            (
                s["label"].as_str().unwrap_or(""),
                s["count"].as_i64().unwrap(),
                s["records"].as_array().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![("待办", 2, 2), ("进行中", 1, 1), ("完成", 1, 1)]
    );
    assert_eq!(stacks[0]["values"]["0"], 40.0, "列底求和");
    assert!(
        stacks[0]["color"].is_null(),
        "建选项时没给颜色就是 null，界面按默认灰画"
    );
    assert!(
        stacks.iter().all(|s| s["filter"].is_object()),
        "每列带下钻筛选"
    );
    // 每列条数
    let (_, kb) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{kanban_id}/kanban"),
        Some(json!({ "limit": 1 })),
    )
    .await;
    assert_eq!(kb["stacks"][0]["records"].as_array().unwrap().len(), 1);
    assert!(kb["stacks"][0]["nextCursor"].is_string());
    assert!(kb["stacks"][1]["nextCursor"].is_null());

    // ───────────── 日历 ─────────────
    let (st, ev) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{cal_id}/events"),
        Some(json!({ "from": "2026-11-01", "to": "2026-12-31" })),
    )
    .await;
    assert_eq!(st, OK, "{ev}");
    assert_eq!(ev["truncated"], false);
    let shape: Vec<(&str, &str, bool)> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["title"].as_str().unwrap(),
                e["start"].as_str().unwrap(),
                e["allDay"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            ("甲", "2026-11-05", true),
            ("乙", "2026-12-01", true),
            ("丙", "2026-12-15", true)
        ]
    );
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{cal_id}/events"),
        Some(json!({ "from": "2026-01-01", "to": "2026-12-31" })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");

    // ───────────── 分组与汇总 ─────────────
    let (st, s) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/stats"),
        Some(json!({
            "groupBy": [status],
            "aggregates": [
                { "fieldId": title, "fn": "count" },
                { "fieldId": amount, "fn": "sum" }
            ]
        })),
    )
    .await;
    assert_eq!(st, OK, "{s}");
    let groups = s["groups"].as_array().unwrap();
    let brief: Vec<(&str, i64)> = groups
        .iter()
        .map(|g| (g["label"].as_str().unwrap(), g["count"].as_i64().unwrap()))
        .collect();
    assert_eq!(brief, vec![("待办", 2), ("进行中", 1), ("完成", 1)]);
    assert_eq!(groups[0]["key"], todo);
    assert_eq!(groups[0]["values"]["0"], 2);
    assert_eq!(groups[0]["values"]["1"], 40.0);
    assert_eq!(groups[0]["filter"]["op"], "eq");
    // 下钻：把组的筛选 AND 上去查
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/records/search"),
        Some(json!({ "filter": { "conj": "and", "children": [groups[0]["filter"].clone()] } })),
    )
    .await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["page"]["total"], 2);
    assert!(
        page.get("recordGroups").is_none(),
        "不分组没有 recordGroups"
    );
    // 两层分组 → 400
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/stats"),
        Some(json!({ "groupBy": [status, tags], "aggregates": [] })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");

    // 分组的记录列表：GET 带查询串，POST 带请求体
    let path = format!(
        "/api/v1/views/{grid_id}/records?groupBy={}&limit=2",
        enc(&json!(tags).to_string())
    );
    let (st, page) = call(&app, "GET", &path, None).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["page"]["total"], 4);
    let keys: Vec<&str> = page["recordGroups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert_eq!(keys, vec![ji.as_str(), ji.as_str()]);
    let (st, page2) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/records/search"),
        Some(json!({ "groupBy": tags, "limit": 2, "cursor": page["page"]["nextCursor"].clone() })),
    )
    .await;
    assert_eq!(st, OK, "{page2}");
    let keys: Vec<&str> = page2["recordGroups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        vec![zhong.as_str(), zhong.as_str()],
        "翻页后接着下一组"
    );
    assert_eq!(
        page2["records"][0]["id"], bulk["inserted"][0]["id"],
        "甲同时带两个标签，在两组各出现一次"
    );
    // 单选的空值组
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/records/search"),
        Some(json!({ "groupBy": status })),
    )
    .await;
    assert_eq!(st, OK, "{page}");
    let keys: Vec<&str> = page["recordGroups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        keys,
        vec![todo.as_str(), todo.as_str(), doing.as_str(), done.as_str()]
    );
    // 前端（网格视图）把分组写成数组：[{ fieldId }] 与单个对象等价，[] 等于不分组
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/records/search"),
        Some(json!({ "groupBy": [{ "fieldId": status }] })),
    )
    .await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(
        page["recordGroups"].as_array().map(Vec::len),
        Some(4),
        "数组写法也要分组：{page}"
    );
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/records/search"),
        Some(json!({ "groupBy": [], "limit": 1 })),
    )
    .await;
    assert_eq!(st, OK, "{page}");
    assert!(
        page.get("recordGroups").is_none(),
        "空数组等于不分组：{page}"
    );
    // 两层分组 → 记录查询侧也拒绝
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/records/search"),
        Some(json!({ "groupBy": [{ "fieldId": status }, { "fieldId": tags }] })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");

    // ───────────── 表单分享与公开提交 ─────────────
    let (_, v) = call(&app, "GET", &format!("/api/v1/views/{form_id}"), None).await;
    assert!(v.get("shareToken").is_none(), "没分享过就没有这个键：{v}");
    let (st, grid_view) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid_id}/share"),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        (st, code(&grid_view)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "只有表单能分享"
    );

    let (st, s1) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{form_id}/share"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, CREATED, "{s1}");
    let token = s1["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 32);
    let (_, s2) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{form_id}/share"),
        Some(json!({})),
    )
    .await;
    assert_eq!(s2["token"], token, "重复分享拿同一个");
    let (_, v) = call(&app, "GET", &format!("/api/v1/views/{form_id}"), None).await;
    assert_eq!(v["shareToken"], token);

    let (st, public) = call(&app, "GET", &format!("/api/v1/public/forms/{token}"), None).await;
    assert_eq!(st, OK, "{public}");
    assert_eq!(public["title"], "报名");
    assert_eq!(public["closed"], false);
    assert_eq!(public["table"]["id"], tid);
    assert_eq!(public["table"]["name"], "任务");
    let first = &public["fields"].as_array().unwrap()[0];
    assert_eq!(first["fieldId"], title);
    assert_eq!(first["label"], "标题");
    assert_eq!(first["type"], "singleLineText");
    assert!(
        public["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["fieldId"] == due && f["required"] == true)
    );
    assert!(
        public["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["fieldId"] == link_field_id)
    );
    let (st, candidates) = call(
        &app,
        "GET",
        &format!("/api/v1/public/forms/{token}/link-candidates?fieldId={link_field_id}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{candidates}");
    assert_eq!(candidates["items"].as_array().unwrap().len(), 1);
    assert_eq!(candidates["items"][0]["id"], target_record_id);
    assert_eq!(candidates["items"][0]["primary"], "示例项目");

    // 必填没填 → 422
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": { title.clone(): "表单来的" } })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (UNPROCESSABLE_ENTITY, "REQUIRED_NULL_VALUES"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["fieldIds"], json!([due]), "{e}");
    // 单选给的值不是这个字段的选项 → 400，和登录后写入一个标准
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": { title.clone(): "x", due.clone(): "2026-12-30", status.clone(): "不是选项的值" } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    // 不认识的键被忽略；写进去的是表单列出的字段
    let (st, sub) = call(
        &app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": {
            title.clone(): "表单来的", due.clone(): "2026-12-30",
            link_field_id.clone(): [target_record_id.clone()],
            "00000000-0000-0000-0000-000000000000": "不认识的键" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{sub}");
    let rid = sub["recordId"].as_str().unwrap().to_string();
    let (_, rec) = call(&app, "GET", &format!("/api/v1/records/{rid}"), None).await;
    assert_eq!(rec["data"][title.as_str()], "表单来的");
    assert_eq!(rec["data"][due.as_str()], "2026-12-30");
    assert_eq!(
        rec["data"][link_field_id.as_str()],
        json!([target_record_id])
    );
    assert!(rec["data"][amount.as_str()].is_null());

    // 换链接：旧的立刻 404
    let (st, s3) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{form_id}/share/rotate"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, CREATED, "{s3}");
    let token2 = s3["token"].as_str().unwrap().to_string();
    assert_ne!(token2, token);
    let (st, _) = call(&app, "GET", &format!("/api/v1/public/forms/{token}"), None).await;
    assert_eq!(st, NOT_FOUND);
    let (st, _) = call(&app, "GET", &format!("/api/v1/public/forms/{token2}"), None).await;
    assert_eq!(st, OK);

    // 停收：照常能打开，但 closed = true，提交 403
    let (_, v) = call(&app, "GET", &format!("/api/v1/views/{form_id}"), None).await;
    let mut cfg = v["config"]["form"].clone();
    cfg["closed"] = json!(true);
    let (st, v) = call(
        &app,
        "PATCH",
        &format!("/api/v1/views/{form_id}"),
        Some(json!({ "config": { "form": cfg } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    let (_, public) = call(&app, "GET", &format!("/api/v1/public/forms/{token2}"), None).await;
    assert_eq!(public["closed"], true);
    let (st, e) = call(
        &app,
        "GET",
        &format!("/api/v1/public/forms/{token2}/link-candidates?fieldId={link_field_id}"),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORM_CLOSED"), "{e}");
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/public/forms/{token2}/submit"),
        Some(json!({ "data": { title.clone(): "x", due.clone(): "2026-12-30" } })),
    )
    .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORM_CLOSED"), "{e}");

    // 收回
    let (st, _) = call(
        &app,
        "DELETE",
        &format!("/api/v1/views/{form_id}/share"),
        None,
    )
    .await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(&app, "GET", &format!("/api/v1/public/forms/{token2}"), None).await;
    assert_eq!(st, NOT_FOUND);

    // ───────────── 最后一个视图删不掉 ─────────────
    for v in [&form_id, &kanban_id, &grid_id] {
        let (st, _) = call(&app, "DELETE", &format!("/api/v1/views/{v}"), None).await;
        assert_eq!(st, NO_CONTENT);
    }
    let (st, e) = call(&app, "DELETE", &format!("/api/v1/views/{cal_id}"), None).await;
    assert_eq!((st, code(&e)), (CONFLICT, "LAST_VIEW"), "{e}");
    // 表单视图删了，分享也跟着没了
    let (st, _) = call(&app, "GET", &format!("/api/v1/public/forms/{token2}"), None).await;
    assert_eq!(st, NOT_FOUND);

    // ───────────── 仪表盘 ─────────────
    let (_, b) = call(&app, "GET", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!(b["dashboards"].as_array().unwrap().len(), 0, "{b}");

    let (st, d) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/dashboards"),
        Some(json!({ "name": "看板" })),
    )
    .await;
    assert_eq!(st, CREATED, "{d}");
    let did = id(&d);
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/dashboards"),
        Some(json!({ "name": "看板" })),
    )
    .await;
    assert_eq!((st, code(&e)), (CONFLICT, "DUPLICATE_VALUE"), "{e}");

    let metric = json!({ "type": "metric", "title": "总支出", "source": { "tableId": tid, "aggregate": { "fieldId": amount, "fn": "sum" } } });
    let (st, w1) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(metric),
    )
    .await;
    assert_eq!(st, CREATED, "{w1}");
    assert_eq!(
        w1["layout"],
        json!({ "x": 0, "y": 0, "w": 6, "h": 8 }),
        "省略布局用默认值"
    );
    let bar = json!({ "type": "bar", "source": { "tableId": tid, "groupBy": { "fieldId": status }, "aggregate": { "fieldId": title, "fn": "count" } } });
    let (st, w2) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(bar),
    )
    .await;
    assert_eq!(st, CREATED, "{w2}");
    assert_eq!(w2["title"], "", "标题可省");
    let line = json!({ "type": "line", "title": "月度支出", "source": {
        "tableId": tid, "groupBy": { "fieldId": due, "granularity": "month" }, "aggregate": { "fieldId": amount, "fn": "sum" } } });
    let (st, w3) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(line),
    )
    .await;
    assert_eq!(st, CREATED, "{w3}");
    let (wid1, wid2, wid3) = (id(&w1), id(&w2), id(&w3));

    // 数据源缺东西 / 布局越界 → 400，指出是哪个键
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(json!({ "type": "metric", "source": { "tableId": tid } })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "source", "{e}");
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(json!({ "type": "text", "source": { "text": "hi" }, "layout": { "x": 8, "y": 0, "w": 6, "h": 8 } })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, json!("layout")),
        "{e}"
    );

    let (st, got) = call(&app, "GET", &format!("/api/v1/dashboards/{did}"), None).await;
    assert_eq!(st, OK, "{got}");
    assert_eq!(got["dashboard"]["name"], "看板");
    assert_eq!(got["widgets"].as_array().unwrap().len(), 3);

    // 布局：必须带全部组件
    let (st, r) = call(
        &app,
        "PUT",
        &format!("/api/v1/dashboards/{did}/layout"),
        Some(json!({ "layout": [
            { "id": wid1, "x": 0, "y": 0, "w": 12, "h": 4 },
            { "id": wid2, "x": 0, "y": 4, "w": 6, "h": 8 },
            { "id": wid3, "x": 6, "y": 4, "w": 6, "h": 8 } ] })),
    )
    .await;
    assert_eq!(st, OK, "{r}");
    assert_eq!(r["items"][0]["layout"]["w"], 12);
    let (st, e) = call(
        &app,
        "PUT",
        &format!("/api/v1/dashboards/{did}/layout"),
        Some(json!({ "layout": [{ "id": wid1, "x": 0, "y": 0, "w": 12, "h": 4 }] })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");

    // 改组件
    let (st, w) = call(
        &app,
        "PATCH",
        &format!("/api/v1/widgets/{wid2}"),
        Some(json!({ "title": "各状态任务" })),
    )
    .await;
    assert_eq!(st, OK, "{w}");
    assert_eq!(w["title"], "各状态任务");
    assert_eq!(w["source"]["aggregate"]["fn"], "count", "没传的不动");

    // 取数：一项出错不影响其它项
    let (_, other) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(
            json!({ "name": format!("别的 {}", &uuid::Uuid::now_v7().simple().to_string()[26..]) }),
        ),
    )
    .await;
    let (_, ot) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&other)),
        Some(json!({ "name": "别的表", "primaryFieldName": "标题" })),
    )
    .await;
    let stray = json!({ "type": "metric", "source": { "tableId": id(&ot), "aggregate": { "fieldId": field_id(&ot, "标题"), "fn": "count" } } });
    let (st, w4) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(stray),
    )
    .await;
    assert_eq!(st, CREATED, "{w4}");
    let wid4 = id(&w4);

    let (st, data) = call(&app, "GET", &format!("/api/v1/dashboards/{did}/data"), None).await;
    assert_eq!(st, OK, "{data}");
    let ws = data["widgets"].as_array().unwrap();
    let by_id = |i: &str| {
        ws.iter()
            .find(|w| w["id"] == i)
            .unwrap_or_else(|| panic!("没有组件 {i}"))
    };
    assert_eq!(by_id(&wid1)["data"]["value"], 65.0, "{}", by_id(&wid1));
    assert_eq!(by_id(&wid1)["error"], Value::Null, "成功的项没有 error");
    let pts = by_id(&wid2)["data"]["points"].as_array().unwrap();
    let shape: Vec<(&str, i64)> = pts[..3]
        .iter()
        .map(|p| (p["label"].as_str().unwrap(), p["count"].as_i64().unwrap()))
        .collect();
    assert_eq!(shape, vec![("待办", 2), ("进行中", 1), ("完成", 1)]);
    // 表单提交的那条没有状态：落在空值组，排最后
    assert_eq!(
        (
            pts.len(),
            pts[3]["key"].clone(),
            pts[3]["count"].clone(),
            pts[3]["agg"].clone()
        ),
        (4, Value::Null, json!(1), json!(1)),
        "{pts:?}",
        pts = pts
    );
    let pts = by_id(&wid3)["data"]["points"].as_array().unwrap();
    let keys: Vec<&str> = pts.iter().map(|p| p["key"].as_str().unwrap()).collect();
    assert_eq!(
        keys,
        vec!["2026-11", "2026-12", "2027-01", "2027-02"],
        "空桶补齐"
    );
    assert_eq!(pts[2]["agg"], 0);
    assert_eq!(
        by_id(&wid4)["error"]["code"],
        "VALIDATION_FAILED",
        "数据源必须是同一个 Base 的表"
    );
    assert!(by_id(&wid4).get("data").is_none());

    // 删组件、删仪表盘；Base 里的列表跟着变
    let (st, _) = call(&app, "DELETE", &format!("/api/v1/widgets/{wid4}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (_, b) = call(&app, "GET", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!(b["dashboards"].as_array().unwrap().len(), 1);
    let (st, _) = call(&app, "DELETE", &format!("/api/v1/dashboards/{did}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(&app, "GET", &format!("/api/v1/dashboards/{did}"), None).await;
    assert_eq!(st, NOT_FOUND);
    let (_, b) = call(&app, "GET", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!(b["dashboards"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn dashboard_filters_over_http() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let Some(app) = server().await else { return };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("筛选 {}", uuid::Uuid::now_v7())})),
    )
    .await;
    let (st, table) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/tables", id(&base)),
        Some(json!({
            "name":"订单","fields":[{"name":"日期","type":"date"},{"name":"金额","type":"number"}]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{table}");
    let tid = id(&table);
    let date = field_id(&table, "日期");
    let amount = field_id(&table, "金额");
    for (d, n) in [("2026-11-01", 10), ("2026-12-01", 20)] {
        let (st, row) = call(
            &app,
            "POST",
            &format!("/api/v1/tables/{tid}/records"),
            Some(json!({"data":{date.clone():d, amount.clone():n}})),
        )
        .await;
        assert_eq!(st, CREATED, "{row}");
    }
    let (_, dash) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{}/dashboards", id(&base)),
        Some(json!({"name":"筛选"})),
    )
    .await;
    let did = id(&dash);
    let (_, widget) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(json!({
            "type":"metric","source":{"tableId":tid,"aggregate":{"fieldId":amount,"fn":"sum"}}
        })),
    )
    .await;
    let wid = id(&widget);
    let (st, f) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/filters"),
        Some(json!({
            "label":"日期范围","kind":"date","bindings":{tid.clone():date},
            "value":{"from":"2026-12-01","to":"2026-12-31"}
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{f}");
    let fid = id(&f);
    let (_, detail) = call(&app, "GET", &format!("/api/v1/dashboards/{did}"), None).await;
    assert_eq!(detail["filters"][0]["id"], fid);
    let (_, data) = call(&app, "GET", &format!("/api/v1/dashboards/{did}/data"), None).await;
    assert_eq!(data["widgets"][0]["id"], wid);
    assert_eq!(data["widgets"][0]["data"]["value"], 20);
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({fid.clone():null})).unwrap());
    let (_, all) = call(
        &app,
        "GET",
        &format!("/api/v1/dashboards/{did}/data?f={encoded}"),
        None,
    )
    .await;
    assert_eq!(all["widgets"][0]["data"]["value"], 30);
    let (st, _) = call(
        &app,
        "PATCH",
        &format!("/api/v1/filters/{fid}"),
        Some(json!({"required":true,"value":null})),
    )
    .await;
    assert_eq!(st, OK);
    let (_, waiting) = call(&app, "GET", &format!("/api/v1/dashboards/{did}/data"), None).await;
    assert_eq!(waiting["widgets"][0]["needsValue"]["filterId"], fid);
    let (st, e) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/filters"),
        Some(json!({
            "label":"错误","kind":"date","bindings":{tid:amount}
        })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "FILTER_BINDING_INVALID"));
    let (st, _) = call(&app, "DELETE", &format!("/api/v1/filters/{fid}"), None).await;
    assert_eq!(st, NO_CONTENT);
    let (st, _) = call(
        &app,
        "GET",
        &format!("/api/v1/dashboards/{did}/data?f={encoded}"),
        None,
    )
    .await;
    assert_eq!(st, OK);
}

#[tokio::test]
async fn dashboard_filters_chart_drill_over_http() {
    let Some(app) = server().await else { return };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":format!("图表下钻 {}", uuid::Uuid::now_v7())})),
    )
    .await;
    let b = format!("/api/v1/bases/{}", id(&base));
    let (st, table) = call(&app, "POST", &format!("{b}/tables"), Some(json!({
        "name":"订单", "fields":[{"name":"日期","type":"date"},{"name":"金额","type":"number"},
          {"name":"分类","type":"singleSelect","options":{"choices":[{"name":"A"},{"name":"B"}]}}]
    }))).await;
    assert_eq!(st, CREATED, "{table}");
    let tid = id(&table);
    let date = field_id(&table, "日期");
    let amount = field_id(&table, "金额");
    let category = field_id(&table, "分类");
    let a = choice_id(&table, "分类", "A");
    let b_choice = choice_id(&table, "分类", "B");
    let records = format!("/api/v1/tables/{tid}/records");
    for (day, n) in [("2026-11-01", -20), ("2026-12-01", -10), ("2026-12-02", 30)] {
        let (st, row) = call(
            &app,
            "POST",
            &records,
            Some(json!({"data":{
                date.clone():day, amount.clone():n, category.clone():a
            }})),
        )
        .await;
        assert_eq!(st, CREATED, "{row}");
    }
    let (_, dash) = call(
        &app,
        "POST",
        &format!("{b}/dashboards"),
        Some(json!({"name":"下钻"})),
    )
    .await;
    let d = format!("/api/v1/dashboards/{}", id(&dash));
    let (st, f) = call(
        &app,
        "POST",
        &format!("{d}/filters"),
        Some(json!({
            "label":"本月","kind":"date","bindings":{tid.clone():date},
            "value":{"from":"2026-12-01","to":"2026-12-31"}
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{f}");
    let rule = json!({"fieldId":amount,"op":"lt","value":0});
    let (st, widget) = call(&app, "POST", &format!("{d}/widgets"), Some(json!({
        "type":"bar", "source":{"tableId":tid, "groupBy":{"fieldId":category},
        "filter":{"conj":"or","children":vec![rule.clone();50]},
        "aggregate":{"fieldId":amount,"fn":"sum"},"additionalAggregates":[{"fieldId":amount,"fn":"avg"}],
        "limit":1,"sort":"value_desc"}
    }))).await;
    assert_eq!(st, CREATED, "{widget}");
    let (st, out) = call(&app, "GET", &format!("{d}/data"), None).await;
    assert_eq!(st, OK, "{out}");
    let item = &out["widgets"][0];
    let data = &item["data"];
    assert_eq!(data["seriesTotal"], 2, "{item}");
    assert_eq!(data["axisTotals"], data["series"][0]["points"]);
    for (index, value) in [json!(0), Value::Null].iter().enumerate() {
        let points = &data["series"][index]["points"];
        assert_eq!(points.as_array().unwrap().len(), 1);
        assert_eq!(points[0]["key"], b_choice);
        assert_eq!(points[0]["count"], 0);
        assert_eq!(points[0]["agg"], *value);
    }

    let url = format!("{records}/search?widgetId={}", id(&widget));
    let mut filter = item["filter"].clone();
    let (st, page) = call(&app, "POST", &url, Some(json!({"filter":filter}))).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["page"]["total"], 1, "{page}");
    assert_eq!(page["records"][0]["data"][&amount].as_f64(), Some(-10.));
    let global = json!({"conj":"and","children":vec![filter["children"][0].clone();50]});
    let point = data["axisTotals"][0]["filter"].clone();
    let drill = json!({"conj":"and","children":[point]});
    let (st, page) = call(
        &app,
        "POST",
        &url,
        Some(json!({"filter":global,"drill":drill})),
    )
    .await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["page"]["total"], 0, "{page}");
    for (path, invalid) in [
        (format!("{records}/search"), drill),
        (url.clone(), json!({"conj":"or","children":[point]})),
        (url.clone(), json!({"conj":"and","children":[point,point]})),
        (
            url.clone(),
            json!({"conj":"and","children":[{"fieldId":amount,"op":"eq","value":1}]}),
        ),
    ] {
        let (st, err) = call(&app, "POST", &path, Some(json!({"drill":invalid}))).await;
        assert_eq!(
            (st, code(&err)),
            (BAD_REQUEST, "VALIDATION_FAILED"),
            "{err}"
        );
    }
    // 老客户端仍可在 filter 里传分组条件。
    filter["children"]
        .as_array_mut()
        .unwrap()
        .push(data["axisTotals"][0]["filter"].clone());
    let (st, page) = call(&app, "POST", &url, Some(json!({"filter":filter}))).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(page["page"]["total"], 0, "{page}");
    let (st, err) = call(
        &app,
        "POST",
        &url,
        Some(json!({"filter":{
            "conj":"and","children":vec![rule;51]
        }})),
    )
    .await;
    assert_eq!((st, code(&err)), (BAD_REQUEST, "VALIDATION_FAILED"));
}

#[tokio::test]
async fn dashboard_date_bounds_and_pivot_order() {
    let Some(app) = server().await else { return };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":uuid::Uuid::now_v7()})),
    )
    .await;
    let b = format!("/api/v1/bases/{}", id(&base));
    let (_, table) = call(&app, "POST", &format!("{b}/tables"), Some(json!({
        "name":"日期轴", "fields":[{"name":"日期","type":"date"},{"name":"金额","type":"number"}]
    }))).await;
    let tid = id(&table);
    let title = table["primaryFieldId"].as_str().unwrap();
    let amount = field_id(&table, "金额");
    let date = field_id(&table, "日期");
    // 行的顺序和日期列顺序相反，空日期在首行。
    for (name, day, sum) in [
        ("A", None, 1),
        ("B", Some("2026-03-08"), 2),
        ("C", Some("2026-03-06"), 3),
    ] {
        let (status, row) = call(
            &app,
            "POST",
            &format!("/api/v1/tables/{tid}/records"),
            Some(json!({"data":{title:name, date.clone():day, amount.clone():sum}})),
        )
        .await;
        assert_eq!(status, CREATED, "{row}");
    }
    let (_, dash) = call(
        &app,
        "POST",
        &format!("{b}/dashboards"),
        Some(json!({"name":"边界"})),
    )
    .await;
    let d = format!("/api/v1/dashboards/{}", id(&dash));
    let aggregate = json!({"fieldId":amount, "fn":"sum"});
    let by_day = json!({"fieldId":date, "granularity":"day"});
    for (kind, mut source) in [
        (
            "line",
            json!({"groupBy":by_day, "from":"2026-03-10",
            "additionalAggregates":[{"fieldId":amount,"fn":"avg"}]}),
        ),
        (
            "area",
            json!({"groupBy":by_day, "to":"2026-03-05", "seriesBy":[{"fieldId":title}]}),
        ),
        (
            "line",
            json!({"groupBy":{"fieldId":date,"granularity":"week"}, "from":"2026-03-04"}),
        ),
        ("pivot", json!({"rowFieldId":title, "colFieldId":date})),
        (
            "line",
            json!({"groupBy":by_day, "from":"2026-03-09", "to":"2026-03-01"}),
        ),
    ] {
        source["tableId"] = json!(tid);
        source["aggregate"] = aggregate.clone();
        let (status, w) = call(
            &app,
            "POST",
            &format!("{d}/widgets"),
            Some(json!({"type":kind, "source":source})),
        )
        .await;
        assert_eq!(status, CREATED, "{w}");
    }
    let (_, data) = call(&app, "GET", &format!("{d}/data"), None).await;
    let widgets = &data["widgets"];
    let keys = |items: &Value| {
        Value::Array(
            items
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["key"].clone())
                .collect(),
        )
    };
    for series in widgets[0]["data"]["series"].as_array().unwrap() {
        assert_eq!(keys(&series["points"]), json!([null]));
    }
    let split = widgets[1]["data"]["series"].as_array().unwrap();
    assert_eq!(split.len(), 3);
    for series in split {
        let name = &series["dimensions"][0]["key"];
        assert_eq!(
            keys(&series["points"]),
            if name == "A" {
                json!([null])
            } else {
                json!([])
            }
        );
    }
    let weekly = &widgets[2]["data"]["points"];
    assert_eq!(keys(weekly), json!(["2026-03-02", null]));
    assert_eq!(weekly[0]["agg"], 5);
    let pivot = &widgets[3]["data"];
    assert_eq!(
        keys(&pivot["columns"]),
        json!(["2026-03-06", "2026-03-08", null])
    );
    assert_eq!(pivot["totals"]["col"], json!([3, 2, 1]));
    assert_eq!(widgets[4]["error"]["code"], "VALIDATION_FAILED");
}

#[tokio::test]
async fn dashboard_dates_formula_filters_and_stack_membership() {
    let Some(app) = server().await else { return };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":uuid::Uuid::now_v7()})),
    )
    .await;
    let b = format!("/api/v1/bases/{}", id(&base));
    let (_,table)=call(&app,"POST",&format!("{b}/tables"),Some(json!({"name":"边界",
        "fields":[{"name":"金额","type":"number"},{"name":"完成","type":"checkbox"},{"name":"日期","type":"date"}]
    }))).await;
    let tid = id(&table);
    let t = format!("/api/v1/tables/{tid}");
    let amount = field_id(&table, "金额");
    let check = field_id(&table, "完成");
    let date = field_id(&table, "日期");
    let grid = format!("/api/v1/views/{}", id(&table["views"][0]));
    for (money, done, day) in [
        (10, Some(true), Some("2026-01-01")),
        (20, Some(false), Some("2026-03-01")),
        (30, None, None),
    ] {
        let (status, row) = call(
            &app,
            "POST",
            &format!("{t}/records"),
            Some(json!({"data":{(amount.clone()):money,(check.clone()):done,(date.clone()):day}})),
        )
        .await;
        assert_eq!(status, CREATED, "{row}");
    }
    let (status, stats) = call(
        &app,
        "POST",
        &format!("{grid}/stats"),
        Some(json!({"aggregates":[
            {"fieldId":check,"fn":"count"},{"fieldId":check,"fn":"empty"}
        ]})),
    )
    .await;
    assert_eq!(status, OK, "{stats}");
    assert_eq!(
        stats["groups"][0]["values"],
        json!({"0":2,"1":1}),
        "{stats}"
    );
    let either = json!({"conj":"or","children":[{"fieldId":amount,"op":"eq","value":10},{"fieldId":amount,"op":"eq","value":20}]});
    let (status, kb) = call(
        &app,
        "POST",
        &format!("{t}/views"),
        Some(json!({"name":"完成情况","type":"kanban","config":{
            "groupFieldId":check, "filter":either,"stackFieldId":amount,"stackFn":"sum"
        }})),
    )
    .await;
    assert_eq!(status, CREATED, "{kb}");
    for request in [json!({}), json!({"filter":either})] {
        let (status, out) = call(
            &app,
            "POST",
            &format!("/api/v1/views/{}/kanban", id(&kb)),
            Some(request),
        )
        .await;
        assert_eq!(status, OK, "{out}");
        let stacks = out["stacks"].as_array().unwrap();
        assert_eq!(stacks.len(), 2);
        for stack in stacks {
            assert_eq!(stack["count"], 1);
            assert_eq!(stack["records"].as_array().unwrap().len(), 1, "{stack}");
            assert_eq!(
                stack["values"]["0"].as_f64(),
                stack["records"][0]["data"][&amount].as_f64()
            );
        }
    }
    let mut formulas = vec![];
    for (name, expression, ty) in [
        ("双倍", format!("{{{amount}}}*2"), "number"),
        ("日期公式", format!("{{{date}}}"), "date"),
    ] {
        let (status,field)=call(&app,"POST",&format!("{t}/fields"),Some(json!({"name":name,"type":"formula","options":{"expression":expression,"resultType":ty}}))).await;
        assert_eq!(status, CREATED, "{field}");
        formulas.push(id(&field));
    }
    let gt = json!({"conj":"and","children":[{"fieldId":formulas[0],"op":"gt","value":30}]});
    let (status, cal) = call(
        &app,
        "POST",
        &format!("{t}/views"),
        Some(json!({"name":"应收日","type":"calendar",
        "config":{"startFieldId":date,"filter":gt}})),
    )
    .await;
    assert_eq!(status, CREATED, "{cal}");
    let (status, events) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{}/events", id(&cal)),
        Some(json!({"from":"2026-01-01","to":"2026-03-31"})),
    )
    .await;
    assert_eq!(status, OK, "{events}");
    assert_eq!(events["events"].as_array().unwrap().len(), 1);
    let (status, out) = call(
        &app,
        "PATCH",
        &grid,
        Some(json!({"config":{"filter":gt,"sort":[{"fieldId":formulas[0],"direction":"desc"}]}})),
    )
    .await;
    assert_eq!(status, OK, "{out}");
    let (status, rows) = call(
        &app,
        "POST",
        &format!("{grid}/records/search"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, OK, "{rows}");
    assert_eq!(rows["page"]["total"], 2);
    assert_eq!(rows["records"][0]["data"][&amount], 30);
    let (_, dash) = call(
        &app,
        "POST",
        &format!("{b}/dashboards"),
        Some(json!({"name":"日期"})),
    )
    .await;
    let d = format!("/api/v1/dashboards/{}", id(&dash));
    for (i, field) in [&date, &formulas[1]].into_iter().enumerate() {
        let mut source = json!({"tableId":tid,"groupBy":{"fieldId":field,"granularity":"month"},"aggregate":{"fieldId":amount,"fn":"sum"}});
        if i == 1 {
            source["from"] = json!("2026-02");
            source["to"] = json!("2026-03");
        }
        let (status, w) = call(
            &app,
            "POST",
            &format!("{d}/widgets"),
            Some(json!({"type":"line","source":source})),
        )
        .await;
        assert_eq!(status, CREATED, "{w}");
    }
    let (status, w) = call(
        &app,
        "POST",
        &format!("{d}/widgets"),
        Some(json!({"type":"area","source":{
            "tableId":tid, "groupBy":{"fieldId":date,"granularity":"month"},
            "aggregate":{"fieldId":amount,"fn":"count"},
            "additionalAggregates":[{"fieldId":check,"fn":"unchecked"},{"fieldId":amount,"fn":"avg"}]
        }})),
    )
    .await;
    assert_eq!(status, CREATED, "{w}");
    let (_, data) = call(&app, "GET", &format!("{d}/data"), None).await;
    for (i, keys) in [
        json!(["2026-01", "2026-02", "2026-03", null]),
        json!(["2026-02", "2026-03", null]),
    ]
    .into_iter()
    .enumerate()
    {
        let pts = &data["widgets"][i]["data"]["points"];
        assert!(pts.is_array(), "{data}");
        assert_eq!(
            Value::Array(
                pts.as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p["key"].clone())
                    .collect()
            ),
            keys,
            "{data}"
        );
    }
    let series = &data["widgets"][2]["data"]["series"];
    for (index, expected) in [json!(0), json!(0), Value::Null].iter().enumerate() {
        let bucket = &series[index]["points"][1];
        assert_eq!(bucket["key"], "2026-02", "{data}");
        assert_eq!(bucket["count"], 0);
        assert_eq!(bucket["agg"], *expected, "{bucket}");
    }
    let (status,f)=call(&app,"POST",&format!("{d}/filters"),Some(json!({"label":"最近一天","kind":"date","bindings":{(tid):formulas[1]},
        "value":{"direction":"last","count":1,"unit":"day","anchor":"lastDateInData","includeToday":true}}))).await;
    assert_eq!(status, CREATED, "{f}");
    let (_, data) = call(&app, "GET", &format!("{d}/data"), None).await;
    assert_eq!(data["widgets"][0]["data"]["points"][0]["agg"], 20, "{data}");
}

#[tokio::test]
async fn public_form_only_uses_defaults_for_omitted_fields() {
    let Some(app) = server().await else { return };
    let (_, base) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({"name":uuid::Uuid::now_v7().to_string()})),
    )
    .await;
    let (_,table)=call(&app,"POST",&format!("/api/v1/bases/{}/tables",id(&base)),Some(json!({
        "name":"报名","primaryFieldName":"姓名","fields":[{"type":"singleLineText","name":"地址","defaultValue":"Default"}]
    }))).await;
    let field = field_id(&table, "地址");
    let path = format!("/api/v1/tables/{}", id(&table));
    let (_,view)=call(&app,"POST",&format!("{path}/views"),Some(json!({"name":"表单","type":"form","config":{"form":{
        "title":"报名表","fields":[{"fieldId":table["primaryFieldId"]},{"fieldId":field,"required":true}]
    }}}))).await;
    let (_, link) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{}/share", id(&view)),
        Some(json!({})),
    )
    .await;
    let submit = format!(
        "/api/v1/public/forms/{}/submit",
        link["token"].as_str().unwrap()
    );
    for data in [json!([]), json!("text"), json!(null)] {
        let (status, body) = call(&app, "POST", &submit, Some(json!({"data":data}))).await;
        assert_eq!(status, BAD_REQUEST, "{body}");
    }
    for blank in [json!(null), json!(""), json!("  ")] {
        let (status, body) =
            call(&app, "POST", &submit, Some(json!({"data":{&field:blank}}))).await;
        assert_eq!(status, UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(code(&body), "REQUIRED_NULL_VALUES");
    }
    for (data, expected) in [(json!({}), "Default"), (json!({&field:"北京"}), "北京")] {
        let (status, body) = call(&app, "POST", &submit, Some(json!({"data":data}))).await;
        assert_eq!(status, CREATED, "{body}");
        let (_, row) = call(
            &app,
            "GET",
            &format!("/api/v1/records/{}", body["recordId"].as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(row["data"][&field], expected);
    }
    let (_, page) = call(
        &app,
        "POST",
        &format!("{path}/records/search"),
        Some(json!({})),
    )
    .await;
    assert_eq!(page["page"]["total"], 2);
}
