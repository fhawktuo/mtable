//! V4 存储层：视图锁定。跑真 PostgreSQL。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::meta::{LockMode, PatchView, View, ViewLock, ViewOrder};
use mt_core::query::Maybe;
use mt_core::trash::TrashKind;
use mt_db::{Actor, Pools, tables, trash, views};
use serde_json::{Value, json};
use uuid::Uuid;

async fn new_view(pools: &Pools, actor: Actor, t: &mt_core::meta::Table, body: Value) -> View {
    views::create_view(&pools.meta, t.id, actor.user_id, input(body))
        .await
        .unwrap()
}

async fn patch(pools: &Pools, view_id: Uuid, body: Value) -> Result<View, mt_core::AppError> {
    let patch: PatchView = input(body);
    tables::patch_view(&pools.meta, view_id, patch).await
}

fn code_of(err: mt_core::AppError) -> ErrorCode {
    err.code
}

async fn lock(pools: &Pools, actor: Actor, view_id: Uuid, mode: LockMode) -> ViewLock {
    views::lock_view(&pools.meta, view_id, actor.user_id, mode)
        .await
        .unwrap()
        .lock
}

#[tokio::test]
async fn v4_locked_view_rejects_every_write_until_an_admin_unlocks() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let grid = views::list_views(&pools.meta, t.id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(grid.lock, ViewLock::default(), "新视图是协作中的");
    assert_eq!(grid.config_version, 1);
    let kanban = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "看板" }),
    )
    .await;
    let form = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "form", "name": "报名", "config": { "form": { "title": "报名", "fields": [] } } }),
    )
    .await;

    // 锁前：普通保存可用，版本 +1
    let saved = patch(&pools, grid.id, json!({ "config": { "rowHeight": 56 } }))
        .await
        .unwrap();
    assert_eq!(saved.config.row_height, Some(56));
    assert_eq!(saved.config_version, 2);

    // 锁定：记下是谁、什么时候；canConfigure=false；版本再 +1（旧页面保存会撞 412）
    let res = views::lock_view(&pools.meta, grid.id, actor.user_id, LockMode::Locked)
        .await
        .unwrap();
    assert!(!res.can_configure);
    assert_eq!(res.lock.mode, LockMode::Locked);
    assert_eq!(res.lock.locked_by, Some(actor.user_id));
    assert!(res.lock.locked_at.is_some());
    let current = views::get_view(&pools.meta, grid.id).await.unwrap();
    assert_eq!(current.lock, res.lock);
    assert_eq!(current.config_version, 3);
    // 列表接口也带锁
    let all = views::list_views(&pools.meta, t.id).await.unwrap();
    assert!(all.iter().any(|v| v.id == grid.id && v.lock.is_locked()));

    // 锁着：改配置 / 改名 / 删除 / 分享 / 轮换 / 收回 全部 VIEW_LOCKED
    assert_eq!(
        code_of(
            patch(&pools, grid.id, json!({ "config": { "rowHeight": 88 } }))
                .await
                .unwrap_err()
        ),
        ErrorCode::ViewLocked
    );
    assert_eq!(
        code_of(
            patch(&pools, grid.id, json!({ "name": "改名" }))
                .await
                .unwrap_err()
        ),
        ErrorCode::ViewLocked
    );
    assert_eq!(
        code_of(
            views::delete_view_by(&pools.meta, grid.id, Some(actor.user_id))
                .await
                .unwrap_err()
        ),
        ErrorCode::ViewLocked
    );
    lock(&pools, actor, form.id, LockMode::Locked).await;
    assert_eq!(
        code_of(views::share(&pools.meta, form.id).await.unwrap_err()),
        ErrorCode::ViewLocked
    );
    assert_eq!(
        code_of(views::rotate_share(&pools.meta, form.id).await.unwrap_err()),
        ErrorCode::ViewLocked
    );
    assert_eq!(
        code_of(views::revoke_share(&pools.meta, form.id).await.unwrap_err()),
        ErrorCode::ViewLocked
    );
    // 配置原样
    let unchanged = views::get_view(&pools.meta, grid.id).await.unwrap();
    assert_eq!(unchanged.config.row_height, Some(56));
    assert_eq!(unchanged.name, grid.name);
    assert_eq!(unchanged.config_version, 3);

    // 表单解锁（下面只锁着网格），重排才看得出「锁定视图的下标不能变，其它视图随便」
    lock(&pools, actor, form.id, LockMode::Collaborative).await;
    let order = |ids: &[Uuid]| ViewOrder {
        view_ids: ids.to_vec(),
    };
    assert_eq!(
        code_of(
            views::reorder_views(&pools.meta, t.id, order(&[kanban.id, grid.id, form.id]))
                .await
                .unwrap_err()
        ),
        ErrorCode::ViewLocked,
    );
    let same = views::reorder_views(&pools.meta, t.id, order(&[grid.id, form.id, kanban.id]))
        .await
        .unwrap();
    assert_eq!(same[0].id, grid.id, "锁定视图还在原位");

    // 锁着也能复制：副本不带锁、版本从 1 起
    let copy = views::duplicate_view_scoped(
        &pools.meta,
        grid.id,
        actor.user_id,
        input(json!({ "name": "副本", "parts": ["rowHeight"] })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(copy.lock, ViewLock::default());
    assert_eq!(copy.config_version, 1);
    assert_eq!(copy.config.row_height, Some(56));

    // 解锁：幂等，重复解锁不再加版本
    let unlocked = views::lock_view(&pools.meta, grid.id, actor.user_id, LockMode::Collaborative)
        .await
        .unwrap();
    assert!(unlocked.can_configure);
    assert_eq!(unlocked.lock, ViewLock::default());
    assert_eq!(unlocked.lock.locked_by, None);
    let again = views::lock_view(&pools.meta, grid.id, actor.user_id, LockMode::Collaborative)
        .await
        .unwrap();
    assert_eq!(again.lock, unlocked.lock);
    let fresh = views::get_view(&pools.meta, grid.id).await.unwrap();
    assert_eq!(fresh.config_version, 4, "锁定 +1、解锁 +1");

    // 版本：带了旧版本的页面不能覆盖（412），带当前版本或不带都能保存
    assert_eq!(
        code_of(
            patch(
                &pools,
                grid.id,
                json!({ "configVersion": 2, "config": { "rowHeight": 56 } })
            )
            .await
            .unwrap_err()
        ),
        ErrorCode::VersionConflict,
    );
    let v5 = patch(
        &pools,
        grid.id,
        json!({ "configVersion": 4, "config": { "rowHeight": 56 } }),
    )
    .await
    .unwrap();
    assert_eq!((v5.config.row_height, v5.config_version), (Some(56), 5));

    // 不存在的视图
    assert_eq!(
        code_of(
            views::lock_view(&pools.meta, Uuid::now_v7(), actor.user_id, LockMode::Locked)
                .await
                .unwrap_err()
        ),
        ErrorCode::ResourceNotFound,
    );
}

#[tokio::test]
async fn v4_system_cleanup_and_restore_keep_the_lock() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let (status, amount) = (fid(&t, "状态"), fid(&t, "金额"));
    let grid = views::list_views(&pools.meta, t.id)
        .await
        .unwrap()
        .remove(0);
    patch(
        &pools,
        grid.id,
        json!({ "config": { "groupFieldId": status, "summaries": { amount.to_string(): "sum" } } }),
    )
    .await
    .unwrap();
    lock(&pools, actor, grid.id, LockMode::Locked).await;
    let before = views::get_view(&pools.meta, grid.id).await.unwrap();

    // 系统删字段：锁着的视图也清理，版本 +1，锁不变，之后照样不能手改
    tables::delete_field(&pools.data, amount).await.unwrap();
    let after = views::get_view(&pools.meta, grid.id).await.unwrap();
    assert!(
        after.config.summaries.as_ref().is_none_or(|s| s.is_empty()),
        "汇总里摘掉了金额"
    );
    assert_eq!(after.config.group_field_id, Some(status), "分组字段还在");
    assert!(after.lock.is_locked());
    assert_eq!(after.config_version, before.config_version + 1);
    assert_eq!(
        code_of(
            patch(&pools, grid.id, json!({ "config": { "rowHeight": 36 } }))
                .await
                .unwrap_err()
        ),
        ErrorCode::ViewLocked,
    );

    // 表进回收站再恢复：视图的锁原样回来
    tables::delete(&pools.meta, t.id).await.unwrap();
    trash::restore(&pools, TrashKind::Table, t.id, actor.user_id)
        .await
        .unwrap();
    let restored = views::list_views(&pools.meta, t.id).await.unwrap();
    let g = restored.iter().find(|v| v.id == grid.id).unwrap();
    assert!(g.lock.is_locked(), "恢复后锁仍在");
    assert_eq!(g.lock.locked_by, Some(actor.user_id));
}

#[tokio::test]
async fn v4_patch_view_struct_accepts_optional_version() {
    let p: PatchView = input(json!({ "name": "x", "configVersion": 7 }));
    assert_eq!(p.config_version, Some(7));
    assert!(matches!(p.name, Maybe::Set(Some(_))));
    let p: PatchView = input(json!({ "config": {} }));
    assert_eq!(p.config_version, None);
}
