//! F1 数字显示格式（合同 F1-contract §1–§3）走一遍真实 HTTP + 真库 + 真文件存储：
//! 数字字段 options 的建 / 读 / PATCH 合并、非法组合报到 options.*、公式与汇总的 display、
//! 以及值、统计与机器导出保持原值口径。需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use common::{HOST, ORIGIN, call, code, obj, test_db_url};
use mt_api::{router, state::AppState};
use mt_db::{Actor, DbConfig, Pools, ensure_default_workspace, migrate};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOM: &str = "\u{FEFF}";

/// 一个 Base、两张表，带指向临时目录的文件存储（导出要用）：
/// - 流水「名称 / 金额（currency ¥ 2 位）/ 使用率（percent 3 位）/ 进度（progress）/ 评分（rating，上限 10）」
///   + 公式「金额占比」= 金额 / 100（resultType number，display percent 1 位）；
/// - 客户「名称」+ 关联「流水」（多条）+ 条件汇总「合计」= 流水全表金额 sum（display currency）。
struct Rig {
    app: Router,
    dir: PathBuf,
    flow: String,
    view: String,
    customer: String,
    name: String,
    amount: String,
    rate: String,
    progress: String,
    score: String,
    ratio: String,
    total: String,
    link: String,
}

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field_id(t: &Value, name: &str) -> String {
    t["fields"]
        .as_array()
        .expect("有 fields")
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn options_of(t: &Value, name: &str) -> Value {
    t["fields"]
        .as_array()
        .expect("有 fields")
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["options"]
        .clone()
}

/// 数值一律按 f64 比较：库里 20 和 20.0 是同一个原值。
fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("不是数字：{v}"))
}

async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mt-number-format-{}-{}",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(AppState::with_actor(pools, actor).with_storage(storage.clone()));

    let tag = &uuid::Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("数字格式测试 {tag}") })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let base_id = id(&b);

    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({
            "name": "流水",
            "primaryFieldName": "名称",
            "fields": [
                { "name": "金额", "type": "number", "options": { "format": "currency", "symbol": "¥", "precision": 2 } },
                { "name": "使用率", "type": "number", "options": { "format": "percent", "precision": 3 } },
                { "name": "进度", "type": "number", "options": { "format": "progress" } },
                { "name": "评分", "type": "number", "options": { "format": "rating", "max": 10 } }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let flow = id(&t);
    let view = t["views"][0]["id"].as_str().unwrap().to_string();
    let (name, amount, rate, progress, score) = (
        field_id(&t, "名称"),
        field_id(&t, "金额"),
        field_id(&t, "使用率"),
        field_id(&t, "进度"),
        field_id(&t, "评分"),
    );

    let (st, c) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({ "name": "客户", "primaryFieldName": "名称" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    let customer = id(&c);
    let (st, l) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{customer}/fields"),
        Some(json!({ "name": "流水", "type": "link", "options": { "tableId": flow, "multiple": true } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let link = id(&l);

    let (st, f) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{flow}/fields"),
        Some(json!({ "name": "金额占比", "type": "formula", "options": {
            "expression": format!("{{{amount}}} / 100"), "resultType": "number",
            "display": { "format": "percent", "precision": 1 }
        } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f}");
    let ratio = id(&f);

    // 条件汇总不能以本表为目标，所以放在客户表里、指向流水。
    let (st, f) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{customer}/fields"),
        Some(
            json!({ "name": "合计", "type": "conditionalRollup", "options": {
            "tableId": flow, "targetFieldId": amount, "agg": "sum",
            "display": { "format": "currency" }
        } }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f}");
    let total = id(&f);

    Some(Rig {
        app,
        dir,
        flow,
        view,
        customer,
        name,
        amount,
        rate,
        progress,
        score,
        ratio,
        total,
        link,
    })
}

async fn request(app: &Router, method: &str, path: &str, body: Value, status: u16) -> Value {
    let (st, v) = call(app, method, path, Some(body)).await;
    assert_eq!(st.as_u16(), status, "{v}");
    v
}

/// 建字段被拒：400 VALIDATION_FAILED，且 details.field 指到给定的 options.* 键。
async fn rejected_field(app: &Router, table: &str, field: Value, key: &str) {
    let (st, e) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/fields"),
        Some(field.clone()),
    )
    .await;
    assert_eq!(
        (st.as_u16(), code(&e)),
        (400, "VALIDATION_FAILED"),
        "{field} -> {e}"
    );
    assert_eq!(e["error"]["details"]["field"], key, "{field} -> {e}");
}

/// 两条流水：金额 12.5 / 7.5，使用率 0.125 / 0.375，进度 1.2 / 0.5，评分 3 / 空；
/// 一个客户关联这两条。
async fn seed(r: &Rig) {
    let path = format!("/api/v1/tables/{}/records", r.flow);
    let a = request(
        &r.app,
        "POST",
        &path,
        json!({ "data": obj(&[
            (&r.name, json!("甲")),
            (&r.amount, json!(12.5)),
            (&r.rate, json!(0.125)),
            (&r.progress, json!(1.2)),
            (&r.score, json!(3)),
        ]) }),
        201,
    )
    .await;
    let b = request(
        &r.app,
        "POST",
        &path,
        json!({ "data": obj(&[
            (&r.name, json!("乙")),
            (&r.amount, json!(7.5)),
            (&r.rate, json!(0.375)),
            (&r.progress, json!(0.5)),
        ]) }),
        201,
    )
    .await;
    let customer_name = field_id(
        &request(
            &r.app,
            "GET",
            &format!("/api/v1/tables/{}", r.customer),
            json!({}),
            200,
        )
        .await,
        "名称",
    );
    let (st, c) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.customer),
        Some(json!({ "data": obj(&[
            (&customer_name, json!("客户甲")),
            (&r.link, json!([id(&a), id(&b)])),
        ]) })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
}

async fn search(app: &Router, table: &str, body: Value) -> Value {
    request(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/records/search"),
        body,
        200,
    )
    .await
}

/// 发导出请求，拿到状态码和原始字节。
async fn export(app: &Router, view_id: &str, body: Value) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/views/{view_id}/export"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, bytes.to_vec())
}

/// 建字段回读一致；PATCH 逐键合并：切格式清掉不相关的键，只改 precision 时格式保持（合同 §1–§2）。
#[tokio::test]
async fn number_options_round_trip_and_patch_merge() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let path = format!("/api/v1/tables/{}", r.flow);
    let t = request(&r.app, "GET", &path, json!({}), 200).await;
    assert_eq!(
        options_of(&t, "金额"),
        json!({ "precision": 2, "format": "currency", "symbol": "¥" })
    );
    assert_eq!(
        options_of(&t, "使用率"),
        json!({ "precision": 3, "format": "percent" })
    );
    assert_eq!(
        options_of(&t, "进度"),
        json!({ "precision": 2, "format": "progress", "max": 1 })
    );
    assert_eq!(
        options_of(&t, "评分"),
        json!({ "precision": 2, "format": "rating", "max": 10 })
    );

    let patch = |options: Value| {
        let (app, path, options) = (
            r.app.clone(),
            format!("/api/v1/fields/{}", r.amount),
            options,
        );
        async move { request(&app, "PATCH", &path, json!({ "options": options }), 200).await }
    };
    // currency → percent：响应里 symbol 消失，precision 保持。
    let f = patch(json!({ "format": "percent" })).await;
    assert_eq!(
        f["options"],
        json!({ "precision": 2, "format": "percent" }),
        "{f}"
    );
    // 只改 precision：format 保持。
    let f = patch(json!({ "precision": 0 })).await;
    assert_eq!(
        f["options"],
        json!({ "precision": 0, "format": "percent" }),
        "{f}"
    );
    // percent → currency 没带 symbol：取默认 ¥。
    let f = patch(json!({ "format": "currency" })).await;
    assert_eq!(
        f["options"],
        json!({ "precision": 0, "format": "currency", "symbol": "¥" }),
        "{f}"
    );
    // 同一格式下只改 symbol；改回普通数字后 symbol 清掉，回到旧形状。
    let f = patch(json!({ "symbol": "$" })).await;
    assert_eq!(
        f["options"],
        json!({ "precision": 0, "format": "currency", "symbol": "$" }),
        "{f}"
    );
    let f = patch(json!({ "format": "number" })).await;
    assert_eq!(f["options"], json!({ "precision": 0 }), "{f}");
    // 回读与最后一次 PATCH 的响应一致；其它数字字段没被带动。
    let t = request(&r.app, "GET", &path, json!({}), 200).await;
    assert_eq!(options_of(&t, "金额"), json!({ "precision": 0 }));
    assert_eq!(
        options_of(&t, "评分"),
        json!({ "precision": 2, "format": "rating", "max": 10 })
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 非法组合 → 400 VALIDATION_FAILED，details.field 指到 options.*（合同 §1、§3）。
#[tokio::test]
async fn invalid_combinations_report_options_keys() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    for (options, key) in [
        // 错配 symbol：非 currency 格式带了符号。
        (
            json!({ "format": "percent", "symbol": "¥" }),
            "options.symbol",
        ),
        (json!({ "symbol": "$" }), "options.symbol"),
        // 符号过长、含控制字符、空串。
        (
            json!({ "format": "currency", "symbol": "￥".repeat(13) }),
            "options.symbol",
        ),
        (
            json!({ "format": "currency", "symbol": "¥\n" }),
            "options.symbol",
        ),
        (
            json!({ "format": "currency", "symbol": " " }),
            "options.symbol",
        ),
        // 错配 max：非 progress / rating 带了上限。
        (json!({ "max": 1 }), "options.max"),
        (
            json!({ "format": "currency", "symbol": "¥", "max": 1 }),
            "options.max",
        ),
        // 进度上限非正数；评分上限非整数或超过 10。
        (json!({ "format": "progress", "max": 0 }), "options.max"),
        (json!({ "format": "progress", "max": -2 }), "options.max"),
        (json!({ "format": "rating", "max": 2.5 }), "options.max"),
        (json!({ "format": "rating", "max": 11 }), "options.max"),
        (json!({ "format": "rating", "max": 0 }), "options.max"),
    ] {
        rejected_field(
            &r.app,
            &r.flow,
            json!({ "name": "非法", "type": "number", "options": options }),
            key,
        )
        .await;
    }
    // PATCH 同样报：切格式时显式带了不相关的键。
    let (st, e) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/fields/{}", r.amount),
        Some(json!({ "options": { "format": "progress", "symbol": "¥" } })),
    )
    .await;
    assert_eq!((st.as_u16(), code(&e)), (400, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "options.symbol", "{e}");
    let (st, e) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/fields/{}", r.amount),
        Some(json!({ "options": { "format": "rating", "max": 11 } })),
    )
    .await;
    assert_eq!((st.as_u16(), code(&e)), (400, "VALIDATION_FAILED"), "{e}");
    assert_eq!(e["error"]["details"]["field"], "options.max", "{e}");
    // 被拒的 PATCH 不落库。
    let t = request(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.flow),
        json!({}),
        200,
    )
    .await;
    assert_eq!(
        options_of(&t, "金额"),
        json!({ "precision": 2, "format": "currency", "symbol": "¥" })
    );
    // 形状错误（precision 越界、未知键）仍是 400 VALIDATION_FAILED。
    for options in [
        json!({ "precision": 9 }),
        json!({ "format": "scientific" }),
        json!({ "format": "percent", "colour": "red" }),
        json!({ "format": 3 }),
    ] {
        let (st, e) = call(
            &r.app,
            "POST",
            &format!("/api/v1/tables/{}/fields", r.flow),
            Some(json!({ "name": "非法", "type": "number", "options": options })),
        )
        .await;
        assert_eq!(
            (st.as_u16(), code(&e)),
            (400, "VALIDATION_FAILED"),
            "{options} -> {e}"
        );
    }
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 值、统计与机器导出保持原值口径：不乘 100、不加符号、不除以上限（合同 §1、F1-3）。
#[tokio::test]
async fn values_stats_and_machine_export_keep_raw_numbers() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    seed(&r).await;

    // 列表：数字在 data、公式结果在 derived，都是原值。
    let page = search(&r.app, &r.flow, json!({})).await;
    let rows = page["records"].as_array().expect("有 records");
    assert_eq!(rows.len(), 2, "{page}");
    let rec = |n: &str| {
        rows.iter()
            .find(|rec| rec["data"][r.name.as_str()] == n)
            .unwrap_or_else(|| panic!("没有 {n}：{page}"))
    };
    for (rec, amount, rate, progress, score) in [
        (rec("甲"), 12.5, 0.125, 1.2, Some(3.0)),
        (rec("乙"), 7.5, 0.375, 0.5, None),
    ] {
        let data = &rec["data"];
        assert_eq!(num(&data[&r.amount]), amount, "{rec}");
        assert_eq!(num(&data[&r.rate]), rate, "{rec}");
        assert_eq!(num(&data[&r.progress]), progress, "{rec}");
        match score {
            Some(s) => assert_eq!(num(&data[&r.score]), s, "{rec}"),
            None => assert_eq!(data[&r.score], Value::Null, "{rec}"),
        }
        assert_eq!(num(&rec["derived"][&r.ratio]), amount / 100.0, "{rec}");
    }
    // 单条读取同样不格式化。
    let one = request(
        &r.app,
        "GET",
        &format!("/api/v1/records/{}", id(&rows[0])),
        json!({}),
        200,
    )
    .await;
    assert_eq!(num(&one["data"][&r.amount]), 12.5, "{one}");
    // 带 display 的条件汇总值也是原值：12.5 + 7.5 = 20。
    let page = search(&r.app, &r.customer, json!({})).await;
    assert_eq!(
        num(&page["records"][0]["derived"][&r.total]),
        20.0,
        "{page}"
    );

    // 列底统计：sum / avg 是原值，count 是整数。
    let stats = request(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/stats", r.view),
        json!({ "aggregates": [
            { "fieldId": r.amount, "fn": "sum" },
            { "fieldId": r.amount, "fn": "count" },
            { "fieldId": r.rate, "fn": "sum" },
            { "fieldId": r.score, "fn": "avg" }
        ] }),
        200,
    )
    .await;
    let group = &stats["groups"][0];
    assert_eq!(group["count"], 2, "{stats}");
    assert_eq!(num(&group["values"]["0"]), 20.0, "{stats}");
    assert_eq!(num(&group["values"]["1"]), 2.0, "{stats}");
    assert_eq!(num(&group["values"]["2"]), 0.5, "{stats}");
    assert_eq!(num(&group["values"]["3"]), 3.0, "{stats}");

    // 机器导出（CSV）：数字原值 + 仅补零到字段精度，没有货币符号、没有百分号、不除以上限。
    let (st, bytes) = export(&r.app, &r.view, json!({ "format": "csv" })).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let body = String::from_utf8(bytes.to_vec()).expect("UTF-8");
    assert!(
        body.contains(&format!("{BOM}名称,金额,使用率,进度,评分,金额占比\r\n")),
        "{body:?}"
    );
    assert!(
        body.contains("甲,12.50,0.125,1.20,3.00,0.125\r\n"),
        "原值口径，不带符号 / 百分号：{body:?}"
    );
    assert!(body.contains("乙,7.50,0.375,0.50,,0.075\r\n"), "{body:?}");
    assert!(!body.contains('¥') && !body.contains('%'), "{body:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 公式 / 汇总 / 条件汇总的 display：只对数值结果开放，按合同序列化（合同 §3）。
#[tokio::test]
async fn formula_and_rollup_display_follow_result_type() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 公式（resultType number）带 display.percent：响应与回读一致。
    let t = request(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.flow),
        json!({}),
        200,
    )
    .await;
    let ratio = json!({
        "expression": format!("{{{}}} / 100", r.amount),
        "resultType": "number",
        "display": { "format": "percent", "precision": 1 }
    });
    assert_eq!(options_of(&t, "金额占比"), ratio, "{t}");
    // 条件汇总（sum）带 display.currency：缺省符号补成 ¥，旧键不变。
    let c = request(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.customer),
        json!({}),
        200,
    )
    .await;
    let total = options_of(&c, "合计");
    assert_eq!(total.as_object().unwrap().len(), 5, "{total}");
    assert_eq!(
        total["display"],
        json!({ "format": "currency", "symbol": "¥" }),
        "{total}"
    );
    let add = |table: &str, field: Value| {
        let (app, path, field) = (
            r.app.clone(),
            format!("/api/v1/tables/{table}/fields"),
            field,
        );
        async move { request(&app, "POST", &path, field, 201).await }
    };
    // 不带 display 的公式没有这个键；currency / progress / rating 的默认值同数字字段。
    let f = add(
        &r.flow,
        json!({ "name": "双倍金额", "type": "formula", "options": {
            "expression": format!("{{{}}} * 2", r.amount), "resultType": "number"
        } }),
    )
    .await;
    assert!(f["options"].get("display").is_none(), "{f}");
    let f = add(
        &r.flow,
        json!({ "name": "评分上限", "type": "formula", "options": {
            "expression": format!("{{{}}}", r.score), "resultType": "number",
            "display": { "format": "rating" }
        } }),
    )
    .await;
    assert_eq!(
        f["options"]["display"],
        json!({ "format": "rating", "max": 5 }),
        "{f}"
    );
    // resultType 不是 number 的公式不能带 display；display 内部的搭配错误报 options.display.<键>。
    rejected_field(
        &r.app,
        &r.flow,
        json!({ "name": "名称文本", "type": "formula", "options": {
            "expression": format!("{{{}}}", r.name), "resultType": "text",
            "display": { "format": "percent" }
        } }),
        "options.display",
    )
    .await;
    rejected_field(
        &r.app,
        &r.flow,
        json!({ "name": "坏的显示", "type": "formula", "options": {
            "expression": "1", "resultType": "number", "display": { "format": "percent", "max": 1 }
        } }),
        "options.display.max",
    )
    .await;

    // 汇总：sum 可以带 display；count 不能。
    let f = add(
        &r.customer,
        json!({ "name": "客户合计", "type": "rollup", "options": {
            "linkFieldId": r.link, "targetFieldId": r.amount, "agg": "sum",
            "display": { "format": "currency", "symbol": "$" }
        } }),
    )
    .await;
    assert_eq!(
        f["options"]["display"],
        json!({ "format": "currency", "symbol": "$" }),
        "{f}"
    );
    rejected_field(
        &r.app,
        &r.customer,
        json!({ "name": "笔数", "type": "rollup", "options": {
            "linkFieldId": r.link, "targetFieldId": r.name, "agg": "count",
            "display": { "format": "percent" }
        } }),
        "options.display",
    )
    .await;
    // 条件汇总同一规则。
    rejected_field(
        &r.app,
        &r.customer,
        json!({ "name": "笔数", "type": "conditionalRollup", "options": {
            "tableId": r.flow, "targetFieldId": r.name, "agg": "count",
            "display": { "format": "percent" }
        } }),
        "options.display",
    )
    .await;
    // 带 display 的汇总值仍是原值：12.5 + 7.5 = 20。
    seed(&r).await;
    let page = search(&r.app, &r.customer, json!({})).await;
    assert_eq!(num(&page["records"][0]["derived"][id(&f)]), 20.0, "{page}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 汇总列的 display 建好后还能改：口径（linkFieldId / targetFieldId / agg / filter）不变就放行，改 agg 仍 400。
#[tokio::test]
async fn rollup_display_can_be_patched_but_not_the_scope() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 口径：关联字段 / 被汇总字段 / 聚合方式 / 筛选（filter 可省略）。
    let scope = json!({
        "linkFieldId": r.link, "targetFieldId": r.amount, "agg": "sum", "filter": null
    });
    let mut with_currency = scope.clone();
    with_currency["display"] = json!({ "format": "currency" });
    let f = request(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.customer),
        json!({ "name": "客户合计", "type": "rollup", "options": with_currency }),
        201,
    )
    .await;
    let rollup = id(&f);
    let path = format!("/api/v1/fields/{rollup}");
    let table = format!("/api/v1/tables/{}", r.customer);

    // 只改 display → 200，响应与回读都是新的显示格式。
    let mut with_percent = scope.clone();
    with_percent["display"] = json!({ "format": "percent" });
    let p = request(
        &r.app,
        "PATCH",
        &path,
        json!({ "options": with_percent }),
        200,
    )
    .await;
    assert_eq!(
        p["options"],
        json!({ "linkFieldId": r.link, "targetFieldId": r.amount, "agg": "sum", "filter": null, "display": { "format": "percent" } }),
        "{p}"
    );
    let t = request(&r.app, "GET", &table, json!({}), 200).await;
    assert_eq!(options_of(&t, "客户合计"), p["options"], "{t}");
    // 去掉 display（回到继承来源字段）也可以。
    let p = request(&r.app, "PATCH", &path, json!({ "options": scope }), 200).await;
    assert!(p["options"].get("display").is_none(), "{p}");
    let t = request(&r.app, "GET", &table, json!({}), 200).await;
    assert_eq!(options_of(&t, "客户合计"), scope, "{t}");

    // 改 agg → 400，仍是原来那条「口径不能修改」；加 filter 同样算改口径。
    for (options, key) in [
        (
            json!({ "linkFieldId": r.link, "targetFieldId": r.amount, "agg": "count" }),
            "options",
        ),
        (
            json!({ "linkFieldId": r.link, "targetFieldId": r.amount, "agg": "sum",
                    "filter": { "conj": "and", "children": [] } }),
            "options",
        ),
    ] {
        let (st, e) = call(&r.app, "PATCH", &path, Some(json!({ "options": options }))).await;
        assert_eq!((st.as_u16(), code(&e)), (400, "VALIDATION_FAILED"), "{e}");
        assert_eq!(e["error"]["details"]["field"], key, "{e}");
        assert!(
            e["error"]["message"].as_str().unwrap().contains("口径"),
            "{e}"
        );
    }
    let t = request(&r.app, "GET", &table, json!({}), 200).await;
    assert_eq!(options_of(&t, "客户合计"), scope, "{t}");
    let _ = std::fs::remove_dir_all(&r.dir);
}
