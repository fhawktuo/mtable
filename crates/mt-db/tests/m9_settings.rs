//! 系统设置（合同 API-M9 §1）：单行文档的读写、乐观锁、首次导入。跑真 PostgreSQL。
//!
//! 这张表是单行，别的测试文件不碰它；本文件内的用例用一把锁串行。

use mt_core::ErrorCode;
use mt_db::{DbConfig, Pools, migrate, settings};
use serde_json::json;

async fn pools() -> Option<Pools> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let cfg = DbConfig::new(url, 2, 2, 1, 1).expect("valid cfg");
    let pools = Pools::connect(&cfg).await.expect("connect");
    migrate::run(&pools.ddl).await.expect("migrate");
    Some(pools)
}

async fn clear(meta: &sqlx::PgPool) {
    // 删之前先入链 release：否则审计链校验会把这些行当成「被偷偷删了」（m10_audit 用例会红）
    let mut tx = meta.begin().await.unwrap();
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM mt_meta.app_setting_log")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    mt_db::audit::release_rows(&mut *tx, "app_setting_log", &ids)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.app_setting_log")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("DELETE FROM mt_meta.app_setting")
        .execute(meta)
        .await
        .unwrap();
}

#[tokio::test]
async fn get_on_fresh_database_is_none_then_put_inserts_and_bumps() {
    let Some(pools) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let _lock = serial_lock().lock().await;
    clear(&pools.meta).await;
    assert!(settings::get(&pools.meta).await.unwrap().is_none());

    // 不带版本：第一次写入直接插入，版本 1
    let first = settings::put(
        &pools.meta,
        json!({ "general": { "defaultTz": "Asia/Tokyo" } }),
        None,
        None,
        &["general.defaultTz".into()],
    )
    .await
    .unwrap();
    assert_eq!(first.version, 1);
    assert!(first.updated_by.is_none());
    let loaded = settings::get(&pools.meta).await.unwrap().expect("row");
    assert_eq!(loaded.doc["general"]["defaultTz"], "Asia/Tokyo");

    // 带对版本：版本 +1，修改人记下
    let user = mt_db::DEFAULT_USER_ID;
    let second = settings::put(
        &pools.meta,
        json!({ "v": 2 }),
        Some(1),
        Some(user),
        &["general.defaultTz".into()],
    )
    .await
    .unwrap();
    assert_eq!(second.version, 2);
    assert_eq!(second.updated_by, Some(user));
    assert_eq!(second.doc, json!({ "v": 2 }));
    // 修改记录：每次 PUT 一行，只记路径
    let log = settings::log(&pools.meta, 10).await.unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].version, 2);
    assert_eq!(log[0].updated_by, Some(user));
    assert_eq!(log[0].changed_paths, vec!["general.defaultTz".to_string()]);
    assert_eq!(log[1].version, 1);
}

#[tokio::test]
async fn put_with_stale_version_is_412_and_leaves_row_untouched() {
    let Some(pools) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let _lock = serial_lock().lock().await;
    clear(&pools.meta).await;
    // 还没有行时当前版本算 0：带 0 可以插入，带别的数不行
    let e = settings::put(
        &pools.meta,
        json!({ "a": 1 }),
        Some(3),
        None,
        &["general.defaultTz".into()],
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::VersionConflict);
    assert_eq!(e.details.as_ref().unwrap()["current"], 0);
    settings::put(
        &pools.meta,
        json!({ "a": 1 }),
        Some(0),
        None,
        &["general.defaultTz".into()],
    )
    .await
    .unwrap();

    let e = settings::put(
        &pools.meta,
        json!({ "a": 2 }),
        Some(0),
        None,
        &["general.defaultTz".into()],
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::VersionConflict);
    assert_eq!(e.code.http_status(), 412);
    let cur = settings::get(&pools.meta).await.unwrap().unwrap();
    assert_eq!(cur.version, 1, "被拒的写入不能动版本");
    assert_eq!(cur.doc, json!({ "a": 1 }));
}

#[tokio::test]
async fn bootstrap_inserts_once_and_never_overwrites() {
    let Some(pools) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let _lock = serial_lock().lock().await;
    clear(&pools.meta).await;
    let inserted = settings::bootstrap(&pools.meta, json!({ "from": "env" }))
        .await
        .unwrap();
    assert_eq!(inserted.as_ref().map(|s| s.version), Some(1));
    assert!(
        settings::bootstrap(&pools.meta, json!({ "from": "env-again" }))
            .await
            .unwrap()
            .is_none()
    );
    // 页面上改过之后再重启也不能被环境变量盖回去
    settings::put(
        &pools.meta,
        json!({ "from": "page" }),
        Some(1),
        None,
        &["general.defaultTz".into()],
    )
    .await
    .unwrap();
    assert!(
        settings::bootstrap(&pools.meta, json!({ "from": "env-again" }))
            .await
            .unwrap()
            .is_none()
    );
    let cur = settings::get(&pools.meta).await.unwrap().unwrap();
    assert_eq!(cur.doc, json!({ "from": "page" }));
    assert_eq!(cur.version, 2);
}

fn serial_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}
