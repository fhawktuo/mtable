//! M1 合同（docs/API-M1.md）走一遍真实 HTTP：
//! 建库建表加字段 → 写记录 → 查（筛选 / 排序 / 游标）→ 改视图 → 改删记录 → 删字段 / 表 / 库。
//! 连库的部分需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use axum::http::StatusCode;
use common::{call, code, enc, obj, raw, server};
use serde_json::{Value, json};

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const UNSUPPORTED_ENTITY: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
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

#[tokio::test]
async fn m1_contract_over_http() {
    let Some(app) = server().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };

    // ───────────── Base ─────────────
    // 名字带随机尾巴：上一轮没跑完留下的库，不会让这一轮撞重名。
    // 取 UUID 的尾巴不取开头——UUIDv7 的开头是时间戳，几小时内都一样。
    let base_name = format!(
        "HTTP 家庭 {}",
        &uuid::Uuid::now_v7().simple().to_string()[26..]
    );
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("  {base_name}  "), "icon": "🏠", "color": "blue" })),
    )
    .await;
    assert_eq!(st, CREATED, "{b}");
    assert_eq!(b["name"], base_name, "名字前后的空白被裁掉");
    assert!(
        b["createdAt"].as_str().unwrap().ends_with('Z'),
        "时间是 RFC3339 UTC"
    );
    assert_eq!(b["icon"], "🏠");
    let bid = id(&b);

    let (st, e) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": "   " })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "name", "{e}");
    let (st, e) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": "x", "nope": 1 })),
    )
    .await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "nope"),
        "{e}"
    );
    let (st, e) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": base_name })),
    )
    .await;
    assert_eq!((st, code(&e)), (CONFLICT, "DUPLICATE_VALUE"), "{e}");

    let (st, list) = call(&app, "GET", "/api/v1/bases", None).await;
    assert_eq!(st, OK, "{list}");
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == bid),
        "列表里有刚建的库"
    );

    let (st, one) = call(&app, "GET", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!(st, OK, "{one}");
    assert_eq!(one["base"]["id"], bid);
    assert_eq!(one["tables"], json!([]), "还没建表");

    let (st, b2) = call(
        &app,
        "PATCH",
        &format!("/api/v1/bases/{bid}"),
        Some(json!({ "color": "green" })),
    )
    .await;
    assert_eq!(st, OK, "{b2}");
    assert_eq!(
        (b2["name"].as_str(), b2["color"].as_str()),
        (Some(base_name.as_str()), Some("green")),
        "PATCH 只改出现的键"
    );

    // ───────────── Table / Field ─────────────
    let body = json!({
        "name": "任务",
        "primaryFieldName": "标题",
        "fields": [
            { "name": "状态", "type": "singleSelect",
              "options": { "choices": [ { "name": "待办", "color": "green" }, { "name": "完成" } ] } },
            { "name": "金额", "type": "number", "options": { "precision": 1 } },
            { "name": "截止日", "type": "date", "isRequired": true }
        ]
    });
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/tables"),
        Some(body),
    )
    .await;
    assert_eq!(st, CREATED, "{t}");
    assert_eq!(t["fields"].as_array().unwrap().len(), 4);
    assert_eq!(t["fields"][0]["isPrimary"], true, "主字段排第一");
    assert_eq!(t["primaryFieldId"], t["fields"][0]["id"]);
    assert_eq!(t["fields"][0]["type"], "singleLineText");
    assert_eq!(t["fields"][1]["options"]["choices"][0]["color"], "green");
    assert_eq!(
        t["fields"][1]["options"]["choices"][1]["color"],
        Value::Null,
        "选项颜色可为空"
    );
    assert_eq!(t["fields"][2]["options"], json!({ "precision": 1 }));
    assert_eq!(t["views"].as_array().unwrap().len(), 1, "建表自带一个视图");
    assert_eq!(
        (
            t["views"][0]["type"].as_str(),
            t["views"][0]["name"].as_str()
        ),
        (Some("grid"), Some("表格"))
    );
    let tid = id(&t);
    let vid = t["views"][0]["id"].as_str().unwrap().to_string();

    let (st, items) = call(&app, "GET", &format!("/api/v1/bases/{bid}/tables"), None).await;
    assert_eq!(
        (
            st,
            items["items"][0]["id"].as_str().unwrap() == tid.as_str()
        ),
        (OK, true),
        "{items}"
    );

    let (st, f) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/fields"),
        Some(json!({ "name": "备注", "type": "singleLineText" })),
    )
    .await;
    assert_eq!(st, CREATED, "{f}");
    assert_eq!(
        (f["options"].clone(), f["isPrimary"].as_bool()),
        (json!({}), Some(false)),
        "非选项类型 options 是空对象"
    );
    let note = id(&f);

    let (st, t2) = call(
        &app,
        "PATCH",
        &format!("/api/v1/tables/{tid}"),
        Some(json!({ "description": "家里要做的事" })),
    )
    .await;
    assert_eq!(
        (st, t2["description"].as_str()),
        (OK, Some("家里要做的事")),
        "{t2}"
    );

    // ───────────── Record：写 ─────────────
    let (title, status, amount, due) = (
        field_id(&t, "标题"),
        field_id(&t, "状态"),
        field_id(&t, "金额"),
        field_id(&t, "截止日"),
    );
    let todo = t["fields"][1]["options"]["choices"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_path = format!("/api/v1/tables/{tid}/records");

    // 必填缺失 → 422，details 指出是哪些字段
    let (st, e) = call(
        &app,
        "POST",
        &rec_path,
        Some(json!({ "data": obj(&[(&title, json!("A"))]) })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (UNSUPPORTED_ENTITY, "REQUIRED_NULL_VALUES"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["fieldIds"], json!([due]), "{e}");

    let a = obj(&[
        (&title, json!("A")),
        (&status, json!(todo.clone())),
        (&amount, json!(10.5)),
        (&due, json!("2026-12-20")),
    ]);
    let (st, r) = call(&app, "POST", &rec_path, Some(json!({ "data": a }))).await;
    assert_eq!(st, CREATED, "{r}");
    assert_eq!(r["version"], 1, "版本从 1 起");
    assert_eq!(r["tableId"], tid);
    assert_eq!(r["data"].as_object().unwrap().len(), 5, "data 含全部字段");
    assert_eq!(
        r["data"][note.as_str()],
        Value::Null,
        "没给值的字段也在，值是 null"
    );
    assert_eq!(r["data"][amount.as_str()], 10.5);
    assert_eq!(r["data"][status.as_str()], todo);
    let rid = id(&r);

    // 批量：第二条金额写错 → 整批回滚，field 指到出错的那一项
    let bulk = json!({
        "inserts": [
            { "data": obj(&[(&title, json!("B")), (&due, json!("2026-12-20"))]) },
            { "data": obj(&[(&title, json!("C")), (&due, json!("2026-12-20")), (&amount, json!("x"))]) }
        ]
    });
    let (st, e) = call(&app, "POST", &format!("{rec_path}/bulk"), Some(bulk)).await;
    assert_eq!(st, BAD_REQUEST, "{e}");
    assert_eq!(
        e["error"]["details"]["field"],
        format!("inserts[1].data.{amount}"),
        "{e}"
    );

    // ───────────── Record：查 ─────────────
    let view_rec = format!("/api/v1/views/{vid}/records");
    let (st, page) = call(&app, "GET", &view_rec, None).await;
    assert_eq!(st, OK, "{page}");
    assert_eq!(
        page["records"].as_array().unwrap().len(),
        1,
        "回滚后只有一条"
    );
    assert_eq!(
        page["page"],
        json!({ "limit": 50, "nextCursor": null, "total": 1 })
    );

    let b_rec = obj(&[(&title, json!("B")), (&due, json!("2026-12-21"))]);
    let (st, rb) = call(&app, "POST", &rec_path, Some(json!({ "data": b_rec }))).await;
    assert_eq!(st, CREATED, "{rb}");
    let rid_b = id(&rb);

    // limit=1 → 有 nextCursor；第二页不再带 total；两页不重不漏
    let (st, p1) = call(&app, "GET", &format!("{view_rec}?limit=1"), None).await;
    assert_eq!(st, OK, "{p1}");
    assert_eq!(p1["page"]["total"], 2, "首页带 total");
    assert_eq!(p1["page"]["limit"], 1);
    let cur = p1["page"]["nextCursor"]
        .as_str()
        .expect("还有下一页")
        .to_string();
    let (st, p2) = call(
        &app,
        "GET",
        &format!("{view_rec}?limit=1&cursor={cur}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{p2}");
    assert_eq!(p2["page"]["total"], Value::Null, "非首页不带 total");
    assert_ne!(p2["records"][0]["id"], p1["records"][0]["id"], "无重");
    let seen: Vec<&str> = [
        p1["records"][0]["id"].as_str(),
        p2["records"][0]["id"].as_str(),
    ]
    .into_iter()
    .flatten()
    .collect();
    assert_eq!(seen.len(), 2, "无漏");

    // GET 的 filter 是 URL 编码的 JSON 串
    let filt = enc(&format!(
        r#"{{"conj":"and","children":[{{"fieldId":"{amount}","op":"gte","value":100}}]}}"#
    ));
    let (st, p) = call(&app, "GET", &format!("{view_rec}?filter={filt}"), None).await;
    assert_eq!((st, p["records"].clone()), (OK, json!([])), "{p}");
    let (st, p) = call(
        &app,
        "GET",
        &format!(
            "{view_rec}?sort={}",
            enc(&r#"[{"fieldId":"title_id","direction":"desc"}]"#.replace("title_id", &title))
        ),
        None,
    )
    .await;
    assert_eq!(
        (
            st,
            p["records"][0]["id"].as_str().unwrap() == rid_b.as_str()
        ),
        (OK, true),
        "按标题倒序，B 在前：{p}"
    );

    // POST 查询等价；坏的枚举值 → 400，field 指到 filter.conj
    let (st, e) = call(
        &app,
        "POST",
        &format!("{view_rec}/search"),
        Some(json!({ "filter": { "conj": "xx" } })),
    )
    .await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "filter.conj"),
        "{e}"
    );
    let (st, e) = call(
        &app,
        "POST",
        &format!("{view_rec}/search"),
        Some(json!({ "limit": 0 })),
    )
    .await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "limit"),
        "{e}"
    );
    let nil = "00000000-0000-0000-0000-000000000000";
    let (st, e) = call(
        &app,
        "POST",
        &format!("{view_rec}/search"),
        Some(json!({ "sort": [{ "fieldId": nil, "direction": "asc" }] })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "SORT_FIELD_UNKNOWN"), "{e}");
    let (st, e) = call(&app, "GET", &format!("{view_rec}?limit=abc"), None).await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "limit"),
        "{e}"
    );
    let (_, e) = call(
        &app,
        "GET",
        &format!("{view_rec}?filter=%7B%22conj%22"),
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "截断的 JSON 也是 400：{e}"
    );
    let (_, e) = call(&app, "GET", &format!("{view_rec}?foo=1"), None).await;
    assert_eq!(
        e["error"]["details"]["field"], "foo",
        "不认识的查询参数：{e}"
    );

    // ───────────── View ─────────────
    let view_path = format!("/api/v1/views/{vid}");
    let widths = obj(&[(&amount, json!(220))]);
    let (st, v) = call(
        &app,
        "PATCH",
        &view_path,
        Some(json!({ "config": { "columnWidth": widths } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["config"]["columnWidth"][amount.as_str()], 220);
    // fieldOrder 只列建表时那 4 个字段：后加的「备注」不在里面，靠「不在列表里的排最后」显示
    assert_eq!(
        v["config"]["fieldOrder"].as_array().unwrap().len(),
        4,
        "没传的键保持原样"
    );
    assert_eq!(v["name"], "表格");

    // 视图保存了筛选：查询不传 filter 就用它；传 null 是明确不用
    let view_filter =
        json!({ "conj": "and", "children": [{ "fieldId": amount, "op": "gte", "value": 100 }] });
    let (_, v) = call(
        &app,
        "PATCH",
        &view_path,
        Some(json!({ "config": { "filter": view_filter } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    let (_, p) = call(&app, "GET", &view_rec, None).await;
    assert_eq!(p["records"], json!([]), "视图筛选生效：{p}");
    let (st, p) = call(
        &app,
        "POST",
        &format!("{view_rec}/search"),
        Some(json!({ "filter": null })),
    )
    .await;
    assert_eq!(
        (st, p["records"].as_array().unwrap().len()),
        (OK, 2),
        "传 null = 不用视图筛选：{p}"
    );
    let unknown =
        json!({ "conj": "and", "children": [{ "fieldId": nil, "op": "eq", "value": 1 }] });
    let (st, e) = call(
        &app,
        "PATCH",
        &view_path,
        Some(json!({ "config": { "filter": unknown } })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "FILTER_FIELD_UNKNOWN"),
        "保存前就校验：{e}"
    );

    // ───────────── Record：改 / 删 ─────────────
    let rec_one = format!("/api/v1/records/{rid}");
    let (st, g) = call(&app, "GET", &rec_one, None).await;
    assert_eq!(
        (st, g["id"].as_str().unwrap() == rid.as_str()),
        (OK, true),
        "{g}"
    );

    let (st, u) = call(
        &app,
        "PATCH",
        &format!("{rec_one}?expectedVersion=1"),
        Some(json!({ "data": obj(&[(&amount, json!(20))]) })),
    )
    .await;
    assert_eq!(st, OK, "{u}");
    assert_eq!(
        (u["version"].as_i64(), u["data"][amount.as_str()].as_f64()),
        (Some(2), Some(20.0))
    );
    assert_eq!(u["data"][title.as_str()], "A", "部分更新：没传的键不变");

    let (st, e) = call(
        &app,
        "PATCH",
        &format!("{rec_one}?expectedVersion=1"),
        Some(json!({ "data": obj(&[(&amount, json!(21))]) })),
    )
    .await;
    assert_eq!((st, code(&e)), (CONFLICT, "WRITE_CONFLICT"), "{e}");
    let d = &e["error"]["details"];
    assert_eq!(
        (
            d["expectedVersion"].as_i64(),
            d["currentVersion"].as_i64(),
            d["current"]["version"].as_i64()
        ),
        (Some(1), Some(2), Some(2)),
        "{e}"
    );
    assert_eq!(
        d["current"]["data"][amount.as_str()],
        20.0,
        "带服务端最新记录"
    );

    let (st, e) = call(
        &app,
        "PATCH",
        &format!("{rec_one}?expectedVersion=abc"),
        Some(json!({ "data": obj(&[]) })),
    )
    .await;
    assert_eq!((st, code(&e)), (BAD_REQUEST, "VALIDATION_FAILED"), "{e}");
    let (st, e) = call(
        &app,
        "PATCH",
        &rec_one,
        Some(json!({ "data": obj(&[(&amount, json!("abc"))]) })),
    )
    .await;
    assert_eq!(
        (
            st,
            code(&e),
            e["error"]["details"]["field"].as_str().unwrap()
        ),
        (
            BAD_REQUEST,
            "VALIDATION_FAILED",
            format!("data.{amount}").as_str()
        ),
        "{e}"
    );
    let (st, e) = call(
        &app,
        "PATCH",
        &rec_one,
        Some(json!({ "data": obj(&[("not-a-field", json!(1))]) })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "不认识的字段 id：{e}"
    );

    let (st, e) = call(
        &app,
        "DELETE",
        &format!("{rec_one}?expectedVersion=1"),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (CONFLICT, "WRITE_CONFLICT"), "{e}");
    let (st, d) = call(
        &app,
        "DELETE",
        &format!("{rec_one}?expectedVersion=2"),
        None,
    )
    .await;
    assert_eq!((st, d), (NO_CONTENT, Value::Null), "删除是 204 无体");
    let (st, e) = call(&app, "GET", &rec_one, None).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");

    // ───────────── Field：改 / 删 ─────────────
    let primary = t["fields"][0]["id"].as_str().unwrap().to_string();
    let (st, e) = call(&app, "DELETE", &format!("/api/v1/fields/{primary}"), None).await;
    assert_eq!(
        (st, code(&e)),
        (CONFLICT, "DISPLAY_FIELD_IN_USE"),
        "主字段不能删：{e}"
    );
    // A 在回收站，只有 B 的空备注阻止收紧必填。补齐之后再试。
    let (st, err) = call(
        &app,
        "PATCH",
        &format!("/api/v1/fields/{note}"),
        Some(json!({"isRequired":true})),
    )
    .await;
    assert_eq!(
        (st, code(&err)),
        (UNSUPPORTED_ENTITY, "REQUIRED_NULL_VALUES"),
        "{err}"
    );
    assert_eq!(err["error"]["details"]["count"], 1);
    let (st, filled) = call(
        &app,
        "PATCH",
        &format!("/api/v1/records/{rid_b}"),
        Some(json!({"data":{note.clone():"已填"}})),
    )
    .await;
    assert_eq!(st, OK, "{filled}");
    let (st, f2) = call(
        &app,
        "PATCH",
        &format!("/api/v1/fields/{note}"),
        Some(json!({ "name": "备注2", "isRequired": true })),
    )
    .await;
    assert_eq!(st, OK, "{f2}");
    assert_eq!(
        (
            f2["name"].as_str(),
            f2["isRequired"].as_bool(),
            f2["type"].as_str()
        ),
        (Some("备注2"), Some(true), Some("singleLineText"))
    );
    let (st, e) = call(
        &app,
        "PATCH",
        &format!("/api/v1/fields/{note}"),
        Some(json!({ "type": "number" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "M1 不支持改类型：{e}"
    );
    let (st, e) = call(
        &app,
        "PATCH",
        &format!("/api/v1/fields/{note}"),
        Some(json!({ "name": "金额" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (CONFLICT, "DUPLICATE_VALUE"),
        "字段重名：{e}"
    );
    let (st, d) = call(&app, "DELETE", &format!("/api/v1/fields/{note}"), None).await;
    assert_eq!(st, NO_CONTENT, "{d}");
    let (_, t3) = call(&app, "GET", &format!("/api/v1/tables/{tid}"), None).await;
    assert_eq!(t3["fields"].as_array().unwrap().len(), 4, "{t3}");

    // ───────────── Table / Base：删 ─────────────
    let (st, d) = call(&app, "DELETE", &format!("/api/v1/tables/{tid}"), None).await;
    assert_eq!(st, NO_CONTENT, "{d}");
    let (st, e) = call(&app, "GET", &format!("/api/v1/tables/{tid}"), None).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
    let (st, d) = call(&app, "DELETE", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!(st, NO_CONTENT, "{d}");
    let (st, e) = call(&app, "GET", &format!("/api/v1/bases/{bid}"), None).await;
    assert_eq!((st, code(&e)), (NOT_FOUND, "RESOURCE_NOT_FOUND"), "{e}");
}

#[tokio::test]
async fn transport_errors_are_json_with_codes() {
    let app = common::cold_app();
    const JSON: &str = "application/json";
    const TOO_LARGE: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;
    const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

    // 415：没带 / 带错 Content-Type
    let r = raw(&app, "POST", "/api/v1/bases", None, "{\"name\":\"x\"}").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "UNSUPPORTED_MEDIA_TYPE"),
        "{}",
        r.text
    );
    let r = raw(
        &app,
        "POST",
        "/api/v1/bases",
        Some("text/plain"),
        "{\"name\":\"x\"}",
    )
    .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.text);
    // 带 charset 参数、带 +json 后缀的都算 JSON：体合法就会走到业务层（这里库不可用 → 503）
    for ct in [
        "application/json; charset=utf-8",
        "application/merge-patch+json",
    ] {
        let r = raw(&app, "POST", "/api/v1/bases", Some(ct), "{\"name\":\"x\"}").await;
        assert_eq!(
            (r.status, code(&r.json)),
            (UNAVAILABLE, "DATABASE_UNAVAILABLE"),
            "{ct}: {}",
            r.text
        );
    }

    // 400：体的语法错 / 类型错，field 指到出错的路径
    let r = raw(&app, "POST", "/api/v1/bases", Some(JSON), "{").await;
    assert_eq!(
        (
            r.status,
            code(&r.json),
            r.json["error"]["details"]["field"].as_str().unwrap()
        ),
        (BAD_REQUEST, "VALIDATION_FAILED", "(body)"),
        "{}",
        r.text
    );
    let r = raw(&app, "POST", "/api/v1/bases", Some(JSON), "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "空体：{}",
        r.text
    );
    let r = raw(&app, "POST", "/api/v1/bases", Some(JSON), "{\"name\":1}").await;
    assert_eq!(r.json["error"]["details"]["field"], "name", "{}", r.text);
    let r = raw(
        &app,
        "POST",
        "/api/v1/bases",
        Some(JSON),
        "{\"name\":\"x\",\"fields\":[{\"name\":\"a\",\"options\":{\"precision\":9}}]}",
    )
    .await;
    assert_eq!(r.status, BAD_REQUEST, "体合法，问题在业务校验：{}", r.text);

    // 413：超过 2 MB；正好 2 MB 放行
    let r = raw(
        &app,
        "POST",
        common::BIG_RECORDS_PATH,
        Some(JSON),
        &common::big_body(common::MAX + 1),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (TOO_LARGE, "PAYLOAD_TOO_LARGE"),
        "{}",
        r.text
    );
    let r = raw(
        &app,
        "POST",
        common::BIG_RECORDS_PATH,
        Some(JSON),
        &common::big_body(common::MAX),
    )
    .await;
    assert_eq!(r.status, UNAVAILABLE, "刚好 2 MB 不该被拒：{}", r.text);

    // 400：路径里的 id 不是 UUID
    let r = raw(&app, "GET", "/api/v1/bases/not-a-uuid", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (BAD_REQUEST, "VALIDATION_FAILED"),
        "{}",
        r.text
    );
    assert_eq!(r.json["error"]["details"]["field"], "id", "{}", r.text);
    assert_eq!(
        r.json["error"]["details"]["value"], "not-a-uuid",
        "{}",
        r.text
    );

    // 404 / 405 都是带错误码的 JSON（405 保留 Allow）
    let r = raw(&app, "GET", "/api/v1/nope", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "{}",
        r.text
    );
    let r = raw(&app, "GET", "/api/v1", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "{}",
        r.text
    );
    let r = raw(&app, "PUT", "/api/v1/bases", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::METHOD_NOT_ALLOWED, "METHOD_NOT_ALLOWED"),
        "{}",
        r.text
    );
    assert!(
        r.allow.unwrap_or_default().contains("GET"),
        "Allow 头要保留"
    );
    let r = raw(&app, "GET", "/nope", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "没有前端目录时非 /api 路径也是 JSON：{}",
        r.text
    );
}

#[tokio::test]
async fn web_dir_serves_spa_but_api_stays_json() {
    let dir = std::env::temp_dir().join(format!("mt-api-spa-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>mtable</title>",
    )
    .unwrap();
    std::fs::write(dir.join("assets/app.js"), "console.log(1)").unwrap();
    let app = common::cold_app_with_web(Some(dir.clone()));

    // 深层路径回退 index.html（History 路由）；静态文件按类型返回
    let r = raw(&app, "GET", "/bases/abc/tables/def", None, "").await;
    assert_eq!(
        (r.status.as_u16(), r.text.as_str()),
        (200, "<!doctype html><title>mtable</title>"),
        "{}",
        r.text
    );
    let r = raw(&app, "GET", "/", None, "").await;
    assert_eq!(
        (r.status.as_u16(), r.text.as_str()),
        (200, "<!doctype html><title>mtable</title>"),
        "{}",
        r.text
    );
    let r = raw(&app, "GET", "/assets/app.js", None, "").await;
    assert_eq!(r.status, OK, "{}", r.text);
    assert_eq!(r.text, "console.log(1)");
    assert!(
        r.content_type.unwrap_or_default().contains("javascript"),
        "静态文件要带 Content-Type"
    );

    // /api 下的未知路径不能被 index.html 吃掉
    let r = raw(&app, "GET", "/api/v1/nope", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "{}",
        r.text
    );
    let r = raw(&app, "GET", "/api/nope", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "{}",
        r.text
    );

    // 目录里没有 index.html → 不启用托管
    let app = common::cold_app_with_web(Some(dir.join("missing")));
    let r = raw(&app, "GET", "/bases/abc", None, "").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (NOT_FOUND, "ROUTE_NOT_FOUND"),
        "{}",
        r.text
    );

    std::fs::remove_dir_all(&dir).unwrap();
}
