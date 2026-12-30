//! V3 视图复制（设计 07 #v3，验收 V3-2）走真实 HTTP：复制一张已分享的表单，副本不带
//! 公开链接、回执收件人、外部跳转与投递目标；改副本不影响源；记录数不变；
//! 非法维度 400；来源不存在 / 已删 404；只读成员 403（编辑器门）。连库的部分需要 TEST_DATABASE_URL。

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const UNAUTHORIZED: StatusCode = StatusCode::UNAUTHORIZED;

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

async fn total(c: &Client, view: &str) -> i64 {
    let (st, page) = c
        .call(
            "POST",
            &format!("/api/v1/views/{view}/records/search"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, OK, "{page}");
    page["page"]["total"].as_i64().unwrap()
}

#[tokio::test]
async fn v3_2_duplicate_view_over_http() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = owner(app.clone()).await;

    // ───────────── 样本：报名表 + 三条记录 ─────────────
    let (st, b) = owner
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({ "name": format!("V3 {}", &uuid::Uuid::now_v7().simple().to_string()[26..]) })),
        )
        .await;
    assert_eq!(st, CREATED, "{b}");
    let bid = id(&b);
    let (st, t) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{bid}/tables"),
            Some(json!({
                "name": "报名", "primaryFieldName": "姓名",
                "fields": [
                    { "name": "邮箱", "type": "singleLineText", "options": { "format": "email" } },
                    { "name": "状态", "type": "singleSelect", "options": { "choices": [
                        { "name": "待审" }, { "name": "通过" } ] } },
                    { "name": "金额", "type": "number" },
                    { "name": "截止日", "type": "date" }
                ]
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let tid = id(&t);
    let (name, email, status, amount, due) = (
        field_id(&t, "姓名"),
        field_id(&t, "邮箱"),
        field_id(&t, "状态"),
        field_id(&t, "金额"),
        field_id(&t, "截止日"),
    );
    let (st, bulk) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/records/bulk"),
            Some(json!({ "inserts": [
                { "data": { &name: "甲", &email: "a@mtable.test", &amount: 10, &due: "2026-12-01" } },
                { "data": { &name: "乙", &email: "b@mtable.test", &amount: 20, &due: "2026-12-02" } },
                { "data": { &name: "丙", &amount: 30 } }
            ] })),
        )
        .await;
    assert_eq!(st, OK, "{bulk}");
    assert_eq!(bulk["inserted"].as_array().unwrap().len(), 3);
    let grid = id(&t["views"][0]);

    // ───────────── 源表单：布局 + X2 投递配置 + 公开链接 ─────────────
    let (st, form) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/views"),
            Some(json!({ "type": "form", "name": "报名" })),
        )
        .await;
    assert_eq!(st, CREATED, "{form}");
    let form_id = id(&form);
    let (_, members) = owner.call("GET", "/api/v1/members", None).await;
    let owner_id = members["members"][0]["userId"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, v) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{form_id}"),
            Some(json!({ "config": { "form": {
                "title": "报名表", "description": "请如实填写", "successMessage": "已收到",
                "fields": [ { "fieldId": name }, { "fieldId": email, "required": true }, { "fieldId": amount } ],
                "submitAnother": true,
                "redirectUrl": "/thanks", "receiptEmailFieldId": email, "notifyMemberIds": [ owner_id ]
            } } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["config"]["form"]["receiptEmailFieldId"], email, "{v}");
    let (st, s) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{form_id}/share"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, CREATED, "{s}");
    let token = s["token"].as_str().unwrap().to_string();
    let (_, src) = owner
        .call("GET", &format!("/api/v1/views/{form_id}"), None)
        .await;
    assert_eq!(src["shareToken"], token);

    // ───────────── 复制：只带筛选与类型专属 ─────────────
    let (st, copy) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{form_id}/duplicate"),
            Some(json!({ "name": "  报名 副本 ", "parts": ["filter", "typeSpecific"] })),
        )
        .await;
    assert_eq!(st, CREATED, "{copy}");
    assert_eq!(copy["type"], "form");
    assert_eq!(copy["name"], "报名 副本", "名称去首尾空白");
    assert_eq!(copy["tableId"], tid, "同表");
    assert_ne!(copy["id"], form_id);
    assert!(
        copy["position"].as_i64().unwrap() > src["position"].as_i64().unwrap(),
        "排到同表最后"
    );
    assert!(copy.get("shareToken").is_none(), "副本不带公开链接：{copy}");
    let f = &copy["config"]["form"];
    assert_eq!(f["title"], "报名表", "表单文案与布局原样带走");
    assert_eq!(f["description"], "请如实填写");
    assert_eq!(f["successMessage"], "已收到");
    assert_eq!(f["submitAnother"], true);
    assert_eq!(f["fields"].as_array().unwrap().len(), 3);
    for dropped in [
        "receiptEmailFieldId",
        "redirectUrl",
        "notifyMemberIds",
        "logoAssetId",
        "bannerAssetId",
    ] {
        assert!(f.get(dropped).is_none(), "副本不继承 {dropped}：{f}");
    }
    assert!(
        copy["config"]
            .get("sort")
            .is_none_or(|s| s.as_array().unwrap().is_empty())
    );
    // 公开链接没有跟着复制：副本的 token 根本不存在
    let (st, _) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/share", id(&copy)),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, CREATED, "副本可以自己再分享");
    let (_, again) = owner
        .call("GET", &format!("/api/v1/views/{}", id(&copy)), None)
        .await;
    assert_ne!(again["shareToken"], token, "副本的链接是新发的");

    // 审计：一条 create，after 里记从哪个视图复制、带了哪些维度
    let (st, logs) = owner
        .call(
            "GET",
            &format!("/api/v1/audit/logs?baseId={bid}&targetType=view&action=create&limit=200"),
            None,
        )
        .await;
    assert_eq!(st, OK, "{logs}");
    let entry = logs["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["targetId"] == id(&copy))
        .expect("副本的审计记录");
    assert_eq!(entry["after"]["copiedFrom"], form_id, "{entry}");
    assert_eq!(entry["after"]["parts"], json!(["filter", "typeSpecific"]));

    // 源不受影响；记录数不变
    let (_, src_after) = owner
        .call("GET", &format!("/api/v1/views/{form_id}"), None)
        .await;
    assert_eq!(src_after, src, "复制不改源视图");
    assert_eq!(total(&owner, &grid).await, 3);
    assert_eq!(total(&owner, &form_id).await, 3);
    assert_eq!(total(&owner, &id(&copy)).await, 3);

    // 改副本不影响源
    let (st, patched) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{}", id(&copy)),
            Some(json!({ "name": "报名 副本 2", "config": { "form": { "title": "副本标题", "closed": true } } })),
        )
        .await;
    assert_eq!(st, OK, "{patched}");
    assert_eq!(patched["config"]["form"]["title"], "副本标题");
    let (_, src_after) = owner
        .call("GET", &format!("/api/v1/views/{form_id}"), None)
        .await;
    assert_eq!(src_after, src, "改副本不动源");
    let (_, public) = owner
        .call("GET", &format!("/api/v1/public/forms/{token}"), None)
        .await;
    assert_eq!(public["title"], "报名表", "源的公开链接照旧");
    let (_, table) = owner
        .call("GET", &format!("/api/v1/tables/{tid}"), None)
        .await;
    let names: Vec<&str> = table["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["表格", "报名", "报名 副本 2"],
        "表详情里多出副本且排最后：{names:?}"
    );

    // ───────────── 网格全勾 / 看板非法维度 ─────────────
    let (st, g) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{grid}"),
            Some(json!({ "config": { "hiddenFieldIds": [ due ], "rowHeight": 88, "columnWidth": { &amount: 300 },
                "sort": [ { "fieldId": amount, "direction": "desc" } ], "groupFieldId": status, "summaries": { &amount: "sum" } } })),
        )
        .await;
    assert_eq!(st, OK, "{g}");
    let (st, g2) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{grid}/duplicate"),
            Some(json!({ "name": "网格 副本", "parts": ["fieldVisibility", "fieldOrder", "columnWidth", "rowHeight", "filter", "grouping", "sort", "summaries"] })),
        )
        .await;
    assert_eq!(st, CREATED, "{g2}");
    assert_eq!(g2["config"], g["config"], "全勾 = 配置一致");
    assert_eq!(g2["type"], "grid");
    let (st, g3) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{grid}/duplicate"),
            Some(json!({ "name": "轻副本" })),
        )
        .await;
    assert_eq!(st, CREATED, "{g3}");
    assert_eq!(g3["config"]["rowHeight"], 36, "没勾行高回默认");
    assert!(
        g3["config"]["hiddenFieldIds"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (st, kanban) = owner
        .call(
            "POST",
            &format!("/api/v1/tables/{tid}/views"),
            Some(json!({ "type": "kanban", "name": "看板" })),
        )
        .await;
    assert_eq!(st, CREATED, "{kanban}");
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/duplicate", id(&kanban)),
            Some(json!({ "name": "x", "parts": ["rowHeight"] })),
        )
        .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "parts", "{e}");
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/duplicate", id(&kanban)),
            Some(json!({ "name": "x", "parts": ["bogus"] })),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "不认识的维度反序列化失败：{e}"
    );
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/duplicate", id(&kanban)),
            Some(json!({ "name": "  " })),
        )
        .await;
    assert_eq!(
        (st, code(&e), e["error"]["details"]["field"].clone()),
        (BAD_REQUEST, "VALIDATION_FAILED", json!("name")),
        "{e}"
    );
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/duplicate", id(&kanban)),
            Some(json!({ "name": "x", "extra": 1 })),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "请求体多出不认识的键：{e}"
    );

    // ───────────── 无权限 / 不存在 ─────────────
    let ghost = uuid::Uuid::now_v7().to_string();
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{ghost}/duplicate"),
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    let (st, _) = owner
        .call("DELETE", &format!("/api/v1/views/{}", id(&g3)), None)
        .await;
    assert_eq!(st, NO_CONTENT);
    let (st, e) = owner
        .call(
            "POST",
            &format!("/api/v1/views/{}/duplicate", id(&g3)),
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!(
        (st, code(&e)),
        (NOT_FOUND, "RESOURCE_NOT_FOUND"),
        "已删的来源 404：{e}"
    );
    let (st, _) = Client::anon(app.clone())
        .call(
            "POST",
            &format!("/api/v1/views/{form_id}/duplicate"),
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!(st, UNAUTHORIZED, "未登录");
    // 只读成员：看得见视图，但不能复制（编辑器门 403；A3 上线后失权改 404）
    let (_, token) = invite(&owner, json!({ "role": "viewer" })).await;
    let acc = Client::anon(app.clone())
        .send("POST", &accept(&token), Some(json!({ "name": "小张", "email": "v3-viewer@mtable.test", "password": "zhang-password-1" })), &[])
        .await;
    assert!(acc.status.is_success(), "{} {}", acc.status, acc.text);
    let viewer = Client::anon(app.clone()).login_from(&acc);
    let (st, _) = viewer
        .call("GET", &format!("/api/v1/views/{form_id}"), None)
        .await;
    assert_eq!(st, OK);
    let (st, e) = viewer
        .call(
            "POST",
            &format!("/api/v1/views/{form_id}/duplicate"),
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!((st, code(&e)), (FORBIDDEN, "FORBIDDEN"), "{e}");
}
