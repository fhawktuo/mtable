//! 系统设置接口（合同 docs/API-M9 §2）：权限、版本、脱敏、校验回路径、测试连接、本实例立即生效。
//!
//! 设置是全库单行，这个文件里的用例串行跑（文件内一把锁）。

mod common;

use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use common::{call, code};
use mt_api::extract::{Body, Params};
use mt_api::identity::{Ident, Identity};
use mt_api::settings;
use mt_core::role::Role;
use serde_json::json;

fn serial_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mtable-settings-api-{tag}-{}",
        uuid::Uuid::now_v7()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn build(pools: Arc<mt_db::Pools>, actor: mt_db::Actor, role: Role) -> Router {
    let st = mt_api::state::AppState::with_actor(pools.clone(), actor).fixed_identity(Identity {
        user_id: actor.user_id,
        name: "tester".to_string(),
        email: None,
        role: Some(role),
        via: mt_api::identity::Via::Session { id: actor.user_id },
    });
    mt_api::router(st)
}

async fn rig() -> Option<(Arc<mt_db::Pools>, mt_db::Actor)> {
    let url = common::test_db_url()?;
    let cfg = mt_db::DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(mt_db::Pools::connect(&cfg).await.expect("connect"));
    mt_db::migrate::run(&pools.ddl).await.expect("migrate");
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    mt_db::testing::clear_settings_for_tests(&pools.meta)
        .await
        .unwrap();
    mt_db::testing::clear_system_jobs_for_tests(&pools.meta)
        .await
        .unwrap();
    Some((pools, actor))
}

#[tokio::test]
async fn get_is_for_admin_and_masks_nothing_by_default() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let viewer = build(pools.clone(), actor, Role::Viewer).await;
    let (st, e) = call(&viewer, "GET", "/api/v1/settings", None).await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");

    let admin = build(pools.clone(), actor, Role::Admin).await;
    let (st, v) = call(&admin, "GET", "/api/v1/settings", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["version"], 0);
    assert_eq!(v["doc"]["general"]["defaultTz"], "Asia/Shanghai");
    // 三个密钥字段：都是空串，secrets 里标成没设
    assert_eq!(v["doc"]["storage"]["s3"]["secretAccessKey"], "");
    assert_eq!(v["secrets"]["storage.s3.secretAccessKey"], false);
    assert_eq!(v["secrets"]["storage.s3.sessionToken"], false);
    assert_eq!(v["secrets"]["ldap.bindPassword"], false);
    // 测试里没填启动信息，但字段要在
    assert!(v["runtime"].is_object());
    assert!(v["recent"].as_array().unwrap().is_empty());

    let (st, e) = call(&admin, "PUT", "/api/v1/settings", Some(json!({}))).await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");
}

#[tokio::test]
async fn put_validates_reports_paths_and_locks_by_version() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = build(pools.clone(), actor, Role::Owner).await;

    let (st, e) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "general": { "defaultTz": "Mars/Olympus", "timezne": "x" } })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let issues = e["error"]["details"]["issues"].as_array().unwrap().clone();
    assert!(
        issues.iter().any(|i| i["path"] == "general.defaultTz"),
        "{issues:?}"
    );
    assert!(
        issues
            .iter()
            .any(|i| i["path"] == "general.timezne" && i["message"] == "不认识的配置项"),
        "{issues:?}"
    );
    // 形状错也按路径回
    let (st, e) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "importExport": { "importMaxMb": "50" } })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert!(
        e["error"]["details"]["issues"][0]["path"]
            .as_str()
            .unwrap()
            .starts_with("importExport.importMaxMb"),
        "{e}"
    );

    // 正常写入：版本 1，本实例立刻换上，修改记录只记路径
    let dir = temp_dir("put");
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({
            "general": { "defaultTz": "Asia/Tokyo" },
            "ldap": { "emailDomain": "@ example.org" },
            "storage": { "backend": "local", "localDir": dir.to_string_lossy() }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["version"], 1);
    assert_eq!(v["doc"]["general"]["defaultTz"], "Asia/Tokyo");
    assert_eq!(v["doc"]["ldap"]["emailDomain"], "example.org");
    assert_eq!(
        v["doc"]["storage"]["localDir"],
        json!(dir.to_string_lossy())
    );
    assert_eq!(v["updatedBy"]["id"], json!(actor.user_id));
    let changed: Vec<String> = v["recent"][0]["changedPaths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_string())
        .collect();
    assert!(
        changed.contains(&"general.defaultTz".to_string()),
        "{changed:?}"
    );
    assert!(
        changed.contains(&"storage.localDir".to_string()),
        "{changed:?}"
    );

    // 第二个标签原样保存不会使其他标签的版本过期；已有过期版本的请求也不能绕过 412。
    let (st, same) = call(
        &owner,
        "PUT",
        "/api/v1/settings?expectedVersion=1",
        Some(v["doc"].clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{same}");
    for key in ["version", "recent", "updatedAt", "updatedBy"] {
        assert_eq!(same[key], v[key], "{key}");
    }
    // 省略版本、提交值仅包含可整理的空白时，也不产生无改动版本。
    let mut padded = v["doc"].clone();
    padded["general"]["defaultTz"] = json!("  Asia/Tokyo  ");
    let (st, normalized) = call(&owner, "PUT", "/api/v1/settings", Some(padded)).await;
    assert_eq!(st, StatusCode::OK, "{normalized}");
    for key in ["version", "doc", "recent", "updatedAt"] {
        assert_eq!(normalized[key], v[key], "{key}");
    }
    let (st, stale) = call(
        &owner,
        "PUT",
        "/api/v1/settings?expectedVersion=0",
        Some(v["doc"].clone()),
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED, "{stale}");
    assert_eq!(stale["error"]["details"]["current"], 1);

    // 带旧版本 → 412，details.current 是现在的
    let (st, e) = call(
        &owner,
        "PUT",
        "/api/v1/settings?expectedVersion=0",
        Some(json!({ "general": { "defaultTz": "Asia/Tokyo" } })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::PRECONDITION_FAILED, "VERSION_CONFLICT"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["current"], 1);

    // 不认识的查询参数
    let (st, e) = call(
        &owner,
        "PUT",
        "/api/v1/settings?foo=1",
        Some(json!({ "general": { "defaultTz": "Asia/Tokyo" } })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn put_applies_to_this_instance_without_waiting_for_notify() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let st = mt_api::state::AppState::with_actor(pools.clone(), actor);
    let dir = temp_dir("apply");
    let mut params = std::collections::HashMap::new();
    params.insert("expectedVersion".to_string(), "0".to_string());
    let out = settings::put(
        State(st.clone()),
        Ident(st.fixed_identity.clone().unwrap()),
        Params(params),
        Body(json!({
            "general": { "defaultTz": "Asia/Tokyo" },
            "storage": { "backend": "local", "localDir": dir.to_string_lossy() }
        })),
    )
    .await
    .unwrap();
    assert_eq!(out.0.version, 1);
    assert_eq!(st.default_tz(), chrono_tz::Asia::Tokyo);
    assert_eq!(st.storage().describe(), format!("local:{}", dir.display()));
    assert_eq!(st.settings().import_limits().max_rows, 500_000);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn secrets_are_masked_kept_when_omitted_and_never_logged() {
    let _lock = serial_lock().lock().await;
    // 这个文件里只有这几条用例读这个变量，而且都是同一个值（storage_jobs 那条也会设）
    unsafe {
        std::env::set_var(
            "MT_MODEL_SECRET_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        );
    }
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = build(pools.clone(), actor, Role::Owner).await;
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "ldap": { "url": "ldap://dc.example:389", "baseDn": "ou=people,dc=example,dc=org", "bindPassword": "top-secret" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["secrets"]["ldap.bindPassword"], true);
    assert_eq!(v["doc"]["ldap"]["bindPassword"], "");
    assert!(!v.to_string().contains("top-secret"), "{v}");
    // 库里是密文
    let raw = mt_db::testing::setting_doc_for_tests(&pools.meta)
        .await
        .unwrap()
        .unwrap()["ldap"]["bindPassword"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(raw.starts_with("enc1:"), "{raw}");

    for secret in ["", "top-secret"] {
        let mut doc = v["doc"].clone();
        doc["ldap"]["bindPassword"] = json!(secret);
        let (st, same) = call(
            &owner,
            "PUT",
            "/api/v1/settings?expectedVersion=1",
            Some(doc),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{same}");
        assert_eq!(same["version"], 1);
        assert_eq!(same["recent"], v["recent"]);
        let stored = mt_db::testing::setting_doc_for_tests(&pools.meta)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored["ldap"]["bindPassword"], raw);
    }

    // 之后再改别的、不带 ldap 段：密码保留
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "general": { "defaultTz": "Asia/Tokyo" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["secrets"]["ldap.bindPassword"], true);
    assert!(
        !v["recent"][0]["changedPaths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "ldap.bindPassword")
    );
    let loaded = settings::load(&pools).await.unwrap();
    assert_eq!(loaded.ldap.bind_password, "top-secret");

    // 显式传空串也保留；传新值才换
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "ldap": { "bindPassword": "" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        settings::load(&pools).await.unwrap().ldap.bind_password,
        "top-secret"
    );
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "ldap": { "bindPassword": "rotated" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        settings::load(&pools).await.unwrap().ldap.bind_password,
        "rotated"
    );
    assert!(
        v["recent"][0]["changedPaths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "ldap.bindPassword")
    );
}

#[tokio::test]
async fn storage_test_probes_the_submitted_settings() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = build(pools.clone(), actor, Role::Owner).await;
    let admin = build(pools.clone(), actor, Role::Admin).await;
    let dir = temp_dir("probe");
    let (st, e) = call(
        &admin,
        "POST",
        "/api/v1/settings/storage/test",
        Some(json!({ "backend": "local", "localDir": dir })),
    )
    .await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");

    let (st, v) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/test",
        Some(json!({ "backend": "local", "localDir": dir })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["latencyMs"].as_i64().unwrap() >= 0);
    // 探针删干净了
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    let (st, v) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/test",
        Some(json!({ "backend": "local", "localDir": "" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["code"], "CONFIG_INVALID");

    let (st, v) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/test",
        Some(json!({ "backend": "s3", "localDir": dir, "s3": { "bucket": "mtable" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap().contains("S3"), "{v}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn storage_jobs_api_creates_blocks_and_cancels() {
    let _lock = serial_lock().lock().await;
    // 要存 S3 密钥，同上
    unsafe {
        std::env::set_var(
            "MT_MODEL_SECRET_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        );
    }
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let owner = build(pools.clone(), actor, Role::Owner).await;
    let admin = build(pools.clone(), actor, Role::Admin).await;

    // 默认设置：另一个后端是 s3，但参数没填 → 建不出实例，页面据此禁掉「迁移」
    let (_, v) = call(&admin, "GET", "/api/v1/settings", None).await;
    assert_eq!(v["otherBackend"], "s3", "{v}");
    assert!(v["otherStorage"].is_null(), "{v}");
    assert!(
        v["otherStorageError"].as_str().unwrap().contains("bucket"),
        "{v}"
    );
    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/migrate",
        Some(json!({ "from": "local" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["field"], "to", "{e}");

    // 填上 S3 参数（后端仍是 local）
    let (st, v) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({ "storage": { "s3": {
            "endpoint": "http://127.0.0.1:1", "bucket": "mtable", "region": "us-east-1",
            "accessKeyId": "ak", "secretAccessKey": "sk", "allowHttp": true,
        } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["otherBackend"], "s3", "{v}");
    assert_eq!(v["otherStorage"], "s3://127.0.0.1:1/mtable", "{v}");
    assert!(v["otherStorageError"].is_null(), "{v}");

    // admin 只能看
    let (st, e) = call(
        &admin,
        "POST",
        "/api/v1/settings/storage/migrate",
        Some(json!({ "from": "s3" })),
    )
    .await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");

    // 建：从 s3 搬到 local（建实例不连网，参数齐就行）
    let (st, job) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/migrate",
        Some(json!({ "from": "s3" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["jobType"], "storageMigrate", "{job}");
    assert_eq!(job["status"], "queued", "{job}");
    assert!(job.get("baseId").is_none(), "{job}");
    assert_eq!(
        job["fileName"],
        format!(
            "s3://127.0.0.1:1/mtable → local:{}",
            v["doc"]["storage"]["localDir"].as_str().unwrap()
        ),
        "{job}"
    );
    let id = job["id"].as_str().unwrap().to_string();

    let (st, err) = call(
        &owner,
        "PUT",
        "/api/v1/settings",
        Some(json!({"storage":{"localDir": "different-directory"}})),
    )
    .await;
    assert_eq!(
        (st, code(&err)),
        (StatusCode::CONFLICT, "JOB_IN_PROGRESS"),
        "{err}"
    );
    let stored = mt_db::jobs::get(&pools.meta, id.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(stored.request["settingsVersion"], v["version"]);
    assert_eq!(stored.request["target"]["bucket"], "mtable");
    assert!(stored.request["target"].get("secretAccessKey").is_none());

    // 同时只跑一个
    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/migrate",
        Some(json!({ "from": "s3" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "JOB_IN_PROGRESS"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["jobId"], id, "{e}");

    // 清理当前生效的后端 → 400；清另一个 → 排队
    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/cleanup",
        Some(json!({ "backend": "local" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/cleanup",
        Some(json!({ "backend": "s3" })),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, "JOB_IN_PROGRESS"),
        "{e}"
    );

    // 列表：admin 能看，不挂 Base
    let (st, list) = call(&admin, "GET", "/api/v1/settings/storage/jobs", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["items"][0]["id"], id, "{list}");
    assert!(list["items"][0].get("baseId").is_none(), "{list}");

    // 取消：admin 不行；owner 一次成功，再取消 → 400
    let (st, e) = call(
        &admin,
        "POST",
        &format!("/api/v1/settings/storage/jobs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!((st, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");
    let (st, job) = call(
        &owner,
        "POST",
        &format!("/api/v1/settings/storage/jobs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["status"], "cancelled", "{job}");
    let (st, e) = call(
        &owner,
        "POST",
        &format!("/api/v1/settings/storage/jobs/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );

    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/cleanup",
        Some(json!({"backend":"s3","expectedVersion":0})),
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::PRECONDITION_FAILED, "VERSION_CONFLICT")
    );
    // 取消完就能再建；清理 s3 现在能排上了
    let (st, job) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/cleanup",
        Some(json!({ "backend": "s3" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["jobType"], "storageCleanup", "{job}");
    assert_eq!(job["fileName"], "清理 s3://127.0.0.1:1/mtable", "{job}");
    let cleanup = "/api/v1/settings/storage/cleanup";
    let migrate = "/api/v1/settings/storage/migrate";
    mt_db::jobs::cancel(&pools.meta, job["id"].as_str().unwrap().parse().unwrap())
        .await
        .unwrap();
    // 两个请求同时进入，只有一个能建立系统任务。
    let (a, b) = tokio::join!(
        call(&owner, "POST", cleanup, Some(json!({"backend":"s3"}))),
        call(&owner, "POST", migrate, Some(json!({"from":"s3"})))
    );
    assert!(
        matches!((a.0.as_u16(), b.0.as_u16()), (200, 409) | (409, 200)),
        "{a:?} {b:?}"
    );
    let busy = mt_db::jobs::system_in_progress(&pools.meta)
        .await
        .unwrap()
        .unwrap();
    mt_db::jobs::cancel(&pools.meta, busy.id).await.unwrap();

    // 迁移虽已结束，有失败项就要阻止误清源。
    let (st, migration) = call(&owner, "POST", migrate, Some(json!({"from":"s3"}))).await;
    assert_eq!(st, StatusCode::OK);
    let migration_id = migration["id"].as_str().unwrap().parse().unwrap();
    mt_db::jobs::mark_running(&pools.meta, migration_id)
        .await
        .unwrap();
    mt_db::jobs::finish(
        &pools.meta,
        migration_id,
        &mt_db::jobs::Outcome::Done {
            result: json!({"failed":1,"total":1,"migrated":0}),
            size: 0,
        },
    )
    .await
    .unwrap();
    let (st, fail) = call(&owner, "POST", cleanup, Some(json!({"backend":"s3"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{fail}");
    assert!(fail["error"]["message"].as_str().unwrap().contains("迁移"));
    // 取消的不是存储任务 → 404
    let (st, e) = call(
        &owner,
        "POST",
        "/api/v1/settings/storage/jobs/00000000-0000-7000-8000-000000000000/cancel",
        None,
    )
    .await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::NOT_FOUND, "RESOURCE_NOT_FOUND"),
        "{e}"
    );
}
