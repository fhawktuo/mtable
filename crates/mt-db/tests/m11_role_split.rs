//! 角色拆分（方案 D9、§8）：应用角色改不了审计表、关不掉触发器；没登记 release 删不掉日志。

mod common;

use uuid::Uuid;

fn is_refused(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("42501"))
}

#[tokio::test]
async fn app_role_cannot_rewrite_audit_tables_or_disable_triggers() {
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let role = "mt_app_test";
    let pw = "mt_app_test_password";
    mt_db::role_split::bootstrap(&pools.ddl, role, pw)
        .await
        .unwrap();
    let cfg = mt_db::DbConfig::new(common::test_db_url().unwrap(), 2, 2, 1, 1)
        .unwrap()
        .with_role_split(Some((role.to_string(), pw.to_string())))
        .unwrap();
    let app = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(cfg.app_pg_options().unwrap())
        .await
        .unwrap();
    let who: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(who, role);

    // 可以：读链、写日志（入链靠 SECURITY DEFINER 函数）
    sqlx::query("SELECT count(*) FROM mt_meta.audit_chain")
        .fetch_one(&app)
        .await
        .unwrap();
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO mt_meta.audit_log (id, actor_kind, action, target_type, target_name) VALUES ($1, 'system', 'update', 'setting', 'role_split_test')")
        .bind(id)
        .execute(&app)
        .await
        .unwrap();
    let chained: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.audit_chain WHERE chain = 'audit_log' AND row_id = $1",
    )
    .bind(id)
    .fetch_one(&app)
    .await
    .unwrap();
    assert_eq!(chained, 1, "应用角色插的日志照样入链");
    // 锚点仍可通过受控函数写入和标记。
    let heads = mt_db::audit::heads(&pools.meta).await.unwrap();
    let anchor = mt_db::audit::insert_anchor(&app, &heads).await.unwrap();
    mt_db::audit::mark_published(&app, anchor.seq, "test")
        .await
        .unwrap();

    // 不可以：改链、删锚点、删链头、删未 release 的日志、关触发器
    let id_again = id;
    let attempts: Vec<(&str, Option<Uuid>)> = vec![
        (
            "INSERT INTO mt_meta.audit_chain SELECT * FROM mt_meta.audit_chain WHERE false",
            None,
        ),
        (
            "INSERT INTO mt_meta.audit_chain_head SELECT * FROM mt_meta.audit_chain_head WHERE false",
            None,
        ),
        (
            "INSERT INTO mt_meta.audit_anchor SELECT * FROM mt_meta.audit_anchor WHERE false",
            None,
        ),
        (
            "INSERT INTO mt_meta.audit_archive SELECT * FROM mt_meta.audit_archive WHERE false",
            None,
        ),
        (
            "UPDATE mt_meta.audit_chain SET row_hash = row_hash WHERE false",
            None,
        ),
        ("UPDATE mt_meta.audit_chain_head SET seq = seq", None),
        ("DELETE FROM mt_meta.audit_anchor WHERE false", None),
        ("DELETE FROM mt_meta.audit_archive WHERE false", None),
        (
            "UPDATE mt_meta.audit_log SET action = action WHERE false",
            None,
        ),
        (
            "UPDATE mt_meta.record_revision SET op = op WHERE false",
            None,
        ),
        (
            "DELETE FROM mt_meta.audit_log WHERE id = $1",
            Some(id_again),
        ),
        (
            "ALTER TABLE mt_meta.audit_log DISABLE TRIGGER audit_log_no_delete",
            None,
        ),
    ];
    for (sql, bind) in attempts {
        let r = match bind {
            Some(b) => sqlx::query(sql).bind(b).execute(&app).await,
            None => sqlx::query(sql).execute(&app).await,
        };
        assert!(is_refused(&r.unwrap_err()), "要被拒：{sql}");
    }

    // release 之后删得掉（worker 的保留期清理走的就是这条路）
    sqlx::query("SELECT mt_meta.audit_chain_release_rows('audit_log', ARRAY[$1]::uuid[])")
        .bind(id)
        .fetch_one(&app)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.audit_log WHERE id = $1")
        .bind(id)
        .execute(&app)
        .await
        .unwrap();
}
