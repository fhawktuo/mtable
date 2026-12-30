//! 跑真 PostgreSQL（技术方案 D16：存储层的集成测试不 mock）。
//! 设了 TEST_DATABASE_URL 才跑；没设则跳过并打印原因。

use mt_core::ErrorCode;
use mt_db::{DbConfig, Pools, migrate};

fn cfg(meta: u32, data: u32, ddl: u32, instances: u32) -> Option<DbConfig> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    Some(DbConfig::new(url, meta, data, ddl, instances).expect("valid cfg"))
}

#[tokio::test]
async fn connect_checks_version_and_applies_per_pool_timeouts() {
    let Some(cfg) = cfg(3, 3, 1, 1) else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let pools = Pools::connect(&cfg).await.expect("connect");
    assert!(pools.server_version_num >= 160000, "PG >= 16");
    // 每个池的 statement_timeout 必须是各自的值：meta 5s / data 20s / ddl 不设限。
    for (pool, expect) in [(&pools.meta, "5s"), (&pools.data, "20s"), (&pools.ddl, "0")] {
        let v: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(v, expect);
    }
}

#[tokio::test]
async fn migrate_is_idempotent_and_instance_is_singleton() {
    let Some(cfg) = cfg(3, 3, 1, 1) else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let pools = Pools::connect(&cfg).await.expect("connect");
    migrate::run(&pools.ddl).await.expect("first migrate");
    migrate::run(&pools.ddl)
        .await
        .expect("second migrate is a no-op");
    let a = migrate::ensure_instance(&pools.meta, "0.1.0-test")
        .await
        .unwrap();
    let b = migrate::ensure_instance(&pools.meta, "0.1.0-test")
        .await
        .unwrap();
    assert_eq!(a, b, "instance 是单行表，第二次不得再插");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mt_meta.instance")
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn connection_budget_exceeded_is_refused() {
    let Some(cfg) = cfg(90, 90, 10, 1) else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let err = Pools::connect(&cfg).await.expect_err("must refuse");
    assert_eq!(err.code, ErrorCode::ConfigInvalid);
    assert!(err.message.contains("连接数预算不足"), "{}", err.message);
}

#[test]
fn bad_url_or_zero_pool_is_config_invalid() {
    assert!(DbConfig::new("not-a-url".into(), 6, 20, 2, 1).is_err());
    assert!(DbConfig::new("postgres://u@h/db".into(), 0, 20, 2, 1).is_err());
    assert!(DbConfig::new("postgres://u@h/db".into(), 6, 20, 2, 0).is_err());
    let c = DbConfig::new("postgres://u@h/db".into(), 6, 20, 2, 2).unwrap();
    assert_eq!(c.needed_connections(), 60, "(6+20+2+2) × 2 实例");
}
