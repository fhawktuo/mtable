//! F3 邮箱 / 网址 / 电话（合同 docs/实施方案/02-数字与文本格式.md#f3、API-M1 字段选项「文本格式」）
//! 走一遍真实 HTTP + 真库 + 真文件存储：options 的建 / 读 / 改、收紧格式前扫描旧值并拒绝（F3-2）、
//! 所有写路径（单条 / 批量 / 默认值 / 唯一值 / 导入 / 公开表单）同一套校验、切回 plain 不重写历史值、
//! 机器导出保留加号与前导零。需要 TEST_DATABASE_URL，没设则跳过。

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
use uuid::Uuid;

const BOM: &str = "\u{FEFF}";

/// 一个 Base、一张表「联系人」：名称（主字段）/ 邮箱（email）/ 电话（phone）/ 网址（url）/
/// 联系方式（plain，留给收紧扫描用）/ 备注（longText），带指向临时目录的文件存储（导入导出要用）。
struct Rig {
    app: Router,
    dir: PathBuf,
    base: String,
    table: String,
    view: String,
    name: String,
    email: String,
    phone: String,
    url: String,
    contact: String,
}

fn id(v: &Value) -> String {
    v["id"].as_str().expect("有 id").to_string()
}

fn field<'a>(t: &'a Value, name: &str) -> &'a Value {
    t["fields"]
        .as_array()
        .expect("有 fields")
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))
}

fn field_id(t: &Value, name: &str) -> String {
    field(t, name)["id"].as_str().unwrap().to_string()
}

fn options_of(t: &Value, name: &str) -> Value {
    field(t, name)["options"].clone()
}

async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!("mt-text-format-{}", Uuid::now_v7()));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(AppState::with_actor(pools, actor).with_storage(storage));

    let tag = &uuid::Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("文本格式测试 {tag}") })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let base = id(&b);

    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base}/tables"),
        Some(json!({
            "name": "联系人",
            "primaryFieldName": "名称",
            "fields": [
                { "name": "邮箱", "type": "singleLineText", "options": { "format": "email" } },
                { "name": "电话", "type": "singleLineText", "options": { "format": "phone" } },
                { "name": "网址", "type": "singleLineText", "options": { "format": "url" } },
                { "name": "联系方式", "type": "singleLineText" },
                { "name": "备注", "type": "longText" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let table = id(&t);
    let view = t["views"][0]["id"].as_str().unwrap().to_string();
    Some(Rig {
        app,
        dir,
        base,
        table: table.clone(),
        view,
        name: field_id(&t, "名称"),
        email: field_id(&t, "邮箱"),
        phone: field_id(&t, "电话"),
        url: field_id(&t, "网址"),
        contact: field_id(&t, "联系方式"),
    })
}

async fn request(app: &Router, method: &str, path: &str, body: Value, status: u16) -> Value {
    let (st, v) = call(app, method, path, Some(body)).await;
    assert_eq!(st.as_u16(), status, "{v}");
    v
}

async fn table_of(r: &Rig) -> Value {
    request(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.table),
        json!({}),
        200,
    )
    .await
}

async fn insert(r: &Rig, data: Value) -> Value {
    request(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table),
        json!({ "data": data }),
        201,
    )
    .await
}

async fn patch_record(r: &Rig, record: &str, data: Value, status: u16) -> Value {
    request(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{record}"),
        json!({ "data": data }),
        status,
    )
    .await
}

async fn value(r: &Rig, record: &str, field: &str) -> Value {
    let rec = request(
        &r.app,
        "GET",
        &format!("/api/v1/records/{record}"),
        json!({}),
        200,
    )
    .await;
    rec["data"][field].clone()
}

async fn rows(r: &Rig) -> Vec<Value> {
    let page = request(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records/search", r.table),
        json!({ "limit": 1000 }),
        200,
    )
    .await;
    page["records"].as_array().cloned().unwrap_or_default()
}

/// 写入被拒：400 VALIDATION_FAILED，details.field 指到给定键，且整条错误里不回显原值。
fn assert_rejected(st: StatusCode, e: &Value, key: &str, secret: &str) {
    assert_eq!(st.as_u16(), 400, "{e}");
    assert_eq!(code(e), "VALIDATION_FAILED", "{e}");
    assert_eq!(e["error"]["details"]["field"], key, "{e}");
    // 批量接口只在 details.field 里加上 inserts[n] 前缀，文案仍以 data.<UUID> 开头。
    // 只移除开头的字段路径，避免 UUID 碰巧包含待检查的值，同时保留正文所有内容。
    let message = e["error"]["message"].as_str().unwrap_or("");
    let local_key = key.rsplit_once("].").map_or(key, |(_, field)| field);
    let message = message
        .strip_prefix(key)
        .or_else(|| message.strip_prefix(local_key))
        .unwrap_or(message);
    let reason = e["error"]["details"]["reason"].as_str().unwrap_or("");
    assert!(
        !reason.contains(secret) && !message.contains(secret),
        "错误里不回显原值 {secret:?}：{e}"
    );
}

#[test]
fn bulk_message_field_id_can_contain_the_test_value() {
    let field = "data.01a2c014-a542-777c-b90c-e3beabc98419";
    let key = format!("inserts[1].{field}");
    let error = json!({"error":{
        "code":"VALIDATION_FAILED",
        "message":format!("{field}：电话需包含 3–20 位数字"),
        "details":{"field":key,"reason":"电话需包含 3–20 位数字"}
    }});
    assert_rejected(StatusCode::BAD_REQUEST, &error, &key, "abc");
}

/// 建字段被拒：400 VALIDATION_FAILED，details.field 指到 options。
async fn rejected_field(r: &Rig, field: Value) {
    rejected_field_at(r, field, "options").await;
}

/// 建字段被拒且 details.field 指到给定位置（合同：带其它键报 options，取值不合法报 options.format）。
async fn rejected_field_at(r: &Rig, field: Value, field_path: &str) {
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table),
        Some(field.clone()),
    )
    .await;
    assert_eq!(st.as_u16(), 400, "{field} -> {e}");
    assert_eq!(code(&e), "VALIDATION_FAILED", "{field} -> {e}");
    assert_eq!(e["error"]["details"]["field"], field_path, "{field} -> {e}");
}

/// 改字段（PATCH /fields/:id）。
async fn patch_field(r: &Rig, field: &str, body: Value, status: u16) -> Value {
    request(
        &r.app,
        "PATCH",
        &format!("/api/v1/fields/{field}"),
        body,
        status,
    )
    .await
}

fn map(column: usize, field_id: &str) -> Value {
    json!({ "column": column, "to": { "fieldId": field_id } })
}

async fn upload(r: &Rig, bytes: &[u8]) -> Value {
    let boundary = format!("----mt{}", Uuid::now_v7().simple());
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"baseId\"\r\n\r\n{}\r\n",
            r.base
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!("--{boundary}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"联系人.csv\"\r\ncontent-type: text/csv\r\n\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/imports")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let res = r.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    assert_eq!(status, StatusCode::CREATED, "{v}");
    v
}

async fn commit(r: &Rig, job: &str, on_error: &str) -> Value {
    request(
        &r.app,
        "POST",
        &format!("/api/v1/imports/{job}/commit"),
        json!({ "onError": on_error, "targets": [
            { "sheet": 0, "tableId": r.table, "mapping": [
                map(0, &r.name), map(1, &r.phone), map(2, &r.email) ] }
        ] }),
        200,
    )
    .await
}

async fn export_csv(r: &Rig) -> String {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/views/{}/export", r.view))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "format": "csv" }).to_string()))
        .unwrap();
    let res = r.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    String::from_utf8(bytes.to_vec()).expect("UTF-8")
}

/// 建字段回读一致，plain 归一成空 options；文本格式只能用在单行文本上，也不能与数字选项混（合同「文本格式」）。
#[tokio::test]
async fn f3_2_options_round_trip_and_rejected_combinations() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = table_of(&r).await;
    assert_eq!(options_of(&t, "邮箱"), json!({ "format": "email" }));
    assert_eq!(options_of(&t, "电话"), json!({ "format": "phone" }));
    assert_eq!(options_of(&t, "网址"), json!({ "format": "url" }));
    assert_eq!(options_of(&t, "联系方式"), json!({}));
    assert_eq!(options_of(&t, "备注"), json!({}));

    let (st, f) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table),
        Some(json!({ "name": "座机", "type": "singleLineText", "options": { "format": "plain" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f}");
    assert_eq!(f["options"], json!({}), "plain 就是空 options：{f}");

    // 取值不合法报 options.format（合同取值表）：不认识的 / 大小写不对的字符串、非字符串、数字格式名。
    for options in [
        json!({ "format": "mailto" }),
        json!({ "format": "EMAIL" }),
        json!({ "format": 1 }),
        json!({ "format": true }),
        json!({ "format": {} }),
        json!({ "format": [] }),
        json!({ "format": "currency" }),
    ] {
        rejected_field_at(
            &r,
            json!({ "name": "坏格式", "type": "singleLineText", "options": options }),
            "options.format",
        )
        .await;
    }
    // 与数字选项混用：报在 options 上。
    rejected_field(
        &r,
        json!({ "name": "坏格式", "type": "singleLineText", "options": { "format": "email", "precision": 2 } }),
    )
    .await;
    // 值为 null 的键等于没带（与数字字段同一规则）：{"format":null} 就是普通文本。
    let (st, f) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table),
        Some(json!({ "name": "空格式", "type": "singleLineText", "options": { "format": null } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f}");
    assert_eq!(f["options"], json!({}), "{f}");
    // 文本格式只能用在单行文本上：数字、多行文本都不接受。
    rejected_field(
        &r,
        json!({ "name": "坏格式", "type": "number", "options": { "format": "email" } }),
    )
    .await;
    rejected_field(
        &r,
        json!({ "name": "坏格式", "type": "longText", "options": { "format": "phone" } }),
    )
    .await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 单条新建 / 修改、批量、默认值、唯一值走同一套校验：裁首尾空白，保留加号与前导零；
/// 非法值 400 VALIDATION_FAILED 指到 data.<字段>，批量整批回滚且位置指到 inserts[i]，错误里不回显原值。
#[tokio::test]
async fn f3_2_all_write_paths_share_one_validation() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let a = id(&insert(
        &r,
        obj(&[
            (&r.name, json!("甲")),
            (&r.phone, json!(" 00123 ")),
            (&r.email, json!(" a+b@example.test ")),
            (&r.url, json!("https://example.test/path?a=1&b=2")),
        ]),
    )
    .await);
    assert_eq!(value(&r, &a, &r.phone).await, "00123");
    assert_eq!(value(&r, &a, &r.email).await, "a+b@example.test");
    assert_eq!(
        value(&r, &a, &r.url).await,
        "https://example.test/path?a=1&b=2"
    );

    // 三种格式各自的非法字面量：缺主机、脚本协议、多地址、非数字电话。
    for (field, bad) in [
        (&r.phone, "abc"),
        (&r.email, "not an email"),
        (&r.email, "a@b.c, d@e.f"),
        (&r.url, "javascript:alert(1)"),
        (&r.url, "https:///path"),
        (&r.phone, "010-12345678 转 123"),
    ] {
        let (st, e) = call(
            &r.app,
            "POST",
            &format!("/api/v1/tables/{}/records", r.table),
            Some(json!({ "data": obj(&[(&r.name, json!("坏")), (field, json!(bad))]) })),
        )
        .await;
        assert_rejected(st, &e, &format!("data.{field}"), bad);
        // 单条修改同一路径。
        let e = patch_record(&r, &a, obj(&[(field, json!(bad))]), 400).await;
        assert_rejected(StatusCode::BAD_REQUEST, &e, &format!("data.{field}"), bad);
    }
    assert_eq!(value(&r, &a, &r.phone).await, "00123", "被拒的修改没落下");

    // 批量：一条非法整批回滚，位置指到 inserts[1]。
    let before = rows(&r).await.len();
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records/bulk", r.table),
        Some(json!({ "inserts": [
            { "data": obj(&[(&r.name, json!("乙")), (&r.phone, json!("010-12345678"))]) },
            { "data": obj(&[(&r.name, json!("丙")), (&r.phone, json!("abc"))]) }
        ] })),
    )
    .await;
    assert_rejected(st, &e, &format!("inserts[1].data.{}", r.phone), "abc");
    assert_eq!(rows(&r).await.len(), before, "整批回滚：乙也没写进去");

    // 默认值跟着格式走：非法默认值报在 defaultValue 上；合法的裁掉首尾空白。
    let e = patch_field(&r, &r.phone, json!({ "defaultValue": "not a phone" }), 400).await;
    assert_rejected(StatusCode::BAD_REQUEST, &e, "defaultValue", "not a phone");
    let f = patch_field(
        &r,
        &r.phone,
        json!({ "defaultValue": " 010-12345678 " }),
        200,
    )
    .await;
    assert_eq!(f["defaultValue"], "010-12345678", "{f}");
    patch_field(&r, &r.phone, json!({ "defaultValue": null }), 200).await;

    // 唯一值：先裁空白再比对，" a@b.c " 与 "a@b.c" 算重复。
    let f = patch_field(&r, &r.email, json!({ "isUnique": true }), 200).await;
    assert_eq!(f["isUnique"], true, "{f}");
    insert(
        &r,
        obj(&[(&r.name, json!("戊")), (&r.email, json!(" a@b.c "))]),
    )
    .await;
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table),
        Some(json!({ "data": obj(&[(&r.name, json!("己")), (&r.email, json!("a@b.c"))]) })),
    )
    .await;
    assert_eq!((st.as_u16(), code(&e)), (409, "DUPLICATE_VALUE"), "{e}");
    assert_eq!(e["error"]["details"]["fieldId"], r.email, "{e}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 收紧格式前扫描旧值：有不合规就拒绝，错误给条数与记录定位、不回显原值；修正后才能切换；
/// 切回 plain 只是放宽，不重写历史值（F3-2）。
#[tokio::test]
async fn f3_2_tightening_scans_old_values_and_refuses_until_fixed() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let good = id(&insert(
        &r,
        obj(&[(&r.name, json!("甲")), (&r.contact, json!("a@b.c"))]),
    )
    .await);
    let bad1 = id(&insert(
        &r,
        obj(&[(&r.name, json!("乙")), (&r.contact, json!("not an email"))]),
    )
    .await);
    let bad2 = id(&insert(
        &r,
        obj(&[
            (&r.name, json!("丙")),
            (&r.contact, json!("javascript:alert(1)")),
        ]),
    )
    .await);
    insert(&r, obj(&[(&r.name, json!("丁"))])).await;

    // 收紧为 email：两条不合规 → 拒绝，字段没变。
    let e = patch_field(
        &r,
        &r.contact,
        json!({ "options": { "format": "email" } }),
        400,
    )
    .await;
    assert_rejected(
        StatusCode::BAD_REQUEST,
        &e,
        "options.format",
        "not an email",
    );
    assert!(!e.to_string().contains("javascript"), "{e}");
    let d = &e["error"]["details"];
    assert_eq!(d["count"], 2, "{e}");
    let mut got: Vec<String> = d["recordIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let mut want = vec![bad1.clone(), bad2.clone()];
    got.sort();
    want.sort();
    assert_eq!(got, want, "{e}");
    assert!(
        e["error"]["message"].as_str().unwrap().contains("2 条"),
        "{e}"
    );
    assert_eq!(options_of(&table_of(&r).await, "联系方式"), json!({}));

    // 修正两条后再收紧：成功；合规的历史值原样保留。
    patch_record(
        &r,
        &bad1,
        obj(&[(&r.contact, json!("yi@example.test"))]),
        200,
    )
    .await;
    patch_record(
        &r,
        &bad2,
        obj(&[(&r.contact, json!("bing@example.test"))]),
        200,
    )
    .await;
    let f = patch_field(
        &r,
        &r.contact,
        json!({ "options": { "format": "email" } }),
        200,
    )
    .await;
    assert_eq!(f["options"], json!({ "format": "email" }), "{f}");
    assert_eq!(value(&r, &good, &r.contact).await, "a@b.c");

    // 换成另一种格式同样扫描：邮箱不是网址 → 拒绝，三条都算。
    let e = patch_field(
        &r,
        &r.contact,
        json!({ "options": { "format": "url" } }),
        400,
    )
    .await;
    assert_eq!(e["error"]["details"]["count"], 3, "{e}");
    assert_eq!(
        e["error"]["details"]["recordIds"].as_array().unwrap().len(),
        3
    );

    // 切回 plain 只是放宽：历史值不动，之前非法的字面值又能写了。
    let f = patch_field(
        &r,
        &r.contact,
        json!({ "options": { "format": "plain" } }),
        200,
    )
    .await;
    assert_eq!(f["options"], json!({}), "{f}");
    assert_eq!(value(&r, &good, &r.contact).await, "a@b.c");
    insert(
        &r,
        obj(&[
            (&r.name, json!("戊")),
            (&r.contact, json!("javascript:alert(1)")),
        ]),
    )
    .await;

    // 不合规超过 5 条：count 是全量，recordIds 只给前 5 条定位。
    for i in 1..=6 {
        insert(
            &r,
            obj(&[
                (&r.name, json!(format!("坏{i}"))),
                (&r.contact, json!(format!("x{i}"))),
            ]),
        )
        .await;
    }
    let e = patch_field(
        &r,
        &r.contact,
        json!({ "options": { "format": "email" } }),
        400,
    )
    .await;
    assert_eq!(e["error"]["details"]["count"], 7, "{e}");
    assert_eq!(
        e["error"]["details"]["recordIds"].as_array().unwrap().len(),
        5,
        "{e}"
    );
    assert!(!e.to_string().contains("javascript"), "{e}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 导入映射到已有格式字段：合法行写入且前导零保留；错行定位到行号 / 列名，原因不回显原值；
/// onError = abort 一行不写（合同 API-M5 §1.2 + 文本格式）。
#[tokio::test]
async fn f3_2_import_errors_point_to_rows_and_keep_leading_zeros() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let csv = format!(
        "{BOM}名称,电话,邮箱\r\n甲,00123,a@example.test\r\n乙,abc,b@example.test\r\n丙,010-12345678,\"c@example.test, d@example.test\"\r\n"
    );
    let job = upload(&r, csv.as_bytes()).await;
    assert_eq!(job["status"], "analyzed", "{job}");
    assert_eq!(job["sheets"][0]["columns"].as_array().unwrap().len(), 3);

    // onError = skip：合法行写入，电话保留前导零。
    let done = commit(&r, &id(&job), "skip").await;
    let tables = &done["result"]["tables"][0];
    assert_eq!(tables["inserted"], 1, "{done}");
    assert_eq!(tables["skipped"], 2, "{done}");
    let errors = done["result"]["errors"].as_array().unwrap().clone();
    assert_eq!(errors.len(), 2, "{done}");
    // 按 (行号, 列名) 找而不是按下标：导入任务并行报错时顺序不保证，失败时把整份 errors 打出来
    let error_at = |row: u64, column: &str| {
        errors
            .iter()
            .find(|e| e["row"].as_u64() == Some(row) && e["column"].as_str() == Some(column))
            .unwrap_or_else(|| panic!("第 {row} 行 {column} 应有错误：{errors:?}"))
    };
    let phone = error_at(3, "电话");
    assert!(
        !phone["reason"].as_str().unwrap().contains("abc"),
        "原因不回显原值：{errors:?}"
    );
    assert_eq!(phone["raw"], "abc", "raw 按合同回显单元格：{errors:?}");
    error_at(4, "邮箱");
    let list = rows(&r).await;
    let jia = list
        .iter()
        .find(|v| v["data"][&r.name] == "甲")
        .expect("甲已写入");
    assert_eq!(jia["data"][&r.phone], "00123", "{jia}");
    assert_eq!(jia["data"][&r.email], "a@example.test", "{jia}");
    assert!(!list.iter().any(|v| v["data"][&r.name] == "乙"));

    // onError = abort：第一行合法也不写。
    let job = upload(&r, csv.as_bytes()).await;
    let done = commit(&r, &id(&job), "abort").await;
    assert_eq!(done["result"]["tables"][0]["inserted"], 0, "{done}");
    assert_eq!(done["result"]["errors"][0]["row"], 3, "{done}");
    assert_eq!(rows(&r).await.len(), 1, "一行不写");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// 公开表单页面拿到同样的 options，提交走同一套校验（与登录后写入一个标准）；机器导出保留加号与前导零。
#[tokio::test]
async fn f3_2_public_form_and_export_follow_the_same_rules() {
    let Some(r) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let form = request(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/views", r.table),
        json!({ "type": "form", "name": "报名" }),
        201,
    )
    .await;
    let s = request(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/share", id(&form)),
        json!({}),
        201,
    )
    .await;
    let token = s["token"].as_str().unwrap().to_string();
    let public = request(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        json!({}),
        200,
    )
    .await;
    let public_field = |fid: &str| {
        public["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["fieldId"] == fid)
            .unwrap_or_else(|| panic!("表单缺少字段 {fid}"))
            .clone()
    };
    assert_eq!(
        public_field(&r.email)["options"],
        json!({ "format": "email" })
    );
    assert_eq!(
        public_field(&r.phone)["options"],
        json!({ "format": "phone" })
    );
    assert_eq!(public_field(&r.contact)["options"], json!({}));

    let submit = |data: Value, status: u16| {
        let (app, token) = (r.app.clone(), token.clone());
        async move {
            request(
                &app,
                "POST",
                &format!("/api/v1/public/forms/{token}/submit"),
                json!({ "data": data }),
                status,
            )
            .await
        }
    };
    let sub = submit(
        obj(&[
            (&r.name, json!("表单甲")),
            (&r.phone, json!(" 00123 ")),
            (&r.email, json!(" form@example.test ")),
            (&r.url, json!("https://example.test/?q=1#top")),
        ]),
        201,
    )
    .await;
    let rid = sub["recordId"].as_str().unwrap().to_string();
    assert_eq!(value(&r, &rid, &r.phone).await, "00123");
    assert_eq!(value(&r, &rid, &r.email).await, "form@example.test");
    assert_eq!(
        value(&r, &rid, &r.url).await,
        "https://example.test/?q=1#top"
    );
    let (st, e) = call(
        &r.app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": obj(&[(&r.name, json!("表单乙")), (&r.phone, json!("abc"))]) })),
    )
    .await;
    assert_rejected(st, &e, &format!("data.{}", r.phone), "abc");

    // 机器导出（CSV）：加号与前导零原样。
    insert(
        &r,
        obj(&[
            (&r.name, json!("导出")),
            (&r.phone, json!("+86 010-12345678")),
        ]),
    )
    .await;
    let body = export_csv(&r).await;
    assert!(
        body.contains(&format!("{BOM}名称,邮箱,电话,网址,联系方式,备注\r\n")),
        "{body:?}"
    );
    assert!(
        body.contains("表单甲,form@example.test,00123,https://example.test/?q=1#top,,"),
        "{body:?}"
    );
    assert!(body.contains("导出,,+86 010-12345678,,,"), "{body:?}");
    assert!(!body.contains(",123,"), "前导零没被吃掉：{body:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}
