//! X2 公开表单品牌图 / 跳转 / 回执字段（合同 docs/API-M2.md §2.6）：真实 HTTP + 真文件存储。
//! X2-1：旧表单匿名返回不含新键；上传 png 绑成 logo → 匿名 GET 带 logoUrl → 匿名取图 200 / image/png / nosniff / public 缓存；
//!        非本表资源 400、记录附件 400、超大图 400、太高 400、svg / 非图片 400；换图后旧 URL 404；收回分享后 404；
//!        跳转：//host 400、名单外 https 400、站内路径 200 且回显、允许名单放进设置后 https 200、名单撤掉后匿名不再回显；
//!        回执字段：没放进表单 400、非邮箱格式 400、邮箱字段 200；删掉字段后回执解除；notifyMemberIds 不是成员 400。
//! X2-2：一次成功提交 = 一行 + 一封回执（同一条记录不重复）；创建者与点名成员各一条通知、10 分钟合并；停收 / 必填没填 / 校验失败没有回执。
//! 需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use common::{HOST, ORIGIN, call, code, test_db_url};
use mt_api::{router, state::AppState};
use mt_db::{Actor, DbConfig, Pools, ensure_default_workspace, migrate};
use mt_storage::{LocalDir, Storage};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const OK: StatusCode = StatusCode::OK;
const CREATED: StatusCode = StatusCode::CREATED;
const BAD_REQUEST: StatusCode = StatusCode::BAD_REQUEST;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

struct Rig {
    app: Router,
    pools: Arc<Pools>,
    dir: PathBuf,
    table: String,
    other_table: String,
    view: String,
    title: String,
    email: String,
    note: String,
    att: String,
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

/// 一个 Base、两张表（报名：标题 / 邮箱 / 备注 / 附件；别的表：标题）、一张表单视图；单文件上限 3 MB。
async fn rig() -> Option<Rig> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor: Actor = ensure_default_workspace(&pools.meta).await.unwrap();
    let dir = std::env::temp_dir().join(format!("mt-x2-{}-{}", std::process::id(), Uuid::now_v7()));
    let storage: Arc<dyn Storage> = Arc::new(LocalDir::new(&dir));
    let app = router(
        AppState::with_actor(pools.clone(), actor)
            .with_storage(storage)
            .with_max_upload_bytes(3 * 1024 * 1024),
    );
    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = call(
        &app,
        "POST",
        "/api/v1/bases",
        Some(json!({ "name": format!("X2 {tag}") })),
    )
    .await;
    assert_eq!(st, CREATED, "{b}");
    let base_id = id(&b);
    let (st, t) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({
            "name": "报名",
            "primaryFieldName": "标题",
            "fields": [
                { "name": "邮箱", "type": "singleLineText", "options": { "format": "email" } },
                { "name": "备注", "type": "singleLineText" },
                { "name": "附件", "type": "attachment" }
            ]
        })),
    )
    .await;
    assert_eq!(st, CREATED, "{t}");
    let table = id(&t);
    let (st, o) = call(
        &app,
        "POST",
        &format!("/api/v1/bases/{base_id}/tables"),
        Some(json!({ "name": "别的表", "primaryFieldName": "标题" })),
    )
    .await;
    assert_eq!(st, CREATED, "{o}");
    let other_table = id(&o);
    let (st, v) = call(
        &app,
        "POST",
        &format!("/api/v1/tables/{table}/views"),
        Some(json!({ "type": "form", "name": "报名表单" })),
    )
    .await;
    assert_eq!(st, CREATED, "{v}");
    Some(Rig {
        app,
        pools,
        dir,
        table,
        other_table,
        view: id(&v),
        title: field_id(&t, "标题"),
        email: field_id(&t, "邮箱"),
        note: field_id(&t, "备注"),
        att: field_id(&t, "附件"),
    })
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
    app: &Router,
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
    let (st, _, bytes) = send(app, req).await;
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn fetch(app: &Router, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method("GET")
        .uri(path)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(Body::empty())
        .unwrap();
    send(app, req).await
}

/// 先取视图，把 config.form 换成给的这份，再 PATCH 回去。
async fn patch_form(app: &Router, view_id: &str, form: Value) -> (StatusCode, Value) {
    call(
        app,
        "PATCH",
        &format!("/api/v1/views/{view_id}"),
        Some(json!({ "config": { "form": form } })),
    )
    .await
}

async fn form_of(app: &Router, view_id: &str) -> Value {
    let (st, v) = call(app, "GET", &format!("/api/v1/views/{view_id}"), None).await;
    assert_eq!(st, OK, "{v}");
    v["config"]["form"].clone()
}

async fn share(app: &Router, view_id: &str) -> String {
    let (st, s) = call(
        app,
        "POST",
        &format!("/api/v1/views/{view_id}/share"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, CREATED, "{s}");
    s["token"].as_str().unwrap().to_string()
}

fn details(v: &Value) -> Value {
    v["error"]["details"].clone()
}

/// 把 form[slot] 设成 asset（None = 清空）后 PATCH，返回 (状态码, 出错字段, 原因)。
async fn try_bind(
    app: &Router,
    view: &str,
    asset: Option<&str>,
    slot: &str,
) -> (StatusCode, String, String) {
    let mut form = form_of(app, view).await;
    match asset {
        Some(a) => form[slot] = json!(a),
        None => form[slot] = Value::Null,
    }
    let (st, v) = patch_form(app, view, form).await;
    (
        st,
        details(&v)["field"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        reason(&v),
    )
}

fn reason(v: &Value) -> String {
    details(v)["reason"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// X2-1 回归：没配任何新字段的旧表单，匿名返回和提交行为不变。
#[tokio::test]
async fn x2_1_old_form_public_payload_unchanged() {
    let _turn = common::TURN.lock().await;
    let Some(r) = rig().await else { return };
    let token = share(&r.app, &r.view).await;
    let (st, p) = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await;
    assert_eq!(st, OK, "{p}");
    for key in ["logoUrl", "bannerUrl", "redirectUrl", "receipt"] {
        assert!(p.get(key).is_none(), "旧表单不该带 {key}：{p}");
    }
    let (st, rec) = call(
        &r.app,
        "POST",
        &format!("/api/v1/public/forms/{token}/submit"),
        Some(json!({ "data": { &r.title: "甲" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{rec}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X2-1 / X2-3：绑定、匿名读取、换图回收、收回分享、清理任务不碰绑定中的图。
#[tokio::test]
async fn x2_1_brand_assets_bind_replace_revoke() {
    let _turn = common::TURN.lock().await;
    let Some(r) = rig().await else { return };
    let token = share(&r.app, &r.view).await;
    let logo_bytes = png(120, 40);
    let banner_bytes = png(600, 200);
    let (st, logo) = upload(&r.app, &r.table, "logo.png", "image/png", &logo_bytes).await;
    assert_eq!(st, CREATED, "{logo}");
    let (st, banner) = upload(&r.app, &r.table, "banner.png", "image/png", &banner_bytes).await;
    assert_eq!(st, CREATED, "{banner}");
    let (logo_id, banner_id) = (id(&logo), id(&banner));
    let mut form = form_of(&r.app, &r.view).await;
    form["logoAssetId"] = json!(logo_id);
    form["bannerAssetId"] = json!(banner_id);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(v["config"]["form"]["logoAssetId"], logo_id);

    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    let logo_url = format!("/api/v1/public/forms/{token}/assets/logo/{logo_id}");
    assert_eq!(p["logoUrl"], logo_url);
    assert_eq!(
        p["bannerUrl"],
        format!("/api/v1/public/forms/{token}/assets/banner/{banner_id}")
    );

    // 匿名取图：内容、类型、nosniff、短公共缓存（地址里带 assetId，内容不可变）
    let (st, h, body) = fetch(&r.app, &logo_url).await;
    assert_eq!(st, OK);
    assert_eq!(body, logo_bytes);
    assert_eq!(h["content-type"], "image/png");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["cache-control"], "public, max-age=3600");
    assert!(
        h["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("inline")
    );
    // 槽位不对 / id 不对 → 404，不能当任意附件读取器
    let (st, _, _) = fetch(
        &r.app,
        &format!("/api/v1/public/forms/{token}/assets/banner/{logo_id}"),
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let (st, _, _) = fetch(
        &r.app,
        &format!(
            "/api/v1/public/forms/{token}/assets/logo/{}",
            Uuid::new_v4()
        ),
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    // 绑定簿记
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert_eq!(f.form_view_id.map(|u| u.to_string()), Some(r.view.clone()));

    // 换图：旧 URL 404，新 URL 200；旧文件解除绑定，回到未引用状态等回收
    let logo2_bytes = png(64, 64);
    let (_, logo2) = upload(&r.app, &r.table, "logo2.png", "image/png", &logo2_bytes).await;
    let logo2_id = id(&logo2);
    let mut form = form_of(&r.app, &r.view).await;
    form["logoAssetId"] = json!(logo2_id);
    let (st, _) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK);
    let (st, _, _) = fetch(&r.app, &logo_url).await;
    assert_eq!(st, NOT_FOUND, "换图后旧 URL 不能再访问");
    let (st, _, body) = fetch(
        &r.app,
        &format!("/api/v1/public/forms/{token}/assets/logo/{logo2_id}"),
    )
    .await;
    assert_eq!((st, body), (OK, logo2_bytes));
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert_eq!(f.form_view_id, None, "旧图解除绑定");
    assert!(f.deleted_at.is_none(), "旧图不立刻删，等清理任务");

    // 清空横幅 → 404
    let mut form = form_of(&r.app, &r.view).await;
    form["bannerAssetId"] = Value::Null;
    let (st, _) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK);
    let (st, _, _) = fetch(
        &r.app,
        &format!("/api/v1/public/forms/{token}/assets/banner/{banner_id}"),
    )
    .await;
    assert_eq!(st, NOT_FOUND);

    // 清理任务：绑定中的新图不算未引用；解除绑定的旧图才会被回收
    mt_db::files::soft_delete_orphans(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo2_id).unwrap())
        .await
        .unwrap();
    assert!(f.deleted_at.is_none(), "绑定中的图不被清理");
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert!(f.deleted_at.is_some(), "解除绑定的旧图被回收");

    // 收回分享：表单和图一起 404
    let (st, _) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/views/{}/share", r.view),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = fetch(
        &r.app,
        &format!("/api/v1/public/forms/{token}/assets/logo/{logo2_id}"),
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let (st, _) = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await;
    assert_eq!(st, NOT_FOUND);
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X2-1（复审项）：视图进回收站期间品牌图绑定保留——清理任务不动它，恢复后不用重传；
/// 视图被彻底删除时外键把绑定置空，图回到未引用状态照常回收。
#[tokio::test]
async fn x2_1_brand_asset_survives_view_trash_and_restore() {
    let _turn = common::TURN.lock().await;
    let Some(r) = rig().await else { return };
    let bytes = png(120, 40);
    let (_, logo) = upload(&r.app, &r.table, "logo.png", "image/png", &bytes).await;
    let logo_id = id(&logo);
    let mut form = form_of(&r.app, &r.view).await;
    form["logoAssetId"] = json!(logo_id);
    let (st, _) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK);

    // 视图进回收站（软删）：清理任务跑过，图还在、绑定还在
    let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/views/{}", r.view), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    mt_db::files::soft_delete_orphans(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert!(f.deleted_at.is_none(), "回收站期间不回收品牌图");
    assert_eq!(f.form_view_id.map(|u| u.to_string()), Some(r.view.clone()));

    // 恢复：配置原样；重新分享后匿名页还能取到图
    let (st, v) = call(
        &r.app,
        "POST",
        &format!("/api/v1/trash/view/{}/restore", r.view),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    let form = form_of(&r.app, &r.view).await;
    assert_eq!(form["logoAssetId"], logo_id);
    let token = share(&r.app, &r.view).await;
    let (st, _, body) = fetch(
        &r.app,
        &format!("/api/v1/public/forms/{token}/assets/logo/{logo_id}"),
    )
    .await;
    assert_eq!((st, body), (OK, bytes));

    // 彻底删除视图（回收站清理）：外键把绑定置空，清理任务回收
    let (st, _) = call(&r.app, "DELETE", &format!("/api/v1/views/{}", r.view), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, v) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/trash/view/{}", r.view),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{v}");
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert_eq!(f.form_view_id, None, "视图彻底删除 → 绑定置空");
    assert!(f.deleted_at.is_none(), "置空后不立刻删，等清理任务");
    mt_db::files::soft_delete_orphans(
        &r.pools.meta,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    let f = mt_db::files::get(&r.pools.meta, Uuid::parse_str(&logo_id).unwrap())
        .await
        .unwrap();
    assert!(f.deleted_at.is_some(), "没人引用的图被回收");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X2-1：不该绑的都绑不上。
#[tokio::test]
async fn x2_1_brand_assets_rejections() {
    let _turn = common::TURN.lock().await;
    let Some(r) = rig().await else { return };
    // 非本表资源
    let (_, other) = upload(
        &r.app,
        &r.other_table,
        "other.png",
        "image/png",
        &png(10, 10),
    )
    .await;
    let (st, field, why) = try_bind(&r.app, &r.view, Some(&id(&other)), "logoAssetId").await;
    assert_eq!(
        (st, field.as_str()),
        (BAD_REQUEST, "config.form.logoAssetId"),
        "{why}"
    );
    assert!(why.contains("不属于这张表"), "{why}");
    // 记录附件
    let (_, att) = upload(&r.app, &r.table, "cell.png", "image/png", &png(10, 10)).await;
    let att_id = id(&att);
    let (st, rec) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table),
        Some(json!({ "data": { &r.title: "甲", &r.att: [{ "id": att_id }] } })),
    )
    .await;
    assert_eq!(st, CREATED, "{rec}");
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&att_id), "bannerAssetId").await;
    assert_eq!(st, BAD_REQUEST, "记录附件不能当品牌图：{why}");
    assert!(why.contains("记录附件"), "{why}");
    // 反过来：品牌图也不能再放进格子
    let (_, brand) = upload(&r.app, &r.table, "brand.png", "image/png", &png(10, 10)).await;
    let brand_id = id(&brand);
    let mut form = form_of(&r.app, &r.view).await;
    form["logoAssetId"] = json!(brand_id);
    let (st, _) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK);
    let (st, rec) = call(
        &r.app,
        "POST",
        &format!("/api/v1/tables/{}/records", r.table),
        Some(json!({ "data": { &r.title: "乙", &r.att: [{ "id": brand_id }] } })),
    )
    .await;
    assert_eq!(st, BAD_REQUEST, "品牌图不能放进格子：{rec}");
    assert!(rec.to_string().contains("file_in_use"), "{rec}");
    // 超大：2 MB + 1
    let mut big = png(64, 64);
    big.resize(2 * 1024 * 1024 + 1, 0);
    let (st, big) = upload(&r.app, &r.table, "big.png", "image/png", &big).await;
    assert_eq!(st, CREATED, "{big}");
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&id(&big)), "logoAssetId").await;
    assert_eq!(st, BAD_REQUEST);
    assert!(why.contains("2 MB"), "{why}");
    // 太高
    let (_, tall) = upload(&r.app, &r.table, "tall.png", "image/png", &png(100, 5000)).await;
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&id(&tall)), "logoAssetId").await;
    assert_eq!(st, BAD_REQUEST);
    assert!(why.contains("4096"), "{why}");
    // svg：能上传（后缀不在黑名单），但当不了品牌图
    let (st, svg) = upload(
        &r.app,
        &r.table,
        "logo.svg",
        "image/svg+xml",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
    )
    .await;
    assert_eq!(st, CREATED, "{svg}");
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&id(&svg)), "logoAssetId").await;
    assert_eq!(st, BAD_REQUEST);
    assert!(why.contains("PNG"), "{why}");
    // 非图片
    let (_, txt) = upload(&r.app, &r.table, "notes.txt", "text/plain", b"hello").await;
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&id(&txt)), "logoAssetId").await;
    assert_eq!(st, BAD_REQUEST);
    assert!(why.contains("PNG"), "{why}");
    // 不存在的
    let ghost = Uuid::new_v4().to_string();
    let (st, _, why) = try_bind(&r.app, &r.view, Some(&ghost), "logoAssetId").await;
    assert_eq!(st, BAD_REQUEST);
    assert!(why.contains("不存在"), "{why}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X2-1：跳转地址与回执字段、通知成员。
#[tokio::test]
async fn x2_1_redirect_receipt_and_members() {
    let _turn = common::TURN.lock().await;
    let Some(r) = rig().await else { return };
    // 此用例会写全局跳转名单。独立测试进程留下的设置可能使用另一把测试密钥。
    mt_db::testing::clear_settings_for_tests(&r.pools.meta)
        .await
        .unwrap();
    let token = share(&r.app, &r.view).await;
    let base = form_of(&r.app, &r.view).await;
    // 回执字段：非邮箱 → 400；没放进表单 → 400；邮箱字段 → 200
    let mut form = base.clone();
    form["receiptEmailFieldId"] = json!(r.note);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!((st, code(&v)), (BAD_REQUEST, "VALIDATION_FAILED"), "{v}");
    assert_eq!(details(&v)["field"], "config.form.receiptEmailFieldId");
    let mut form = base.clone();
    form["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|f| f["fieldId"] != r.email);
    form["receiptEmailFieldId"] = json!(r.email);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, BAD_REQUEST, "隐藏的回执字段要拒：{v}");
    assert_eq!(details(&v)["field"], "config.form.receiptEmailFieldId");
    let mut form = base.clone();
    form["receiptEmailFieldId"] = json!(r.email);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK, "{v}");
    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    assert_eq!(p["receipt"], true);
    assert!(p.get("receiptEmailFieldId").is_none(), "匿名不见字段 id");

    // 跳转：协议相对 400、名单外 https 400、站内 200 且回显
    for bad in [
        "//evil.example/x",
        "http://partner.example.com",
        "javascript:alert(1)",
    ] {
        let mut form = base.clone();
        form["redirectUrl"] = json!(bad);
        let (st, v) = patch_form(&r.app, &r.view, form.clone()).await;
        assert_eq!(
            (st, details(&v)["field"].as_str().unwrap_or("")),
            (BAD_REQUEST, "config.form.redirectUrl"),
            "{bad}: {v}"
        );
    }
    let mut form = base.clone();
    form["redirectUrl"] = json!("https://partner.example.com/thanks");
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, BAD_REQUEST, "名单为空时 https 域名一律拒：{v}");
    let mut form = base.clone();
    form["redirectUrl"] = json!("/thanks");
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK, "{v}");
    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    assert_eq!(p["redirectUrl"], "/thanks");

    // 允许名单放进设置后 https 200 且回显；名单撤掉后匿名不再回显（配置还在）
    let (st, v) = call(
        &r.app,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "general": { "formRedirectHosts": ["partner.example.com"] } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(
        v["doc"]["general"]["formRedirectHosts"],
        json!(["partner.example.com"])
    );
    let mut form = base.clone();
    form["redirectUrl"] = json!("https://partner.example.com/thanks?x=1");
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK, "{v}");
    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    assert_eq!(p["redirectUrl"], "https://partner.example.com/thanks?x=1");
    let (st, v) = call(
        &r.app,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "general": { "formRedirectHosts": [] } })),
    )
    .await;
    assert_eq!(st, OK, "{v}");
    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    assert!(
        p.get("redirectUrl").is_none(),
        "域名撤出名单后匿名不见跳转：{p}"
    );
    assert_eq!(
        form_of(&r.app, &r.view).await["redirectUrl"],
        "https://partner.example.com/thanks?x=1",
        "配置本身不动"
    );

    // 通知成员：不是成员 → 400；是成员 → 200
    let mut form = base.clone();
    form["notifyMemberIds"] = json!([Uuid::new_v4()]);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(
        (st, details(&v)["field"].as_str().unwrap_or("")),
        (BAD_REQUEST, "config.form.notifyMemberIds"),
        "{v}"
    );
    let (_, members) = call(&r.app, "GET", "/api/v1/members", None).await;
    let owner = members["members"][0]["userId"]
        .as_str()
        .unwrap()
        .to_string();
    let mut form = base.clone();
    form["notifyMemberIds"] = json!([owner, owner]);
    let (st, v) = patch_form(&r.app, &r.view, form).await;
    assert_eq!(st, OK, "{v}");
    assert_eq!(
        v["config"]["form"]["notifyMemberIds"],
        json!([owner]),
        "去重"
    );

    // 删掉回执字段 → 回执解除，不阻止删字段
    let (st, d) = call(
        &r.app,
        "DELETE",
        &format!("/api/v1/fields/{}", r.email),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{d}");
    let form = form_of(&r.app, &r.view).await;
    assert!(form.get("receiptEmailFieldId").is_none(), "{form}");
    let p = call(
        &r.app,
        "GET",
        &format!("/api/v1/public/forms/{token}"),
        None,
    )
    .await
    .1;
    assert!(p.get("receipt").is_none(), "{p}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

/// X2-2：一次成功提交 = 一行记录 + 一封回执（同一条记录不重复入队）；内部通知发给创建者和点名的成员，
/// 各一条、10 分钟内合并；停收 / 必填没填 / 校验失败没有回执。真认凭据的应用：收件人得是真实成员。
#[tokio::test]
async fn x2_2_submit_one_row_one_receipt_and_notify() {
    let _turn = common::TURN.lock().await;
    let Some((app, pools)) = common::fresh().await else {
        return;
    };
    let boss = common::owner(app.clone()).await;
    let (_, invite_token) = common::invite(&boss, json!({ "role": "editor" })).await;
    let r = common::Client::anon(app.clone())
        .send(
            "POST",
            &common::accept(&invite_token),
            Some(
                json!({ "name": "小王", "email": "wang@mtable.test", "password": "wang-password" }),
            ),
            &[],
        )
        .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.text);
    let wang = common::Client::anon(app.clone()).login_from(&r);
    let (_, members) = boss.call("GET", "/api/v1/members", None).await;
    let member_id = |mail: &str| {
        members["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["email"] == mail)
            .unwrap_or_else(|| panic!("成员列表里没有 {mail}"))["userId"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (boss_id, wang_id) = (member_id(common::EMAIL), member_id("wang@mtable.test"));

    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let (st, b) = boss
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({ "name": format!("X2 回执 {tag}") })),
        )
        .await;
    assert_eq!(st, CREATED, "{b}");
    let base = id(&b);
    let (st, t) = boss
        .call(
            "POST",
            &format!("/api/v1/bases/{base}/tables"),
            Some(json!({
                "name": "报名",
                "primaryFieldName": "标题",
                "fields": [
                    { "name": "邮箱", "type": "singleLineText", "options": { "format": "email" } }
                ]
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let (table, email) = (id(&t), field_id(&t, "邮箱"));
    let (st, v) = boss
        .call(
            "POST",
            &format!("/api/v1/tables/{table}/views"),
            Some(json!({ "type": "form", "name": "报名表单" })),
        )
        .await;
    assert_eq!(st, CREATED, "{v}");
    let view = id(&v);
    let (st, v) = boss
        .call("GET", &format!("/api/v1/views/{view}"), None)
        .await;
    assert_eq!(st, OK);
    let mut form = v["config"]["form"].clone();
    form["receiptEmailFieldId"] = json!(email);
    // 标题设成必填：必填没填不该写行、也不该有回执
    form["fields"][0]["required"] = json!(true);
    // 创建者也在名单里：只能收到一条
    form["notifyMemberIds"] = json!([wang_id, boss_id]);
    let (st, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/views/{view}"),
            Some(json!({ "config": { "form": form } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
    let (st, s) = boss
        .call(
            "POST",
            &format!("/api/v1/views/{view}/share"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, CREATED, "{s}");
    let token = s["token"].as_str().unwrap().to_string();
    let submit_path = format!("/api/v1/public/forms/{token}/submit");
    let title_id = v["config"]["form"]["fields"][0]["fieldId"]
        .as_str()
        .unwrap()
        .to_string();

    async fn receipts(pools: &Arc<Pools>, view: &str) -> Vec<(String, String, Uuid)> {
        sqlx::query_as::<_, (String, String, Uuid)>(
            "SELECT status, record_id::text, field_id FROM mt_meta.form_receipt WHERE view_id = $1 ORDER BY created_at",
        )
        .bind(Uuid::parse_str(view).unwrap())
        .fetch_all(&pools.meta)
        .await
        .unwrap()
    }
    async fn notified(c: &common::Client, base: &str) -> Vec<Value> {
        let (s, v) = c.call("GET", "/api/v1/notifications?limit=50", None).await;
        assert_eq!(s, OK, "{v}");
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == "form_submitted" && n["baseId"] == base)
            .cloned()
            .collect()
    }

    // 一次成功提交：一行记录、一封排队中的回执、创建者与点名成员各一条通知
    let (st, r1) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { title_id.clone(): "第一位", &email: "guest-one@example.com" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{r1}");
    let rows = receipts(&pools, &view).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "queued");
    assert_eq!(rows[0].1, r1["recordId"].as_str().unwrap());
    assert!(rows[0].2 == Uuid::parse_str(&email).unwrap());
    assert_eq!(notified(&boss, &base).await.len(), 1, "创建者只收一条");
    let wang_items = notified(&wang, &base).await;
    assert_eq!(wang_items.len(), 1);
    assert_eq!(wang_items[0]["title"], "表单「报名表单」收到新提交");

    // 同一条记录再入队（模拟重放）→ 不重复
    let dup = mt_db::form_receipts::enqueue(
        &pools.meta,
        &mt_db::form_receipts::NewReceipt {
            record_id: Uuid::parse_str(r1["recordId"].as_str().unwrap()).unwrap(),
            table_id: Uuid::parse_str(&table).unwrap(),
            field_id: Uuid::parse_str(&email).unwrap(),
            view_id: Uuid::parse_str(&view).unwrap(),
            base_id: Uuid::parse_str(&base).unwrap(),
        },
    )
    .await
    .unwrap();
    assert!(!dup);

    // 第二次提交：又一封回执；通知 10 分钟内合并成一条、指向最新那条
    let (st, r2) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { title_id.clone(): "第二位", &email: "guest-two@example.com" } })),
    )
    .await;
    assert_eq!(st, CREATED, "{r2}");
    assert_eq!(receipts(&pools, &view).await.len(), 2);
    let boss_items = notified(&boss, &base).await;
    assert_eq!(boss_items.len(), 1);
    assert_eq!(boss_items[0]["recordId"], r2["recordId"]);
    let wang_items = notified(&wang, &base).await;
    assert_eq!(wang_items.len(), 1);
    assert_eq!(wang_items[0]["recordId"], r2["recordId"]);

    // 停收 → 403，没有回执
    let (st, v) = boss
        .call("GET", &format!("/api/v1/views/{view}"), None)
        .await;
    assert_eq!(st, OK);
    let mut form = v["config"]["form"].clone();
    form["closed"] = json!(true);
    let (st, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/views/{view}"),
            Some(json!({ "config": { "form": form } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
    let (st, v) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { title_id.clone(): "停收后", &email: "x@example.com" } })),
    )
    .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::FORBIDDEN, "FORM_CLOSED"),
        "{v}"
    );
    assert_eq!(receipts(&pools, &view).await.len(), 2);
    form["closed"] = json!(false);
    let (st, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/views/{view}"),
            Some(json!({ "config": { "form": form } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");

    // 过期表单：403，不写行、不入队
    form["expiresAt"] = json!("2020-01-01T00:00:00Z");
    let (st, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/views/{view}"),
            Some(json!({ "config": { "form": form } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");
    let (st, v) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { title_id.clone(): "过期后", &email: "x@example.com" } })),
    )
    .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::FORBIDDEN, "FORM_CLOSED"),
        "{v}"
    );
    assert_eq!(receipts(&pools, &view).await.len(), 2);
    form["expiresAt"] = Value::Null;
    let (st, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/views/{view}"),
            Some(json!({ "config": { "form": form } })),
        )
        .await;
    assert_eq!(st, OK, "{v}");

    // 邮箱格式不对 / 必填没填 → 不写行、没有回执
    let (st, v) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { title_id.clone(): "坏邮箱", &email: "not-an-email" } })),
    )
    .await;
    assert_eq!(st, BAD_REQUEST, "{v}");
    let (st, v) = call(
        &app,
        "POST",
        &submit_path,
        Some(json!({ "data": { email.clone(): "ok@example.com" } })),
    )
    .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::UNPROCESSABLE_ENTITY, "REQUIRED_NULL_VALUES"),
        "{v}"
    );
    assert_eq!(receipts(&pools, &view).await.len(), 2);

    mt_db::testing::reset_auth_for_tests(&pools.meta)
        .await
        .unwrap();
}
