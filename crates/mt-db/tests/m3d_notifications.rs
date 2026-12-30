//! M3-D：站内通知的落库一侧（真库，合同 docs/API-M3.md §6）：收件箱只看自己的、关联出
//! Base 名与自动化名、未读筛选与游标翻页、标记已读（幂等）、全部已读、删除与过期清理。

#![allow(clippy::await_holding_lock, unused_imports, unused_macros)]

mod common;

use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use common::{TZ, input, task_table};
use mt_core::error::ErrorCode;
use mt_core::notification::NotificationKind;
use mt_db::notifications::{NewNotification, NotificationQuery};
use mt_db::{Pools, automations, bases, notifications};
use serde_json::json;
use uuid::Uuid;

static SERIAL: Mutex<()> = Mutex::new(());

type Guard = MutexGuard<'static, ()>;

/// 拿锁、连库、清空收件箱：别的测试文件会往里写，列表是全库范围按人取的。
async fn fresh() -> Option<(common::GuardedPools, mt_db::Actor, Guard)> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (pools, actor) = common::pools().await?;
    sqlx::query("DELETE FROM mt_meta.notification")
        .execute(&pools.meta)
        .await
        .unwrap();
    Some((pools, actor, guard))
}

async fn note(
    pools: &Pools,
    user: Uuid,
    base: Uuid,
    automation: Option<Uuid>,
    title: &str,
) -> Uuid {
    notifications::insert_many(
        &pools.meta,
        &[NewNotification {
            user_id: user,
            base_id: base,
            automation_id: automation,
            run_id: None,
            title: title.into(),
            body: None,
            table_id: None,
            record_id: None,
            kind: NotificationKind::Automation,
            actor_id: None,
            comment_id: None,
        }],
    )
    .await
    .unwrap()[0]
}

async fn set_created(pools: &Pools, id: Uuid, at: DateTime<Utc>) {
    sqlx::query("UPDATE mt_meta.notification SET created_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(&pools.meta)
        .await
        .unwrap();
}

async fn list(
    pools: &Pools,
    user: Uuid,
    limit: i64,
    cursor: Option<mt_core::history::Cursor>,
    unread_only: bool,
) -> notifications::NotificationPage {
    notifications::list(
        &pools.meta,
        user,
        &NotificationQuery {
            limit,
            cursor,
            unread_only,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn inbox_lists_marks_and_prunes() {
    let Some((pools, actor, _guard)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let auto = automations::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({
            "tableId": t.id, "name": "有新任务", "trigger": { "type": "record_created", "config": {} },
            "steps": [{ "key": "n", "type": "send_notification",
                "config": { "to": { "kind": "base" }, "title": "有新任务" } }]
        })),
        true,
    )
    .await
    .unwrap();

    // 两个收件人；「我」有三条，时间各差一秒，最早的那条带着记录链接
    let me = Uuid::now_v7();
    let other = Uuid::new_v4();
    let n1 = note(&pools, me, t.base_id, None, "第一条").await;
    let n2 = note(&pools, me, t.base_id, Some(auto.id), "第二条").await;
    let n3 = note(&pools, me, t.base_id, Some(auto.id), "第三条").await;
    let n4 = note(&pools, other, t.base_id, None, "别人的").await;
    let t0: DateTime<Utc> = mt_core::time::parse("2026-12-11T01:00:00.000Z").unwrap();
    for (i, id) in [n1, n2, n3].iter().enumerate() {
        set_created(&pools, *id, t0 + Duration::seconds(i as i64)).await;
    }
    sqlx::query("UPDATE mt_meta.notification SET table_id = $1, record_id = $2 WHERE id = $3")
        .bind(t.id)
        .bind(me)
        .bind(n1)
        .execute(&pools.meta)
        .await
        .unwrap();

    // 标记已读：第二条变成已读，时间点在「现在」附近；再标一次不改时间
    let read = notifications::mark_read(&pools.meta, me, n2).await.unwrap();
    let read_at = read.read_at.expect("已读");
    assert!((Utc::now() - read_at).num_seconds().abs() < 60);
    let again = notifications::mark_read(&pools.meta, me, n2).await.unwrap();
    assert_eq!(again.read_at, Some(read_at));

    // 列表：新的在前；形状带出 Base 名、自动化名、记录链接；未读数是全部的
    let page = list(&pools, me, 2, None, false).await;
    let ids: Vec<Uuid> = page.items.iter().map(|n| n.id).collect();
    assert_eq!(ids, vec![n3, n2]);
    assert_eq!(page.unread_count, 2);
    let cursor = page.next_cursor.expect("还有下一页");
    let c = mt_core::history::Cursor::decode(&cursor).unwrap();
    let page2 = list(&pools, me, 2, Some(c), false).await;
    assert_eq!(page2.items.len(), 1, "只剩最早的一条");
    assert_eq!(page2.items[0].id, n1);
    assert!(page2.next_cursor.is_none());
    assert_eq!(page2.unread_count, 2);

    let first = &page.items[0];
    assert_eq!(first.title, "第三条");
    assert_eq!(first.base_id, t.base_id);
    assert!(first.base_name.is_some(), "Base 还在，名字要带出来");
    assert_eq!(first.automation_id, Some(auto.id));
    assert_eq!(first.automation_name.as_deref(), Some("有新任务"));
    assert!(first.read_at.is_none());
    assert_eq!(first.table_id, None);
    let oldest = &page2.items[0];
    assert!(oldest.automation_name.is_none(), "不是自动化发的");
    assert_eq!(oldest.table_id, Some(t.id));
    assert_eq!(oldest.record_id, Some(me));

    // 只要未读的
    let unread = list(&pools, me, 30, None, true).await;
    let ids: Vec<Uuid> = unread.items.iter().map(|n| n.id).collect();
    assert_eq!(ids, vec![n3, n1], "已读的第二条不在里面");
    assert!(unread.items.iter().all(|n| n.read_at.is_none()));

    // 只看自己的：别人看不到我的，我也动不了别人的
    let theirs = list(&pools, other, 30, None, false).await;
    assert_eq!(theirs.items.len(), 1);
    assert_eq!(theirs.items[0].id, n4);
    assert_eq!(theirs.unread_count, 1);
    assert_eq!(
        notifications::unread_count(&pools.meta, me).await.unwrap(),
        2
    );
    let err = notifications::get(&pools.meta, me, n4).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    let err = notifications::mark_read(&pools.meta, me, n4)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    assert!(!notifications::delete(&pools.meta, me, n4).await.unwrap());
    assert!(notifications::delete(&pools.meta, other, n4).await.unwrap());
    assert!(list(&pools, other, 30, None, false).await.items.is_empty());

    // 全部已读：只改没读过的，再来一次就是 0
    assert_eq!(
        notifications::mark_all_read(&pools.meta, me).await.unwrap(),
        2
    );
    assert_eq!(
        notifications::unread_count(&pools.meta, me).await.unwrap(),
        0
    );
    assert_eq!(
        notifications::mark_all_read(&pools.meta, me).await.unwrap(),
        0
    );
    assert!(list(&pools, me, 30, None, true).await.items.is_empty());
    // 第二条的已读时间没被「全部已读」覆盖
    assert_eq!(
        notifications::get(&pools.meta, me, n2)
            .await
            .unwrap()
            .read_at,
        Some(read_at)
    );

    // 自动化删了：名字变空，通知还在
    automations::delete(&pools.meta, auto.id).await.unwrap();
    let gone = notifications::get(&pools.meta, me, n3).await.unwrap();
    assert_eq!(gone.automation_id, Some(auto.id));
    assert!(gone.automation_name.is_none());

    // 清理：只删早于界线的
    set_created(&pools, n3, t0 - Duration::days(100)).await;
    assert_eq!(
        notifications::prune(&pools.meta, Utc::now() - Duration::days(90))
            .await
            .unwrap(),
        1
    );
    assert_eq!(list(&pools, me, 30, None, false).await.items.len(), 2);

    // Base 删了：名字变空，通知还在（收件人自己删，或等保留期）
    bases::delete(&pools.meta, t.base_id).await.unwrap();
    let gone = notifications::get(&pools.meta, me, n1).await.unwrap();
    assert!(gone.base_name.is_none());
    let _ = TZ;
}
