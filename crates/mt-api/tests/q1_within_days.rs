//! Q1-3 走真实 HTTP（docs/实施方案/09-筛选与分组.md#q1）：`is_within` 的 `{kind, n}` 在列表、保存视图重载、看板、
//! 统计、导出、仪表盘组件、公开分享里走同一套解析，命中同一批记录；n 不合法在进 SQL 前就按路径被拒。
//! 日期相对「今天」（Asia/Shanghai）造，服务端的 now 不可注入。需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use common::{HOST, ORIGIN, call, code, send_h, test_db_url};
use mt_api::{router, state::AppState};
use mt_db::{Actor, DbConfig, Pools, ensure_default_workspace, migrate};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;

const TZ: Tz = Tz::Asia__Shanghai;
const TZ_NAME: &str = "Asia/Shanghai";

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

fn days(field: &str, kind: &str, n: u32) -> Value {
    json!({ "conj": "and", "children": [{ "fieldId": field, "op": "is_within", "value": { "kind": kind, "n": n } }] })
}

fn day(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// 某个上海日子的本地零点，写成 RFC3339（时间戳列的值）。
fn midnight(d: NaiveDate) -> String {
    TZ.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn titles(rows: &[Value], title: &str) -> Vec<String> {
    let mut v: Vec<String> = rows
        .iter()
        .map(|r| r["data"][title].as_str().unwrap_or("").to_string())
        .collect();
    v.sort();
    v
}

/// 公开分享的行用 cells（按字段 id）而不是 data。
fn cell_titles(rows: &[Value], title: &str) -> Vec<String> {
    let mut v: Vec<String> = rows
        .iter()
        .map(|r| r["cells"][title].as_str().unwrap_or("").to_string())
        .collect();
    v.sort();
    v
}

/// 期望按同一规则排序，断言只看集合。
fn sorted(names: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn q1_3_days_filter_hits_the_same_records_on_every_path() {
    let Some(url) = test_db_url() else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 服务端的「现在」不可注入：样本按上海日历相对今天造，离本地午夜不足 10 分钟时今天可能在跑的过程中翻转，
    // 这种时段直接跳过并说明原因（其余断言由可注入 now 的 mt-db 用例覆盖）。
    let now = Utc::now();
    {
        use chrono::Timelike;
        let local = now.with_timezone(&TZ);
        let since_midnight = local.num_seconds_from_midnight();
        let to_midnight = 86_400 - since_midnight;
        if since_midnight < 600 || to_midnight < 600 {
            eprintln!(
                "q1_within_days: 距上海午夜不足 10 分钟（{}），跳过以免今天在跑的过程中翻转",
                local
            );
            return;
        }
    }
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir: PathBuf = std::env::temp_dir().join(format!("mt-q1-{}", uuid::Uuid::now_v7()));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(AppState::with_actor(pools.clone(), actor).with_storage(storage));

    let tag = &uuid::Uuid::now_v7().simple().to_string()[26..];
    let (_, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("Q1 {tag}") })),
    )
    .await;
    let bid = id(&b);
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/tables"),
        Some(json!({
            "name": "任务", "primaryFieldName": "标题",
            "fields": [
                { "name": "状态", "type": "singleSelect", "options": { "choices": [{ "name": "待办" }, { "name": "完成" }] } },
                { "name": "金额", "type": "number" },
                { "name": "截止日", "type": "date" },
                { "name": "完成时间", "type": "dateTime" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let tid = id(&t);
    let grid = t["views"][0]["id"].as_str().unwrap().to_string();
    let title = field_id(&t, "标题");
    let due = field_id(&t, "截止日");
    let done = field_id(&t, "完成时间");
    let amount = field_id(&t, "金额");

    // ───────────── 样本：相对今天 ─────────────
    let today = now.with_timezone(&TZ).date_naive();
    let mut inserts = Vec::new();
    for (name, offset) in [
        ("四天前", -4),
        ("三天前", -3),
        ("前天", -2),
        ("昨天", -1),
        ("今天", 0),
        ("明天", 1),
        ("后天", 2),
        ("大后天", 3),
        ("第四天", 4),
    ] {
        let d = today + Duration::days(offset);
        inserts.push(json!({ "data": { (&title): name, (&due): day(d), (&amount): offset.unsigned_abs() + 1 } }));
    }
    // 时间戳列：明天零点 / 今天 23:00 / 第四天零点 / 空
    inserts.push(
        json!({ "data": { (&title): "明早完成", (&done): midnight(today + Duration::days(1)) } }),
    );
    inserts.push(json!({ "data": { (&title): "今晚完成", (&done): format!("{}T23:00:00.000+08:00", day(today)) } }));
    inserts.push(json!({ "data": { (&title): "第四天零点完成", (&done): midnight(today + Duration::days(4)) } }));
    inserts.push(json!({ "data": { (&title): "没填" } }));
    let (st, r) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{tid}/records/bulk"),
        Some(json!({ "inserts": inserts })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");

    let next3 = sorted(&["大后天", "后天", "明天"]);
    let past3 = sorted(&["三天前", "前天", "昨天"]);

    // ───────────── 1. 列表：请求里的筛选 ─────────────
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/records/search"),
        Some(json!({ "filter": days(&due, "next_days", 3), "limit": 100, "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(
        titles(page["records"].as_array().unwrap(), &title),
        next3,
        "{}",
        page
    );
    assert_eq!(page["page"]["total"], 3);
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/records/search"),
        Some(json!({ "filter": days(&due, "past_days", 3), "limit": 100, "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(titles(page["records"].as_array().unwrap(), &title), past3);
    assert_eq!(page["page"]["total"], 3);
    // 时间戳列按上海本地午夜：明早零点命中（左闭），今晚 23:00 与第四天零点（右开）不命中
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/records/search"),
        Some(json!({ "filter": days(&done, "next_days", 3), "limit": 100, "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(
        titles(page["records"].as_array().unwrap(), &title),
        sorted(&["明早完成"])
    );

    // ───────────── 2. n 不合法：进 SQL 前被拒，details.field 指到路径 ─────────────
    for (value, field) in [
        (
            json!({ "kind": "next_days", "n": 0 }),
            "filter.is_within.value.n",
        ),
        (
            json!({ "kind": "past_days", "n": "3" }),
            "filter.is_within.value.n",
        ),
        (json!({ "kind": "next_days" }), "filter.is_within.value.n"),
        (
            json!({ "kind": "tomorrow", "n": 3 }),
            "filter.is_within.value.kind",
        ),
    ] {
        let (st, e) = call(
            &app,
            "POST",
            &format!("/api/v1/views/{grid}/records/search"),
            Some(json!({ "filter": { "conj": "and", "children": [{ "fieldId": due, "op": "is_within", "value": value }] }, "timeZone": TZ_NAME })),
        )
        .await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
            "{value} -> {e}"
        );
        assert_eq!(e["error"]["details"]["field"], field, "{value} -> {e}");
    }

    // ───────────── 3. 统计 ─────────────
    let (st, s) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/stats"),
        Some(json!({ "aggregates": [{ "fieldId": title, "fn": "count" }, { "fieldId": amount, "fn": "sum" }], "filter": days(&due, "past_days", 3), "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s}");
    let groups = s["groups"].as_array().unwrap();
    assert_eq!(
        (
            groups.len(),
            groups[0]["count"].as_i64(),
            groups[0]["values"]["0"].as_i64()
        ),
        (1, Some(3), Some(3))
    );
    assert_eq!(groups[0]["values"]["1"], 2 + 3 + 4);

    // ───────────── 4. 导出 ─────────────
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/views/{grid}/export"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "format": "csv", "filter": days(&due, "next_days", 3), "timeZone": TZ_NAME })
                .to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let rows = res
        .headers()
        .get("x-export-rows")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let csv = String::from_utf8_lossy(&bytes).to_string();
    assert_eq!(rows, "3", "{csv}");
    for name in ["明天", "后天", "大后天"] {
        assert!(csv.contains(name), "{csv}");
    }
    assert!(!csv.contains("第四天"), "{csv}");

    // ───────────── 5. 仪表盘组件 ─────────────
    let (st, d) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{bid}/dashboards"),
        Some(json!({ "name": "看板" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{d}");
    let did = id(&d);
    let (st, w) = call(
        &app,
        "POST",
        &format!("/api/v1/dashboards/{did}/widgets"),
        Some(json!({ "type": "metric", "title": "未来三天", "source": { "tableId": tid, "filter": days(&due, "next_days", 3), "aggregate": { "fieldId": title, "fn": "count" } } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{w}");
    let (st, data) = call(
        &app,
        "GET",
        &format!("/api/v1/dashboards/{did}/data?timeZone={TZ_NAME}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{data}");
    let ws = data["widgets"].as_array().unwrap();
    assert_eq!(
        (ws[0]["data"]["value"].as_f64(), ws[0]["error"].clone()),
        (Some(3.0), Value::Null),
        "{data}"
    );

    // ───────────── 6. 保存为视图筛选 → 重新加载 / 看板 ─────────────
    let (st, v) = call(
        &app,
        "PATCH",
        &format!("/api/v1/views/{grid}"),
        Some(json!({ "config": { "filter": days(&due, "next_days", 3) } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, got) = call(&app, "GET", &format!("/api/v1/views/{grid}"), None).await;
    assert_eq!(st, StatusCode::OK, "{got}");
    assert_eq!(
        got["config"]["filter"]["children"][0]["value"],
        json!({ "kind": "next_days", "n": 3 }),
        "保存的是相对日历，不是冻结成某天"
    );
    let (st, page) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/records/search"),
        Some(json!({ "limit": 100, "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(
        titles(page["records"].as_array().unwrap(), &title),
        next3,
        "不带筛选的搜索用视图保存的筛选"
    );
    let (st, page) = call(
        &app,
        "GET",
        &format!("/api/v1/views/{grid}/records?timeZone={TZ_NAME}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(
        titles(page["records"].as_array().unwrap(), &title),
        next3,
        "GET 列表重载"
    );
    let (st, kanban) = call(&app, "POST", &format!("/api/v1/tables/{tid}/views"), Some(json!({ "type": "kanban", "name": "看板", "config": { "groupFieldId": field_id(&t, "状态"), "filter": days(&due, "next_days", 3) } }))).await;
    assert_eq!(st, StatusCode::CREATED, "{kanban}");
    let kid = id(&kanban);
    let (st, stacks) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{kid}/kanban"),
        Some(json!({ "timeZone": TZ_NAME })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stacks}");
    let total: i64 = stacks["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["count"].as_i64().unwrap())
        .sum();
    assert_eq!(total, 3, "{stacks}");

    // ───────────── 7. 公开分享：创建 / 打开 / 行 / 统计走同一解析 ─────────────
    let (st, link) = call(
        &app,
        "POST",
        &format!("/api/v1/views/{grid}/public-links"),
        Some(json!({ "fieldIds": [title, due], "password": null, "expiresAt": null })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CREATED,
        "相对日历不是动态值，可以发布：{link}"
    );
    let opened = send_h(
        &app,
        "POST",
        "/api/v1/public/shares/open",
        &[("host", HOST), ("origin", ORIGIN)],
        Some("application/json"),
        json!({ "token": link["token"], "password": null }).to_string(),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.text);
    let grant = opened.json["grant"].as_str().unwrap().to_string();
    let auth = format!("Bearer {grant}");
    let visitor = |path: &str, body: Value| {
        let app = app.clone();
        let auth = auth.clone();
        let path = path.to_string();
        async move {
            send_h(
                &app,
                "POST",
                &path,
                &[
                    ("host", HOST),
                    ("origin", ORIGIN),
                    ("authorization", auth.as_str()),
                ],
                Some("application/json"),
                body.to_string(),
            )
            .await
        }
    };
    let r = visitor(
        "/api/v1/public/shares/rows",
        json!({ "limit": 100, "timeZone": TZ_NAME }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        cell_titles(r.json["records"].as_array().unwrap(), &title),
        next3,
        "访客看到的行 = 视图保存的筛选"
    );
    let r = visitor(
        "/api/v1/public/shares/stats",
        json!({ "timeZone": TZ_NAME }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["count"], 3, "{}", r.text);
    // 请求里再收窄（按公开的截止日）：过去三天 ∩ 未来三天 = 空；筛选没被忽略
    let r = visitor(
        "/api/v1/public/shares/rows",
        json!({ "limit": 100, "timeZone": TZ_NAME, "filter": days(&due, "past_days", 3) }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        cell_titles(r.json["records"].as_array().unwrap(), &title),
        Vec::<String>::new(),
        "{}",
        r.text
    );
    let r = visitor(
        "/api/v1/public/shares/stats",
        json!({ "timeZone": TZ_NAME, "filter": days(&due, "past_days", 3) }),
    )
    .await;
    assert_eq!(
        (r.status, r.json["count"].as_i64()),
        (StatusCode::OK, Some(0)),
        "{}",
        r.text
    );
    let r = visitor(
        "/api/v1/public/shares/rows",
        json!({ "limit": 100, "timeZone": TZ_NAME, "filter": days(&due, "next_days", 0) }),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{}",
        r.text
    );
    assert_eq!(
        r.json["error"]["details"]["field"],
        "filter.is_within.value.n"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
