//! C1 撤销（实施方案 12 · C1，合同 API-M1 §2.6）：真库上的登记、逆序回填、冲突整批拒绝、连带行。
//! 跑真 PostgreSQL（TEST_DATABASE_URL，库名必须以 _test 结尾）。

mod common;

use common::*;
use mt_core::{
    error::{AppError, ErrorCode},
    history::ActorKind,
    meta::Table,
    record::{BulkDelete, BulkRequest, BulkUpdate},
    scope::Scope,
    undo::UndoOp,
};
use mt_db::{
    automations,
    bootstrap::{Actor, DEFAULT_WORKSPACE_ID},
    capture::WriteCtx,
    comments, history, records, tables, undo,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// 接口层对登录会话做的事：签发事务 id。
fn txn(actor: Actor) -> (WriteCtx, Uuid) {
    let id = mt_core::new_id();
    (WriteCtx::from(actor).in_transaction(id), id)
}

fn other() -> Actor {
    Actor {
        workspace_id: DEFAULT_WORKSPACE_ID,
        user_id: Uuid::now_v7(),
        kind: ActorKind::User,
    }
}

/// (版本, 已进回收站, data)。
async fn state(pools: &mt_db::Pools, id: Uuid) -> Option<(i32, bool, Value)> {
    sqlx::query_as("SELECT version, deleted_at IS NOT NULL, data FROM mt_data.record WHERE id = $1")
        .bind(id)
        .fetch_optional(&pools.data)
        .await
        .unwrap()
}

/// data 按短键存：字段名 → 短键 → 值。
async fn value(pools: &mt_db::Pools, t: &Table, id: Uuid, name: &str) -> Value {
    value_of(pools, id, field(t, name).key.clone()).await
}

async fn value_of(pools: &mt_db::Pools, id: Uuid, key: String) -> Value {
    let (_, _, data) = state(pools, id).await.unwrap();
    data[&key].clone()
}

fn reason(e: &AppError) -> &str {
    e.details
        .as_ref()
        .and_then(|d| d["reason"].as_str())
        .unwrap_or("")
}

async fn apply(
    pools: &mt_db::Pools,
    txn_id: Uuid,
    actor: Actor,
) -> Result<mt_core::undo::UndoResult, AppError> {
    undo::apply(&pools.data, txn_id, actor, &Scope::all(), TZ).await
}

#[tokio::test]
async fn c1_1_consecutive_undos_walk_back_before_drain_and_repeat_writes_nothing() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let title = t.primary_field_id;
    let (ctx1, txn1) = txn(actor);
    let a = records::insert_tz(
        &pools.data,
        &schema,
        ctx1,
        new_record(&t, "1", "待办", 1.0, "2025-01-01"),
        TZ,
    )
    .await
    .unwrap();
    let (ctx2, txn2) = txn(actor);
    records::update_tz(
        &pools.data,
        &schema,
        ctx2,
        a.id,
        Some(1),
        json!({ title.to_string(): "2" }),
        TZ,
    )
    .await
    .unwrap();
    let (ctx3, txn3) = txn(actor);
    records::update_tz(
        &pools.data,
        &schema,
        ctx3,
        a.id,
        Some(2),
        json!({ title.to_string(): "3" }),
        TZ,
    )
    .await
    .unwrap();
    assert_eq!(state(&pools, a.id).await.unwrap().0, 3);

    // 还没 drain（历史里一条 revision 都没有）也能撤：明细在写事务里就登记了
    let r3 = apply(&pools, txn3, actor).await.unwrap();
    assert_eq!(r3.records.len(), 1);
    assert_eq!(
        (r3.records[0].op, r3.records[0].version),
        (UndoOp::Reverted, 4)
    );
    assert_eq!(value(&pools, &t, a.id, "标题").await, "2");
    let r2 = apply(&pools, txn2, actor).await.unwrap();
    assert_eq!(r2.records[0].version, 5);
    assert_eq!(value(&pools, &t, a.id, "标题").await, "1");
    let r1 = apply(&pools, txn1, actor).await.unwrap();
    assert_eq!(
        (r1.records[0].op, r1.records[0].version),
        (UndoOp::Removed, 6)
    );
    assert!(state(&pools, a.id).await.unwrap().1, "撤销新增 = 进回收站");

    // 重复请求返回原结果，没有第二次修改
    let again = apply(&pools, txn3, actor).await.unwrap();
    assert_eq!(again, r3);
    assert_eq!(state(&pools, a.id).await.unwrap().0, 6);
}

#[tokio::test]
async fn c1_2_conflicts_reject_the_whole_batch_and_leave_rows_untouched() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let rows = seed_tasks(&pools, actor, &t).await;
    let title = t.primary_field_id;
    let (ctx, txn_b) = txn(actor);
    records::bulk_tz(
        &pools.data,
        &schema,
        ctx,
        BulkRequest {
            inserts: vec![],
            updates: rows
                .iter()
                .take(3)
                .map(|r| BulkUpdate {
                    id: r.id,
                    expected_version: Some(r.version),
                    data: json!({ title.to_string(): "批量改" }),
                })
                .collect(),
            deletes: vec![],
        },
        TZ,
    )
    .await
    .unwrap();
    // 乙改了其中一行
    let yi = other();
    records::update(
        &pools.data,
        &schema,
        yi,
        rows[1].id,
        Some(2),
        json!({ title.to_string(): "乙改" }),
    )
    .await
    .unwrap();
    let err = apply(&pools, txn_b, actor).await.unwrap_err();
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "version_changed")
    );
    for (i, r) in rows.iter().take(3).enumerate() {
        let (v, deleted, _) = state(&pools, r.id).await.unwrap();
        assert_eq!(
            (v, deleted),
            (if i == 1 { 3 } else { 2 }, false),
            "一行都不撤"
        );
    }
    assert_eq!(value(&pools, &t, rows[0].id, "标题").await, "批量改");
    assert_eq!(value(&pools, &t, rows[1].id, "标题").await, "乙改");

    // 不是本人的动作 → 按不存在处理
    let err = apply(&pools, txn_b, yi).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::UndoNotFound);
    let err = apply(&pools, Uuid::now_v7(), actor).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::UndoNotFound);

    // 超过 24 小时
    sqlx::query(
        "UPDATE mt_meta.undo_action SET created_at = now() - interval '25 hours' WHERE id = $1",
    )
    .bind(txn_b)
    .execute(&pools.data)
    .await
    .unwrap();
    let err = apply(&pools, txn_b, actor).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::UndoExpired);
    sqlx::query("UPDATE mt_meta.undo_action SET created_at = now() WHERE id = $1")
        .bind(txn_b)
        .execute(&pools.data)
        .await
        .unwrap();

    // 字段已删除
    let amount = field(&t, "金额").id;
    let (ctx, txn_amount) = txn(actor);
    records::update_tz(
        &pools.data,
        &schema,
        ctx,
        rows[2].id,
        Some(2),
        json!({ amount.to_string(): 999 }),
        TZ,
    )
    .await
    .unwrap();
    tables::delete_field(&pools.meta, amount).await.unwrap();
    let err = apply(&pools, txn_amount, actor).await.unwrap_err();
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "field_deleted")
    );

    // 唯一冲突：回填的值现在在别的行上
    let uniq = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "编号2", "type": "singleLineText", "isUnique": true })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let schema = t.schema();
    let (ctx, _txn_u1) = txn(actor);
    records::update_tz(
        &pools.data,
        &schema,
        ctx,
        rows[0].id,
        Some(2),
        json!({ uniq.id.to_string(): "A" }),
        TZ,
    )
    .await
    .unwrap();
    let (ctx, txn_u2) = txn(actor);
    records::update_tz(
        &pools.data,
        &schema,
        ctx,
        rows[0].id,
        Some(3),
        json!({ uniq.id.to_string(): "B" }),
        TZ,
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &schema,
        yi,
        rows[1].id,
        Some(3),
        json!({ uniq.id.to_string(): "A" }),
    )
    .await
    .unwrap();
    let err = apply(&pools, txn_u2, actor).await.unwrap_err();
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "unique_conflict")
    );
    assert_eq!(value(&pools, &t, rows[0].id, "编号2").await, "B");

    // 附件已被清理
    let file_field = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "附件", "type": "attachment" })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let schema = t.schema();
    let file_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO mt_meta.file (id, base_id, table_id, name, size, mime_type, sha256, storage_key, created_by)
         VALUES ($1, $2, $3, 'a.txt', 3, 'text/plain', decode('00', 'hex'), 'k', $4)",
    )
    .bind(file_id)
    .bind(t.base_id)
    .bind(t.id)
    .bind(actor.user_id)
    .execute(&pools.meta)
    .await
    .unwrap();
    // 先挂上附件（不进栈），再用一次可撤销的写入把它拿掉；文件随后被清理 → 撤销要把附件放回去，整批拒绝
    let v = state(&pools, rows[0].id).await.unwrap().0;
    records::update_tz(
        &pools.data,
        &schema,
        WriteCtx::from(actor),
        rows[0].id,
        Some(v),
        json!({ file_field.id.to_string(): [{ "id": file_id }] }),
        TZ,
    )
    .await
    .unwrap();
    let (ctx, txn_file) = txn(actor);
    let v = state(&pools, rows[0].id).await.unwrap().0;
    records::update_tz(
        &pools.data,
        &schema,
        ctx,
        rows[0].id,
        Some(v),
        json!({ file_field.id.to_string(): null }),
        TZ,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE mt_meta.file SET deleted_at = now() WHERE id = $1")
        .bind(file_id)
        .execute(&pools.meta)
        .await
        .unwrap();
    let err = apply(&pools, txn_file, actor).await.unwrap_err();
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "attachment_gone")
    );
    assert_eq!(
        value(&pools, &t, rows[0].id, "附件").await,
        Value::Null,
        "附件没回去，也没部分回填"
    );
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "attachment_gone")
    );

    // 记录已被彻底删除
    let (ctx, txn_i) = txn(actor);
    let c = records::insert_tz(
        &pools.data,
        &schema,
        ctx,
        json!({
            t.primary_field_id.to_string(): "丙",
            field(&t, "状态").id.to_string(): choice_id(&t, "状态", "待办"),
            field(&t, "截止日").id.to_string(): "2025-01-01",
        }),
        TZ,
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM mt_data.record WHERE id = $1")
        .bind(c.id)
        .execute(&pools.data)
        .await
        .unwrap();
    let err = apply(&pools, txn_i, actor).await.unwrap_err();
    assert_eq!(
        (err.code, reason(&err)),
        (ErrorCode::UndoConflict, "record_gone")
    );
}

#[tokio::test]
async fn c1_3_undo_handles_links_trash_rollup_and_history() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    // 子项 → 任务 的双向关联：主边在子项上，反向字段落在任务上
    let children = tables::create(
        &pools.meta,
        &pools.ddl,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "子项", "primaryFieldName": "名称", "fields": [] })),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        children.id,
        actor.user_id,
        input(json!({
            "name": "任务", "type": "link",
            "options": { "tableId": t.id, "bidirectional": true }
        })),
    )
    .await
    .unwrap();
    let reverse = link
        .link_options()
        .unwrap()
        .2
        .expect("双向 link 必须回填反向字段");
    tables::add_field(
        &pools.meta,
        children.id,
        actor.user_id,
        input(json!({
            "name": "任务标题", "type": "rollup",
            "options": { "linkFieldId": link.id, "targetFieldId": t.primary_field_id, "agg": "values" }
        })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let children = tables::get(&pools.meta, children.id).await.unwrap();
    let (task_schema, child_schema) = (t.schema(), children.schema());
    let yi = other();
    let (ctx, _) = txn(actor);
    let a = records::insert_tz(
        &pools.data,
        &task_schema,
        ctx,
        new_record(&t, "A", "待办", 1.0, "2025-01-01"),
        TZ,
    )
    .await
    .unwrap();
    let (ctx, _) = txn(actor);
    let b = records::insert_tz(
        &pools.data,
        &child_schema,
        ctx,
        json!({ children.primary_field_id.to_string(): "B", link.id.to_string(): [a.id] }),
        TZ,
    )
    .await
    .unwrap();
    let rev_key = field(
        &t,
        &t.fields
            .iter()
            .find(|f| f.id == reverse)
            .unwrap()
            .name
            .clone(),
    )
    .key
    .clone();
    assert_eq!(
        value_of(&pools, a.id, rev_key.clone()).await,
        json!([b.id.to_string()])
    );

    // 先消费共享测试库的积压和建表数据，后续只需小批次即可覆盖跨批处理。
    while history::drain_once(&pools.meta, history::DRAIN_BATCH, TZ)
        .await
        .unwrap()
        > 0
    {}
    // 乙关注任务 A：之后 B 的改动 / 撤销都是镜像，不该给乙发通知
    sqlx::query(
        "WITH watcher AS (
            INSERT INTO mt_meta.app_user (id, name) VALUES ($1, '乙') RETURNING id
         )
         INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role)
         SELECT $2, id, 'viewer' FROM watcher",
    )
    .bind(yi.user_id)
    .bind(yi.workspace_id)
    .execute(&pools.meta)
    .await
    .unwrap();
    comments::watch(&pools.meta, a.id, t.id, yi.user_id)
        .await
        .unwrap();
    // 子项表上挂一个「记录被修改」就触发的自动化：撤销产生的写入不该触发它
    let auto = automations::create(
        &pools.meta,
        children.base_id,
        actor.user_id,
        input(json!({
            "tableId": children.id, "name": "子项变了", "trigger": { "type": "record_updated", "config": {} },
            "steps": [{ "key": "n", "type": "send_notification",
                "config": { "to": { "kind": "base" }, "title": "子项变了" } }]
        })),
        true,
    )
    .await
    .unwrap();
    let auto = automations::publish(&pools.meta, auto.id, TZ)
        .await
        .unwrap();
    automations::patch(&pools.meta, auto.id, input(json!({ "active": true })), TZ)
        .await
        .unwrap();

    // B 解除关联再撤销：主边回填，镜像把任务的反向字段补回来；连带行已一致，不再改 A
    let (ctx, txn_unlink) = txn(actor);
    records::update_tz(
        &pools.data,
        &child_schema,
        ctx,
        b.id,
        Some(b.version),
        json!({ link.id.to_string(): [] }),
        TZ,
    )
    .await
    .unwrap();
    assert_eq!(value_of(&pools, a.id, rev_key.clone()).await, Value::Null);
    let r = apply(&pools, txn_unlink, actor).await.unwrap();
    assert_eq!(r.records.len(), 1, "镜像行已由主边回放带到位，不重复回填");
    assert_eq!(
        value(&pools, &children, b.id, "任务").await,
        json!([a.id.to_string()])
    );
    assert_eq!(
        value_of(&pools, a.id, rev_key.clone()).await,
        json!([b.id.to_string()])
    );
    let b2 = records::get_tz(&pools.data, &child_schema, b.id, TZ)
        .await
        .unwrap();
    assert_eq!(
        b2.derived.as_ref().unwrap()[&field(&children, "任务标题").id.to_string()],
        json!(["A"]),
        "汇总按回填后的值直算"
    );

    // 删除 B：连带摘掉 A 的反向链接；撤销删除 → B 恢复、A 的反向链接补回
    let (ctx, txn_del) = txn(actor);
    let b_version = state(&pools, b.id).await.unwrap().0;
    records::delete(&pools.data, &child_schema, ctx, b.id, Some(b_version))
        .await
        .unwrap();
    assert!(state(&pools, b.id).await.unwrap().1);
    assert_eq!(value_of(&pools, a.id, rev_key.clone()).await, Value::Null);
    // 小批次排空缓冲再取基线，避免把此前的解除关联留到撤销后才处理。
    while history::drain_once(&pools.meta, 2, TZ).await.unwrap() > 0 {}
    let delete_seen: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM mt_meta.change_event WHERE record_id = $1 AND op = 'delete')",
    )
    .bind(b.id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert!(delete_seen, "取基线前必须已消费到子项删除事件");
    let runs_of = |auto_id: Uuid| {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM mt_meta.automation_run WHERE automation_id = $1",
        )
        .bind(auto_id)
        .fetch_one(&pools.meta)
    };
    let runs_before = runs_of(auto.id).await.unwrap();
    assert_eq!(runs_before, 1, "只有用户解除关联触发自动化");
    let r = apply(&pools, txn_del, actor).await.unwrap();
    assert_eq!(r.records.len(), 2, "主边恢复 + 连带行补回");
    for record in &r.records {
        assert_eq!(
            record.version,
            state(&pools, record.record_id).await.unwrap().0,
            "撤销响应应返回实际写入的最终版本"
        );
    }
    let (v, deleted, _) = state(&pools, b.id).await.unwrap();
    assert!((v, deleted) == (b_version + 2, false), "恢复也占一个版本");
    assert_eq!(
        value_of(&pools, a.id, rev_key.clone()).await,
        json!([b.id.to_string()])
    );
    assert_eq!(
        value(&pools, &children, b.id, "任务").await,
        json!([a.id.to_string()])
    );

    // drain 之后：撤销写入照常进历史，source 带 undoOf；不通知关注者、不触发自动化
    while history::drain_once(&pools.meta, 2, TZ).await.unwrap() > 0 {}
    let evs: Vec<(String, Option<Value>)> = sqlx::query_as(
        "SELECT op, source FROM mt_meta.change_event WHERE record_id = $1 ORDER BY occurred_at, id",
    )
    .bind(b.id)
    .fetch_all(&pools.meta)
    .await
    .unwrap();
    let undo_evs: Vec<_> = evs
        .iter()
        .filter(|(_, s)| {
            s.as_ref().and_then(|s| s["undoOf"].as_str()) == Some(txn_del.to_string().as_str())
        })
        .collect();
    assert_eq!(undo_evs.len(), 1);
    assert_eq!(
        undo_evs[0].0, "update",
        "撤销删除按修改记（与回收站恢复一致）"
    );
    let revisions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mt_meta.record_revision WHERE record_id = $1")
            .bind(b.id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(revisions, evs.len() as i64, "每条事件都有 revision");
    let notified: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mt_meta.notification WHERE user_id = $1")
            .bind(yi.user_id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(notified, 0, "镜像与撤销写入不通知关注者");
    let runs = runs_of(auto.id).await.unwrap();
    assert_eq!(runs, runs_before, "撤销产生的写入不触发自动化");
    let buffered: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mt_meta.capture_buffer WHERE record_id = $1")
            .bind(b.id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(buffered, 0);
}

#[tokio::test]
async fn c1_4_bulk_link_updates_coalesce_repeated_mirror_rows() {
    let (pools, actor) = run!();
    let parent_table = task_table(&pools, actor).await;
    let child_table = tables::create(
        &pools.meta,
        &pools.ddl,
        parent_table.base_id,
        actor.user_id,
        input(json!({ "name": "子项", "primaryFieldName": "名称", "fields": [] })),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        child_table.id,
        actor.user_id,
        input(json!({
            "name": "关联", "type": "link",
            "options": { "tableId": parent_table.id, "bidirectional": true, "multiple": true }
        })),
    )
    .await
    .unwrap();
    let reverse_id = link.link_options().unwrap().2.unwrap();
    let parent_table = tables::get(&pools.meta, parent_table.id).await.unwrap();
    let child_table = tables::get(&pools.meta, child_table.id).await.unwrap();
    let parent_schema = parent_table.schema();
    let child_schema = child_table.schema();
    let reverse_key = parent_schema.get(reverse_id).unwrap().key.clone();
    let parent = records::insert_tz(
        &pools.data,
        &parent_schema,
        WriteCtx::from(actor),
        new_record(&parent_table, "父项", "待办", 1.0, "2025-01-01"),
        TZ,
    )
    .await
    .unwrap();
    let child_a = records::insert_tz(
        &pools.data,
        &child_schema,
        WriteCtx::from(actor),
        json!({ child_table.primary_field_id.to_string(): "子项 A" }),
        TZ,
    )
    .await
    .unwrap();
    let child_b = records::insert_tz(
        &pools.data,
        &child_schema,
        WriteCtx::from(actor),
        json!({ child_table.primary_field_id.to_string(): "子项 B" }),
        TZ,
    )
    .await
    .unwrap();

    // 两条主边分别把同一父记录的反向镜像更新一次；撤销明细必须合并父记录的连续快照。
    let (ctx, txn_id) = txn(actor);
    records::bulk_tz(
        &pools.data,
        &child_schema,
        ctx,
        BulkRequest {
            updates: vec![
                BulkUpdate {
                    id: child_a.id,
                    expected_version: Some(child_a.version),
                    data: json!({ link.id.to_string(): [parent.id] }),
                },
                BulkUpdate {
                    id: child_b.id,
                    expected_version: Some(child_b.version),
                    data: json!({ link.id.to_string(): [parent.id] }),
                },
            ],
            ..Default::default()
        },
        TZ,
    )
    .await
    .unwrap();
    assert_eq!(
        value_of(&pools, parent.id, reverse_key.clone()).await,
        json!([child_a.id.to_string(), child_b.id.to_string()])
    );

    let undone = apply(&pools, txn_id, actor).await.unwrap();
    assert_eq!(undone.records.len(), 2, "撤销两条主记录，不单独重复写镜像");
    for (record_id, field_key) in [
        (parent.id, reverse_key.clone()),
        (child_a.id, link.key.clone()),
        (child_b.id, link.key.clone()),
    ] {
        let value = value_of(&pools, record_id, field_key).await;
        assert!(
            value.is_null() || value.as_array().is_some_and(Vec::is_empty),
            "记录 {record_id} 的反向关联应恢复为空：{value}"
        );
    }

    // 批量删除两条子项时，父项被连续摘链两次，版本不变。撤销要比对最终空值。
    let ids = json!([child_b.id, child_a.id]);
    records::update(
        &pools.data,
        &parent_schema,
        actor,
        parent.id,
        None,
        json!({ reverse_id.to_string(): ids }),
    )
    .await
    .unwrap();
    let (ctx, txn_del) = txn(actor);
    records::bulk(
        &pools.data,
        &child_schema,
        ctx,
        BulkRequest {
            deletes: [child_a.id, child_b.id]
                .map(|id| BulkDelete {
                    id,
                    expected_version: None,
                })
                .into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        value_of(&pools, parent.id, reverse_key.clone()).await,
        Value::Null
    );

    // 对端另有关联时拒绝整批，撤去新关联后保留改名，按原顺序一次补齐。
    records::insert(
        &pools.data,
        &child_schema,
        actor,
        json!({ child_table.primary_field_id.to_string(): "子项 C", link.id.to_string(): [parent.id] }),
    )
    .await
    .unwrap();
    assert_eq!(
        reason(&apply(&pools, txn_del, actor).await.unwrap_err()),
        "link_changed"
    );
    assert!(state(&pools, child_a.id).await.unwrap().1);
    assert!(state(&pools, child_b.id).await.unwrap().1);
    let renamed = records::update(
        &pools.data,
        &parent_schema,
        actor,
        parent.id,
        None,
        json!({ reverse_id.to_string(): [], parent_table.primary_field_id.to_string(): "已改名" }),
    )
    .await
    .unwrap();
    let restored = apply(&pools, txn_del, actor).await.unwrap();
    assert_eq!(restored.records.len(), 3);
    let peer = restored
        .records
        .iter()
        .find(|r| r.record_id == parent.id)
        .unwrap();
    assert_eq!(
        (peer.op, peer.version),
        (UndoOp::Reverted, renamed.version + 1)
    );
    assert_eq!(value_of(&pools, parent.id, reverse_key).await, ids);
    assert_eq!(
        value(&pools, &parent_table, parent.id, "标题").await,
        "已改名"
    );
}
