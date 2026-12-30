//! M5-A 导出（合同 docs/API-M5.md §2）走一遍真实 HTTP + 真文件存储：
//! 同步 CSV 流回浏览器、视图的筛选 / 排序 / 可见列与请求覆盖、同步超限 413、XLSX 与异步走 worker 的执行路径、
//! 上限 / 取消 / 删文件 / 任务列表。需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use chrono_tz::Tz;
use common::{HOST, ORIGIN, call, code, obj, test_db_url};
use mt_api::{router, state::AppState};
use mt_core::export::ExportLimits;
use mt_db::{
    Actor, DbConfig, Pools, ensure_default_workspace, exports, jobs,
    jobs::{JobKind, JobStatus},
    migrate,
    testing::expire_job_file_for_tests,
};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;

const TZ: Tz = Tz::Asia__Shanghai;
const BOM: &str = "\u{FEFF}";

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    storage: Arc<dyn Storage>,
    dir: PathBuf,
    base_id: String,
    table_id: String,
    view_id: String,
    title: String,
    status: String,
    todo: String,
    amount: String,
    due: String,
}

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

/// 一个 Base、一张表（标题 / 状态 / 金额 / 截止日）、五条记录、指向临时目录的文件存储。
async fn rig(limits: ExportLimits) -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mt-export-{}-{}",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(
        AppState::with_actor(pools.clone(), actor)
            .with_storage(storage.clone())
            .with_export_limits(limits),
    );

    let tag = &uuid::Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("导出测试 {tag}") })),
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
            "primaryFieldName": "标题",
            "fields": [
                { "name": "状态", "type": "singleSelect",
                  "options": { "choices": [ { "name": "待办" }, { "name": "完成" } ] } },
                { "name": "金额", "type": "number", "options": { "precision": 2 } },
                { "name": "截止日", "type": "date" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let table_id = id(&t);
    let view_id = t["views"][0]["id"].as_str().unwrap().to_string();
    let field = |name: &str| {
        t["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (title, status, amount, due) =
        (field("标题"), field("状态"), field("金额"), field("截止日"));
    let todo = t["fields"][1]["options"]["choices"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let done = t["fields"][1]["options"]["choices"][1]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, r) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table_id}/records/bulk"),
        Some(json!({ "inserts": [
            { "data": obj(&[(&title, json!("甲")), (&status, json!(todo)), (&amount, json!(100.5)), (&due, json!("2026-01-05"))]) },
            { "data": obj(&[(&title, json!("乙")), (&status, json!(done)), (&amount, json!(3000)), (&due, json!("2026-02-11"))]) },
            { "data": obj(&[(&title, json!("丙")), (&status, json!(todo)), (&amount, json!(20)), (&due, json!("2026-03-01"))]) },
            { "data": obj(&[(&title, json!("丁")), (&status, json!(done)), (&amount, Value::Null), (&due, json!("2026-04-20"))]) },
            { "data": obj(&[(&title, json!("戊, \"带引号\"")), (&status, json!(todo)), (&amount, json!(0)), (&due, Value::Null)]) }
        ] })),
    )
    .await;
    assert!(st.is_success(), "{r}");
    Some(Rig {
        app,
        pools,
        storage,
        dir,
        base_id,
        table_id,
        view_id,
        title,
        status,
        todo,
        amount,
        due,
    })
}

/// 发导出请求，拿到状态码、响应头、原始字节。
async fn export(app: &Router, view_id: &str, body: Value) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/views/{view_id}/export"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    raw(app, req).await
}

async fn get_file(app: &Router, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method("GET")
        .uri(path)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::empty())
        .unwrap();
    raw(app, req).await
}

async fn raw(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, bytes.to_vec())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("UTF-8")
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    h.get(name).and_then(|v| v.to_str().ok()).expect("有响应头")
}

fn job_id(h: &HeaderMap) -> String {
    header(h, "x-export-job").to_string()
}

/// 同步导出 CSV：文件流回浏览器、响应头齐全、任务行留档、再下一次一致。
async fn sync_csv_streams_the_file_and_keeps_a_job_row() {
    let Some(r) = rig(ExportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, h, bytes) = export(&r.app, &r.view_id, json!({ "format": "csv" })).await;
    assert_eq!(st, StatusCode::OK, "{}", text(&bytes));
    assert_eq!(header(&h, "content-type"), "text/csv; charset=utf-8");
    assert_eq!(header(&h, "x-export-rows"), "5");
    let cd = header(&h, "content-disposition");
    assert!(cd.starts_with("attachment; filename=\""), "{cd}");
    assert!(cd.contains("filename*=UTF-8''"), "{cd}");
    assert!(cd.ends_with(".csv"), "{cd}");
    let body = text(&bytes);
    assert!(body.starts_with(BOM), "UTF-8 带 BOM");
    assert!(
        body.contains(&format!("{BOM}标题,状态,金额,截止日\r\n")),
        "表头是字段名：{body:?}"
    );
    assert!(
        body.contains("甲,待办,100.50,2026-01-05\r\n"),
        "选项导出名字、数字按精度、日期 ISO：{body:?}"
    );
    assert!(
        body.contains("\"戊, \"\"带引号\"\"\",待办,0.00,\r\n"),
        "含逗号 / 引号的加引号，空值空着：{body:?}"
    );
    assert!(body.contains("丁,完成,,2026-04-20\r\n"), "{body:?}");
    assert!(body.ends_with("\r\n"), "每行 CRLF");

    let id = job_id(&h);
    let (st, job) = call(&r.app, "GET", &format!("/api/v1/exports/{id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(
        (
            job["status"].as_str(),
            job["rows"].as_i64(),
            job["format"].as_str(),
            job["fields"].as_str()
        ),
        (Some("done"), Some(5), Some("csv"), Some("visible"))
    );
    assert!(
        job["fileName"].as_str().unwrap().starts_with("流水-表格-"),
        "{}",
        job["fileName"]
    );
    assert!(job["fileName"].as_str().unwrap().ends_with(".csv"));
    assert!(job["progress"].is_object(), "进度留着：{job}");
    let (st, one) = call(&r.app, "GET", &format!("/api/v1/views/{}", r.view_id), None).await;
    assert_eq!(job["tableId"], one["tableId"], "{st}");
    assert_eq!(job["viewId"], r.view_id.as_str());
    assert!(job["size"].as_i64().unwrap() > 0);
    assert!(job["expiresAt"].is_string(), "结果文件有保留期：{job}");

    // 再下一次：字节一样
    let (st, _, again) = get_file(&r.app, &format!("/api/v1/exports/{id}/file")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again, bytes);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 数字导出原值（合同 §1.4：仅补零，不舍入）：0.125 precision=1 → 0.125、
/// 300 precision=2 → 300.00、0.5 precision=0 → 0.5、null → 空；调显示小数位不改变导出数据。
#[tokio::test]
async fn csv_numbers_export_the_original_value() {
    let Some(r) = rig(ExportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 补一个 precision=1 的单价和一个 precision=0 的数量；没排进 field_order 的字段按表顺序排在最后（§2.1）
    let (st, unit) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "单价", "type": "number", "options": { "precision": 1 } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{unit}");
    let (st, qty) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "数量", "type": "number", "options": { "precision": 0 } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{qty}");
    let (unit_id, qty_id) = (
        unit["id"].as_str().unwrap().to_string(),
        qty["id"].as_str().unwrap().to_string(),
    );
    let (st, res) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records/bulk", r.table_id),
        Some(json!({ "inserts": [
            { "data": obj(&[(&r.title, json!("己")), (&r.status, json!(r.todo)), (&unit_id, json!(0.125))]) },
            { "data": obj(&[(&r.title, json!("庚")), (&r.status, json!(r.todo)), (&r.amount, json!(300))]) },
            { "data": obj(&[(&r.title, json!("辛")), (&r.status, json!(r.todo)), (&qty_id, json!(0.5))]) },
            { "data": obj(&[(&r.title, json!("壬")), (&r.status, json!(r.todo)), (&unit_id, Value::Null)]) }
        ] })),
    )
    .await;
    assert!(st.is_success(), "{res}");
    let (st, _, bytes) = export(&r.app, &r.view_id, json!({ "format": "csv" })).await;
    assert_eq!(st, StatusCode::OK, "{}", text(&bytes));
    let body = text(&bytes);
    assert!(
        body.contains(&format!("{BOM}标题,状态,金额,截止日,单价,数量\r\n")),
        "新字段排在最后：{body:?}"
    );
    assert!(
        body.contains("己,待办,,,0.125,\r\n"),
        "0.125 precision=1 不舍入：{body:?}"
    );
    assert!(
        body.contains("庚,待办,300.00,,,\r\n"),
        "300 precision=2 补零到 300.00：{body:?}"
    );
    assert!(
        body.contains("辛,待办,,,,0.5\r\n"),
        "0.5 precision=0 原样：{body:?}"
    );
    assert!(body.contains("壬,待办,,,,\r\n"), "空值导空：{body:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 视图保存的筛选 / 排序 / 可见列决定导出；请求里传了以请求为准。
async fn view_settings_apply_and_the_request_overrides_them() {
    let Some(r) = rig(ExportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 视图：只看待办、按金额降序；藏起金额，列顺序 截止日 / 状态 / 标题
    let (st, v) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/views/{}", r.view_id),
        Some(json!({
            "config": {
                "filter": { "conj": "and", "children": [ { "fieldId": r.status, "op": "eq", "value": r.todo } ] },
                "sort": [ { "fieldId": r.amount, "direction": "desc" } ],
                "hiddenFieldIds": [ r.amount ],
                "fieldOrder": [ r.due, r.status, r.title ]
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _, bytes) = export(&r.app, &r.view_id, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{}", text(&bytes));
    let body = text(&bytes);
    assert_eq!(
        body,
        format!(
            "{BOM}截止日,状态,标题\r\n2026-01-05,待办,甲\r\n2026-03-01,待办,丙\r\n,待办,\"戊, \"\"带引号\"\"\"\r\n"
        ),
        "可见列按视图顺序、筛选排序生效：{body:?}"
    );

    // fields: all → 全部字段按表的顺序
    let (st, _, bytes) = export(&r.app, &r.view_id, json!({ "fields": "all" })).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        text(&bytes).starts_with(&format!("{BOM}标题,状态,金额,截止日\r\n")),
        "{}",
        text(&bytes)
    );

    // 请求覆盖：不要筛选、按标题排
    let (st, h, bytes) = export(
        &r.app,
        &r.view_id,
        json!({ "filter": null, "sort": [ { "fieldId": r.title, "direction": "desc" } ] }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(header(&h, "x-export-rows"), "5");
    assert!(
        text(&bytes).contains("\"戊, \"\"带引号\"\"\""),
        "{}",
        text(&bytes)
    );

    // 请求自带筛选：金额 ≥ 100
    let (st, h, bytes) = export(
        &r.app,
        &r.view_id,
        json!({ "filter": { "conj": "and", "children": [ { "fieldId": r.amount, "op": "gte", "value": 100 } ] } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(header(&h, "x-export-rows"), "2");
    let body = text(&bytes);
    assert!(
        body.contains(",甲\r\n") && body.contains(",乙\r\n"),
        "{body:?}"
    );
    assert!(!body.contains("丙,"), "{body:?}");

    // 时区不合法 → 400
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.view_id),
        Some(json!({ "timeZone": "火星/首都" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["field"], "timeZone");
    // 不认识的键 → 400
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.view_id),
        Some(json!({ "nope": 1 })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 同步超过上限 → 413 EXPORT_TOO_LARGE，行和文件都不留（前端改异步再发）。
async fn sync_over_the_limit_is_413_and_leaves_no_trace() {
    let limits = ExportLimits {
        sync_rows: 3,
        ..ExportLimits::default()
    };
    let Some(r) = rig(limits).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, _, bytes) = export(&r.app, &r.view_id, json!({ "format": "csv" })).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&bytes));
    let e: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(code(&e), "EXPORT_TOO_LARGE", "{e}");
    assert_eq!(
        (
            e["error"]["details"]["rows"].as_i64(),
            e["error"]["details"]["limit"].as_i64()
        ),
        (Some(5), Some(3)),
        "{e}"
    );
    let (st, list) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs", r.base_id),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["items"], json!([]), "任务不留：{list}");
    let left = match std::fs::read_dir(r.dir.join("exports")) {
        Ok(mut d) => d.next().is_some(),
        Err(_) => false,
    };
    assert!(!left, "文件也删掉");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// XLSX 一律异步、显式异步的 CSV：排队 → 认领 → 跑完 → 能下、有通知；内容与同步导出一致。
async fn async_exports_run_in_the_worker_path() {
    let Some(r) = rig(ExportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    // 同步的一份，留着比对
    let (_, _, sync_bytes) = export(&r.app, &r.view_id, json!({ "format": "csv" })).await;

    // XLSX：传了 async: false 也回 202
    let (st, job) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.view_id),
        Some(json!({ "format": "xlsx", "async": false })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["status"], "queued");
    assert_eq!(job["format"], "xlsx");
    assert!(
        job["fileName"].as_str().unwrap().ends_with(".xlsx"),
        "{}",
        job["fileName"]
    );
    assert!(job["startedAt"].is_null(), "{job}");
    // 还没跑：下文件 409 EXPORT_NOT_READY
    let xlsx_id = id(&job);
    let (st, _, bytes) = get_file(&r.app, &format!("/api/v1/exports/{xlsx_id}/file")).await;
    assert_eq!(st, StatusCode::CONFLICT, "{}", text(&bytes));
    let e: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        (code(&e), e["error"]["details"]["status"].as_str()),
        ("EXPORT_NOT_READY", Some("queued")),
        "{e}"
    );

    // 异步 CSV
    let (st, job) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.view_id),
        Some(json!({ "format": "csv", "async": true })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["status"], "queued");
    let csv_id = id(&job);

    // worker 认领：一次一个、按创建时间先拿到 XLSX 再拿到 CSV
    // （测试库里可能还有以前跑剩下的排队任务，先让它们被认领掉）
    async fn claim_until(r: &Rig, want: &str) {
        for _ in 0..50 {
            let claimed = jobs::claim_queued(&r.pools.meta, JobKind::Export, 1)
                .await
                .unwrap();
            assert_eq!(claimed.len(), 1, "没有排队的任务可认领了，还没拿到 {want}");
            if claimed[0].0.to_string() == want {
                return;
            }
        }
        panic!("认领了 50 个也没拿到 {want}");
    }
    claim_until(&r, &xlsx_id).await;
    let (st, job) = call(&r.app, "GET", &format!("/api/v1/exports/{xlsx_id}"), None).await;
    assert_eq!(
        (st, job["status"].as_str()),
        (StatusCode::OK, Some("running"))
    );
    claim_until(&r, &csv_id).await;

    // 跑完（worker 里就是这么调的）
    let ran = exports::run(
        &r.pools,
        r.storage.as_ref(),
        csv_id.parse().unwrap(),
        TZ,
        1_000_000,
        true,
    )
    .await
    .unwrap();
    assert_eq!(ran.rows, 5);
    let ran_x = exports::run(
        &r.pools,
        r.storage.as_ref(),
        xlsx_id.parse().unwrap(),
        TZ,
        1_000_000,
        true,
    )
    .await
    .unwrap();
    assert_eq!(ran_x.rows, 5);

    for (jid, ct, ext) in [
        (csv_id.as_str(), "text/csv; charset=utf-8", "csv"),
        (
            xlsx_id.as_str(),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsx",
        ),
    ] {
        let (st, job) = call(&r.app, "GET", &format!("/api/v1/exports/{jid}"), None).await;
        assert_eq!(st, StatusCode::OK, "{job}");
        assert_eq!(job["status"], "done", "{job}");
        assert_eq!(job["rows"], 5, "{job}");
        assert!(job["size"].as_i64().unwrap() > 0, "{job}");
        assert!(job["finishedAt"].is_string(), "{job}");
        assert_eq!(job["progress"]["processed"], 5, "{job}");
        let (st, h, bytes) = get_file(&r.app, &format!("/api/v1/exports/{jid}/file")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(header(&h, "content-type"), ct);
        assert_eq!(header(&h, "x-export-rows"), "5");
        assert!(header(&h, "content-disposition").ends_with(ext));
        if ext == "csv" {
            assert_eq!(bytes, sync_bytes, "异步与同步导出内容一致");
        } else {
            assert!(bytes.starts_with(b"PK"), "XLSX 是个 zip");
        }
    }

    // 两条 export_ready 通知，落到 Base（tableId / recordId 为空）
    let (st, inbox) = call(
        &r.app,
        "GET",
        "/api/v1/notifications?unread=true&limit=100",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inbox}");
    let ready: Vec<&Value> = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "export_ready" && n["baseId"] == r.base_id.as_str())
        .collect();
    assert_eq!(ready.len(), 2, "{inbox}");
    for n in ready {
        assert!(
            n["title"].as_str().unwrap().starts_with("导出完成："),
            "{n}"
        );
        assert!(n["body"].as_str().unwrap().starts_with("5 行 · "), "{n}");
        assert_eq!(n["baseId"], r.base_id.as_str(), "{n}");
        assert!(n["tableId"].is_null() && n["recordId"].is_null(), "{n}");
    }
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 同一视图同时进行的导出有上限；取消、删文件、任务列表。
async fn per_view_limit_cancel_and_delete_file() {
    let limits = ExportLimits {
        max_per_view: 2,
        ..ExportLimits::default()
    };
    let Some(r) = rig(limits).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let path = format!("/api/v1/views/{}/export", r.view_id);
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (st, job) = call(&r.app, "POST", &path, Some(json!({ "async": true }))).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{job}");
        ids.push(id(&job));
    }
    let (st, e) = call(&r.app, "POST", &path, Some(json!({ "async": true }))).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "JOB_IN_PROGRESS"),
        "{e}"
    );
    assert_eq!(
        (
            e["error"]["details"]["running"].as_i64(),
            e["error"]["details"]["limit"].as_i64()
        ),
        (Some(2), Some(2)),
        "{e}"
    );

    // 取消第一个：排队中的直接 cancelled；再删还是 204；下文件 409
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/exports/{}", ids[0]),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, job) = call(&r.app, "GET", &format!("/api/v1/exports/{}", ids[0]), None).await;
    assert_eq!(job["status"], "cancelled", "{job}");
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/exports/{}", ids[0]),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "已经结束的再删也 204");
    let (st, _, bytes) = get_file(&r.app, &format!("/api/v1/exports/{}/file", ids[0])).await;
    assert_eq!(st, StatusCode::CONFLICT, "{}", text(&bytes));
    // 名额腾出来了
    let (st, job) = call(&r.app, "POST", &path, Some(json!({ "async": true }))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let third = id(&job);

    // 跑完第二个 → 文件在；删 → 文件没、行还在、file_deleted_at 记上；再删 204；下文件 409
    exports::run(
        &r.pools,
        r.storage.as_ref(),
        ids[1].parse().unwrap(),
        TZ,
        1_000_000,
        false,
    )
    .await
    .unwrap();
    let row = jobs::get(&r.pools.meta, ids[1].parse().unwrap())
        .await
        .unwrap();
    let key = row.storage_key.clone().unwrap();
    assert!(r.storage.get(&key).await.unwrap().is_some());
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/exports/{}", ids[1]),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(r.storage.get(&key).await.unwrap().is_none(), "文件删了");
    assert!(
        jobs::get(&r.pools.meta, ids[1].parse().unwrap())
            .await
            .unwrap()
            .file_deleted_at
            .is_some()
    );
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/exports/{}", ids[1]),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, bytes) = get_file(&r.app, &format!("/api/v1/exports/{}/file", ids[1])).await;
    assert_eq!(st, StatusCode::CONFLICT, "{}", text(&bytes));

    // 任务列表：新的在前；limit 生效；不认识的参数 400；别的类型 id 当导出用 → 404
    let (st, list) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs", r.base_id),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{list}");
    assert_eq!(items[0]["id"], third.as_str(), "新的在前：{list}");
    assert!(items.iter().all(|j| j["jobType"] == "export"));
    let (st, list) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs?limit=1", r.base_id),
        None,
    )
    .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1),
        "{list}"
    );
    let (st, e) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs?foo=1", r.base_id),
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let (st, e) = call(
        &r.app,
        "GET",
        "/api/v1/exports/00000000-0000-0000-0000-000000000000",
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::NOT_FOUND, "RESOURCE_NOT_FOUND"),
        "{e}"
    );

    // 过期清理：把第二个的到期时间改到过去，worker 的清理该把文件删掉、行留着
    expire_job_file_for_tests(&r.pools.meta, ids[1].parse().unwrap())
        .await
        .unwrap();
    let expired = jobs::expired_files(&r.pools.meta, chrono::Utc::now())
        .await
        .unwrap();
    // 到期清单是全局的（测试库里有以前跑剩下的行），只认自己这一条
    let mine = expired
        .iter()
        .find(|e| e.id.to_string() == ids[1])
        .expect("到期的文件里有它");
    assert_eq!(mine.storage_key, key);
    // 没文件了 delete 也算成功（这个文件上一步已经删过）
    r.storage.delete(&mine.storage_key).await.unwrap();
    jobs::set_file_deleted(&r.pools.meta, mine.id)
        .await
        .unwrap();
    assert_eq!(
        jobs::status(&r.pools.meta, third.parse().unwrap())
            .await
            .unwrap(),
        Some(JobStatus::Queued)
    );
    let gone = jobs::prune(&r.pools.meta, chrono::Utc::now())
        .await
        .unwrap();
    // 清理是全局的：测试库里还有以前跑剩下的行，所以只断言自己这两条没了、排队中的还在
    assert!(gone >= 2, "取消的 + 文件删过的");
    for gone_id in &ids[..2] {
        assert_eq!(
            jobs::status(&r.pools.meta, gone_id.parse().unwrap())
                .await
                .unwrap(),
            None
        );
    }
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 五段按顺序跑：共用一个测试库和一条全局的任务队列，并行会互相认领。
#[tokio::test]
async fn m5a_export() {
    sync_csv_streams_the_file_and_keeps_a_job_row().await;
    view_settings_apply_and_the_request_overrides_them().await;
    sync_over_the_limit_is_413_and_leaves_no_trace().await;
    async_exports_run_in_the_worker_path().await;
    per_view_limit_cancel_and_delete_file().await;
}

#[tokio::test]
async fn linked_and_lookup_values_export_names_with_target_permissions() {
    let Some(r) = rig(ExportLimits::default()).await else {
        return;
    };
    let (st, target) = call(&r.app, "POST", &format!("/api/v1/bases/{}/tables", r.base_id), Some(json!({
        "name": "客户", "primaryFieldName": "名称", "fields": [
            { "name": "等级", "type": "singleSelect", "options": { "choices": [{ "name": "金牌" }] } }
        ]
    }))).await;
    assert_eq!(st, StatusCode::CREATED, "{target}");
    let target_id = id(&target);
    let primary = target["fields"][0]["id"].as_str().unwrap();
    let level = target["fields"][1]["id"].as_str().unwrap();
    let choice = target["fields"][1]["options"]["choices"][0]["id"]
        .as_str()
        .unwrap();
    let (st, customer) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{target_id}/records"),
        Some(json!({ "data": { primary: "客户甲", level: choice } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{customer}");
    let customer_id = id(&customer);
    let (st, link) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "关联客户", "type": "link", "options": { "tableId": target_id } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{link}");
    let link_id = id(&link);
    let (st, lookup) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "客户等级", "type": "rollup", "options": {
            "linkFieldId": link_id, "targetFieldId": level, "agg": "values"
        } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{lookup}");
    let (st, record) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table_id),
        Some(json!({ "data": { &r.title: "关联样例", &link_id: [customer_id] } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{record}");

    let (st, _, bytes) = export(&r.app, &r.view_id, json!({ "fields": "all" })).await;
    assert_eq!(st, StatusCode::OK, "{}", text(&bytes));
    let body = text(&bytes);
    assert!(body.contains("客户甲"), "{body}");
    assert!(body.contains("金牌"), "{body}");
    assert!(
        !body.contains(&customer_id) && !body.contains(choice),
        "{body}"
    );

    let target_uuid = uuid::Uuid::parse_str(&target_id).unwrap();
    let restricted = router(
        AppState::with_actor(r.pools.clone(), mt_db::DEFAULT_ACTOR)
            .with_storage(r.storage.clone())
            .policy(Arc::new(move |key| {
                if key.table_id == Some(target_uuid) {
                    mt_core::Scope::nothing()
                } else {
                    mt_core::Scope::all()
                }
            })),
    );
    let (st, _, bytes) = export(&restricted, &r.view_id, json!({ "fields": "all" })).await;
    assert_eq!(st, StatusCode::OK, "{}", text(&bytes));
    let body = text(&bytes);
    assert!(
        !body.contains("客户甲")
            && !body.contains("金牌")
            && !body.contains(&customer_id)
            && !body.contains(choice),
        "{body}"
    );
}
