//! 审计链（方案 docs/审计日志与防篡改方案.md §4、迁移 0028）：入链、校验、断点、只许追加。
//!
//! 这些用例会真的去改日志行、删链行来制造断点，完事都恢复原状——别的测试二进制还在同一个库里跑。
//! 保留期清理（m3_history 的 prune 用例）删掉的旧历史在本用例里按「保留期截止 = 现在」算成 PURGED，不算断点。

mod common;

use chrono::Utc;
use mt_core::audit::{AuditStatus, Reason};
use mt_db::{
    PgPool,
    audit::{self, Chain, Cutoffs},
};
use serde_json::json;
use uuid::Uuid;

/// 四个用例共用同一个库：有人正在制造断点时，别人的「整体 ok」断言不能同时跑。
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn now_cutoffs() -> Cutoffs {
    let now = Utc::now();
    Cutoffs {
        record_revision: Some(now),
        mcp_call: Some(now),
        llm_call: Some(now),
    }
}

async fn insert_mcp_call(pool: &PgPool, id: Uuid) {
    sqlx::query("INSERT INTO mt_meta.mcp_call (id, key_id, base_id, user_id, tool, status, ms, result_bytes) VALUES ($1, $2, $2, $2, 'audit_test', 'success', 1, 1)")
        .bind(id)
        .bind(Uuid::now_v7())
        .execute(pool)
        .await
        .unwrap();
}

/// 违反「只许追加」时的 SQLSTATE（insufficient_privilege）。
fn is_refused(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("42501"))
}

fn chain_of(status: &AuditStatus, name: &str) -> mt_core::audit::ChainStatus {
    status
        .chain(name)
        .cloned()
        .unwrap_or_else(|| panic!("要有 {name} 这条链"))
}

async fn full(pools: &mt_db::Pools, cutoffs: &Cutoffs) -> AuditStatus {
    audit::verify_all(&pools.ddl, &AuditStatus::empty(), true, cutoffs)
        .await
        .unwrap()
}

#[tokio::test]
async fn incremental_head_mismatch_is_recomputed_and_clears_after_repair() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _)) = common::pools().await else {
        return;
    };
    insert_mcp_call(&pools.meta, Uuid::now_v7()).await;
    let cutoffs = now_cutoffs();
    let initial = full(&pools, &cutoffs).await;
    let original: Vec<u8> =
        sqlx::query_scalar("SELECT hash FROM mt_meta.audit_chain_head WHERE chain = 'mcp_call'")
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain_head DISABLE TRIGGER audit_chain_head_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE mt_meta.audit_chain_head SET hash = '\\x01'::bytea WHERE chain = 'mcp_call'",
    )
    .execute(&pools.meta)
    .await
    .unwrap();
    let first = audit::verify_all(&pools.ddl, &initial, false, &cutoffs)
        .await
        .unwrap();
    let second = audit::verify_all(&pools.ddl, &first, false, &cutoffs)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.audit_chain_head SET hash = $1 WHERE chain = 'mcp_call'")
        .bind(original)
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain_head ENABLE TRIGGER audit_chain_head_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    let repaired = audit::verify_all(&pools.ddl, &second, false, &cutoffs)
        .await
        .unwrap();
    assert_eq!(chain_of(&first, "mcp_call").broken_total, 1);
    assert_eq!(chain_of(&second, "mcp_call").broken_total, 1);
    assert!(repaired.ok, "{repaired:#?}");
}

#[tokio::test]
async fn archive_committed_after_an_anchor_is_included_in_the_next_one() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _)) = common::pools().await else {
        return;
    };
    let mut tx = pools.meta.begin().await.unwrap();
    let id: Uuid = sqlx::query_scalar(
        "SELECT (mt_meta.audit_archive_record('mcp_call', current_date, $1, $2, 1, 1, 1, 1)).id",
    )
    .bind(format!("test/{}", Uuid::now_v7()))
    .bind(vec![1u8; 32])
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let heads = audit::heads(&pools.meta).await.unwrap();
    let before_commit = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    tx.commit().await.unwrap();
    let after_commit = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    let next = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    let contains = |a: &audit::Anchor| {
        a.archives
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == json!(id))
    };
    assert!(!contains(&before_commit));
    assert!(contains(&after_commit));
    assert!(!contains(&next));
}

#[tokio::test]
async fn anchor_tampering_is_reported_and_full_verification_clears_it() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _)) = common::pools().await else {
        return;
    };
    let heads = audit::heads(&pools.meta).await.unwrap();
    let anchor = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_anchor DISABLE TRIGGER audit_anchor_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.audit_anchor SET heads = jsonb_set(heads, '{mcp_call,head}', '\"bad\"') WHERE seq = $1")
        .bind(anchor.seq).execute(&pools.meta).await.unwrap();
    let damaged = full(&pools, &now_cutoffs()).await;
    sqlx::query("UPDATE mt_meta.audit_anchor SET heads = $1 WHERE seq = $2")
        .bind(heads)
        .bind(anchor.seq)
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_anchor ENABLE TRIGGER audit_anchor_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    let check = damaged.anchor_verification.unwrap();
    assert!(!damaged.ok);
    assert!(check.broken.contains(&anchor.seq), "{check:?}");
    assert!(
        check.head_mismatches.contains(&"mcp_call".to_owned()),
        "{check:?}"
    );
    assert!(full(&pools, &now_cutoffs()).await.ok);
}

#[tokio::test]
async fn legacy_anchor_hashes_still_verify() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _)) = common::pools().await else {
        return;
    };
    let heads = audit::heads(&pools.meta).await.unwrap();
    audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    let anchor = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_anchor DISABLE TRIGGER audit_anchor_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query(
        r#"UPDATE mt_meta.audit_anchor SET hash = sha256(convert_to(
        encode(prev_hash, 'hex') || '|' || heads::text || '|' ||
        to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'UTF8'))
        WHERE seq = $1"#,
    )
    .bind(anchor.seq)
    .execute(&pools.meta)
    .await
    .unwrap();
    let result = full(&pools, &now_cutoffs()).await;
    let legacy_archives = json!([{"id": Uuid::now_v7()}]);
    sqlx::query(r#"UPDATE mt_meta.audit_anchor SET archives = $2, hash = sha256(convert_to(
        encode(prev_hash, 'hex') || '|' || heads::text || '|' ||
        to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"Z') || '|' || $2::jsonb::text,
        'UTF8')) WHERE seq = $1"#)
        .bind(anchor.seq).bind(legacy_archives).execute(&pools.meta).await.unwrap();
    let legacy = full(&pools, &now_cutoffs()).await;
    sqlx::query("UPDATE mt_meta.audit_anchor SET archives = $2 WHERE seq = $1")
        .bind(anchor.seq)
        .bind(anchor.archives.clone())
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.audit_anchor SET hash = $1 WHERE seq = $2")
        .bind(audit::unhex(&anchor.hash))
        .bind(anchor.seq)
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_anchor ENABLE TRIGGER audit_anchor_guard")
        .execute(&pools.meta)
        .await
        .unwrap();
    assert!(result.ok, "{result:#?}");
    assert!(legacy.ok, "{legacy:#?}");
}

#[tokio::test]
async fn inserts_are_chained_and_full_verify_passes() {
    let _serial = SERIAL.lock().await;
    let Some((pools, actor)) = common::pools().await else {
        return;
    };
    insert_mcp_call(&pools.meta, Uuid::now_v7()).await;
    // record_revision 的触发器延迟到提交：表头和明细要在同一个事务里
    let mut tx = pools.meta.begin().await.unwrap();
    let rev = Uuid::now_v7();
    sqlx::query("INSERT INTO mt_meta.record_revision (id, table_id, record_id, op, version, actor_id, actor_kind, occurred_at) VALUES ($1, $2, $2, 'update', 1, $3, 'user', now())")
        .bind(rev).bind(Uuid::now_v7()).bind(actor.user_id)
        .execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO mt_meta.record_revision_field (revision_id, field_id, field_name, field_type, position, before, after) VALUES ($1, $2, 'f', 'text', 0, '1'::jsonb, '2'::jsonb)")
        .bind(rev).bind(Uuid::now_v7())
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let (seq, hash): (i64, Vec<u8>) = sqlx::query_as(
        "SELECT seq, hash FROM mt_meta.audit_chain_head WHERE chain = 'record_revision'",
    )
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert!(seq >= 1 && hash != vec![0u8], "链头要前进");
    // 明细进哈希：row_hash = 规范化 JSON 的 sha256
    let (row_hash, recomputed): (Vec<u8>, Vec<u8>) = sqlx::query_as("SELECT c.row_hash, sha256(convert_to(mt_meta.audit_canonical_record_revision_v1(r)::text, 'UTF8')) FROM mt_meta.audit_chain c JOIN mt_meta.record_revision r ON r.id = c.row_id WHERE c.chain = 'record_revision' AND c.row_id = $1 AND c.kind = 'row'")
        .bind(rev).fetch_one(&pools.meta).await.unwrap();
    assert_eq!(row_hash, recomputed);

    let cutoffs = now_cutoffs();
    let status = full(&pools, &cutoffs).await;
    assert!(status.ok, "{status:#?}");
    assert!(status.full);
    assert_eq!(status.chains.len(), Chain::ALL.len());
    for c in &status.chains {
        assert_eq!(c.broken_total, 0, "{c:?}");
        assert_eq!(c.unlinked, 0, "{c:?}");
        assert_eq!(c.seq, c.verified_seq, "{c:?}");
    }
    assert!(chain_of(&status, "mcp_call").ok >= 1);
    assert!(chain_of(&status, "record_revision").ok >= 1);
}

#[tokio::test]
async fn tampering_shows_up_as_broken_and_guards_block_direct_writes() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let a = Uuid::now_v7();
    insert_mcp_call(&pools.meta, a).await;
    insert_mcp_call(&pools.meta, Uuid::now_v7()).await;
    let meta = &pools.meta;

    // 1. 直接改日志行、动链行、动链头、清表：全部拒绝
    for sql in [
        "UPDATE mt_meta.mcp_call SET ms = ms + 1 WHERE id = $1",
        "UPDATE mt_meta.audit_chain SET hash = '\\x00'::bytea WHERE chain = 'mcp_call' AND row_id = $1",
        "DELETE FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND row_id = $1",
        "UPDATE mt_meta.audit_chain_head SET seq = 0 WHERE chain = 'mcp_call'",
        "DELETE FROM mt_meta.audit_chain_head WHERE chain = 'mcp_call'",
        "INSERT INTO mt_meta.audit_chain VALUES ('mcp_call', 999, $1, 'row', 1, NULL, '\\x00', '\\x00', now())",
        "TRUNCATE mt_meta.llm_call",
    ] {
        let e = sqlx::query(sql).bind(a).execute(meta).await.unwrap_err();
        assert!(is_refused(&e), "{sql}: {e}");
    }

    // 2. 有写权限的人关掉触发器改了日志行 → ROW_CHANGED；改回去就恢复
    sqlx::query("ALTER TABLE mt_meta.mcp_call DISABLE TRIGGER mcp_call_no_update")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.mcp_call SET ms = ms + 1 WHERE id = $1")
        .bind(a)
        .execute(meta)
        .await
        .unwrap();
    let cutoffs = now_cutoffs();
    let status = full(&pools, &cutoffs).await;
    assert!(!status.ok);
    let broken = chain_of(&status, "mcp_call").broken;
    assert!(
        broken
            .iter()
            .any(|x| x.row_id == Some(a) && x.reason == Reason::RowChanged),
        "{broken:?}"
    );
    sqlx::query("UPDATE mt_meta.mcp_call SET ms = ms - 1 WHERE id = $1")
        .bind(a)
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.mcp_call ENABLE TRIGGER mcp_call_no_update")
        .execute(meta)
        .await
        .unwrap();
    let status = full(&pools, &cutoffs).await;
    assert!(status.ok, "{status:#?}");

    // 3. 删掉一条链行 → 它后面那条 CHAIN_GAP；日志行还在 → 游离 1
    let row: (i64, Vec<u8>, Vec<u8>, Vec<u8>, i16, chrono::DateTime<Utc>) = sqlx::query_as("SELECT seq, row_hash, prev_hash, hash, algo, created_at FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND row_id = $1 AND kind = 'row'")
        .bind(a).fetch_one(meta).await.unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain DISABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query(
        "DELETE FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND row_id = $1 AND kind = 'row'",
    )
    .bind(a)
    .execute(meta)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain ENABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    let status = full(&pools, &cutoffs).await;
    let c = chain_of(&status, "mcp_call");
    assert!(
        c.broken.iter().any(|x| x.reason == Reason::ChainGap),
        "{c:?}"
    );
    assert_eq!(c.unlinked, 1, "{c:?}");
    // 恢复：把链行原样放回去
    sqlx::query("ALTER TABLE mt_meta.audit_chain DISABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("INSERT INTO mt_meta.audit_chain (chain, seq, row_id, kind, algo, row_hash, prev_hash, hash, created_at) VALUES ('mcp_call', $1, $2, 'row', $3, $4, $5, $6, $7)")
        .bind(row.0).bind(a).bind(row.4).bind(&row.1).bind(&row.2).bind(&row.3).bind(row.5)
        .execute(meta).await.unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain ENABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    let status = full(&pools, &cutoffs).await;
    assert!(status.ok, "{status:#?}");
}

#[tokio::test]
async fn release_marks_rows_released_instead_of_missing() {
    let _serial = SERIAL.lock().await;
    let Some((pools, actor)) = common::pools().await else {
        return;
    };
    let rev = Uuid::now_v7();
    sqlx::query("INSERT INTO mt_meta.record_revision (id, table_id, record_id, op, version, actor_id, actor_kind, occurred_at) VALUES ($1, $2, $2, 'delete', 1, $3, 'user', now())")
        .bind(rev).bind(Uuid::now_v7()).bind(actor.user_id)
        .execute(&pools.meta).await.unwrap();
    let mut tx = pools.meta.begin().await.unwrap();
    audit::release_rows(&mut *tx, Chain::RecordRevision.name(), &[rev])
        .await
        .unwrap();
    // 幂等：同一个 id 再释放一次不会多出一条
    audit::release_rows(&mut *tx, Chain::RecordRevision.name(), &[rev])
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.record_revision WHERE id = $1")
        .bind(rev)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM mt_meta.audit_chain WHERE chain = 'record_revision' AND row_id = $1 AND kind = 'release'")
        .bind(rev).fetch_one(&pools.meta).await.unwrap();
    assert_eq!(n, 1);
    // 不给 record_revision 保留期：行没了且不是 release 才算断点
    let now = Utc::now();
    let status = audit::verify_all(
        &pools.ddl,
        &AuditStatus::empty(),
        true,
        &Cutoffs {
            record_revision: None,
            mcp_call: Some(now),
            llm_call: Some(now),
        },
    )
    .await
    .unwrap();
    let c = chain_of(&status, "record_revision");
    assert!(c.released >= 1, "{c:?}");
    assert!(!c.broken.iter().any(|x| x.row_id == Some(rev)), "{c:?}");
}

#[tokio::test]
async fn incremental_verify_continues_from_last_verified_seq() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let cutoffs = now_cutoffs();
    let meta = &pools.meta;
    let first = full(&pools, &cutoffs).await;
    let c = chain_of(&first, "mcp_call");
    assert!(first.ok, "{first:#?}");
    insert_mcp_call(meta, Uuid::now_v7()).await;
    insert_mcp_call(meta, Uuid::now_v7()).await;
    let second = audit::verify_all(&pools.ddl, &first, false, &cutoffs)
        .await
        .unwrap();
    assert!(!second.full);
    assert!(second.ok, "{second:#?}");
    let d = chain_of(&second, "mcp_call");
    assert!(d.verified_seq >= c.verified_seq + 2, "{c:?} → {d:?}");
    assert!(d.ok >= c.ok + 2);
    assert_eq!(d.seq, d.verified_seq);

    // 链尾被删（关掉触发器）且链头回拨：比已校验过的还短 → 链头不一致
    let last: (i64, Uuid, Vec<u8>, Vec<u8>, Vec<u8>, chrono::DateTime<Utc>) = sqlx::query_as("SELECT seq, row_id, row_hash, prev_hash, hash, created_at FROM mt_meta.audit_chain WHERE chain = 'mcp_call' ORDER BY seq DESC LIMIT 1")
        .fetch_one(meta).await.unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain DISABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain_head DISABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND seq = $1")
        .bind(last.0)
        .execute(meta)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE mt_meta.audit_chain_head SET seq = seq - 1, hash = $1 WHERE chain = 'mcp_call'",
    )
    .bind(&last.3)
    .execute(meta)
    .await
    .unwrap();
    let third = audit::verify_all(&pools.ddl, &second, false, &cutoffs)
        .await
        .unwrap();
    assert!(!third.ok, "{third:#?}");
    let e = chain_of(&third, "mcp_call");
    assert!(
        e.broken
            .iter()
            .any(|x| x.reason == Reason::ChainHeadMismatch)
            || e.unlinked > 0,
        "{e:?}"
    );
    // 恢复
    sqlx::query("INSERT INTO mt_meta.audit_chain (chain, seq, row_id, kind, algo, row_hash, prev_hash, hash, created_at) VALUES ('mcp_call', $1, $2, 'row', 1, $3, $4, $5, $6)")
        .bind(last.0).bind(last.1).bind(&last.2).bind(&last.3).bind(&last.4).bind(last.5)
        .execute(meta).await.unwrap();
    sqlx::query("UPDATE mt_meta.audit_chain_head SET seq = $1, hash = $2 WHERE chain = 'mcp_call'")
        .bind(last.0)
        .bind(&last.4)
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain ENABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.audit_chain_head ENABLE TRIGGER USER")
        .execute(meta)
        .await
        .unwrap();
    let final_ = full(&pools, &cutoffs).await;
    assert!(final_.ok, "{final_:#?}");
}

#[tokio::test]
async fn anchors_link_and_publish_marks_only_append() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    // heads：四条链都在，没入过链的 seq 为 0
    let heads = audit::heads(&pools.meta).await.unwrap();
    for chain in Chain::ALL {
        assert!(heads.get(chain.name()).is_some(), "{}", chain.name());
    }
    let before = audit::latest_anchor(&pools.meta).await.unwrap();
    let a1 = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    assert_eq!(
        a1.prev_hash,
        before
            .as_ref()
            .map(|b| b.hash.clone())
            .unwrap_or_else(|| "00".into()),
        "前身 = 上一个锚点的 hash"
    );
    let a2 = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    assert_eq!(a2.seq, a1.seq + 1);
    assert_eq!(a2.prev_hash, a1.hash, "锚点自己也是一条链");

    // 发布标记只追加、幂等
    audit::mark_published(&pools.meta, a1.seq, "objectLock")
        .await
        .unwrap();
    audit::mark_published(&pools.meta, a1.seq, "objectLock")
        .await
        .unwrap();
    let row = audit::anchors(&pools.meta, 1_000, None)
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.seq == a1.seq)
        .unwrap();
    assert_eq!(row.published.as_array().unwrap().len(), 1);
    assert!(row.published_at("objectLock").is_some());
    assert!(row.published_at("dingtalk").is_none());
    let un = audit::unpublished(&pools.meta, "objectLock", 1_000)
        .await
        .unwrap();
    assert!(un.iter().any(|a| a.seq == a2.seq));
    assert!(!un.iter().any(|a| a.seq == a1.seq));
    assert_eq!(
        audit::last_published(&pools.meta, "objectLock")
            .await
            .unwrap()
            .map(|a| a.seq),
        Some(a1.seq)
    );

    // 守卫：锚点行不改、不删，published 只能变多
    for sql in [
        format!(
            "UPDATE mt_meta.audit_anchor SET heads = '{{}}'::jsonb WHERE seq = {}",
            a1.seq
        ),
        format!(
            "UPDATE mt_meta.audit_anchor SET published = '[]'::jsonb WHERE seq = {}",
            a1.seq
        ),
        format!("DELETE FROM mt_meta.audit_anchor WHERE seq = {}", a1.seq),
    ] {
        let e = sqlx::query(&sql).execute(&pools.meta).await.unwrap_err();
        assert!(is_refused(&e), "{sql}: {e}");
    }
}

#[tokio::test]
async fn audit_log_entries_follow_the_request_context_and_chain() {
    let _serial = SERIAL.lock().await;
    let Some((pools, actor)) = common::pools().await else {
        return;
    };
    // 共享测试库：名字带唯一后缀，跑多少次都不会重名
    let tag = mt_core::new_id().simple().to_string();
    let anonymous = format!("无上下文 {tag}");
    let scoped = format!("审计上下文 {tag}");
    let new_base = |name: &str| mt_core::meta::CreateBase {
        name: name.to_string(),
        icon: None,
        color: None,
    };
    async fn count(pool: &PgPool, name: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM mt_meta.audit_log WHERE action = 'create' AND target_type = 'base' AND target_name = $1",
        )
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    // 没有上下文（测试、后台整理）：不写
    mt_db::bases::create(
        &pools.meta,
        mt_db::DEFAULT_WORKSPACE_ID,
        actor.user_id,
        new_base(&anonymous),
    )
    .await
    .unwrap();
    assert_eq!(count(&pools.meta, &anonymous).await, 0);

    // 有上下文：和业务同一个事务，身份、来源、request id 都带上
    let ctx = audit::AuditCtx {
        actor_id: Some(actor.user_id),
        actor_kind: "user",
        source: serde_json::json!({ "ip": "10.0.0.9", "userAgent": "m10", "requestId": "req-0000000000000001" }),
        request_id: Some("req-0000000000000001".to_string()),
    };
    let pools_c = pools.clone();
    let user = actor.user_id;
    let name = scoped.clone();
    let base = audit::scope(ctx.clone(), async move {
        mt_db::bases::create(
            &pools_c.meta,
            mt_db::DEFAULT_WORKSPACE_ID,
            user,
            new_base(&name),
        )
        .await
    })
    .await
    .unwrap();
    let (action, actor_id, kind, source, request_id, base_id): (
        String,
        Option<Uuid>,
        String,
        serde_json::Value,
        Option<String>,
        Option<Uuid>,
    ) = sqlx::query_as(
        "SELECT action, actor_id, actor_kind, source, request_id, base_id FROM mt_meta.audit_log WHERE target_type = 'base' AND target_id = $1",
    )
    .bind(base.id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(action, "create");
    assert_eq!(base_id, Some(base.id));
    assert_eq!(actor_id, Some(actor.user_id));
    assert_eq!(kind, "user");
    assert_eq!(source["ip"], serde_json::json!("10.0.0.9"));
    assert_eq!(
        source["requestId"],
        serde_json::json!("req-0000000000000001")
    );
    assert_eq!(request_id.as_deref(), Some("req-0000000000000001"));

    // 业务失败（重名）→ 日志也不留：同一个事务
    let pools_c = pools.clone();
    let user = actor.user_id;
    let name = scoped.clone();
    let again = audit::scope(ctx.clone(), async move {
        mt_db::bases::create(
            &pools_c.meta,
            mt_db::DEFAULT_WORKSPACE_ID,
            user,
            new_base(&name),
        )
        .await
    })
    .await;
    assert!(again.is_err());
    assert_eq!(count(&pools.meta, &scoped).await, 1, "失败的那次不该有日志");

    // 进链：row_hash 可由行重算；只许追加
    let (row_hash, recomputed): (Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT c.row_hash, sha256(convert_to(mt_meta.audit_canonical_audit_log_v1(a)::text, 'UTF8')) FROM mt_meta.audit_chain c JOIN mt_meta.audit_log a ON a.id = c.row_id WHERE c.chain = 'audit_log' AND c.row_id = (SELECT id FROM mt_meta.audit_log WHERE target_type = 'base' AND target_id = $1)",
    )
    .bind(base.id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(row_hash, recomputed);
    let refused = sqlx::query("UPDATE mt_meta.audit_log SET action = 'x' WHERE target_id = $1")
        .bind(base.id)
        .execute(&pools.meta)
        .await;
    assert!(is_refused(&refused.unwrap_err()));
    let truncated = sqlx::query("TRUNCATE mt_meta.audit_log")
        .execute(&pools.meta)
        .await;
    assert!(is_refused(&truncated.unwrap_err()));

    let status = full(&pools, &now_cutoffs()).await;
    let chain = chain_of(&status, "audit_log");
    assert!(chain.ok >= 1, "{chain:?}");
    assert_eq!(chain.unlinked, 0);

    // 列表与游标：倒序、筛选、翻页能接得上
    // 单独运行时也准备第二条创建日志。
    audit::scope(ctx, async {
        mt_db::bases::create(
            &pools.meta,
            mt_db::DEFAULT_WORKSPACE_ID,
            actor.user_id,
            new_base(&format!("分页审计 {tag}")),
        )
        .await
    })
    .await
    .unwrap();
    let filter = audit::LogFilter {
        target_type: Some("base".into()),
        action: Some("create".into()),
        ..Default::default()
    };
    let (page1, next) = audit::logs(&pools.meta, &filter, None, 1).await.unwrap();
    assert_eq!(page1.len(), 1);
    let next = next.expect("不止一条");
    let (page2, _) = audit::logs(&pools.meta, &filter, Some(&next), 50)
        .await
        .unwrap();
    assert!(page2.iter().all(|i| i.created_at <= page1[0].created_at));
    assert!(page2.iter().all(|i| i.id != page1[0].id));
    assert_eq!(
        audit::decode_cursor(&audit::encode_cursor(&next)),
        Some(next)
    );
    assert_eq!(audit::decode_cursor("nope"), None);
}

// ── P4：归档清单进锚点、日志表禁删、先归档再删、对账 ──

/// 记下来的一批：(链, 日, 链上 seq, 规范化 JSON 行)
type RecordedBatch = (String, chrono::NaiveDate, Vec<i64>, Vec<String>);

/// 假的归档目标：记下批次；`fail` 时模拟桶连不上。
struct FakeSink {
    batches: tokio::sync::Mutex<Vec<RecordedBatch>>,
    fail: bool,
}

impl audit::Archiver for FakeSink {
    fn archive(
        &self,
        batch: audit::ArchiveBatch,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<audit::ArchiveReceipt, mt_core::error::AppError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            if self.fail {
                return Err(mt_core::error::AppError::internal("桶连不上"));
            }
            self.batches.lock().await.push((
                batch.chain.to_string(),
                batch.day,
                batch.rows.iter().map(|r| r.seq).collect(),
                batch.rows.iter().map(|r| r.canonical.to_string()).collect(),
            ));
            Ok(audit::ArchiveReceipt {
                object_key: format!("x/archive/{}/{}.ndjson", batch.day, Uuid::now_v7()),
                sha256: vec![1; 32],
                bytes: 42,
            })
        })
    }
}

#[tokio::test]
async fn pruning_never_releases_a_changed_log() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _)) = common::pools().await else {
        return;
    };
    let id = Uuid::now_v7();
    insert_mcp_call(&pools.meta, id).await;
    sqlx::query("ALTER TABLE mt_meta.mcp_call DISABLE TRIGGER mcp_call_no_update")
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.mcp_call SET ms = ms + 1 WHERE id = $1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
    let sink = FakeSink {
        batches: tokio::sync::Mutex::new(Vec::new()),
        fail: false,
    };
    let mut rejected = Vec::new();
    for archiver in [None, Some(&sink as &dyn audit::Archiver)] {
        let mut tx = pools.meta.begin().await.unwrap();
        rejected.push(
            audit::prune_rows(&mut tx, Chain::McpCall, "mt_meta.mcp_call", &[id], archiver)
                .await
                .is_err(),
        );
        tx.rollback().await.unwrap();
    }
    sqlx::query("UPDATE mt_meta.mcp_call SET ms = ms - 1 WHERE id = $1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE mt_meta.mcp_call ENABLE TRIGGER mcp_call_no_update")
        .execute(&pools.meta)
        .await
        .unwrap();
    assert!(rejected.into_iter().all(|v| v));
    assert!(sink.batches.lock().await.is_empty());
    let releases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND row_id = $1 AND kind = 'release'",
    ).bind(id).fetch_one(&pools.meta).await.unwrap();
    assert_eq!(releases, 0);
}

#[tokio::test]
async fn prune_with_archiver_archives_then_releases_then_deletes() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let ids = [Uuid::now_v7(), Uuid::now_v7()];
    for id in &ids {
        insert_mcp_call(&pools.meta, *id).await;
    }
    let sink = FakeSink {
        batches: tokio::sync::Mutex::new(Vec::new()),
        fail: false,
    };
    let mut tx = pools.meta.begin().await.unwrap();
    let deleted = audit::prune_rows(
        &mut tx,
        Chain::McpCall,
        "mt_meta.mcp_call",
        &ids,
        Some(&sink),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 2);

    // 批次里的行是规范化 JSON，带链上的位置
    let batches = sink.batches.lock().await;
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].0, "mcp_call");
    assert_eq!(batches[0].2.len(), 2);
    let canon: serde_json::Value = serde_json::from_str(&batches[0].3[0]).unwrap();
    assert!(ids.contains(&canon["id"].as_str().unwrap().parse::<Uuid>().unwrap()));

    // 清单进了 audit_archive；行没了；链上是 release 不是不见了
    let manifest: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.audit_archive WHERE chain = 'mcp_call' AND object_key LIKE 'x/archive/%' AND sha256 = '\x01'::bytea OR (chain = 'mcp_call' AND object_key LIKE 'x/archive/%')",
    )
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert!(manifest >= 1, "归档清单要记一行：{manifest}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM mt_meta.mcp_call WHERE id = ANY($1)")
        .bind(ids.as_slice())
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let released: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND kind = 'release' AND row_id = ANY($1)",
    )
    .bind(ids.as_slice())
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(released, 2);
    let st = full(&pools, &now_cutoffs()).await;
    assert_eq!(chain_of(&st, "mcp_call").broken_total, 0);
}

#[tokio::test]
async fn archiver_failure_keeps_rows_and_reports_sink_unavailable() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let id = Uuid::now_v7();
    insert_mcp_call(&pools.meta, id).await;
    let sink = FakeSink {
        batches: tokio::sync::Mutex::new(Vec::new()),
        fail: true,
    };
    let mut tx = pools.meta.begin().await.unwrap();
    let err = audit::prune_rows(
        &mut tx,
        Chain::McpCall,
        "mt_meta.mcp_call",
        std::slice::from_ref(&id),
        Some(&sink),
    )
    .await
    .unwrap_err();
    tx.rollback().await.unwrap();
    assert_eq!(err.code, mt_core::error::ErrorCode::AuditSinkUnavailable);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM mt_meta.mcp_call WHERE id = $1")
        .bind(id)
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    assert_eq!(left, 1, "归档失败这一批不删");
    let released: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.audit_chain WHERE chain = 'mcp_call' AND kind = 'release' AND row_id = $1",
    )
    .bind(id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(released, 0);
    // 清理：release 后删
    sqlx::query("SELECT mt_meta.audit_chain_release_rows('mcp_call', ARRAY[$1]::uuid[])")
        .bind(id)
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.mcp_call WHERE id = $1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
}

#[tokio::test]
async fn log_rows_cannot_be_deleted_until_released() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    let id = Uuid::now_v7();
    insert_mcp_call(&pools.meta, id).await;
    let r = sqlx::query("DELETE FROM mt_meta.mcp_call WHERE id = $1")
        .bind(id)
        .execute(&pools.meta)
        .await;
    assert!(is_refused(&r.unwrap_err()), "没登记 release 就删 → 42501");
    sqlx::query("SELECT mt_meta.audit_chain_release_rows('mcp_call', ARRAY[$1]::uuid[])")
        .bind(id)
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mt_meta.mcp_call WHERE id = $1")
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
    // 清单表只许追加
    let r = sqlx::query("UPDATE mt_meta.audit_archive SET rows = rows")
        .execute(&pools.meta)
        .await;
    assert!(is_refused(&r.unwrap_err()));
}

#[tokio::test]
async fn archives_ride_the_next_anchor_and_change_its_hash() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _actor)) = common::pools().await else {
        return;
    };
    sqlx::query("SELECT mt_meta.audit_archive_record('mcp_call', '2026-01-02', $1, '\x02'::bytea, 1, 10, 0, 0)")
        .bind(format!("t/archive/{}.ndjson", Uuid::now_v7()))
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    let heads = audit::heads(&pools.meta).await.unwrap();
    let a = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    let list = a.archives.as_array().unwrap();
    assert!(
        !list.is_empty(),
        "新记的清单要挂到下一个锚点：{}",
        a.archives
    );
    let last = list.last().unwrap();
    assert_eq!(last["day"], "2026-01-02");
    assert_eq!(last["sha256"], "02");
    assert!(
        last["objectKey"]
            .as_str()
            .unwrap()
            .starts_with("t/archive/")
    );
    let hash: String =
        sqlx::query_scalar("SELECT encode(hash, 'hex') FROM mt_meta.audit_anchor WHERE seq = $1")
            .bind(a.seq)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(hash, a.hash);
    let recomputed: String = sqlx::query_scalar(
        "SELECT encode(mt_meta.audit_anchor_hash(prev_hash, heads, archives, created_at), 'hex') FROM mt_meta.audit_anchor WHERE seq = $1",
    )
    .bind(a.seq)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(recomputed, a.hash, "锚点哈希由行字段重算得出来");
    let v1: String = sqlx::query_scalar(
        "SELECT encode(mt_meta.audit_anchor_hash(prev_hash, heads, '[]'::jsonb, created_at), 'hex') FROM mt_meta.audit_anchor WHERE seq = $1",
    )
    .bind(a.seq)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_ne!(v1, a.hash, "清单算进了哈希");
    let b = audit::insert_anchor(&pools.meta, &heads).await.unwrap();
    assert_eq!(b.archives.as_array().unwrap().len(), 0, "没有新清单就是空");
    let b_hash: String = sqlx::query_scalar(
        "SELECT encode(mt_meta.audit_anchor_hash(prev_hash, heads, archives, created_at), 'hex') FROM mt_meta.audit_anchor WHERE seq = $1",
    )
    .bind(b.seq)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(b_hash, b.hash);
}

#[tokio::test]
async fn reconcile_reports_records_whose_version_disagrees_with_history() {
    let _serial = SERIAL.lock().await;
    let Some((pools, actor)) = common::pools().await else {
        return;
    };
    let t = common::task_table(&pools, actor).await;
    let id = Uuid::now_v7();
    // created_at 截到毫秒，起点往前让 1 秒，别把自己漏掉
    let since = Utc::now() - chrono::Duration::seconds(1);
    sqlx::query("INSERT INTO mt_data.record (id, table_id, data, position, version, created_by) VALUES ($1, $2, '{}'::jsonb, 999_999, 2, $3)")
        .bind(id)
        .bind(t.id)
        .bind(actor.user_id)
        .execute(&pools.meta)
        .await
        .unwrap();
    // 共享测试库里有的是测试留下、从没 drain 过的记录（历史 0 行）；只看这条记录建出来之后的时间窗
    let r = audit::reconcile(&pools.ddl, since, 50).await.unwrap();
    assert!(r.records >= 1, "{r:?}");
    assert!(r.gap_total >= 1, "{r:?}");
    let gap = r
        .gaps
        .iter()
        .find(|g| g.record_id == id)
        .unwrap_or_else(|| panic!("要对出这条记录：{r:?}"));
    assert_eq!((gap.version, gap.revisions, gap.table_id), (2, 0, t.id));
    assert!(!gap.table_name.is_empty());
}
