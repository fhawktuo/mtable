//! 只跑需要验证的循环，不启动外发服务，也不需要真实浏览器。
use super::*;
use mt_core::export::JobStatus;
use mt_db::{bases, dashboards, records, reports};
use serde_json::json;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

// 积压和 SMTP 用例都从全库认领到期订阅，不能抢走对方的日报。
pub(super) static REPORT_QUEUE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn setup() -> Option<(Arc<Pools>, mt_db::Actor, Uuid)> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    assert!(
        url.rsplit('/')
            .next()?
            .split('?')
            .next()?
            .ends_with("_test")
    );
    let cfg = mt_db::DbConfig::new(url, 4, 4, 2, 1).unwrap();
    let pools = Arc::new(Pools::connect(&cfg).await.unwrap());
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        serde_json::from_value(json!({"name":format!("运行循环 {}",Uuid::now_v7())})).unwrap(),
    )
    .await
    .unwrap();
    Some((pools, actor, base.id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_observes_renewals_and_reaps_after_a_fast_restart() {
    let Some((pools, actor, base)) = setup().await else {
        return;
    };
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO mt_meta.job(id,kind,base_id,status,file_name,requested_by,created_at,started_at)
        VALUES($1,'import',$2,'running','lease.csv',$3,now(),now())")
        .bind(id).bind(base).bind(actor.user_id).execute(&pools.meta).await.unwrap();

    let worker = pools.clone();
    let (release, blocked) = std::sync::mpsc::channel();
    let active = tokio::spawn(async move {
        jobs::with_heartbeat(&worker.meta, id, async move {
            // 模拟耗时同步计算，工作 future 在两次续约期间一次都不返回 Pending。
            // 若心跳和工作只用同一个 select!，即使运行时有空线程也无法续约。
            tokio::task::block_in_place(|| {
                blocked.recv_timeout(Duration::from_secs(25)).unwrap();
            });
            std::future::pending::<Result<(), AppError>>().await
        })
        .await
    });
    // 等两次真实续约，保证不是只在领取时打一次时间戳。
    timeout(Duration::from_secs(20), async {
        let mut initial = None;
        loop {
            let stamp: Option<DateTime<Utc>> =
                sqlx::query_scalar("SELECT heartbeat_at FROM mt_meta.job WHERE id=$1")
                    .bind(id)
                    .fetch_one(&pools.meta)
                    .await
                    .unwrap();
            if let Some(time) = stamp {
                if initial.is_some_and(|value| time > value) {
                    break;
                }
                initial = Some(time);
            }
            sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .expect("未持续续约");

    sqlx::query("UPDATE mt_meta.job SET started_at=now()-interval '1 hour' WHERE id=$1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
    jobs::fail_stale_running(&pools.meta, "超时").await.unwrap();
    assert_eq!(
        jobs::status(&pools.meta, id).await.unwrap(),
        Some(JobStatus::Running)
    );
    release.send(()).unwrap();
    active.abort();
    assert!(active.await.unwrap_err().is_cancelled());

    // 原执行者消失后立即重启，此时租约还没过期。后续轮询必须继续回收它。
    let (tx, rx) = watch::channel(false);
    let recovery = tokio::spawn(recovery_loop(pools.clone(), rx, Duration::from_millis(100)));
    sleep(Duration::from_millis(200)).await;
    assert_eq!(
        jobs::status(&pools.meta, id).await.unwrap(),
        Some(JobStatus::Running)
    );
    sqlx::query("UPDATE mt_meta.job SET heartbeat_at=now()-interval '61 seconds' WHERE id=$1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while jobs::status(&pools.meta, id).await.unwrap() == Some(JobStatus::Running) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tx.send(true).unwrap();
    recovery.await.unwrap();
    let job = jobs::get_job(&pools.meta, id).await.unwrap();
    assert_eq!(job.status, JobStatus::Failed);
    assert!(job.error.unwrap().contains("核对"));
    assert!(job.finished_at.is_some());
}

#[tokio::test]
async fn expired_source_only_releases_uncommitted_imports() {
    let Some((pools, actor, base)) = setup().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let storage = mt_storage::LocalDir::new(dir.path());
    let upload = || async {
        imports::upload(
            &pools,
            &storage,
            imports::Upload {
                file_name: "lease.csv",
                delimiter: Some(";"),
                bytes: b"name;value\na;1",
                base_id: base,
                requested_by: actor.user_id,
            },
            &mt_core::import::ImportLimits::default(),
        )
        .await
    };
    let job = upload().await.unwrap();
    for (status, removable) in [("queued", false), ("running", false), ("analyzed", true)] {
        sqlx::query(
            "UPDATE mt_meta.job SET status=$2, expires_at=now()-interval '1 hour',
             started_at=CASE WHEN $2='running' THEN now() END WHERE id=$1",
        )
        .bind(job.id)
        .bind(status)
        .execute(&pools.meta)
        .await
        .unwrap();
        let expired = jobs::expired_files(&pools.meta, Utc::now()).await.unwrap();
        assert_eq!(expired.iter().any(|f| f.id == job.id), removable);
        let result = upload().await;
        if removable {
            assert_ne!(result.unwrap().id, job.id);
        } else {
            assert_eq!(result.unwrap_err().code, mt_core::ErrorCode::JobInProgress);
        }
    }
}

#[tokio::test]
async fn drain_uses_new_batch_size_without_worker_restart() {
    let Some((pools, actor, base)) = setup().await else {
        return;
    };
    let table = tables::create(
        &pools.meta,
        &pools.ddl,
        base,
        actor.user_id,
        serde_json::from_value(json!({"name":"动态批量"})).unwrap(),
    )
    .await
    .unwrap();
    let schema = tables::load_schema(&pools.meta, table.id).await.unwrap();
    // 全量运行时，前面的导入等用例会留有全库积压。先按正常批量处理完，
    // 避免它们占用本用例的观察窗口，或让首批两条碰巧跨越批次边界。
    while history::drain_once(&pools.meta, 500, Tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    let settings = SettingsHandle::default();
    let directory = tempfile::tempdir().unwrap();
    let storage = StorageHandle::new(Arc::new(mt_storage::LocalDir::new(directory.path())));
    let (tx, rx) = watch::channel(false);
    let background = pools.clone();
    let current = settings.clone();
    let task = tokio::spawn(async move { drain_loop(&background, &current, &storage, rx).await });
    // 首轮按原配置运行，两批写入均为单事务并一次性出现在捕获缓冲中。
    for (n, total) in [(2, 2), (5, 7)] {
        if n == 5 {
            settings.update(|cfg| cfg.automation.drain_batch = 1);
            sleep(Duration::from_millis(250)).await;
        }
        let inserts = (0..n)
            .map(|i| json!({"data":{(table.primary_field_id.to_string()):format!("row-{n}-{i}")}}))
            .collect::<Vec<_>>();
        records::bulk(
            &pools.data,
            &schema,
            actor,
            serde_json::from_value(json!({"inserts":inserts})).unwrap(),
        )
        .await
        .unwrap();
        timeout(Duration::from_secs(10), async {
            loop {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM mt_meta.change_event WHERE table_id=$1",
                )
                .bind(table.id)
                .fetch_one(&pools.meta)
                .await
                .unwrap();
                if count >= total {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
    tx.send(true).unwrap();
    task.await.unwrap();
    let sizes: Vec<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.change_event
         WHERE table_id=$1 GROUP BY xmin::text ORDER BY count(*)",
    )
    .bind(table.id)
    .fetch_all(&pools.meta)
    .await
    .unwrap();
    assert_eq!(sizes, [1, 1, 1, 1, 1, 2]);
}

#[tokio::test]
async fn report_backlog_drains_before_the_idle_wait() {
    let _guard = REPORT_QUEUE.lock().await;
    let Some((pools, actor, base)) = setup().await else {
        return;
    };
    let mut dashboards = Vec::new();
    for n in 0..3 {
        let dash = dashboards::create(
            &pools.meta,
            base,
            actor.user_id,
            serde_json::from_value(json!({"name":format!("积压 {n}")})).unwrap(),
        )
        .await
        .unwrap();
        dashboards.push(dash.id);
        reports::save(
            &pools.meta,
            dash.id,
            actor.user_id,
            Tz::UTC,
            chrono::NaiveTime::MIN,
            vec![],
            (false, false),
        )
        .await
        .unwrap();
        // 缓存正文与 PDF，只测试出队和完成，避免依赖 Chromium 或开启邮件。
        sqlx::query("INSERT INTO mt_meta.daily_issue(dashboard_id,user_id,day,lease_until,content,pdf)
            VALUES($1,$2,(now() AT TIME ZONE 'UTC')::date,now()-interval '1 second','{}'::jsonb,'cached'::bytea)")
            .bind(dash.id).bind(actor.user_id).execute(&pools.meta).await.unwrap();
    }
    let (tx, rx) = watch::channel(false);
    let task = tokio::spawn(report_loop(
        pools.clone(),
        Arc::new(SettingsHandle::default()),
        rx,
    ));
    timeout(Duration::from_secs(10), async {
        loop {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM mt_meta.daily_issue
                WHERE dashboard_id=ANY($1) AND status='done' AND attempts=2",
            )
            .bind(&dashboards)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
            if count == 3 {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("积压时不应每份等待 15 秒");
    tx.send(true).unwrap();
    task.await.unwrap();
    for id in dashboards {
        reports::pause(&pools.meta, id, actor.user_id)
            .await
            .unwrap();
    }
}
