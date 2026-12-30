//! M5-B 导入（合同 docs/API-M5.md §1）走一遍真实 HTTP + 真文件存储：
//! 上传分析（类型推断、表头、同一 Base 只许一个未完成、格式 / 大小拦）、提交到新表（同步）、映射校验的每一种 422 / 400、
//! 追加到已有表（新字段、新选项、错行跳过与原因）、onError = abort 一行不写、异步路径（排队 → 认领 → 跑完 → 通知）、
//! 丢弃 / 取消 / 删临时文件、XLSX 多 sheet 与 Excel 日期序列数。需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use chrono_tz::Tz;
use common::{HOST, ORIGIN, call, code, test_db_url};
use mt_api::{router, state::AppState};
use mt_core::import::ImportLimits;
use mt_db::{
    Actor, DbConfig, Pools, ensure_default_workspace, imports, jobs,
    jobs::{JobKind, JobStatus},
    migrate,
};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const TZ: Tz = Tz::Asia__Shanghai;

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    storage: Arc<dyn Storage>,
    dir: PathBuf,
    actor: Actor,
    base_id: String,
    table_id: String,
    title: String,
    status: String,
    amount: String,
    due: String,
}

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field_id(t: &Value, name: &str) -> String {
    t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 一个 Base、一张表（标题 / 状态 / 金额 / 截止日，没有记录）、指向临时目录的文件存储。
async fn rig(limits: ImportLimits) -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mt-import-{}-{}",
        std::process::id(),
        Uuid::now_v7()
    ));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(
        AppState::with_actor(pools.clone(), actor)
            .with_storage(storage.clone())
            .with_import_limits(limits),
    );
    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("导入测试 {tag}") })),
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
    Some(Rig {
        app,
        pools,
        storage,
        dir,
        actor,
        base_id,
        table_id: id(&t),
        title: field_id(&t, "标题"),
        status: field_id(&t, "状态"),
        amount: field_id(&t, "金额"),
        due: field_id(&t, "截止日"),
    })
}

/// 拼一个 multipart/form-data：baseId 一个字段，file 一个字段。
fn multipart(
    base_id: &str,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> (String, Vec<u8>) {
    let boundary = format!("----mt{}", Uuid::now_v7().simple());
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"baseId\"\r\n\r\n{base_id}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\ncontent-type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn raw(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let v = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    (parts.status, v)
}

async fn upload_with(
    app: &Router,
    base_id: &str,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> (StatusCode, Value) {
    let (ctype, body) = multipart(base_id, file_name, content_type, bytes);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/imports")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", ctype)
        .body(Body::from(body))
        .unwrap();
    raw(app, req).await
}

async fn upload(app: &Router, base_id: &str, file_name: &str, bytes: &[u8]) -> (StatusCode, Value) {
    upload_with(app, base_id, file_name, "text/csv", bytes).await
}

fn request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(if body.is_null() {
            String::new()
        } else {
            body.to_string()
        }))
        .unwrap()
}

async fn commit(app: &Router, job: &str, body: Value) -> (StatusCode, Value) {
    raw(
        app,
        request("POST", &format!("/api/v1/imports/{job}/commit"), body),
    )
    .await
}

async fn get_job(app: &Router, job: &str) -> (StatusCode, Value) {
    raw(
        app,
        request("GET", &format!("/api/v1/imports/{job}"), Value::Null),
    )
    .await
}

/// 一张表的全部记录（走网格视图的查询接口，一次拿 1000 行）。
async fn records(app: &Router, table_id: &str) -> Vec<Value> {
    let (st, t) = call(app, "GET", &format!("/api/v1/tables/{table_id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{t}");
    let view = t["views"][0]["id"].as_str().unwrap();
    let (st, v) = call(
        app,
        "POST",
        &format!("/api/v1/views/{view}/records/search"),
        Some(json!({ "limit": 1000 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["records"].as_array().cloned().unwrap_or_default()
}

async fn tables(app: &Router, base_id: &str) -> Vec<Value> {
    let (st, v) = call(app, "GET", &format!("/api/v1/bases/{base_id}/tables"), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v.as_array()
        .cloned()
        .or_else(|| v["items"].as_array().cloned())
        .unwrap_or_default()
}

async fn create_table(app: &Router, base: &str, name: &str) -> Value {
    let (status, table) = call(
        app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{table}");
    table
}

async fn create_link(app: &Router, table: &str, name: &str, options: Value) -> Value {
    let (status, field) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/fields"),
        Some(json!({ "name": name, "type": "link", "options": options })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{field}");
    field
}

async fn insert_record(app: &Router, table: &str, data: Value) -> Value {
    let (status, record) = call(
        app,
        "POST",
        &format!("/api/v1/tables/{table}/records"),
        Some(json!({ "data": data })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{record}");
    record
}

/// 22 行数据的 CSV：金额带千分位、日期两种写法、时间没时区、勾选是 / 否。
fn csv_22() -> Vec<u8> {
    let mut s = String::from("标题,状态,金额,日期,时间,勾,备注\n");
    s.push_str("甲,待办,\"1,234.50\",2026-01-05,2026-01-05 10:00,是,x\n");
    s.push_str("乙,完成,3000,2026/2/3,,否,\n");
    for i in 0..20 {
        s.push_str(&format!(
            "丙{i},{},{},2026-03-{:02},2026-03-{:02} 08:30,是,备注 {i}\n",
            if i % 2 == 0 { "待办" } else { "完成" },
            i,
            i % 28 + 1,
            i % 28 + 1
        ));
    }
    s.into_bytes()
}

fn new_field(name: &str, ty: &str) -> Value {
    json!({ "newField": { "name": name, "type": ty } })
}

fn map(column: usize, to: Value) -> Value {
    json!({ "column": column, "to": to })
}

#[tokio::test]
async fn m5b_import() {
    upload_and_analyze().await;
    commit_to_a_new_table().await;
    concurrent_commit_creates_only_one_table().await;
    mapping_validation().await;
    append_with_errors().await;
    abort_writes_nothing().await;
    async_path().await;
    import_lifecycle_and_progress().await;
    cancelled_during_write().await;
    same_table_abort().await;
    manual_delimiter().await;
    xlsx_sheets().await;
    multi_sheet_same_table().await;
}

#[tokio::test]
async fn m5b_import_linked_cascade() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let customers = create_table(&r.app, &r.base_id, "客户").await;
    let projects = create_table(&r.app, &r.base_id, "项目").await;
    let customers_id = id(&customers);
    let projects_id = id(&projects);
    let customer = create_link(
        &r.app,
        &r.table_id,
        "客户",
        json!({
            "tableId": customers_id, "multiple": false, "bidirectional": false
        }),
    )
    .await;
    let project_customer = create_link(
        &r.app,
        &projects_id,
        "所属客户",
        json!({
            "tableId": customers_id, "multiple": false, "bidirectional": false
        }),
    )
    .await;
    let project = create_link(
        &r.app,
        &r.table_id,
        "项目",
        json!({
            "tableId": projects_id, "multiple": false, "bidirectional": true,
            "filter": { "sourceFieldId": id(&customer), "targetFieldId": id(&project_customer) }
        }),
    )
    .await;
    let customer_field = id(&customer);
    let project_field = id(&project);
    let owner_field = id(&project_customer);
    let customer_title = customers["primaryFieldId"].as_str().unwrap();
    let project_title = projects["primaryFieldId"].as_str().unwrap();
    let a = insert_record(&r.app, &customers_id, json!({ customer_title: "客户甲" })).await;
    let b = insert_record(&r.app, &customers_id, json!({ customer_title: "客户乙" })).await;
    let pa = insert_record(
        &r.app,
        &projects_id,
        json!({ project_title: "共同项目", owner_field.clone(): [id(&a)] }),
    )
    .await;
    let pb = insert_record(
        &r.app,
        &projects_id,
        json!({ project_title: "共同项目", owner_field.clone(): [id(&b)] }),
    )
    .await;
    insert_record(
        &r.app,
        &projects_id,
        json!({ project_title: "乙项目", owner_field.clone(): [id(&b)] }),
    )
    .await;
    for _ in 0..2 {
        insert_record(
            &r.app,
            &projects_id,
            json!({ project_title: "重复项目", owner_field.clone(): [id(&a)] }),
        )
        .await;
    }

    // 先映射下级再映射上级，解析顺序仍按级联关系。
    let csv = "标题,项目,客户\n合同甲,共同项目,客户甲\n合同乙,共同项目,客户乙\n不匹配,乙项目,客户甲\n重名,重复项目,客户甲\n缺客户,共同项目,\n";
    let (status, job) = upload(&r.app, &r.base_id, "合同.csv", csv.as_bytes()).await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let mapping = |with_parent| {
        let mut cols = vec![
            map(0, json!({ "fieldId": r.title })),
            map(1, json!({ "fieldId": project_field })),
        ];
        if with_parent {
            cols.push(map(2, json!({ "fieldId": customer_field })));
        }
        json!({ "targets": [{ "sheet": 0, "tableId": r.table_id, "mapping": cols }] })
    };
    let (status, invalid) = commit(&r.app, &id(&job), mapping(false)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{invalid}");
    assert_eq!(invalid["error"]["details"]["reason"], "link_parent");
    let (status, done) = commit(&r.app, &id(&job), mapping(true)).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 2, "{done}");
    assert_eq!(done["result"]["tables"][0]["skipped"], 3, "{done}");
    let rows = records(&r.app, &r.table_id).await;
    assert_eq!(rows.len(), 2);
    let first = rows
        .iter()
        .find(|v| v["data"][&r.title] == "合同甲")
        .unwrap();
    let second = rows
        .iter()
        .find(|v| v["data"][&r.title] == "合同乙")
        .unwrap();
    assert_eq!(first["data"][&customer_field], json!([id(&a)]));
    assert_eq!(first["data"][&project_field], json!([id(&pa)]));
    assert_eq!(second["data"][&project_field], json!([id(&pb)]));
    let reverse = project["options"]["reverseFieldId"].as_str().unwrap();
    let projects_rows = records(&r.app, &projects_id).await;
    let linked = projects_rows.iter().find(|v| v["id"] == pa["id"]).unwrap();
    assert_eq!(linked["data"][reverse], json!([first["id"]]));

    // 工作簿把合同放在前面，依赖表仍应先导入。
    let mut wb = rust_xlsxwriter::Workbook::new();
    for (sheet, headers, values) in [
        (
            "合同",
            vec!["标题", "项目", "客户"],
            vec!["合同丙", "项目丙", "客户丙"],
        ),
        ("项目", vec!["标题", "所属客户"], vec!["项目丙", "客户丙"]),
        ("客户", vec!["标题"], vec!["客户丙"]),
    ] {
        let ws = wb.add_worksheet();
        ws.set_name(sheet).unwrap();
        for (col, value) in headers.iter().enumerate() {
            ws.write_string(0, col as u16, *value).unwrap();
        }
        for (col, value) in values.iter().enumerate() {
            ws.write_string(1, col as u16, *value).unwrap();
        }
    }
    let mut bytes = Vec::new();
    wb.save_to_writer(&mut bytes).unwrap();
    let (status, job) = upload_with(
        &r.app,
        &r.base_id,
        "多表.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &bytes,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(&r.app, &id(&job), json!({ "targets": [
        { "sheet": 0, "tableId": r.table_id, "mapping": [
            map(0, json!({ "fieldId": r.title })), map(1, json!({ "fieldId": project_field })),
            map(2, json!({ "fieldId": customer_field })) ] },
        { "sheet": 1, "tableId": projects_id, "mapping": [
            map(0, json!({ "fieldId": project_title })), map(1, json!({ "fieldId": owner_field })) ] },
        { "sheet": 2, "tableId": customers_id, "mapping": [
            map(0, json!({ "fieldId": customer_title })) ] }
    ] })).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["rows"], 3, "{done}");
    assert_eq!(done["result"]["errors"], json!([]), "{done}");

    // 反向字段只允许一条时，冲突行及其镜像写入必须一起回滚。
    let (status, field) = call(&r.app, "PATCH", &format!("/api/v1/fields/{reverse}"),
        Some(json!({ "options": { "tableId": r.table_id, "bidirectional": true, "multiple": false } }))).await;
    assert_eq!(status, StatusCode::OK, "{field}");
    let (status, job) = upload(
        &r.app,
        &r.base_id,
        "占用.csv",
        "标题,项目,客户\n占用,共同项目,客户甲\n新合同,乙项目,客户乙\n".as_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(&r.app, &id(&job), mapping(true)).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 1, "{done}");
    assert_eq!(done["result"]["tables"][0]["skipped"], 1, "{done}");
    assert_eq!(done["result"]["errors"][0]["column"], "项目", "{done}");
    assert_eq!(done["result"]["errors"][0]["raw"], "共同项目", "{done}");
    let rows = records(&r.app, &r.table_id).await;
    assert!(!rows.iter().any(|v| v["data"][&r.title] == "占用"));
    assert!(rows.iter().any(|v| v["data"][&r.title] == "新合同"));

    // 有行级权限时，不能通过名称关联到不可见的客户。
    let group = create_link(
        &r.app,
        &r.table_id,
        "客户组",
        json!({"tableId": customers_id, "multiple": true}),
    )
    .await;
    let customer_table_id = Uuid::parse_str(&customers_id).unwrap();
    let visible_primary = customer_title.to_string();
    let policy = Arc::new(move |key: &mt_core::scope::ScopeKey| {
        use mt_core::query::{Conj, FilterGroup, FilterNode, FilterOp, FilterRule};
        use mt_core::scope::Scope;
        if key.table_id != Some(customer_table_id) {
            return Scope::all();
        }
        Scope {
            row_filter: Some(FilterGroup {
                conj: Conj::And,
                children: vec![FilterNode::Rule(FilterRule {
                    field_id: visible_primary.clone(),
                    op: FilterOp::Neq,
                    value: Some(json!("客户乙")),
                    value2: None,
                })],
            }),
            ..Scope::all()
        }
    });
    let scoped_app = router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .with_storage(r.storage.clone())
            .policy(policy),
    );
    // 8 格旧格式展开为 4224 个候选。跨批重复的客户甲不能被当成重名，最后一批也要过滤权限。
    let mut csv = String::from("标题,客户组\n可见,客户甲\n");
    for row in 0..8 {
        let names = (0..32)
            .map(|n| format!("缺{row}-{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        csv.push_str(&format!("未匹配{row},\"{names}\"\n"));
    }
    csv.push_str("跨批,\"客户甲, 客户丙\"\n不可见,客户乙\n");
    let (status, job) = upload(&scoped_app, &r.base_id, "权限.csv", csv.as_bytes()).await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(
        &scoped_app,
        &id(&job),
        json!({ "targets": [
        { "sheet": 0, "tableId": r.table_id, "mapping": [
            map(0, json!({ "fieldId": r.title })), map(1, json!({ "fieldId": id(&group) })) ] }
    ] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 2, "{done}");
    assert_eq!(done["result"]["tables"][0]["skipped"], 9, "{done}");
    let rows = records(&r.app, &r.table_id).await;
    let linked = &rows
        .iter()
        .find(|r0| r0["data"][&r.title] == "跨批")
        .unwrap()["data"][&id(&group)];
    assert_eq!(linked[0], a["id"]);
    assert_eq!(linked.as_array().unwrap().len(), 2);
    assert!(!rows.iter().any(|row| row["data"][&r.title] == "不可见"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn m5b_import_creates_linked_records() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let regions = create_table(&r.app, &r.base_id, "地区").await;
    let cities = create_table(&r.app, &r.base_id, "城市").await;
    let stores = create_table(&r.app, &r.base_id, "门店").await;
    let region_table = id(&regions);
    let city_table = id(&cities);
    let store_table = id(&stores);
    let city_region = create_link(
        &r.app,
        &city_table,
        "所属地区",
        json!({ "tableId": region_table, "multiple": false }),
    )
    .await;
    let store_region = create_link(
        &r.app,
        &store_table,
        "所属地区",
        json!({ "tableId": region_table, "multiple": false }),
    )
    .await;
    let store_city = create_link(
        &r.app,
        &store_table,
        "所属城市",
        json!({ "tableId": city_table, "multiple": false,
        "filter": { "sourceFieldId": id(&store_region), "targetFieldId": id(&city_region) } }),
    )
    .await;
    let region = create_link(
        &r.app,
        &r.table_id,
        "地区",
        json!({ "tableId": region_table, "multiple": false }),
    )
    .await;
    let city = create_link(
        &r.app,
        &r.table_id,
        "城市",
        json!({ "tableId": city_table, "multiple": false,
        "filter": { "sourceFieldId": id(&region), "targetFieldId": id(&city_region) } }),
    )
    .await;
    let store = create_link(
        &r.app,
        &r.table_id,
        "门店",
        json!({ "tableId": store_table, "multiple": false,
        "filter": { "sourceFieldId": id(&city), "targetFieldId": id(&store_city) } }),
    )
    .await;
    let (status, required) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "校验", "type": "singleLineText", "isRequired": true })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{required}");
    let mapping = || {
        json!([{ "sheet": 0, "tableId": r.table_id, "mapping": [
        map(0, json!({ "fieldId": r.title })), map(1, json!({ "fieldId": id(&store) })),
        map(2, json!({ "fieldId": id(&city) })), map(3, json!({ "fieldId": id(&region) })),
        map(4, json!({ "fieldId": id(&required) })) ] }])
    };
    let csv = "标题,门店,城市,地区,校验\n甲,同名店,同名市,东区,好\n乙,同名店,同名市,西区,好\n丙,同名店,同名市,东区,好\n失败,坏店,坏市,坏区,\n";
    let (status, job) = upload(&r.app, &r.base_id, "不新增.csv", csv.as_bytes()).await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(&r.app, &id(&job), json!({ "targets": mapping() })).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 0, "{done}");
    assert!(records(&r.app, &region_table).await.is_empty());

    let (status, job) = upload(&r.app, &r.base_id, "自动新增.csv", csv.as_bytes()).await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(
        &r.app,
        &id(&job),
        json!({ "targets": mapping(), "newLinkedRecords": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 3, "{done}");
    assert_eq!(done["result"]["tables"][0]["skipped"], 1, "{done}");
    assert_eq!(
        done["result"]["tables"][0]["createdLinkedRecords"], 6,
        "{done}"
    );
    let region_rows = records(&r.app, &region_table).await;
    let city_rows = records(&r.app, &city_table).await;
    let store_rows = records(&r.app, &store_table).await;
    assert_eq!(region_rows.len(), 2);
    assert_eq!(city_rows.len(), 2);
    assert_eq!(store_rows.len(), 2);
    let source_rows = records(&r.app, &r.table_id).await;
    for row in &source_rows {
        let store_id = &row["data"][id(&store)][0];
        let linked_store = store_rows.iter().find(|v| &v["id"] == store_id).unwrap();
        assert_eq!(
            linked_store["data"][id(&store_city)],
            row["data"][id(&city)]
        );
        assert_eq!(
            linked_store["data"][id(&store_region)],
            row["data"][id(&region)]
        );
    }
    assert_eq!(
        source_rows[0]["data"][id(&store)],
        source_rows[2]["data"][id(&store)]
    );
    assert_ne!(
        source_rows[0]["data"][id(&store)],
        source_rows[1]["data"][id(&store)]
    );

    let (status, job) = upload(
        &r.app,
        &r.base_id,
        "回滚.csv",
        "标题,门店,城市,地区,校验\n成功,新店,新市,新区,好\n失败,坏店,坏市,坏区,\n".as_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(
        &r.app,
        &id(&job),
        json!({ "targets": mapping(), "newLinkedRecords": true, "onError": "abort" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["aborted"], true, "{done}");
    assert_eq!(
        done["result"]["tables"][0]["createdLinkedRecords"], 0,
        "{done}"
    );
    assert_eq!(records(&r.app, &region_table).await.len(), 2);
    assert_eq!(records(&r.app, &city_table).await.len(), 2);
    assert_eq!(records(&r.app, &store_table).await.len(), 2);
    assert_eq!(records(&r.app, &r.table_id).await.len(), 3);

    // 新增后仍须满足目标表的行级可见范围，不可留下不可见记录。
    let region_id = Uuid::parse_str(&region_table).unwrap();
    let region_primary = regions["primaryFieldId"].as_str().unwrap().to_string();
    let policy = Arc::new(move |key: &mt_core::scope::ScopeKey| {
        use mt_core::query::{Conj, FilterGroup, FilterNode, FilterOp, FilterRule};
        use mt_core::scope::Scope;
        if key.table_id != Some(region_id) {
            return Scope::all();
        }
        Scope {
            row_filter: Some(FilterGroup {
                conj: Conj::And,
                children: vec![FilterNode::Rule(FilterRule {
                    field_id: region_primary.clone(),
                    op: FilterOp::Eq,
                    value: Some(json!("东区")),
                    value2: None,
                })],
            }),
            ..Scope::all()
        }
    });
    let scoped = router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .with_storage(r.storage.clone())
            .policy(policy),
    );
    let (status, job) = upload(
        &scoped,
        &r.base_id,
        "权限.csv",
        "标题,门店,城市,地区,校验\n禁止,,,外区,好\n".as_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let (status, done) = commit(
        &scoped,
        &id(&job),
        json!({ "targets": mapping(), "newLinkedRecords": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["skipped"], 1, "{done}");
    assert_eq!(records(&r.app, &region_table).await.len(), 2);
    assert_eq!(records(&r.app, &r.table_id).await.len(), 3);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 上传：201 analyzed，每列的建议类型、样本；同一 Base 再传 409；不是 multipart 415；.xls 400；太大 413。
async fn upload_and_analyze() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, job) = upload(&r.app, &r.base_id, "流水.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    assert_eq!(job["jobType"], "import");
    assert_eq!(job["status"], "analyzed");
    assert_eq!(job["encoding"], "utf-8");
    assert_eq!(job["delimiter"], ",");
    assert_eq!(job["fileName"], "流水.csv");
    assert_eq!(job["size"], csv_22().len() as i64);
    assert_eq!(job["sheets"].as_array().unwrap().len(), 1);
    let s = &job["sheets"][0];
    assert_eq!(s["name"], "流水");
    assert_eq!(s["rows"], 22);
    let col = |i: usize| &s["columns"][i];
    assert_eq!(col(0)["suggestedType"], "singleLineText");
    assert_eq!(col(1)["suggestedType"], "singleSelect");
    assert_eq!(col(1)["suggestedChoices"], json!(["待办", "完成"]));
    assert_eq!(col(1)["distinct"], 2);
    assert_eq!(col(2)["suggestedType"], "number");
    assert_eq!(col(2)["suggestedPrecision"], 2);
    assert_eq!(col(2)["sample"][0], "1,234.50");
    assert_eq!(col(3)["suggestedType"], "date");
    assert_eq!(col(4)["suggestedType"], "dateTime");
    assert_eq!(col(5)["suggestedType"], "checkbox");
    assert_eq!(
        col(6)["suggestedType"],
        "singleSelect",
        "21 个不同值、22 行 → 建议单选"
    );
    assert_eq!(col(6)["distinct"], 21);
    let job_id = id(&job);

    // 同一个人再传：上一次没确认的那个（向导被关掉、页面崩了）自动作废，腾出名额
    let (st, again) = upload(&r.app, &r.base_id, "又一份.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CREATED, "{again}");
    let second_id = id(&again);
    let (st, old_job) = get_job(&r.app, &job_id).await;
    assert_eq!(st, StatusCode::OK, "{old_job}");
    assert_eq!(old_job["status"], "discarded", "上一次没确认的任务被作废了");
    assert!(
        old_job["fileDeletedAt"].is_string(),
        "作废的临时文件也标记删了：{old_job}"
    );

    // 换一个人再传：仍然 409（别人手上的导入不能被悄悄顶掉），details 带着那个任务
    let other = mt_db::testing::add_user_for_tests(
        &r.pools.meta,
        mt_db::testing::TestUser {
            email: &format!("imp-{}.test", &Uuid::now_v7().simple().to_string()[24..]),
            name: "另一个编辑",
            password: None,
            role: Some("editor"),
        },
    )
    .await
    .expect("建账号");
    let other_app = router(AppState::with_actor(
        r.pools.clone(),
        Actor {
            workspace_id: r.actor.workspace_id,
            user_id: other,
            kind: mt_core::history::ActorKind::User,
        },
    ));
    let (st, blocked) = upload(&other_app, &r.base_id, "抢名额.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{blocked}");
    assert_eq!(code(&blocked), "JOB_IN_PROGRESS");
    assert_eq!(blocked["error"]["details"]["jobId"], second_id);
    assert_eq!(blocked["error"]["details"]["status"], "analyzed");

    // 临时文件过期（或已删）的任务不再占名额
    mt_db::testing::expire_job_file_for_tests(&r.pools.meta, Uuid::parse_str(&second_id).unwrap())
        .await
        .expect("拨时间");
    let (st, third) = upload(&other_app, &r.base_id, "过期后.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CREATED, "过期的任务不该再挡人：{third}");

    // 不是 multipart → 415
    let (st, v) = call(
        &r.app,
        "POST",
        "/api/v1/imports",
        Some(json!({ "file": "x" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{v}");
    assert_eq!(code(&v), "UNSUPPORTED_MEDIA_TYPE");

    // 丢弃一个还没确认的任务：行没了、文件也没了（名额跟着腾出来）
    let third_id = id(&third);
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{third_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, gone) = get_job(&r.app, &third_id).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{gone}");
    let key = imports::storage_key(Uuid::parse_str(&third_id).unwrap());
    assert!(
        r.storage.get(&key).await.unwrap().is_none(),
        "丢弃 = 文件也删"
    );

    // .xls 不收
    let (st, v) = upload(&r.app, &r.base_id, "老数据.xls", b"a,b\n1,2\n").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(code(&v), "VALIDATION_FAILED");

    // 表头重名 → 「日期 (2)」，空表头 → 「列 3」；TSV 分隔符
    let tsv = "标题\t日期\t\t日期\n甲\t2026-01-01\tx\t2026-01-02\n乙\t2026-01-03\ty\t2026-01-04\n";
    let (st, job) = upload(&r.app, &r.base_id, "两列同名.tsv", tsv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    assert_eq!(job["delimiter"], "\t");
    let names: Vec<&str> = job["sheets"][0]["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["标题", "日期", "列 3", "日期 (2)"]);
    assert_eq!(
        job["sheets"][0]["columns"][0]["suggestedType"], "singleLineText",
        "只有 2 行：不同值再少也只当文本"
    );
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{}", id(&job)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // 太大：换一个上限很小的 app（同一个 Base）
    // 上限在设置里按整 MB 记（最小 1 MB），所以传一个 1 MB 多一点的文件
    let mib = 1_048_576usize;
    let tiny = router(
        AppState::with_actor(r.pools.clone(), r.actor)
            .with_storage(r.storage.clone())
            .with_import_limits(ImportLimits {
                max_bytes: mib as i64,
                ..ImportLimits::default()
            }),
    );
    let before = {
        let (_, list) = call(
            &tiny,
            "GET",
            &format!("/api/v1/bases/{}/jobs", r.base_id),
            None,
        )
        .await;
        list["items"].as_array().unwrap().len()
    };
    let mut big = csv_22();
    big.extend(std::iter::repeat_n(b'x', mib + 16));
    let (st, v) = upload(&tiny, &r.base_id, "流水.csv", &big).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(code(&v), "IMPORT_TOO_LARGE");
    assert_eq!(v["error"]["details"]["kind"], "bytes");
    assert_eq!(v["error"]["details"]["limit"], mib);
    let (st, list) = call(
        &tiny,
        "GET",
        &format!("/api/v1/bases/{}/jobs", r.base_id),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        list["items"].as_array().unwrap().len(),
        before,
        "被拦下的不留任务行"
    );

    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn concurrent_commit_creates_only_one_table() {
    let Some(r) = rig(ImportLimits::default()).await else {
        return;
    };
    let (status, job) = upload(&r.app, &r.base_id, "race.csv", "标题\n单条记录".as_bytes()).await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let job = id(&job);
    let before = tables(&r.app, &r.base_id).await.len();
    let input = |name: &str| {
        json!({
            "onError": "skip",
            "targets": [{
                "sheet": 0, "newTable": { "name": name },
                "mapping": [map(0, json!({"newField":{"name":"标题","type":"singleLineText","isPrimary":true}}))]
            }]
        })
    };
    let (a, b) = tokio::join!(
        commit(&r.app, &job, input("并发甲")),
        commit(&r.app, &job, input("并发乙"))
    );
    let mut codes = [a.0.as_u16(), b.0.as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409], "{a:?} / {b:?}");
    assert_eq!(tables(&r.app, &r.base_id).await.len(), before + 1);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 提交到新表（22 行，同步）：200 done，表和字段建好，值转对了，任务行是日志。
async fn commit_to_a_new_table() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, job) = upload(&r.app, &r.base_id, "流水.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let job_id = id(&job);
    let (st, done) = commit(
        &r.app,
        &job_id,
        json!({
            "onError": "skip",
            "timeZone": "Asia/Shanghai",
            "targets": [{
                "sheet": 0,
                "newTable": { "name": "导入表" },
                "mapping": [
                    map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
                    map(1, json!({ "newField": { "name": "状态", "type": "singleSelect",
                        "options": { "choices": [ { "name": "待办" }, { "name": "完成" } ] } } })),
                    map(2, json!({ "newField": { "name": "金额", "type": "number", "options": { "precision": 2 } } })),
                    map(3, new_field("日期", "date")),
                    map(4, new_field("时间", "dateTime")),
                    map(5, json!({ "newField": { "name": "勾", "type": "checkbox", "isRequired": false } })),
                    map(6, Value::Null)
                ]
            }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    assert_eq!(done["rows"], 22);
    assert_eq!(done["timeZone"], "Asia/Shanghai");
    assert_eq!(done["onError"], "skip");
    assert_eq!(done["newChoices"], true);
    assert_eq!(done["sheets"][0]["rows"], 22);
    let t = &done["result"]["tables"][0];
    assert_eq!(t["name"], "导入表");
    assert_eq!(t["inserted"], 22);
    assert_eq!(t["skipped"], 0);
    assert_eq!(t["createdFields"], 6);
    assert_eq!(t["createdChoices"], 0);
    assert_eq!(done["result"]["errors"], json!([]));
    assert_eq!(done["result"]["errorsTruncated"], false);
    let table_id = t["tableId"].as_str().unwrap().to_string();

    let list = tables(&r.app, &r.base_id).await;
    let created = list
        .iter()
        .find(|x| x["name"] == "导入表")
        .expect("新表在列表里");
    assert_eq!(
        created["fields"].as_array().unwrap().len(),
        6,
        "第 7 列没映射，不建字段"
    );
    assert_eq!(created["fields"][0]["isPrimary"], true);
    assert_eq!(created["fields"][0]["name"], "标题");
    assert_eq!(created["fields"][5]["isRequired"], false);

    let recs = records(&r.app, &table_id).await;
    assert_eq!(recs.len(), 22);
    let f = |name: &str| field_id(created, name);
    let jia = recs.iter().find(|x| x["data"][f("标题")] == "甲").unwrap();
    assert_eq!(jia["data"][f("金额")], json!(1234.5));
    assert_eq!(
        jia["data"][f("时间")],
        "2026-01-05T02:00:00.000Z",
        "10:00 上海 = 02:00Z"
    );
    assert_eq!(jia["data"][f("勾")], true);
    assert_eq!(jia["data"][f("日期")], "2026-01-05");
    let choices = created["fields"][1]["options"]["choices"]
        .as_array()
        .unwrap()
        .clone();
    let todo = choices.iter().find(|c| c["name"] == "待办").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(jia["data"][f("状态")], todo);
    assert_eq!(jia["version"], 1);
    assert_ne!(jia["createdBy"], Value::Null, "记录记着是谁导的");

    // 再提交一次 → 409；任务列表里有它；删临时文件后行还在
    let (st, again) = commit(&r.app, &job_id, json!({ "targets": [] })).await;
    assert_eq!(st, StatusCode::CONFLICT, "{again}");
    assert_eq!(code(&again), "IMPORT_NOT_READY");
    let (_, list) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs", r.base_id),
        None,
    )
    .await;
    assert_eq!(list["items"][0]["jobType"], "import");
    assert_eq!(list["items"][0]["id"], job_id);
    let key = imports::storage_key(Uuid::parse_str(&job_id).unwrap());
    assert!(
        r.storage.get(&key).await.unwrap().is_some(),
        "做完的留着临时文件 24 小时"
    );
    let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/imports/{job_id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(r.storage.get(&key).await.unwrap().is_none(), "删了临时文件");
    let (st, job) = get_job(&r.app, &job_id).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(job["status"], "done");
    assert!(job["fileDeletedAt"].is_string());

    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 映射不成立的每一种：422 IMPORT_INVALID 带 reason / sheet；普通参数错 400；已知的表不存在 404。
async fn mapping_validation() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let (st, job) = upload(&r.app, &r.base_id, "流水.csv", &csv_22()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let job_id = id(&job);
    let one = |mapping: Value| json!({ "targets": [{ "sheet": 0, "newTable": { "name": "校验表" }, "mapping": mapping }] });

    let (st, v) = commit(
        &r.app,
        &job_id,
        one(json!([map(0, new_field("标题", "singleLineText"))])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(code(&v), "IMPORT_INVALID");
    assert_eq!(v["error"]["details"]["reason"], "no_primary");
    assert_eq!(v["error"]["details"]["sheet"], 0);

    let (st, v) = commit(
        &r.app,
        &job_id,
        one(json!([
            map(
                0,
                json!({ "newField": { "name": "甲", "type": "singleLineText", "isPrimary": true } })
            ),
            map(
                1,
                json!({ "newField": { "name": "乙", "type": "singleLineText", "isPrimary": true } })
            )
        ])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "two_primary");

    let (st, v) = commit(
        &r.app,
        &job_id,
        one(json!([
            map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
            map(1, json!({ "newField": { "name": "编号", "type": "autoNumber" } }))
        ])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "field_readonly");

    let (st, v) = commit(
        &r.app,
        &job_id,
        one(json!([
            map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
            map(1, new_field("标题", "number"))
        ])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "field_twice");

    let (st, v) = commit(
        &r.app,
        &job_id,
        one(json!([map(99, new_field("标题", "singleLineText"))])),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["details"]["field"], "mapping[].column");

    let (st, v) = commit(
        &r.app,
        &job_id,
        json!({ "targets": [{ "sheet": 3, "newTable": { "name": "x" }, "mapping": [] }] }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["details"]["field"], "targets[0].sheet");

    let (st, v) = commit(
        &r.app,
        &job_id,
        json!({ "timeZone": "火星/首都", "targets": [{ "sheet": 0, "newTable": { "name": "x" }, "mapping": [] }] }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["details"]["field"], "timeZone");

    let (st, v) = commit(
        &r.app,
        &job_id,
        json!({ "targets": [{ "sheet": 0, "newTable": { "name": "流水" }, "mapping": [] }] }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"]["details"]["field"], "targets[0].newTable.name");

    let (st, v) = commit(
        &r.app,
        &job_id,
        json!({ "targets": [{ "sheet": 0, "tableId": Uuid::now_v7(), "mapping": [] }] }),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");

    // 追加到已有表：isPrimary → unexpected_primary；同一字段对两列 → field_twice；已有字段不存在 → field_unknown
    let append = |mapping: Value| json!({ "targets": [{ "sheet": 0, "tableId": r.table_id, "mapping": mapping }] });
    let fr = |fid: &str| json!({ "fieldId": fid });
    let (st, v) = commit(
        &r.app,
        &job_id,
        append(json!([map(
            0,
            json!({ "newField": { "name": "x", "type": "singleLineText", "isPrimary": true } })
        )])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "unexpected_primary");
    let (st, v) = commit(
        &r.app,
        &job_id,
        append(json!([map(0, fr(&r.title)), map(1, fr(&r.title))])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "field_twice");
    let unknown = Uuid::now_v7().to_string();
    let (st, v) = commit(
        &r.app,
        &job_id,
        append(json!([map(0, fr(&r.status)), map(2, fr(&unknown))])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "field_unknown");

    // 校验全没过：任务还在 analyzed，一张表都没建
    let (_, job) = get_job(&r.app, &job_id).await;
    assert_eq!(job["status"], "analyzed");
    let list = tables(&r.app, &r.base_id).await;
    let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["流水"]);

    // 新字段名撞上已有字段 → field_twice
    let (st, v) = commit(
        &r.app,
        &job_id,
        append(json!([map(0, new_field("标题", "number"))])),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["error"]["details"]["reason"], "field_twice");

    let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/imports/{job_id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 追加到已有表：建一个新字段、自动新建两个选项、两行有问题跳过并说明原因。
async fn append_with_errors() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let csv = "标题,状态,金额,截止日,备注\n新甲,待办,5,2026-05-01,hello\n新乙,草稿,abc,2026-05-02,x\n新丙,新状态,7,not a date,\n";
    let (st, job) = upload(&r.app, &r.base_id, "补充.csv", csv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let job_id = id(&job);
    let fr = |fid: &str| json!({ "fieldId": fid });
    let (st, done) = commit(
        &r.app,
        &job_id,
        json!({
            "onError": "skip",
            "newChoices": true,
            "targets": [{
                "sheet": 0,
                "tableId": r.table_id,
                "mapping": [
                    map(0, fr(&r.title)),
                    map(1, fr(&r.status)),
                    map(2, fr(&r.amount)),
                    map(3, fr(&r.due)),
                    map(4, new_field("备注", "longText"))
                ]
            }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    assert_eq!(done["rows"], 1);
    let t = &done["result"]["tables"][0];
    assert_eq!(t["inserted"], 1);
    assert_eq!(t["skipped"], 2);
    assert_eq!(t["createdFields"], 1);
    assert_eq!(t["createdChoices"], 2, "草稿、新状态都自动建了");
    let errs = done["result"]["errors"].as_array().unwrap();
    assert_eq!(errs.len(), 2);
    assert_eq!(
        (
            errs[0]["row"].as_u64(),
            errs[0]["column"].as_str(),
            errs[0]["raw"].as_str()
        ),
        (Some(3), Some("金额"), Some("abc"))
    );
    assert!(
        errs[0]["reason"].as_str().unwrap().contains("不是数字"),
        "{}",
        errs[0]
    );
    assert_eq!(
        (
            errs[1]["row"].as_u64(),
            errs[1]["column"].as_str(),
            errs[1]["raw"].as_str()
        ),
        (Some(4), Some("截止日"), Some("not a date"))
    );
    assert!(
        errs[1]["reason"].as_str().unwrap().contains("不是日期"),
        "{}",
        errs[1]
    );

    let (st, tval) = call(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.table_id),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let note = field_id(&tval, "备注");
    assert_eq!(
        tval["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == note)
            .unwrap()["type"],
        "longText"
    );
    let choices: Vec<&str> = tval["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == r.status)
        .unwrap()["options"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        choices.contains(&"草稿") && choices.contains(&"新状态"),
        "{choices:?}"
    );

    let recs = records(&r.app, &r.table_id).await;
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["data"][&r.title], "新甲");
    assert_eq!(
        recs[0]["data"][&r.amount],
        json!(5.0),
        "数字按接口的习惯存成小数"
    );
    assert_eq!(recs[0]["data"][&note], "hello");

    // newChoices = false：没有的选项记错
    let csv = "标题,状态\n丁,不存在的\n戊,待办\n";
    let (st, job) = upload(&r.app, &r.base_id, "选项.csv", csv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let (st, done) = commit(
        &r.app,
        &id(&job),
        json!({
            "newChoices": false,
            "targets": [{
                "sheet": 0,
                "tableId": r.table_id,
                "mapping": [map(0, fr(&r.title)), map(1, fr(&r.status))]
            }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["result"]["tables"][0]["inserted"], 1);
    assert_eq!(done["result"]["tables"][0]["createdChoices"], 0);
    assert!(
        done["result"]["errors"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("没有这个选项"),
        "{}",
        done["result"]["errors"][0]
    );
    assert_eq!(done["result"]["errors"][0]["raw"], "不存在的");

    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{}", id(&job)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// onError = abort（同步）：有一行不过就一行都不写，result.aborted = true；表已经建了。
async fn abort_writes_nothing() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let csv = "标题,金额\n好,1\n坏,abc\n也好,2\n";
    let (st, job) = upload(&r.app, &r.base_id, "中止.csv", csv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let (st, done) = commit(
        &r.app,
        &id(&job),
        json!({
            "onError": "abort",
            "targets": [{
                "sheet": 0,
                "newTable": { "name": "中止表" },
                "mapping": [
                    map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
                    map(1, new_field("金额", "number"))
                ]
            }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"]["aborted"], true);
    assert_eq!(done["result"]["tables"][0]["inserted"], 0);
    assert_eq!(done["result"]["tables"][0]["skipped"], 0);
    assert_eq!(done["result"]["errors"].as_array().unwrap().len(), 1);
    assert_eq!(done["result"]["errors"][0]["row"], 3);
    let table_id = done["result"]["tables"][0]["tableId"].as_str().unwrap();
    assert!(records(&r.app, table_id).await.is_empty(), "一行都没写");
    assert!(
        tables(&r.app, &r.base_id)
            .await
            .iter()
            .any(|t| t["name"] == "中止表"),
        "表在建计划时就建了"
    );
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{}", id(&job)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 超过同步上限：202 排队，worker 认领后跑完、发通知；排队中的取消；异步不能静默忽略 abort。
async fn async_path() {
    let Some(r) = rig(ImportLimits {
        sync_rows: 1,
        ..ImportLimits::default()
    })
    .await
    else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let csv = "标题,金额\n好,1\n坏,abc\n也好,2\n";
    let (st, job) = upload(&r.app, &r.base_id, "异步.csv", csv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    assert_eq!(job["syncRows"], 1);
    let mut body = json!({
        "onError": "abort",
        "targets": [{
            "sheet": 0,
            "newTable": { "name": "异步表" },
            "mapping": [
                map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
                map(1, new_field("金额", "number"))
            ]
        }]
    });
    let (st, queued) = commit(&r.app, &id(&job), body.clone()).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{queued}");
    assert_eq!(queued["error"]["details"]["reason"], "abort_requires_sync");
    assert!(
        !tables(&r.app, &r.base_id)
            .await
            .iter()
            .any(|t| t["name"] == "异步表")
    );
    body["onError"] = json!("skip");
    let (st, queued) = commit(&r.app, &id(&job), body.clone()).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{queued}");
    assert_eq!(queued["status"], "queued");
    let first = id(&job);

    // 排队中的取消：cancelled，临时文件删掉，行留着
    let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/imports/{first}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, c) = get_job(&r.app, &first).await;
    assert_eq!(c["status"], "cancelled");
    assert!(
        r.storage
            .get(&imports::storage_key(Uuid::parse_str(&first).unwrap()))
            .await
            .unwrap()
            .is_none()
    );

    // 再来一次：排队 → 认领 → 跑完 → 通知（同名表上一次已经建了，换个名字）
    let (st, job) = upload(&r.app, &r.base_id, "异步.csv", csv.as_bytes()).await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    let job_id = id(&job);
    let body =
        serde_json::from_str::<Value>(&body.to_string().replace("异步表", "异步表二")).unwrap();
    let (st, queued) = commit(&r.app, &job_id, body).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{queued}");
    let uid = Uuid::parse_str(&job_id).unwrap();
    let mut claimed = false;
    for _ in 0..50 {
        let got = jobs::claim_queued(&r.pools.meta, JobKind::Import, 1)
            .await
            .unwrap();
        if got.iter().any(|(j, _)| *j == uid) {
            claimed = true;
            break;
        }
    }
    assert!(claimed, "worker 认领到它");
    let (_, running) = get_job(&r.app, &job_id).await;
    assert_eq!(running["status"], "running");
    let done = imports::run(&r.pools, r.storage.as_ref(), uid, TZ, true)
        .await
        .unwrap();
    assert_eq!(done.status, JobStatus::Done);
    assert_eq!(done.rows, Some(2));
    let res = &done.detail["result"];
    assert!(res.get("aborted").is_none(), "异步里用户选择了 skip：{res}");
    assert_eq!(res["tables"][0]["inserted"], 2);
    assert_eq!(res["tables"][0]["skipped"], 1);
    assert_eq!(res["errors"][0]["row"], 3);

    let (st, ns) = call(
        &r.app,
        "GET",
        "/api/v1/notifications?unread=true&limit=100",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mine: Vec<&Value> = ns["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "import_finished" && n["baseId"] == r.base_id)
        .collect();
    assert_eq!(mine.len(), 1, "异步做完发一条");
    assert_eq!(mine[0]["title"], "导入完成：异步.csv");
    assert_eq!(mine[0]["body"], "异步表二：导入 2 行，跳过 1 行");
    assert!(mine[0]["tableId"].is_null() && mine[0]["recordId"].is_null());

    let list = tables(&r.app, &r.base_id).await;
    let t = list.iter().find(|t| t["name"] == "异步表二").unwrap();
    assert_eq!(records(&r.app, t["id"].as_str().unwrap()).await.len(), 2);

    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn next_job_event(frames: &mut axum::body::BodyDataStream, id: &str) -> Value {
    use tokio_stream::StreamExt;
    while let Some(frame) = frames.next().await {
        let bytes = frame.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().filter_map(|s| s.strip_prefix("data: ")) {
            let event: Value = serde_json::from_str(line).unwrap();
            if event["type"] == "jobs.changed" && event["jobId"] == id {
                return event;
            }
        }
    }
    panic!("任务结束前 SSE 已关闭");
}

async fn import_lifecycle_and_progress() {
    let Some(r) = rig(ImportLimits {
        sync_rows: 1,
        ..Default::default()
    })
    .await
    else {
        return;
    };
    let body = json!({"targets":[{"sheet":0,"tableId":r.table_id,"mapping":[map(0,json!({"fieldId":r.title})),map(1,json!({"fieldId":r.amount}))]}]});
    let data = "标题,金额\n甲,1\n乙,abc\n".as_bytes();
    let (_, job) = upload(&r.app, &r.base_id, "过期.csv", data).await;
    mt_db::testing::expire_job_file_for_tests(&r.pools.meta, Uuid::parse_str(&id(&job)).unwrap())
        .await
        .unwrap();
    let (st, error) = commit(&r.app, &id(&job), body.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "IMPORT_NOT_READY");
    let (_, job) = upload(&r.app, &r.base_id, "取消.csv", data).await;
    let uid = Uuid::parse_str(&id(&job)).unwrap();
    let (st, _) = commit(&r.app, &id(&job), body.clone()).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let path = format!("/api/v1/imports/{uid}");
    let (st, _) = call(&r.app, "DELETE", &format!("{path}?onlyAnalyzed=true"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        jobs::status(&r.pools.meta, uid).await.unwrap(),
        Some(JobStatus::Queued)
    );
    assert_eq!(
        jobs::claim_queued(&r.pools.meta, JobKind::Import, 1)
            .await
            .unwrap()[0]
            .0,
        uid
    );
    let (st, _) = call(&r.app, "DELETE", &path, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, cancelled) = get_job(&r.app, &id(&job)).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["fileDeletedAt"].is_null());
    let result = imports::run(&r.pools, r.storage.as_ref(), uid, TZ, true)
        .await
        .unwrap();
    assert_eq!(result.status, JobStatus::Discarded);
    assert_eq!(result.rows, Some(0));
    assert_eq!(json!(result.progress), json!({"processed":0, "total":2}));
    assert!(result.file_deleted_at.is_some());
    assert!(
        r.storage
            .get(&imports::storage_key(uid))
            .await
            .unwrap()
            .is_none()
    );
    assert!(records(&r.app, &r.table_id).await.is_empty());
    let notes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.notification WHERE base_id=$1 AND kind='import_finished'",
    )
    .bind(Uuid::parse_str(&r.base_id).unwrap())
    .fetch_one(&r.pools.meta)
    .await
    .unwrap();
    assert_eq!(notes, 0);

    let csv = format!("标题,金额\n{}错,abc\n末,2\n", "测试,1\n".repeat(1000));
    let (_, job) = upload(&r.app, &r.base_id, "进度.csv", csv.as_bytes()).await;
    let uid = Uuid::parse_str(&id(&job)).unwrap();
    let (st, _) = commit(&r.app, &id(&job), body).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(
        jobs::claim_queued(&r.pools.meta, JobKind::Import, 1)
            .await
            .unwrap()[0]
            .0,
        uid
    );
    // 真正订阅 HTTP SSE。用当前 running 状态做回声，等待 LISTEN 建立后才启动 worker。
    let (stream_app, _) = common::server_live().await.unwrap();
    let request = Request::builder()
        .uri(format!("/api/v1/events?clientId={}", Uuid::now_v7()))
        .header("host", HOST)
        .header("accept", "text/event-stream")
        .body(Body::empty())
        .unwrap();
    let response = stream_app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut frames = response.into_body().into_data_stream();
    let running = jobs::get_job(&r.pools.meta, uid).await.unwrap();
    let job_id = uid.to_string();
    let mut ready = false;
    for _ in 0..10 {
        jobs::notify(&r.pools.meta, &running).await;
        if tokio::time::timeout(
            std::time::Duration::from_secs(1),
            next_job_event(&mut frames, &job_id),
        )
        .await
        .is_ok()
        {
            ready = true;
            break;
        }
    }
    assert!(ready, "实时总线未收到任务事件");
    let result = imports::run(&r.pools, r.storage.as_ref(), uid, TZ, true)
        .await
        .unwrap();
    assert_eq!(result.rows, Some(1001));
    let (_, get) = get_job(&r.app, &id(&job)).await;
    assert_eq!(get["progress"], json!({"processed":1002,"total":1002}));
    let signals = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut progress = Vec::new();
        loop {
            let event = next_job_event(&mut frames, &job_id).await;
            let Some(processed) = event["progress"]["processed"].as_i64() else {
                continue;
            };
            assert_eq!(event["progress"]["total"], 1002);
            progress.push((event["status"].as_str().unwrap().to_owned(), processed));
            if event["status"] == "done" {
                break;
            }
        }
        progress
    })
    .await
    .unwrap();
    assert_eq!(
        signals,
        vec![
            ("running".to_owned(), 1000),
            ("running".to_owned(), 1002),
            ("done".to_owned(), 1002)
        ]
    );
    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn same_table_abort() {
    let Some(r) = rig(ImportLimits::default()).await else {
        return;
    };
    let other = create_table(&r.app, &r.base_id, "先完成").await;
    let mut wb = rust_xlsxwriter::Workbook::new();
    for (name, amount) in [("之前", "1"), ("一月", "2"), ("二月", "abc")] {
        let ws = wb.add_worksheet();
        ws.set_name(name).unwrap();
        for (i, x) in ["标题", "金额", "状态"].iter().enumerate() {
            ws.write_string(0, i as u16, *x).unwrap();
        }
        ws.write_string(1, 0, name).unwrap();
        ws.write_string(1, 1, amount).unwrap();
        ws.write_string(1, 2, "新增选项").unwrap();
    }
    let mut buf = Vec::new();
    wb.save_to_writer(&mut buf).unwrap();
    let (st, j) = upload_with(
        &r.app,
        &r.base_id,
        "多表.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &buf,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{j}");
    let target = |i: usize| json!({"sheet":i,"tableId":r.table_id,"mapping":[map(0,json!({"fieldId":r.title})),map(1,json!({"fieldId":r.amount})),map(2,json!({"fieldId":r.status}))]});
    let first = json!({"sheet":0,"tableId":other["id"],"mapping":[map(0,json!({"fieldId":other["primaryFieldId"]}))]});
    let (st, done) = commit(
        &r.app,
        &id(&j),
        json!({"onError":"abort","targets":[first,target(1),target(2)]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["rows"], 1, "{done}");
    assert_eq!(done["result"]["aborted"], true);
    assert_eq!(done["result"]["tables"][1]["rolledBack"], 1);
    assert_eq!(done["result"]["tables"][1]["createdChoices"], 0);
    assert_eq!(done["result"]["errors"][0]["sheet"], 2);
    assert_eq!(records(&r.app, &id(&other)).await.len(), 1);
    assert!(records(&r.app, &r.table_id).await.is_empty());
    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn manual_delimiter() {
    let Some(r) = rig(ImportLimits::default()).await else {
        return;
    };
    let (ct, bytes) = multipart(
        &r.base_id,
        "文件.csv",
        "text/csv",
        "标题,备注;金额\n甲,乙;123\n".as_bytes(),
    );
    let boundary = ct.split("boundary=").nth(1).unwrap();
    let mut body =
        format!("--{boundary}\r\ncontent-disposition: form-data; name=\"delimiter\"\r\n\r\n;\r\n")
            .into_bytes();
    body.extend(bytes);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/imports")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", ct)
        .body(Body::from(body))
        .unwrap();
    let (st, j) = raw(&r.app, req).await;
    assert_eq!(st, StatusCode::CREATED, "{j}");
    assert_eq!(j["delimiter"], ";");
    assert_eq!(j["sheets"][0]["columns"][0]["name"], "标题,备注");
    let (st,done)=commit(&r.app,&id(&j),json!({"targets":[{"sheet":0,"tableId":r.table_id,"mapping":[map(0,json!({"fieldId":r.title})),map(1,json!({"fieldId":r.amount}))]}]})).await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["rows"], 1);
    let data = &records(&r.app, &r.table_id).await[0]["data"];
    assert_eq!(data[&r.title], "甲,乙");
    assert_eq!(data[&r.amount].as_f64(), Some(123.0));
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// XLSX：多个 sheet 都列出来，数字按 Excel 日期序列数转成日期 / 时间（按时区）。
async fn xlsx_sheets() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("一月").unwrap();
    ws.write_string(0, 0, "标题").unwrap();
    ws.write_string(0, 1, "数量").unwrap();
    ws.write_string(0, 2, "日期").unwrap();
    ws.write_string(0, 3, "时间").unwrap();
    ws.write_string(1, 0, "甲").unwrap();
    ws.write_number(1, 1, 3).unwrap();
    ws.write_number(1, 2, 45000).unwrap();
    ws.write_number(1, 3, 45000.5).unwrap();
    let ws2 = wb.add_worksheet();
    ws2.set_name("二月").unwrap();
    ws2.write_string(0, 0, "名字").unwrap();
    ws2.write_string(1, 0, "乙").unwrap();
    let mut buf: Vec<u8> = Vec::new();
    wb.save_to_writer(&mut buf).unwrap();
    assert!(buf.starts_with(b"PK"));

    let (st, job) = upload_with(
        &r.app,
        &r.base_id,
        "数据.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &buf,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    assert_eq!(job["sheets"].as_array().unwrap().len(), 2);
    assert_eq!(job["sheets"][0]["name"], "一月");
    assert_eq!(job["sheets"][1]["name"], "二月");
    assert_eq!(job["sheets"][0]["rows"], 1);
    assert_eq!(
        job["sheets"][0]["columns"][2]["suggestedType"], "number",
        "XLSX 里的日期格读出来是序列数，分析时只当数字"
    );

    let (st, done) = commit(
        &r.app,
        &id(&job),
        json!({
            "timeZone": "Asia/Shanghai",
            "targets": [
                { "sheet": 0, "newTable": { "name": "一月表" }, "mapping": [
                    map(0, json!({ "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } })),
                    map(1, new_field("数量", "number")),
                    map(2, new_field("日期", "date")),
                    map(3, new_field("时间", "dateTime"))
                ] },
                { "sheet": 1, "newTable": { "name": "二月表" }, "mapping": [
                    map(0, json!({ "newField": { "name": "名字", "type": "singleLineText", "isPrimary": true } }))
                ] }
            ]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["rows"], 2);
    assert_eq!(done["result"]["tables"].as_array().unwrap().len(), 2);
    let list = tables(&r.app, &r.base_id).await;
    let jan = list.iter().find(|t| t["name"] == "一月表").unwrap();
    let recs = records(&r.app, jan["id"].as_str().unwrap()).await;
    assert_eq!(recs.len(), 1);
    assert_eq!(
        recs[0]["data"][field_id(jan, "日期")],
        "2023-03-15",
        "45000 = 2023-03-15"
    );
    assert_eq!(
        recs[0]["data"][field_id(jan, "时间")],
        "2023-03-15T04:00:00.000Z",
        "45000.5 = 当天 12:00 上海"
    );
    assert_eq!(recs[0]["data"][field_id(jan, "数量")], json!(3.0));

    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{}", id(&job)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 多个 sheet 导进**同一张已有表**：同名同类型的「新建字段」合并成一个，不报「字段不能重名」。
/// 同名但类型不一样没法共用一列 → 按表头重名的老规矩另起「名字 (2)」。
async fn multi_sheet_same_table() {
    let Some(r) = rig(ImportLimits::default()).await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("一月").unwrap();
    ws.write_string(0, 0, "标题").unwrap();
    ws.write_string(0, 1, "备注").unwrap();
    ws.write_string(0, 2, "数量").unwrap();
    ws.write_string(1, 0, "甲").unwrap();
    ws.write_string(1, 1, "一号备注").unwrap();
    ws.write_number(1, 2, 11).unwrap();
    let ws2 = wb.add_worksheet();
    ws2.set_name("二月").unwrap();
    ws2.write_string(0, 0, "标题").unwrap();
    ws2.write_string(0, 1, "备注").unwrap();
    ws2.write_string(0, 2, "数量").unwrap();
    ws2.write_string(1, 0, "乙").unwrap();
    ws2.write_string(1, 1, "二号备注").unwrap();
    ws2.write_number(1, 2, 22).unwrap();
    let mut buf: Vec<u8> = Vec::new();
    wb.save_to_writer(&mut buf).unwrap();

    let (st, job) = upload_with(
        &r.app,
        &r.base_id,
        "两月.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &buf,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{job}");
    assert_eq!(job["sheets"].as_array().unwrap().len(), 2);

    // 两个 sheet 都导进同一张已有表：标题对到已有字段，备注 / 数量两个 sheet 各自「新建」但同名同类型
    let target = |sheet: usize| {
        json!({
            "sheet": sheet,
            "tableId": r.table_id,
            "mapping": [
                map(0, json!({ "fieldId": r.title })),
                map(1, new_field("备注", "longText")),
                map(2, new_field("数量", "number"))
            ]
        })
    };
    let (st, done) = commit(
        &r.app,
        &id(&job),
        json!({ "timeZone": "Asia/Shanghai", "targets": [target(0), target(1)] }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["rows"], 2);

    // 只建了两个字段（备注、数量），不是四个
    let ts = tables(&r.app, &r.base_id).await;
    let t = ts.iter().find(|t| t["id"] == r.table_id.as_str()).unwrap();
    let names: Vec<&str> = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["标题", "状态", "金额", "截止日", "备注", "数量"]);
    assert_eq!(done["result"]["tables"][0]["createdFields"], 2, "{done}");
    assert_eq!(done["result"]["tables"][1]["createdFields"], 0, "{done}");

    // 两个 sheet 的行都进了同一张表，且落在同一批字段上
    let recs = records(&r.app, &r.table_id).await;
    assert_eq!(recs.len(), 2, "{recs:?}");
    let note = field_id(t, "备注");
    let qty = field_id(t, "数量");
    let got: Vec<(String, String)> = recs
        .iter()
        .map(|x| {
            (
                x["data"][&note].as_str().unwrap_or_default().to_string(),
                format!("{}", x["data"][&qty]),
            )
        })
        .collect();
    assert!(
        got.contains(&("一号备注".to_string(), "11.0".to_string())),
        "{got:?}"
    );
    assert!(
        got.contains(&("二号备注".to_string(), "22.0".to_string())),
        "{got:?}"
    );

    // 同名但类型不一样也是同一个字段：多个 sheet 导进同一张表就是数据同类，
    // 一律复用第一个 sheet 建的那一列，不再另建「标签 (2)」
    let mut wb3 = rust_xlsxwriter::Workbook::new();
    for name in ["三月", "四月", "五月"] {
        let s = wb3.add_worksheet();
        s.set_name(name).unwrap();
        s.write_string(0, 0, "标题").unwrap();
        s.write_string(0, 1, "标签").unwrap();
        s.write_number(1, 1, 1).unwrap();
    }
    let mut buf3: Vec<u8> = Vec::new();
    wb3.save_to_writer(&mut buf3).unwrap();
    let (st, job2) = upload_with(
        &r.app,
        &r.base_id,
        "类型不同.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &buf3,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{job2}");
    // 换成表里还没有的字段名（「备注」上一轮已经建过了）
    let clash = |sheet: usize| {
        json!({
            "sheet": sheet,
            "tableId": r.table_id,
            "mapping": [
                map(0, json!({ "fieldId": r.title })),
                map(1, new_field("标签", if sheet == 0 { "longText" } else { "number" }))
            ]
        })
    };
    let (st, done2) = commit(
        &r.app,
        &id(&job2),
        json!({ "timeZone": "Asia/Shanghai", "targets": [clash(0), clash(1), clash(2)] }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done2}");
    // 只有第一个 sheet 建了「标签」，后两个都合并过去
    assert_eq!(done2["result"]["tables"][0]["createdFields"], 1, "{done2}");
    assert_eq!(done2["result"]["tables"][1]["createdFields"], 0, "{done2}");
    assert_eq!(done2["result"]["tables"][2]["createdFields"], 0, "{done2}");
    let ts = tables(&r.app, &r.base_id).await;
    let t = ts.iter().find(|t| t["id"] == r.table_id.as_str()).unwrap();
    let names: Vec<&str> = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["标题", "状态", "金额", "截止日", "备注", "数量", "标签"]
    );

    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/imports/{}", id(&job2)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 表格导出不能把多个客户合并为同名的单条记录。旧文件有多解时保留原值供核对。
#[tokio::test]
async fn m5b_link_round_trip() {
    let Some(r) = rig(ImportLimits::default()).await else {
        return;
    };
    let customers = create_table(&r.app, &r.base_id, "客户").await;
    let orders = create_table(&r.app, &r.base_id, "订单").await;
    let title = orders["primaryFieldId"].as_str().unwrap();
    let label = customers["primaryFieldId"].as_str().unwrap();
    let customer_table = id(&customers);
    let order_table = id(&orders);
    let link = id(&create_link(
        &r.app,
        &order_table,
        "客户",
        json!({
            "tableId":customer_table,"multiple":true,"bidirectional":false
        }),
    )
    .await);
    let mut ids = Vec::new();
    for name in [
        "甲",
        "乙",
        "甲, 乙",
        "丙,丁",
        "丙",
        "丁",
        "甲，乙",
        "乙、丙",
        "丁|戊",
        "mtable:links:v1:[]",
        "同名",
        "同名",
        "戊, 己",
    ] {
        ids.push(id(&insert_record(
            &r.app,
            &customer_table,
            json!({label:name}),
        )
        .await));
    }
    let sets = [
        vec![0, 1],
        vec![2],
        vec![3, 1],
        vec![6, 7, 8],
        vec![9],
        vec![1],
    ];
    for (i, set) in sets.iter().enumerate() {
        let refs = set.iter().map(|&j| &ids[j]).collect::<Vec<_>>();
        insert_record(
            &r.app,
            &order_table,
            json!({title:format!("单{i}"),&link:refs}),
        )
        .await;
    }
    let view = orders["views"][0]["id"].as_str().unwrap();
    let (status, csv) = raw(
        &r.app,
        request(
            "POST",
            &format!("/api/v1/views/{view}/export"),
            json!({"fields":"all","format":"csv"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let csv = csv["raw"].as_str().unwrap();
    assert!(csv.contains("mtable:links:v1:"));
    assert!(!ids.iter().any(|id| csv.contains(id)));
    let mapping = json!([
        map(0, json!({"fieldId":title})),
        map(1, json!({"fieldId":link}))
    ]);
    let original = records(&r.app, &order_table).await;
    for create in [false, true] {
        for (source, expected, rejected) in [
            (csv, sets.len(), 0),
            (
                "名称,客户\n歧义,\"甲, 乙\"\n混合,\"丙,丁, 乙\"\n重复,同名\n旧格式,甲|乙\n错误格式,mtable:links:v1:bad\n分段歧义,\"甲, 乙, 丙\"\n旧双值,\"戊, 己, 丙\"\n",
                2,
                5,
            ),
        ] {
            let (st, file) = upload(&r.app, &r.base_id, "回导.csv", source.as_bytes()).await;
            assert_eq!(st, StatusCode::CREATED, "{file}");
            let (st, done) = commit(&r.app,&id(&file),json!({
                "newLinkedRecords":create,"onError":"skip","targets":[{"sheet":0,"tableId":order_table,"mapping":mapping}]
            })).await;
            assert_eq!(st, StatusCode::OK, "{done}");
            assert_eq!(done["rows"], expected, "{done}");
            let errors = done["result"]["errors"].as_array().unwrap();
            assert_eq!(errors.len(), rejected, "{done}");
            let all = records(&r.app, &order_table).await;
            if rejected == 0 {
                for (before, after) in original.iter().zip(&all[all.len() - expected..]) {
                    assert_eq!(after["data"][&link], before["data"][&link]);
                }
            } else {
                assert_eq!(all[all.len() - 2]["data"][&link], json!([ids[0], ids[1]]));
                assert_eq!(all.last().unwrap()["data"][&link], json!([ids[12], ids[4]]));
                assert!(errors[4]["reason"].as_str().unwrap().contains("多种匹配"));
                assert!(errors[0]["reason"].as_str().unwrap().contains("多种匹配"));
                assert!(errors[2]["reason"].as_str().unwrap().contains("不唯一"));
            }
        }
    }
    assert_eq!(records(&r.app, &customer_table).await.len(), ids.len());
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 在第二张表已进入写入事务时取消，第一表已提交。此时 set_progress 必须停止广播 running，
/// 但后续 discarded 仍要包含第二批实际完成的工作和未处理的总量。
async fn cancelled_during_write() {
    use std::time::Duration;
    let Some(r) = rig(ImportLimits {
        sync_rows: 1,
        ..ImportLimits::default()
    })
    .await
    else {
        return;
    };
    let first = create_table(&r.app, &r.base_id, "第一批").await;
    let last = create_table(&r.app, &r.base_id, "不应处理").await;
    let mut wb = rust_xlsxwriter::Workbook::new();
    for name in ["第一批", "第二批", "第三批"] {
        let ws = wb.add_worksheet();
        ws.write_string(0, 0, "标题").unwrap();
        ws.write_string(1, 0, name).unwrap();
    }
    let mut buf = Vec::new();
    wb.save_to_writer(&mut buf).unwrap();
    let (st, j) = upload_with(
        &r.app,
        &r.base_id,
        "取消.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &buf,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{j}");
    let target = |sheet: usize, table_id: &str, field_id: &str| json!({"sheet":sheet,"tableId":table_id,"mapping":[map(0,json!({"fieldId":field_id}))]});
    let targets = [
        target(0, &id(&first), first["primaryFieldId"].as_str().unwrap()),
        target(1, &r.table_id, &r.title),
        target(2, &id(&last), last["primaryFieldId"].as_str().unwrap()),
    ];
    let (st, queued) = commit(&r.app, &id(&j), json!({"onError":"skip","targets":targets})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{queued}");
    let uid = Uuid::parse_str(&id(&j)).unwrap();
    assert_eq!(
        jobs::claim_queued(&r.pools.meta, JobKind::Import, 1)
            .await
            .unwrap()[0]
            .0,
        uid
    );
    let mut guard = r.pools.data.begin().await.unwrap();
    let blocker: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM mt_meta.table_def WHERE id=$1 FOR UPDATE")
            .bind(Uuid::parse_str(&r.table_id).unwrap())
            .fetch_one(&mut *guard)
            .await
            .unwrap();
    let run = imports::run(&r.pools, r.storage.as_ref(), uid, TZ, true);
    let cancel = async {
        tokio::time::timeout(Duration::from_secs(10),async {
            while !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))")
                .bind(blocker).fetch_one(&r.pools.meta).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("第二批应等待表结构锁");
        let (_, running) = get_job(&r.app, &id(&j)).await;
        assert_eq!(running["progress"], json!({"processed":1,"total":3}));
        let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/imports/{uid}"), None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        guard.commit().await.unwrap();
    };
    let (done, ()) = tokio::join!(run, cancel);
    assert_eq!(done.unwrap().status, JobStatus::Discarded);
    assert_eq!(records(&r.app, &id(&first)).await.len(), 1);
    assert_eq!(records(&r.app, &r.table_id).await.len(), 1);
    assert!(records(&r.app, &id(&last)).await.is_empty());
    let (_, saved) = get_job(&r.app, &id(&j)).await;
    let (_, list) = call(
        &r.app,
        "GET",
        &format!("/api/v1/bases/{}/jobs", r.base_id),
        None,
    )
    .await;
    for job in [&saved, &list["items"][0]] {
        assert_eq!(job["id"], j["id"]);
        assert_eq!(job["status"], "discarded");
        assert_eq!(job["progress"], json!({"processed":2,"total":3}));
        assert_eq!(job["rows"], 2);
        assert_eq!(job["error"], "导入已取消，已处理 2 行，写入 2 行");
    }
    assert_eq!(saved["result"]["tables"][1]["inserted"], 1);
    let _ = std::fs::remove_dir_all(&r.dir);
}
