//! X1 日历导出 .ics（合同 docs/API-M5.md §2.3；差距清单 X1-2 / X1-3）走真实 HTTP + 真文件存储：
//! 同步导出的文件形状（CRLF / 折行 / 全天排他边界 / 带时间 UTC / 中文与符号读回）、跨窗口去重与 UID 稳定、
//! 空日历、跳过空标题、非日历视图 / 缺区间 / 超长区间 / 标题不可见被拒、单窗上限与同步上限报错不截断、
//! 行权限下导出与源视图一致、权限变更后旧文件拒绝下载。需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use chrono_tz::Tz;
use common::{Client, HOST, ORIGIN, TURN, accept, call, code, invite, obj, owner, test_db_url};
use mt_api::{router, state::AppState};
use mt_core::{export::ExportLimits, ics::MAX_LINE_OCTETS, scope::Scope};
use mt_db::{
    Actor, DbConfig, Pools, ensure_default_workspace, exports, jobs, jobs::JobKind, migrate,
    testing::reset_auth_for_tests,
};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const TZ: Tz = Tz::Asia__Shanghai;
const FROM: &str = "2026-01-01";
const TO: &str = "2026-12-31";
const LONG_TITLE: &str = "季度复盘";

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    actor: Actor,
    storage: Arc<dyn Storage>,
    dir: PathBuf,
    base_id: String,
    table_id: String,
    grid_id: String,
    /// 开始字段是日期字段的日历视图
    day_view: String,
    /// 开始字段是日期时间字段的日历视图
    time_view: String,
    title: String,
    day: String,
    /// 结束日字段（日期）
    end: String,
    records: Vec<Value>,
}

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

async fn connect() -> Option<(Arc<Pools>, Actor)> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor = ensure_default_workspace(&pools.meta).await.unwrap();
    Some((pools, actor))
}

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mt-ics-{tag}-{}", Uuid::now_v7()))
}

/// 一个 Base、一张表（标题 / 开始日 / 结束日 / 开始时间）、六条记录、两个日历视图，指向临时目录的文件存储。
async fn rig(limits: ExportLimits) -> Option<Rig> {
    let (pools, actor) = connect().await?;
    let dir = temp_dir("export");
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(
        AppState::with_actor(pools.clone(), actor)
            .with_storage(storage.clone())
            .with_export_limits(limits),
    );
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("日历导出 {}", Uuid::now_v7().simple()) })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let base_id = id(&b);
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({
            "name": "日程",
            "primaryFieldName": "标题",
            "fields": [
                { "name": "开始日", "type": "date" },
                { "name": "结束日", "type": "date" },
                { "name": "开始时间", "type": "dateTime" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let table_id = id(&t);
    let grid_id = id(&t["views"][0]);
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
    let (title, day, end, time) = (
        field("标题"),
        field("开始日"),
        field("结束日"),
        field("开始时间"),
    );
    let (st, r) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table_id}/records/bulk"),
        Some(json!({ "inserts": [
            { "data": obj(&[(&title, json!("全天事件")), (&day, json!("2026-12-31"))]) },
            { "data": obj(&[(&title, json!("跨年事件, 含逗号; 分号\n换行")), (&day, json!("2026-06-01")), (&end, json!("2026-09-15"))]) },
            { "data": obj(&[(&title, json!("")), (&day, json!("2026-12-15"))]) },
            { "data": obj(&[(&title, json!("上午九点")), (&time, json!("2026-12-31T01:00:00.000Z"))]) },
            { "data": obj(&[(&title, json!("明年")), (&day, json!("2027-01-05"))]) },
            { "data": obj(&[(&title, json!(LONG_TITLE.repeat(60))), (&day, json!("2026-12-20"))]) }
        ] })),
    )
    .await;
    assert!(st.is_success(), "{r}");
    let records: Vec<Value> = r["inserted"].as_array().cloned().expect("bulk 返回记录");
    let (st, day_view) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table_id}/views"),
        Some(json!({ "type": "calendar", "name": "按天", "config": { "startFieldId": day, "endFieldId": end } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{day_view}");
    assert_eq!(day_view["config"]["startFieldId"], day);
    let (st, time_view) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table_id}/views"),
        Some(json!({ "type": "calendar", "name": "按时间", "config": { "startFieldId": time } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{time_view}");
    Some(Rig {
        app,
        pools,
        actor,
        storage,
        dir,
        base_id,
        table_id,
        grid_id,
        day_view: id(&day_view),
        time_view: id(&time_view),
        title,
        day,
        end,
        records,
    })
}

async fn raw(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, headers, bytes.to_vec())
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

/// 测试侧独立的最小 RFC 5545 读取器：展开折行（CRLF + 空格）、按 VEVENT 收集属性、反转义 TEXT。
/// 每个元素是一个 VEVENT 的 (名称, 参数, 值) 列表。
fn parse_ics(bytes: &[u8]) -> Vec<Vec<(String, Vec<String>, String)>> {
    let text = String::from_utf8(bytes.to_vec()).expect("UTF-8");
    assert!(text.ends_with("\r\n"), "文件以 CRLF 结尾");
    assert!(
        !text.replace("\r\n", "").contains(['\r', '\n']),
        "只能用 CRLF 换行"
    );
    let mut logical: Vec<String> = Vec::new();
    for line in text.split("\r\n") {
        if line.is_empty() {
            continue;
        }
        assert!(
            line.len() <= MAX_LINE_OCTETS,
            "物理行超过 75 八位组：{line}"
        );
        match (line.starts_with(' '), logical.last_mut()) {
            (true, Some(last)) => last.push_str(&line[1..]),
            _ => logical.push(line.to_owned()),
        }
    }
    let mut components: Vec<Vec<(String, Vec<String>, String)>> = Vec::new();
    let mut in_event = false;
    for line in &logical {
        let (name, value) = line.split_once(':').expect("属性要有冒号");
        if (name == "BEGIN" || name == "END") && value == "VCALENDAR" {
            continue;
        }
        if name == "BEGIN" || name == "END" {
            assert_eq!(value, "VEVENT", "只会有 VEVENT 组件");
            in_event = name == "BEGIN";
            if in_event {
                components.push(Vec::new());
            }
            continue;
        }
        if !in_event {
            continue;
        }
        let mut parts = name.split(';').map(str::to_owned);
        let mut out = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n') | Some('N') => out.push('\n'),
                    Some(o) => out.push(o),
                    None => {}
                },
                o => out.push(o),
            }
        }
        components.last_mut().expect("属性要在 VEVENT 里").push((
            parts.next().unwrap(),
            parts.collect(),
            out,
        ));
    }
    components
}

fn value<'a>(props: &'a [(String, Vec<String>, String)], name: &str) -> &'a str {
    &props
        .iter()
        .find(|(n, _, _)| n == name)
        .unwrap_or_else(|| panic!("缺少 {name}"))
        .2
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

fn record_id(r: &Rig, i: usize) -> &str {
    r.records[i]["id"].as_str().unwrap()
}

/// 认领排队中的导出任务直到拿到 want（测试库共用，别的测试文件也有排队任务），然后像 worker 一样跑完它。
async fn run_worker(r: &Rig, want: Uuid) {
    for _ in 0..50 {
        let claimed = jobs::claim_queued(&r.pools.meta, JobKind::Export, 5)
            .await
            .unwrap();
        for (id, _) in &claimed {
            if *id == want {
                // 与 worker 一致：失败也在 run 里把任务标成 failed，这里只看任务状态
                exports::run(&r.pools, r.storage.as_ref(), want, TZ, 1_000_000, true)
                    .await
                    .ok();
                return;
            }
        }
    }
    panic!("认领了 50 轮也没拿到 {want}");
}

#[tokio::test]
async fn x1_ics_export() {
    let limits = ExportLimits {
        sync_rows: 10_000,
        max_rows: 1_000_000,
        max_per_view: 2,
        file_days: 7,
    };
    let Some(r) = rig(limits).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    x1_1_sync_file_shape(&r, limits).await;
    x1_2_rejections_edges_and_limits(&r, limits).await;
    x1_3_row_permission_and_revoked_download(&r, limits).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X1-1 / X1-2：同步导出的文件形状；跨窗口只有一个 UID，重复导出 UID 不变；带时间事件是 UTC；任务详情带区间与跳过数。
async fn x1_1_sync_file_shape(r: &Rig, _limits: ExportLimits) {
    let body = json!({ "format": "ics", "from": FROM, "to": TO });
    let (st, h, bytes) = export(&r.app, &r.day_view, body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(header(&h, "content-type"), "text/calendar; charset=utf-8");
    assert_eq!(header(&h, "cache-control"), "private, no-store");
    let cd = header(&h, "content-disposition");
    assert!(cd.starts_with("attachment; filename=\""), "{cd}");
    assert!(cd.ends_with(".ics\"") || cd.contains(".ics"), "{cd}");
    assert_eq!(header(&h, "x-export-rows"), "3");
    assert_eq!(header(&h, "x-export-skipped"), "1");
    assert_eq!(header(&h, "x-export-job").len(), 36);

    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.starts_with(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//mtable//Calendar Export//CN\r\n"
    ));
    assert!(text.ends_with("END:VCALENDAR\r\n"));
    assert!(text.contains("X-WR-CALNAME:按天\r\n"), "{text}");
    assert!(!text.contains("METHOD"), "一次性文件不带 METHOD");

    let events = parse_ics(&bytes);
    assert_eq!(events.len(), 3, "{text}");
    let by_uid = |uid: &str| {
        events
            .iter()
            .find(|p| value(p, "UID") == uid)
            .unwrap_or_else(|| panic!("没有 {uid}"))
    };
    // 全天单日事件：DTEND 是次日（排他）
    let all_day = by_uid(&format!("{}@mtable", record_id(r, 0)));
    assert_eq!(value(all_day, "DTSTART"), "20261231");
    assert_eq!(
        all_day.iter().find(|(n, _, _)| n == "DTSTART").unwrap().1,
        vec!["VALUE=DATE"]
    );
    assert_eq!(value(all_day, "DTEND"), "20270101");
    assert_eq!(
        all_day.iter().find(|(n, _, _)| n == "DTEND").unwrap().1,
        vec!["VALUE=DATE"]
    );
    assert_eq!(value(all_day, "SUMMARY"), "全天事件");
    assert_eq!(value(all_day, "DTSTAMP").len(), 16);
    // 跨三个窗口的事件只出现一次；含逗号 / 分号 / 换行的标题读回原样
    let cross = by_uid(&format!("{}@mtable", record_id(r, 1)));
    assert_eq!(value(cross, "DTSTART"), "20260601");
    assert_eq!(value(cross, "DTEND"), "20260916");
    assert_eq!(value(cross, "SUMMARY"), "跨年事件, 含逗号; 分号\n换行");
    // 长标题（720 八位组）被折行后读回原样
    let long = by_uid(&format!("{}@mtable", record_id(r, 5)));
    assert_eq!(value(long, "SUMMARY"), LONG_TITLE.repeat(60));
    assert!(text.contains("\r\n "), "长标题应有折行");
    // 每条记录只有一个 UID
    let uids: BTreeSet<String> = events.iter().map(|p| value(p, "UID").to_string()).collect();
    assert_eq!(uids.len(), 3);

    // 重复导出：UID 集合不变
    let (_, _, again) = export(&r.app, &r.day_view, body).await;
    let again_uids: BTreeSet<String> = parse_ics(&again)
        .iter()
        .map(|p| value(p, "UID").to_string())
        .collect();
    assert_eq!(again_uids, uids);

    // 任务详情：format / range / skipped
    let job_id = header(&h, "x-export-job").to_string();
    let (st, job) = call(&r.app, "GET", &format!("/api/v1/exports/{job_id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["status"], "done");
    assert_eq!(job["format"], "ics");
    assert_eq!(job["rows"], 3);
    assert_eq!(job["range"], json!({ "from": FROM, "to": TO }));
    assert_eq!(job["skipped"], json!({ "noTitle": 1 }));
    assert!(job["fileName"].as_str().unwrap().ends_with(".ics"));
    // 走下载接口也是同一份文件
    let (st, h2, file) = get_file(&r.app, &format!("/api/v1/exports/{job_id}/file")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(header(&h2, "content-type"), "text/calendar; charset=utf-8");
    assert_eq!(header(&h2, "x-export-rows"), "3");
    assert_eq!(parse_ics(&file).len(), 3);

    // 带时间的开始字段：上海 9 点存的是 01:00Z，文件里就是 01:00Z；视图名进了 X-WR-CALNAME
    let (st, _, bytes) = export(
        &r.app,
        &r.time_view,
        json!({ "format": "ics", "from": FROM, "to": TO }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let events = parse_ics(&bytes);
    assert_eq!(events.len(), 1);
    assert_eq!(value(&events[0], "DTSTART"), "20261231T010000Z");
    assert!(events[0].iter().all(|(n, _, _)| n != "DTEND"));
    assert_eq!(value(&events[0], "SUMMARY"), "上午九点");
    assert!(String::from_utf8_lossy(&bytes).contains("X-WR-CALNAME:按时间\r\n"));
}

/// X1-2：非日历视图 / 缺区间 / 区间填反 / 超长 / 标题不可见 → 明确拒绝；空日历 → 0 个事件的合法文件；
/// 超单窗上限与同步上限 → 413 EXPORT_TOO_LARGE，不截断；异步跑超单窗上限 → 任务失败并留下原因。
async fn x1_2_rejections_edges_and_limits(r: &Rig, _limits: ExportLimits) {
    let ics = |from: Option<&str>, to: Option<&str>| {
        let mut v = json!({ "format": "ics" });
        if let Some(f) = from {
            v["from"] = json!(f);
        }
        if let Some(t) = to {
            v["to"] = json!(t);
        }
        v
    };
    // 非日历视图
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.grid_id),
        Some(ics(Some(FROM), Some(TO))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(code(&e), "VALIDATION_FAILED");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("只有日历视图"),
        "{e}"
    );
    // 缺 from / 缺 to / 填反 / 超长（> 40 个窗口）/ 日期格式
    for (body, needle) in [
        (ics(None, Some(TO)), "from："),
        (ics(Some(FROM), None), "to："),
        (ics(Some(TO), Some(FROM)), "不能早于 from"),
        (ics(Some("2020-01-01"), Some("2031-01-01")), "约 10 年"),
        (ics(Some("2026-02-30"), Some(TO)), "日期格式"),
    ] {
        let (st, e) = call(
            &r.app,
            "POST",
            &format!("/api/v1/views/{}/export", r.day_view),
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
        assert!(
            e["error"]["message"].as_str().unwrap().contains(needle),
            "{e}"
        );
    }
    // 空日历（2030 年没有事件）
    let (st, h, bytes) = export(
        &r.app,
        &r.day_view,
        json!({ "format": "ics", "from": "2030-01-01", "to": "2030-01-31" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(header(&h, "x-export-rows"), "0");
    assert_eq!(header(&h, "x-export-skipped"), "");
    assert_eq!(parse_ics(&bytes).len(), 0);
    assert!(bytes.starts_with(b"BEGIN:VCALENDAR\r\n") && bytes.ends_with(b"END:VCALENDAR\r\n"));

    // 列权限：开始 / 结束 / 标题字段看不见就不让导（策略里把对应的列藏掉），同步与异步都一样
    let hidden: Arc<std::sync::Mutex<Vec<Uuid>>> = Arc::default();
    let hook = {
        let hidden = hidden.clone();
        Arc::new(move |key: &mt_core::ScopeKey| {
            let mut sc = Scope::all();
            if key.table_id.is_some() {
                for id in hidden.lock().unwrap().iter() {
                    sc.hidden.insert(*id);
                }
            }
            sc
        })
    };
    let scoped = router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .policy(hook)
            .with_storage(r.storage.clone()),
    );
    let export_scoped = |body: Value| {
        let app = scoped.clone();
        let path = format!("/api/v1/views/{}/export", r.day_view);
        async move { call(&app, "POST", &path, Some(body)).await }
    };
    *hidden.lock().unwrap() = vec![Uuid::parse_str(&r.title).unwrap()];
    let (st, e) = export_scoped(ics(Some(FROM), Some(TO))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("标题字段不在可见范围"),
        "{e}"
    );
    // 异步也是建任务那一刻就拒，不会留下一个注定失败的任务
    let mut async_body = ics(Some(FROM), Some(TO));
    async_body["async"] = json!(true);
    let (st, e) = export_scoped(async_body).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    // 结束字段看不见：同样拒（否则文件里的起止悄悄少一半）
    *hidden.lock().unwrap() = vec![Uuid::parse_str(&r.end).unwrap()];
    let (st, e) = export_scoped(ics(Some(FROM), Some(TO))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("结束日期字段不在可见范围"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["field"], "format", "{e}");
    *hidden.lock().unwrap() = Vec::new();

    // 超单窗上限：2026-03 这一个窗口塞 5001 个事件 → 413，details.reason = window，不截断
    for i in 0..5 {
        let inserts: Vec<Value> = (0..1000)
            .map(|j| {
                let n = i * 1000 + j;
                let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()
                    + chrono::Duration::days((n % 28) as i64);
                json!({ "data": obj(&[
                    (&r.day, json!(day.to_string())),
                    (&r.title, json!(format!("批量 {n}")))
                ]) })
            })
            .collect();
        let (st, e) = call(
            &r.app,
            "POST",
            &format!("/api/v1/tables/{}/records/bulk", r.table_id),
            Some(json!({ "inserts": inserts })),
        )
        .await;
        assert!(st.is_success(), "{e}");
    }
    let one =
        json!({ "data": obj(&[(&r.day, json!("2026-03-05")), (&r.title, json!("批量 5000"))]) });
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records/bulk", r.table_id),
        Some(json!({ "inserts": [one] })),
    )
    .await;
    assert!(st.is_success(), "{e}");
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.day_view),
        Some(json!({ "format": "ics", "from": "2026-03-01", "to": "2026-03-31" })),
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    assert_eq!(code(&e), "EXPORT_TOO_LARGE");
    assert_eq!(e["error"]["details"]["reason"], "window");
    assert_eq!(e["error"]["details"]["limit"], 5000);
    assert!(
        e["error"]["message"].as_str().unwrap().contains("5000"),
        "{e}"
    );
    // 异步跑同一个区间：任务失败并留下原因，没有文件
    let (st, job) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/export", r.day_view),
        Some(json!({ "format": "ics", "from": "2026-03-01", "to": "2026-03-31", "async": true })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job_id = Uuid::parse_str(job["id"].as_str().unwrap()).unwrap();
    run_worker(r, job_id).await;
    let (st, job) = call(&r.app, "GET", &format!("/api/v1/exports/{job_id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(job["status"], "failed");
    assert!(job["error"].as_str().unwrap().contains("5000"), "{job}");
    let (st, _, _) = get_file(&r.app, &format!("/api/v1/exports/{job_id}/file")).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 超同步上限（sync_rows = 2）：任务不留下，413 带 limit
    let small = router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .with_storage(r.storage.clone())
            .with_export_limits(ExportLimits {
                sync_rows: 2,
                ..ExportLimits::default()
            }),
    );
    let (st, e) = call(
        &small,
        "POST",
        &format!("/api/v1/views/{}/export", r.day_view),
        Some(ics(Some("2026-06-01"), Some("2026-12-31"))),
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    assert_eq!(code(&e), "EXPORT_TOO_LARGE");
    assert_eq!(e["error"]["details"]["limit"], 2);
    assert!(
        e["error"]["message"].as_str().unwrap().contains("个事件"),
        "{e}"
    );

    // 这 5001 条写入还在共享的变更缓冲里：别的测试文件（m3_history 的 fresh）drain 时会把它们变成 5001 条修订，
    // 之后 prune 一口气删 5000 行（逐行触发器）会撞上 5 秒语句超时。先按表清掉自己的缓冲行，
    // 已经落表的修订再按正式的 release → delete 路径分块清掉，不留给别的测试文件。
    let table_id = Uuid::parse_str(&r.table_id).unwrap();
    sqlx::query("DELETE FROM mt_meta.capture_buffer WHERE table_id = $1")
        .bind(table_id)
        .execute(&r.pools.meta)
        .await
        .unwrap();
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.record_revision WHERE table_id = $1 ORDER BY occurred_at",
    )
    .bind(table_id)
    .fetch_all(&r.pools.meta)
    .await
    .unwrap();
    let mut conn = r.pools.meta.acquire().await.unwrap();
    for chunk in ids.chunks(500) {
        mt_db::audit::release_then_delete(
            &mut conn,
            "record_revision",
            "mt_meta.record_revision",
            chunk,
        )
        .await
        .unwrap();
    }
}

/// X1-3：按成员筛选（行权限）后导出，日期 / 事件数 / 标题与源视图一致；权限变更后旧文件拒绝下载。
async fn x1_3_row_permission_and_revoked_download(r: &Rig, _limits: ExportLimits) {
    let _lock = TURN.lock().await;
    reset_auth_for_tests(&r.pools.meta).await.unwrap();
    let app = router(AppState::new(r.pools.clone()).with_storage(r.storage.clone()));
    let root = owner(app.clone()).await;
    let (_, token) = invite(&root, json!({"role":"editor"})).await;
    let acc = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(json!({"name":"小王","email":"x1-member@mtable.test","password":"wang-password"})),
            &[],
        )
        .await;
    assert!(acc.status.is_success(), "{} {}", acc.status, acc.text);
    let editor = Client::anon(app.clone()).login_from(&acc);
    // 成员在这个 Base 里是 editor：行权限按 editor 角色配，过滤掉「明年」。
    // 源视图一次最多看 92 天，所以这里用 2026-11-01 ~ 2027-01-31（91 天）做对照。
    let (from, to) = ("2026-11-01", "2027-01-31");
    let policy = |revision: u64, row_mode: &str| {
        let mut p = json!({
            "tableId": r.table_id, "role": "editor", "revision": revision,
            "hiddenFieldIds": [], "readOnlyFieldIds": [],
            "rowMode": row_mode
        });
        // rowMode 与 filter 必须同进同退（合同：行范围与条件要一致）
        if row_mode == "filter" {
            p["filter"] = json!({ "conj": "and", "children": [
                { "fieldId": r.title, "op": "neq", "value": "明年" }
            ] });
        }
        p
    };
    let path = format!("bases/{}/permissions", r.base_id);
    let (st, p) = root
        .call("PUT", &format!("/api/v1/{path}"), Some(policy(0, "filter")))
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");

    // 源视图（成员视角）：「明年」被行权限过滤掉
    let (st, src) = editor
        .call(
            "POST",
            &format!("/api/v1/views/{}/events", r.day_view),
            Some(json!({ "from": from, "to": to })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{src}");
    let src_events = src["events"].as_array().unwrap().clone();
    let src_titles: Vec<String> = src_events
        .iter()
        .map(|e| e["title"].as_str().unwrap().to_string())
        .collect();
    assert!(src_titles.contains(&"全天事件".to_string()));
    assert!(!src_titles.iter().any(|t| t == "明年"), "{src_titles:?}");
    assert_eq!(src_titles.len(), 3, "{src_titles:?}");

    // 成员发起异步导出 → worker 跑完 → 下载
    let (st, job) = editor
        .call(
            "POST",
            &format!("/api/v1/views/{}/export", r.day_view),
            Some(json!({ "format": "ics", "from": from, "to": to, "async": true })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job_id = Uuid::parse_str(job["id"].as_str().unwrap()).unwrap();
    exports::run(&r.pools, r.storage.as_ref(), job_id, TZ, 1_000_000, false)
        .await
        .unwrap();
    let (st, job) = editor
        .call("GET", &format!("/api/v1/exports/{job_id}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["skipped"]["noTitle"], 1, "{job}");
    let dl = editor
        .send("GET", &format!("/api/v1/exports/{job_id}/file"), None, &[])
        .await;
    assert_eq!(dl.status, StatusCode::OK, "{}", dl.text);
    assert!(
        dl.content_type
            .as_deref()
            .unwrap_or("")
            .starts_with("text/calendar")
    );
    let events = parse_ics(dl.text.as_bytes());
    let titles: Vec<String> = events
        .iter()
        .map(|p| value(p, "SUMMARY").to_string())
        .collect();
    // 事件数 / 标题与源视图一致（源里标题为空的那条按合同跳过，任务结果里报了 1）
    let src_visible: Vec<&String> = src_titles.iter().filter(|t| !t.is_empty()).collect();
    assert_eq!(
        titles.len(),
        src_visible.len(),
        "{titles:?} vs {src_titles:?}"
    );
    for t in &src_visible {
        assert!(titles.contains(t), "{titles:?} 缺 {t}");
    }
    assert!(
        !titles.iter().any(|t| t == "明年"),
        "行权限过滤掉的记录不能进文件：{titles:?}"
    );
    // 日期一致：全天事件 2026-12-31 → DTSTART 20261231 / DTEND 20270101
    let all_day = events
        .iter()
        .find(|p| value(p, "SUMMARY") == "全天事件")
        .unwrap();
    assert_eq!(value(all_day, "DTSTART"), "20261231");
    assert_eq!(value(all_day, "DTEND"), "20270101");
    let src_day = src_events
        .iter()
        .find(|e| e["title"] == "全天事件")
        .unwrap();
    assert_eq!(src_day["start"], "2026-12-31");

    // 只读成员（viewer）也能导：200、text/calendar，文件里的 VEVENT 数与 X-Export-Rows 一致
    let (_, token) = invite(&root, json!({"role":"viewer"})).await;
    let acc = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(
                json!({"name":"小张","email":"x1-viewer@mtable.test","password":"zhang-password"}),
            ),
            &[],
        )
        .await;
    assert!(acc.status.is_success(), "{} {}", acc.status, acc.text);
    let viewer = Client::anon(app.clone()).login_from(&acc);
    let res = viewer
        .send(
            "POST",
            &format!("/api/v1/views/{}/export", r.day_view),
            Some(json!({ "format": "ics", "from": from, "to": to })),
            &[],
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.text);
    assert!(
        res.content_type
            .as_deref()
            .unwrap_or("")
            .starts_with("text/calendar"),
        "{:?}",
        res.content_type
    );
    let viewer_events = parse_ics(res.text.as_bytes());
    assert_eq!(
        viewer_events.len(),
        3,
        "viewer 不受 editor 行权限约束，看得到「明年」"
    );
    assert!(
        viewer_events.iter().any(|p| value(p, "SUMMARY") == "明年"),
        "viewer 看得到被 editor 行权限过滤掉的那条"
    );

    // 权限变了（新 revision）：旧文件拒绝下载
    let (st, p) = root
        .call("PUT", &format!("/api/v1/{path}"), Some(policy(1, "none")))
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let dl = editor
        .send("GET", &format!("/api/v1/exports/{job_id}/file"), None, &[])
        .await;
    assert_eq!(dl.status, StatusCode::FORBIDDEN, "{}", dl.text);
    assert!(dl.text.contains("数据权限已变化"), "{}", dl.text);
}
