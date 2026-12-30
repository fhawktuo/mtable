//! 存储迁移 / 清理的执行（合同 API-M9 §2.4）：LocalDir → LocalDir 全流程、取消、清理、清理拦当前后端。
//! 两个本地目录就能跑全流程（迁移函数只认传进来的实例）。

mod common;

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use mt_core::{
    export::{JobKind, JobStatus},
    settings::{Settings, StorageBackend},
};
use mt_db::{Pools, jobs};
use mt_storage::{LocalDir, Storage, StorageEntry};
use serde_json::json;

fn serial_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mtable-storage-jobs-{tag}-{}",
        uuid::Uuid::now_v7()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn rig() -> Option<(Arc<Pools>, mt_db::Actor)> {
    let url = common::test_db_url()?;
    let cfg = mt_db::DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(mt_db::Pools::connect(&cfg).await.expect("connect"));
    mt_db::migrate::run(&pools.ddl).await.expect("migrate");
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    mt_db::testing::clear_system_jobs_for_tests(&pools.meta)
        .await
        .unwrap();
    Some((pools, actor))
}

/// 插一条系统任务并认领（worker 拿到手时就是 running）。
async fn queued(
    pools: &Pools,
    actor: mt_db::Actor,
    kind: JobKind,
    request: serde_json::Value,
) -> uuid::Uuid {
    let id = mt_core::new_id();
    jobs::insert(
        &pools.meta,
        &jobs::NewJob {
            id,
            kind,
            base_id: None,
            table_id: None,
            view_id: None,
            status: JobStatus::Queued,
            file_name: "test".into(),
            size: None,
            storage_key: None,
            request,
            expires_at: None,
            requested_by: actor.user_id,
        },
    )
    .await
    .unwrap();
    let claimed = jobs::claim_queued(&pools.meta, kind, 1).await.unwrap();
    assert_eq!(claimed[0].0, id);
    id
}

#[tokio::test]
async fn migrate_copies_skips_equal_sizes_and_reports() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let src = temp_dir("src");
    let dst = temp_dir("dst");
    let source = LocalDir::new(&src);
    let target = LocalDir::new(&dst);
    source
        .put("files/ab/cd/x", Bytes::from_static(b"hello"))
        .await
        .unwrap();
    source
        .put("exports/j1.csv", Bytes::from_static(b"a,b"))
        .await
        .unwrap();
    source
        .put("imports/i1/source", Bytes::from_static(b"x"))
        .await
        .unwrap();
    // 目标里：一个一样大（跳过），一个不一样大（重拷）
    target
        .put("files/ab/cd/x", Bytes::from_static(b"hello"))
        .await
        .unwrap();
    target
        .put("exports/j1.csv", Bytes::from_static(b"a"))
        .await
        .unwrap();
    // 目标里多出来的不动
    target
        .put("exports/other.csv", Bytes::from_static(b"zz"))
        .await
        .unwrap();

    let id = queued(
        &pools,
        actor,
        JobKind::StorageMigrate,
        json!({ "from": "local" }),
    )
    .await;
    mt_worker::storage_jobs::migrate(
        &pools,
        Arc::new(LocalDir::new(&src)),
        Arc::new(LocalDir::new(&dst)),
        id,
        StorageBackend::Local,
    )
    .await
    .unwrap();

    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Done, "{job:?}");
    assert_eq!(job.size, Some(4));
    assert_eq!(
        job.progress.map(|p| (p.processed, p.total)),
        Some((3, Some(3)))
    );
    assert_eq!(job.detail["migrated"], 2, "{job:?}");
    assert_eq!(job.detail["skipped"], 1, "{job:?}");
    assert_eq!(job.detail["failed"], 0, "{job:?}");
    assert_eq!(job.detail["bytes"], 4, "{job:?}");
    assert_eq!(job.detail["total"], 3, "{job:?}");
    assert_eq!(job.detail["from"], "local");
    assert_eq!(job.detail["to"], "s3");
    assert_eq!(job.detail["errors"], json!([]));
    assert!(job.base_id.is_none());

    assert_eq!(
        target.list().await.unwrap(),
        vec![
            StorageEntry {
                key: "exports/j1.csv".into(),
                size: 3
            },
            StorageEntry {
                key: "exports/other.csv".into(),
                size: 2
            },
            StorageEntry {
                key: "files/ab/cd/x".into(),
                size: 5
            },
            StorageEntry {
                key: "imports/i1/source".into(),
                size: 1
            },
        ]
    );
    // 列表里看得到，不挂 Base
    let listed = jobs::list_system(&pools.meta, 10).await.unwrap();
    assert!(listed.iter().any(|j| j.id == id && j.base_id.is_none()));
    assert!(
        jobs::system_in_progress(&pools.meta)
            .await
            .unwrap()
            .is_none()
    );
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

#[tokio::test]
async fn migrate_stops_when_cancelled() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let src = temp_dir("cancel-src");
    let dst = temp_dir("cancel-dst");
    LocalDir::new(&src)
        .put("files/ab/cd/x", Bytes::from_static(b"hello"))
        .await
        .unwrap();
    LocalDir::new(&src)
        .put("exports/j1.csv", Bytes::from_static(b"a,b"))
        .await
        .unwrap();

    let id = queued(
        &pools,
        actor,
        JobKind::StorageMigrate,
        json!({ "from": "local" }),
    )
    .await;
    // 开跑之前就被取消：一个都不拷，状态保持 cancelled，结果补上
    assert!(jobs::cancel(&pools.meta, id).await.unwrap().is_some());
    mt_worker::storage_jobs::migrate(
        &pools,
        Arc::new(LocalDir::new(&src)),
        Arc::new(LocalDir::new(&dst)),
        id,
        StorageBackend::Local,
    )
    .await
    .unwrap();
    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Cancelled, "{job:?}");
    assert_eq!(job.detail["migrated"], 0, "{job:?}");
    assert_eq!(job.detail["total"], 2, "{job:?}");
    assert_eq!(LocalDir::new(&dst).list().await.unwrap(), vec![]);
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

#[tokio::test]
async fn cleanup_deletes_everything_and_run_refuses_the_active_backend() {
    let _lock = serial_lock().lock().await;
    let Some((pools, actor)) = rig().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let dir = temp_dir("cleanup");
    let storage = LocalDir::new(&dir);
    storage
        .put("files/ab/cd/x", Bytes::from_static(b"hello"))
        .await
        .unwrap();
    storage
        .put("exports/j1.csv", Bytes::from_static(b"a,b"))
        .await
        .unwrap();
    // 大写字母过不了 check_key，当不存在
    std::fs::write(dir.join("Notes.txt"), "键不合法的当不存在").unwrap();

    // 清理的是当前生效的后端 → 任务失败，文件一个不动
    let id = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({ "backend": "local" }),
    )
    .await;
    mt_worker::storage_jobs::run(&pools, &Settings::default(), id, JobKind::StorageCleanup)
        .await
        .unwrap();
    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    assert!(
        job.error.as_deref().unwrap().contains("当前生效"),
        "{job:?}"
    );
    assert_eq!(storage.list().await.unwrap().len(), 2);

    // 排队时确认 A，执行时 worker 的本地配置已换成 B，必须在列举或删除任何对象前停止。
    let version = mt_db::settings::get(&pools.meta)
        .await
        .unwrap()
        .map_or(0, |r| r.version);
    let mut settings = Settings::default();
    settings.storage.backend = StorageBackend::S3;
    settings.storage.local_dir = dir.to_string_lossy().into_owned();
    let id = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({"backend":"local","target":settings.storage.job_target(), "settingsVersion": version}),
    )
    .await;
    let other = temp_dir("unchanged");
    let second = LocalDir::new(&other);
    second
        .put("files/b", Bytes::from_static(b"keep"))
        .await
        .unwrap();
    settings.storage.local_dir = other.to_string_lossy().into_owned();
    mt_worker::storage_jobs::run(&pools, &settings, id, JobKind::StorageCleanup)
        .await
        .unwrap();
    assert_eq!(
        jobs::get_job(&pools.meta, id).await.unwrap().status,
        JobStatus::Failed
    );
    assert_eq!(second.list().await.unwrap().len(), 1);
    assert_eq!(storage.list().await.unwrap().len(), 2);
    let id = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({"backend":"local","target":settings.storage.job_target(), "settingsVersion": version}),
    )
    .await;
    mt_worker::storage_jobs::run(&pools, &settings, id, JobKind::StorageCleanup)
        .await
        .unwrap();
    assert!(second.list().await.unwrap().is_empty());
    assert_eq!(storage.list().await.unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(other);

    // 清理另一个后端：直接给它实例 → 全删，键不合法的不算
    let id = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({ "backend": "s3" }),
    )
    .await;
    mt_worker::storage_jobs::cleanup(
        &pools,
        Arc::new(LocalDir::new(&dir)),
        id,
        StorageBackend::S3,
    )
    .await
    .unwrap();
    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Done, "{job:?}");
    assert_eq!(job.detail["deleted"], 2, "{job:?}");
    assert_eq!(job.detail["bytes"], 8, "{job:?}");
    assert_eq!(job.detail["failed"], 0, "{job:?}");
    assert_eq!(job.detail["backend"], "s3", "{job:?}");
    assert_eq!(storage.list().await.unwrap(), vec![]);
    assert!(dir.join("Notes.txt").exists());

    // 升级前已经排队、没有目标快照的旧任务不得触及存储。
    let old = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({"backend":"s3"}),
    )
    .await;
    mt_worker::storage_jobs::run(&pools, &Settings::default(), old, JobKind::StorageCleanup)
        .await
        .unwrap();
    let rejected = jobs::get_job(&pools.meta, old).await.unwrap();
    assert_eq!(rejected.status, JobStatus::Failed);
    assert!(rejected.error.as_deref().unwrap().contains("确认信息"));

    // 走 run：另一个后端建不出实例（默认设置没填 S3）→ failed，原因在 error 里
    let id = queued(
        &pools,
        actor,
        JobKind::StorageCleanup,
        json!({ "backend": "s3", "target": Settings::default().storage.job_target(), "settingsVersion": version }),
    )
    .await;
    mt_worker::storage_jobs::run(&pools, &Settings::default(), id, JobKind::StorageCleanup)
        .await
        .unwrap();
    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    assert!(job.error.as_deref().unwrap().contains("bucket"), "{job:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
