//! 表结构检查和批量写在同一个事务边界内串行化。
mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_db::{records, tables};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn stale_schema_cannot_bypass_required_or_recycled_parent() {
    let (p, actor) = run!();
    let t = task_table(&p, actor).await;
    let old = t.schema();
    let data = new_record(&t, "甲", "待办", 1.0, "2026-12-29");
    let added = tables::add_field(
        &p.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"说明","type":"singleLineText","isRequired":true})),
    )
    .await
    .unwrap();
    let err = records::bulk(
        &p.data,
        &old,
        actor,
        input(json!({"inserts":[{"data":data}]})),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RequiredNullValues);
    let mut data = data;
    data[added.id.to_string()] = json!("有效");
    let row = records::insert(&p.data, &old, actor, data.clone())
        .await
        .unwrap();
    tables::delete(&p.meta, t.id).await.unwrap();
    assert_eq!(
        records::insert(&p.data, &old, actor, data)
            .await
            .unwrap_err()
            .code,
        ErrorCode::ResourceNotFound
    );
    assert_eq!(
        records::delete(&p.data, &old, actor, row.id, None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::ResourceNotFound
    );
}

#[tokio::test]
async fn changing_required_waits_for_an_inflight_bulk_update() {
    let (p, actor) = run!();
    let t = task_table(&p, actor).await;
    let status = fid(&t, "状态");
    let row = records::insert(
        &p.data,
        &t.schema(),
        actor,
        new_record(&t, "甲", "待办", 1.0, "2026-12-29"),
    )
    .await
    .unwrap();
    // 用独立连接卡住批量的行更新，不靠固定延时猜测何时进入写事务。
    let mut block = p.meta.begin().await.unwrap();
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM mt_data.record WHERE id=$1 FOR UPDATE")
            .bind(row.id)
            .fetch_one(&mut *block)
            .await
            .unwrap();
    let data = p.data.clone();
    let schema = t.schema();
    let task = tokio::spawn(async move {
        records::bulk(
            &data,
            &schema,
            actor,
            input(json!({"updates":[{"id":row.id,"data":{status.to_string():null}}]})),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(8),async {
  loop{
   let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))")
     .bind(pid).fetch_one(&p.meta).await.unwrap();
   if waiting {break}
   tokio::time::sleep(Duration::from_millis(10)).await;
  }
 }).await.expect("批量应进入行锁等待");
    let change = tables::patch_field(&p.data, status, input(json!({"isRequired":true})), actor);
    tokio::pin!(change);
    assert!(
        tokio::time::timeout(Duration::from_millis(180), &mut change)
            .await
            .is_err()
    );
    block.commit().await.unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(
        change.await.unwrap_err().code,
        ErrorCode::RequiredNullValues
    );
    assert!(!field(&tables::get(&p.meta, t.id).await.unwrap(), "状态").is_required);
}

#[tokio::test]
async fn import_uses_current_constraints_and_ignores_display_edits() {
    use mt_core::scope::Scope;
    use mt_db::import_plans::{Apply, apply};

    let (p, actor) = run!();
    let t = task_table(&p, actor).await;
    let initial = t.schema();
    let scope = Scope::all();
    let run_id = uuid::Uuid::now_v7();
    let status = fid(&t, "状态");
    let mut data = new_record(&t, "甲", "待办", 1.0, "2026-12-29");
    data.as_object_mut().unwrap().remove(&status.to_string());
    let groups = [vec![t.primary_field_id]];
    let apply_row = |line| {
        apply(
            &p,
            Apply {
                run_id,
                line,
                schema: &initial,
                groups: &groups,
                data: &data,
                match_data: &data,
                expected: None,
                scope: &scope,
                ctx: actor.into(),
                link_apply: None,
            },
            TZ,
        )
    };
    tables::patch_field(
        &p.data,
        status,
        input(json!({"description":"这个字段没有映射","isRequired":true})),
        actor,
    )
    .await
    .unwrap();
    assert_eq!(
        apply_row(1).await.unwrap_err().code,
        ErrorCode::RequiredNullValues
    );
    tables::patch_field(&p.data, status, input(json!({"isRequired":false})), actor)
        .await
        .unwrap();
    tables::patch_field(
        &p.data,
        t.primary_field_id,
        input(json!({"name":"任务名称"})),
        actor,
    )
    .await
    .unwrap();
    let id = apply_row(1).await.unwrap();
    assert_eq!(apply_row(1).await.unwrap(), id);
    assert_eq!(
        apply_row(2).await.unwrap_err().code,
        ErrorCode::WriteConflict
    );
}
