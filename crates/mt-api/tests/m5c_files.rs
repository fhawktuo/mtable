//! M5-C 附件（合同 docs/API-M5.md §3）走一遍真实 HTTP + 真文件存储：
//! 字段类型 attachment、上传（流式、文件头纠正 MIME 与尺寸、后缀黑名单、大小上限、不是 multipart）、
//! 写进单元格（值换成 file 表正本、挂到记录上）、四种校验（不存在 / 别的表 / 挂在别的记录 / 同一记录两个格子 / 超过 20 个）、
//! 不能筛选排序、拿掉后能再用、下载（inline、nosniff、immutable）、没人引用的软删与物理删、导出文件名。
//! 需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
};
use common::{HOST, ORIGIN, call, code, test_db_url};
use mt_api::{router, state::AppState};
use mt_db::{Actor, DbConfig, Pools, ensure_default_workspace, files, migrate};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    storage: Arc<dyn Storage>,
    dir: PathBuf,
    actor: Actor,
    table_id: String,
    title: String,
    att: String,
    att2: String,
    view_id: String,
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

/// 一个 Base、一张表（标题 / 附件 / 附件2），指向临时目录的文件存储，单文件上限 1 KB。
async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mt-files-{}-{}",
        std::process::id(),
        Uuid::now_v7()
    ));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(
        AppState::with_actor(pools.clone(), actor)
            .with_storage(storage.clone())
            .with_max_upload_bytes(1024),
    );
    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("附件测试 {tag}") })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let base_id = id(&b);
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({
            "name": "报销",
            "primaryFieldName": "标题",
            "fields": [ { "name": "附件", "type": "attachment" }, { "name": "附件2", "type": "attachment" } ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let att = field_id(&t, "附件");
    assert_eq!(t["fields"][1]["type"], "attachment");
    assert!(
        t["fields"][1]["options"].is_null() || t["fields"][1]["options"] == json!({}),
        "{}",
        t["fields"][1]["options"]
    );
    let view_id = id(&t["views"][0]);
    Some(Rig {
        app,
        pools,
        storage,
        dir,
        actor,
        table_id: id(&t),
        title: field_id(&t, "标题"),
        att,
        att2: field_id(&t, "附件2"),
        view_id,
    })
}

/// 只有一个 file 字段的 multipart。
fn multipart(file_name: &str, content_type: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("----mt{}", Uuid::now_v7().simple());
    let mut body = Vec::new();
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

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap().to_vec();
    (parts.status, parts.headers, bytes)
}

async fn upload(
    r: &Rig,
    table_id: &str,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> (StatusCode, Value) {
    let (ct, body) = multipart(file_name, content_type, bytes);
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/tables/{table_id}/files"))
        .header("content-type", ct)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::from(body))
        .unwrap();
    let (st, _, bytes) = send(&r.app, req).await;
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (st, v)
}

async fn get_file(r: &Rig, file_id: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/files/{file_id}"))
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::empty())
        .unwrap();
    send(&r.app, req).await
}

async fn insert(r: &Rig, data: Value) -> (StatusCode, Value) {
    call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table_id),
        Some(json!({ "data": data })),
    )
    .await
}

/// 最小的 PNG 文件头：签名 + IHDR（宽、高）。
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0]);
    v
}

fn details(v: &Value) -> Value {
    v["error"]["details"].clone()
}

#[tokio::test]
async fn m5c_files() {
    let Some(r) = rig().await else { return };
    upload_and_type_checks(&r).await;
    write_into_cells(&r).await;
    validation(&r).await;
    download_and_gc(&r).await;
    export_names(&r).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

async fn upload_and_type_checks(r: &Rig) {
    // 字段类型能建、带选项不行（主字段只会是单行文本，附件当不了是结构上就到不了）
    let (st, f) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "票据", "type": "attachment", "options": { "choices": [] } })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{f}");
    assert_eq!(code(&f), "VALIDATION_FAILED");
    let (st, f) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/fields", r.table_id),
        Some(json!({ "name": "票据", "type": "attachment" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f}");
    assert_eq!(f["type"], "attachment");
    assert!(!mt_core::field::FieldType::Attachment.can_be_primary());

    // 上传：客户端说 octet-stream，按文件头纠正成 image/png 并读出尺寸
    let (st, a) = upload(
        r,
        &r.table_id,
        "C:\\Users\\me\\发票.png",
        "application/octet-stream",
        &png(800, 600),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    assert_eq!(a["name"], "发票.png");
    assert_eq!(a["mimeType"], "image/png");
    assert_eq!(a["width"], 800);
    assert_eq!(a["height"], 600);
    assert_eq!(a["size"], png(800, 600).len());
    assert_eq!(a["uploadedBy"], r.actor.user_id.to_string());
    assert!(a["uploadedAt"].as_str().is_some_and(|t| t.ends_with('Z')));
    assert!(a.get("storageKey").is_none() && a.get("attachedRecordId").is_none());

    // 没有文件头的：信客户端的；没有 content-type：octet-stream
    let (st, b) = upload(
        r,
        &r.table_id,
        "说明.txt",
        "text/plain; charset=utf-8",
        b"hello",
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(b["mimeType"], "text/plain");
    assert!(b["width"].is_null() && b["height"].is_null());
    let (st, c) = upload(r, &r.table_id, "bin", "", b" ").await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    assert_eq!(c["mimeType"], "application/octet-stream");

    // 后缀黑名单 → 415
    let (st, e) = upload(
        r,
        &r.table_id,
        "setup.EXE",
        "application/octet-stream",
        b"MZ",
    )
    .await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{e}");
    assert_eq!(code(&e), "FILE_TYPE_BLOCKED");

    // 超过 1 KB → 413，不留文件
    let big = vec![0u8; 2048];
    let (st, e) = upload(r, &r.table_id, "big.bin", "application/octet-stream", &big).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{e}");
    assert_eq!(code(&e), "FILE_TOO_LARGE");
    assert_eq!(details(&e)["limit"], 1024);

    // 不是 multipart / 没有 file 字段 → 415
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/tables/{}/files", r.table_id))
        .header("content-type", "application/json")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::from("{}"))
        .unwrap();
    let (st, _, _) = send(&r.app, req).await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (ct, body) = {
        let boundary = format!("----mt{}", Uuid::now_v7().simple());
        let body = format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"x\"\r\n\r\n1\r\n--{boundary}--\r\n"
        );
        (
            format!("multipart/form-data; boundary={boundary}"),
            body.into_bytes(),
        )
    };
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/tables/{}/files", r.table_id))
        .header("content-type", ct)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::from(body))
        .unwrap();
    let (st, _, _) = send(&r.app, req).await;
    assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

async fn base_id_of(r: &Rig) -> String {
    let (_, t) = call(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.table_id),
        None,
    )
    .await;
    t["baseId"].as_str().unwrap().to_string()
}

async fn write_into_cells(r: &Rig) {
    let (_, a) = upload(r, &r.table_id, "a.png", "image/png", &png(10, 20)).await;
    let a_id = id(&a);
    // 新增记录：只给 id，服务端补齐正本并挂到这条记录上
    let (st, rec) = insert(r, json!({ &r.title: "甲", &r.att: [ { "id": a_id } ] })).await;
    assert_eq!(st, StatusCode::CREATED, "{rec}");
    let cell = &rec["data"][&r.att];
    assert_eq!(cell.as_array().unwrap().len(), 1);
    assert_eq!(cell[0]["id"], a_id);
    assert_eq!(cell[0]["name"], "a.png");
    assert_eq!(cell[0]["mimeType"], "image/png");
    assert_eq!(cell[0]["width"], 10);
    assert_eq!(cell[0]["height"], 20);
    let rec_id = id(&rec);
    let f = files::get(&r.pools.meta, Uuid::parse_str(&a_id).unwrap())
        .await
        .unwrap();
    assert_eq!(
        f.attached_record_id.map(|u| u.to_string()),
        Some(rec_id.clone())
    );

    // 改记录：已挂在这条记录上的文件留着不动，再加一个新的；原来那个拿掉后就能给别人用
    let (_, b) = upload(r, &r.table_id, "b.png", "image/png", &png(1, 1)).await;
    let b_id = id(&b);
    let (st, rec2) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{rec_id}"),
        Some(json!({ "data": { &r.att: [ { "id": a_id }, { "id": b_id } ] } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rec2}");
    assert_eq!(rec2["data"][&r.att].as_array().unwrap().len(), 2);
    assert_eq!(rec2["data"][&r.att][1]["name"], "b.png");
    let (st, rec3) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{rec_id}"),
        Some(json!({ "data": { &r.att: [ { "id": b_id } ] } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rec3}");
    let fa = files::get(&r.pools.meta, Uuid::parse_str(&a_id).unwrap())
        .await
        .unwrap();
    assert!(fa.attached_record_id.is_none(), "拿掉后清空");

    // 拿掉的文件现在能挂到别的记录上
    let (st, other) = insert(r, json!({ &r.title: "乙", &r.att: [ { "id": a_id } ] })).await;
    assert_eq!(st, StatusCode::CREATED, "{other}");
    // 清空 → null
    let other_id = id(&other);
    let (st, cleared) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{other_id}"),
        Some(json!({ "data": { &r.att: [] } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert!(cleared["data"][&r.att].is_null());
    // 形状不对 → 400
    let (st, bad) = insert(r, json!({ &r.title: "丙", &r.att: "a.png" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    let (st, bad) = insert(r, json!({ &r.title: "丙", &r.att: [ { "id": "nope" } ] })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    let _ = rec3;
}

async fn validation(r: &Rig) {
    // 另一张表上传的文件不能用到这张表
    let base_id = base_id_of(r).await;
    let (_, t2) = call(
        &r.app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({ "name": "别的表", "primaryFieldName": "标题", "fields": [ { "name": "附件", "type": "attachment" } ] })),
    )
    .await;
    let table2 = id(&t2);
    let att2_table = field_id(&t2, "附件");
    let title2 = field_id(&t2, "标题");
    let (_, foreign) = upload(r, &table2, "foreign.png", "image/png", &png(1, 1)).await;
    let foreign_id = id(&foreign);
    // 挂在 table2 的一条记录上
    let (_, rec_t2) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{table2}/records"),
        Some(json!({ "data": { &title2: "x", &att2_table: [ { "id": foreign_id } ] } })),
    )
    .await;
    assert_eq!(rec_t2["data"][&att2_table][0]["name"], "foreign.png");

    let (_, mine) = upload(r, &r.table_id, "mine.png", "image/png", &png(1, 1)).await;
    let mine_id = id(&mine);
    let (st, rec) = insert(r, json!({ &r.title: "丁", &r.att: [ { "id": mine_id } ] })).await;
    assert_eq!(st, StatusCode::CREATED, "{rec}");

    // （数据, reason, 报错字段, 文案里该有的字）
    let cases: Vec<(Value, &str, String, &str)> = vec![
        (
            json!({ &r.title: "戊", &r.att: [ { "id": mine_id } ] }),
            "file_in_use",
            r.att.clone(),
            "挂在别的记录上",
        ),
        (
            json!({ &r.title: "戊", &r.att: [ { "id": Uuid::nil() } ] }),
            "file_unknown",
            r.att.clone(),
            "不存在",
        ),
        (
            json!({ &r.title: "戊", &r.att: [ { "id": foreign_id } ] }),
            "file_unknown",
            r.att.clone(),
            "不属于这张表",
        ),
        // 同一个文件放进同一条记录的两个格子：报在第二个格子上
        (
            json!({ &r.title: "戊", &r.att: [ { "id": mine_id } ], &r.att2: [ { "id": mine_id } ] }),
            "file_in_use",
            r.att2.clone(),
            "两个格",
        ),
    ];
    for (data, reason, field, fragment) in cases {
        // VALIDATION_FAILED 在这套接口里统一是 400
        let (st, e) = insert(r, data).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
        assert_eq!(code(&e), "VALIDATION_FAILED", "{e}");
        assert_eq!(details(&e)["reason"], reason, "{e}");
        assert_eq!(details(&e)["field"], format!("data.{field}"));
        assert!(
            e["error"]["message"].as_str().unwrap().contains(fragment),
            "{e}"
        );
    }
    // 同一条记录上改别的字段：自己已经挂着的文件不算「别的记录」
    let (st, _) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/records/{}", id(&rec)),
        Some(json!({ "data": { &r.title: "丁改" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 超过 20 个 → ATTACHMENT_LIMIT_EXCEEDED
    let mut ids = Vec::new();
    for i in 0..21 {
        let (_, f) = upload(
            r,
            &r.table_id,
            &format!("many{i}.png"),
            "image/png",
            &png(1, 1),
        )
        .await;
        ids.push(json!({ "id": id(&f) }));
    }
    let (st, e) = insert(r, json!({ &r.title: "己", &r.att: ids })).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(code(&e), "ATTACHMENT_LIMIT_EXCEEDED");
    assert_eq!(details(&e)["limit"], 20);

    // 附件字段不能筛选、排序、分组
    let search = |body: Value| {
        let app = r.app.clone();
        let view = r.view_id.clone();
        async move {
            call(
                &app,
                "POST",
                &format!("/api/v1/views/{view}/records/search"),
                Some(body),
            )
            .await
        }
    };
    let (st, e) = search(json!({ "filter": { "conj": "and", "children": [ { "fieldId": r.att, "op": "isNotEmpty" } ] } })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    let (st, e) = search(json!({ "sort": [ { "fieldId": r.att, "direction": "asc" } ] })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("附件字段不能排序"),
        "{e}"
    );
    let (st, e) = search(json!({ "groupBy": { "fieldId": r.att } })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    // 汇总也不做
    let (st, e) = search(json!({ "groupStats": [ { "fieldId": r.att, "op": "count" } ] })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");

    // 附件字段进不了表单
    let (_, v) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/views", r.table_id),
        Some(json!({ "type": "form", "name": "表单" })),
    )
    .await;
    let view_form = id(&v);
    let (st, e) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/views/{view_form}"),
        Some(json!({ "config": { "form": { "fields": [ { "fieldId": r.att } ] } } })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    let _ = rec_t2;
}

async fn download_and_gc(r: &Rig) {
    let bytes = png(640, 480);
    let (_, f) = upload(r, &r.table_id, "照片.png", "image/png", &bytes).await;
    let fid = id(&f);
    let (st, h, body) = get_file(r, &fid).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, bytes);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "image/png");
    let cd = h
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cd.starts_with("inline;"), "{cd}");
    assert!(
        cd.contains("filename*=UTF-8''%E7%85%A7%E7%89%87.png"),
        "{cd}"
    );
    assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    assert_eq!(
        h.get(header::CONTENT_LENGTH).unwrap().to_str().unwrap(),
        bytes.len().to_string()
    );
    // 其它类型下载
    let (_, t) = upload(r, &r.table_id, "说明.txt", "text/plain", b"hi").await;
    let (st, h, _) = get_file(r, &id(&t)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        h.get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );

    // 不存在 → 404
    let (st, _, _) = get_file(r, &Uuid::nil().to_string()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 没人引用的：过了时限软删 → 下载 404 → 到期物理删（文件与行都没了）
    let (unused, dangling) = files::soft_delete_orphans(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::hours(1),
    )
    .await
    .unwrap();
    assert!(unused >= 1, "{unused}");
    assert_eq!(dangling, 0);
    let (st, _, _) = get_file(r, &fid).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let f = files::get(&r.pools.meta, Uuid::parse_str(&fid).unwrap())
        .await
        .unwrap();
    assert!(f.deleted_at.is_some());
    let due = files::due_for_purge(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::days(1),
        1000,
    )
    .await
    .unwrap();
    assert!(due.iter().any(|f| f.id.to_string() == fid));
    for f in &due {
        r.storage.delete(&f.storage_key).await.unwrap();
    }
    let n = files::purge(&r.pools.meta, &due.iter().map(|f| f.id).collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(n as usize, due.len());
    assert!(
        files::get(&r.pools.meta, Uuid::parse_str(&fid).unwrap())
            .await
            .is_err()
    );
    assert!(!r.dir.join(&f.storage_key).exists());

    // 挂在记录上的不会被当成没人要的
    let (_, keep) = upload(r, &r.table_id, "keep.png", "image/png", &png(1, 1)).await;
    let keep_id = id(&keep);
    let (st, _) = insert(r, json!({ &r.title: "庚", &r.att: [ { "id": keep_id } ] })).await;
    assert_eq!(st, StatusCode::CREATED);
    let (_, _) = files::soft_delete_orphans(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::hours(1),
    )
    .await
    .unwrap();
    let k = files::get(&r.pools.meta, Uuid::parse_str(&keep_id).unwrap())
        .await
        .unwrap();
    assert!(k.deleted_at.is_none());
    // 表下的文件整体软删（彻底删表时用）
    let n = files::soft_delete_for_tables(&r.pools.meta, &[Uuid::parse_str(&r.table_id).unwrap()])
        .await
        .unwrap();
    assert!(n >= 1);
    assert!(
        files::get(&r.pools.meta, Uuid::parse_str(&keep_id).unwrap())
            .await
            .unwrap()
            .deleted_at
            .is_some()
    );
}

async fn export_names(r: &Rig) {
    // 清掉刚才的软删：新上传两个文件放进一格，导出 CSV 里是「a.png, b.png」
    let (_, a) = upload(r, &r.table_id, "a.png", "image/png", &png(1, 1)).await;
    let (_, b) = upload(r, &r.table_id, "b.png", "image/png", &png(1, 1)).await;
    let (st, _) = insert(
        r,
        json!({ &r.title: "辛", &r.att: [ { "id": id(&a) }, { "id": id(&b) } ] }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/views/{}/export", r.view_id))
        .header("content-type", "application/json")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::from(
            json!({ "format": "csv", "fields": "all" }).to_string(),
        ))
        .unwrap();
    let (st, _, bytes) = send(&r.app, req).await;
    assert_eq!(st, StatusCode::OK);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("a.png, b.png"), "{text}");
    // 导入：附件不可导入
    let (_, field) = call(
        &r.app,
        "GET",
        &format!("/api/v1/tables/{}", r.table_id),
        None,
    )
    .await;
    let _ = field;
    assert!(!mt_core::import::is_importable(
        mt_core::field::FieldType::Attachment
    ));
}

#[tokio::test]
async fn public_attachment_requires_a_visible_row_and_published_column() {
    let Some(r) = rig().await else { return };
    let (status, file) = upload(&r, &r.table_id, "sample.txt", "text/plain", b"sample").await;
    assert_eq!(status, StatusCode::CREATED);
    let file_id = id(&file);
    let (status, _) = insert(
        &r,
        json!({r.title.clone():"可公开",r.att.clone():[{"id":file_id}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, link) = call(
        &r.app,
        "POST",
        &format!("/api/v1/views/{}/public-links", r.view_id),
        Some(json!({"fieldIds":[r.title,r.att]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{link}");
    let (status, auth) = call(
        &r.app,
        "POST",
        "/api/v1/public/shares/open",
        Some(json!({"token":link["token"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{auth}");
    let auth = format!("Bearer {}", auth["grant"].as_str().unwrap());
    let get = || {
        Request::builder()
            .uri(format!("/api/v1/public/shares/files/{file_id}"))
            .header("host", HOST)
            .header("authorization", &auth)
            .body(Body::empty())
            .unwrap()
    };
    let (status, headers, body) = send(&r.app, get()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"sample");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    let (status, view) = call(
        &r.app,
        "PATCH",
        &format!("/api/v1/views/{}", r.view_id),
        Some(json!({"config":{"hiddenFieldIds":[r.att]}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(send(&r.app, get()).await.0, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&r.dir);
}
