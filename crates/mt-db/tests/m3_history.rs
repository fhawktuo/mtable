//! M3-A：变更捕获管线（真库 + 触发器 + drain）。
//!
//! 覆盖合同 docs/API-M3.md §1：字段级 diff 的三条规则、软删 / 恢复、批次与连带标记、来源、
//! 事件流的整行 before / after、游标翻页、坏行不堵队列、过期清理。
//!
//! 每个 #[tokio::test] 都是单线程运行时；下面那把 std 锁跨 await 持有没有问题，只在串行化测试之间用。
#![allow(clippy::await_holding_lock, unused_imports, unused_macros)]

mod common;

use chrono::{Duration, Utc};
use common::*;
use mt_core::history::{ActorKind, Op};
use mt_core::record::BulkRequest;
use mt_db::capture::WriteCtx;
use mt_db::history::{self, EventsQuery, HistoryQuery};
use mt_db::{records, tables};
use serde_json::json;
use uuid::Uuid;

/// 所有测试共用同一个库里的同一张缓冲：谁在 drain 都会把别的测试的行一起取走。
/// 所以每个测试从头到尾拿着这把锁，保证「drain 取到几行」可以精确断言。
static BUFFER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 拿锁、连库，并把别的测试二进制（m1 / m2 的测试只写不 drain）留在缓冲里的行清掉：
/// 每个测试都从「缓冲是空的」开始，drain 取到几行才能精确断言。
async fn fresh() -> Option<(
    common::GuardedPools,
    mt_db::Actor,
    std::sync::MutexGuard<'static, ()>,
)> {
    let serial = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    let (pools, actor) = common::pools().await?;
    while history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    Some((pools, actor, serial))
}

/// 触发器在写事务里落缓冲，提交后立刻可见：drain 一轮就该把缓冲清空。
async fn drain(pools: &mt_db::Pools) -> usize {
    history::drain_once(&pools.meta, 200, chrono_tz::UTC)
        .await
        .unwrap()
}

fn q(limit: i64) -> HistoryQuery {
    HistoryQuery {
        limit,
        cursor: None,
        op: None,
        field_id: None,
    }
}

fn eq(limit: i64) -> EventsQuery {
    EventsQuery {
        limit,
        since: None,
        ops: None,
    }
}

fn names(r: &mt_core::history::Revision) -> Vec<&str> {
    r.fields.iter().map(|f| f.name.as_str()).collect()
}

#[tokio::test]
async fn insert_update_and_soft_delete_leave_a_field_level_trail() {
    let Some((pools, actor, _serial)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let (title, status, amount, done) = (
        fid(&t, "标题"),
        fid(&t, "状态"),
        fid(&t, "金额"),
        fid(&t, "完成"),
    );

    // ── 新增：只列有值的字段（金额的默认值 0、自动编号都算），顺序 = 表字段顺序
    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "买菜", "待办", 0.0, "2026-12-31"),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);
    let page = history::record_revisions(&pools.meta, rec.id, &q(50))
        .await
        .unwrap();
    assert_eq!(page.revisions.len(), 1);
    assert!(page.next_cursor.is_none());
    let r = &page.revisions[0];
    assert_eq!((r.op, r.version), (Op::Insert, 1));
    assert_eq!(r.record_id, rec.id);
    assert_eq!(r.actor.kind, ActorKind::User);
    assert_eq!(r.actor.id, Some(actor.user_id));
    assert!(!r.is_cascade && r.bulk_id.is_none());
    assert_eq!(names(r), ["标题", "状态", "金额", "截止日", "编号"]);
    assert_eq!(r.fields[0].field_type, "singleLineText");
    assert_eq!(
        (r.fields[0].before.as_ref(), r.fields[0].after.as_ref()),
        (None, Some(&json!("买菜")))
    );
    assert_eq!(
        r.fields[2]
            .after
            .as_ref()
            .and_then(serde_json::Value::as_f64),
        Some(0.0),
        "默认值 0 也算有值"
    );

    // ── 修改：只列变化的字段，before / after 都有
    let rec = records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        Some(1),
        json!({
            title.to_string(): "买菜和拖地",
            status.to_string(): choice_id(&t, "状态", "进行中") }),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 1);

    // 原样再保存一次：数据没变，触发器不写缓冲，历史不多一条
    records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        Some(2),
        json!({ title.to_string(): "买菜和拖地" }),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 0);

    // ── 软删：op = delete，全部非空字段 after = null；恢复：op = update，全部字段重新出现
    records::delete(&pools.data, &schema, actor, rec.id, None)
        .await
        .unwrap();
    assert_eq!(drain(&pools).await, 1);
    records::update(&pools.data, &schema, actor, rec.id, None, json!({}))
        .await
        .expect_err("已删记录不能改");
    let page = history::record_revisions(&pools.meta, rec.id, &q(50))
        .await
        .unwrap();
    assert_eq!(page.revisions.len(), 3, "最新在前");
    let (del, upd, ins) = (&page.revisions[0], &page.revisions[1], &page.revisions[2]);
    assert_eq!(del.op, Op::Delete);
    assert_eq!(names(del), ["标题", "状态", "金额", "截止日", "编号"]);
    assert!(del.fields.iter().all(|f| f.after.is_none()));
    assert_eq!(del.fields[0].before, Some(json!("买菜和拖地")));
    assert_eq!(upd.op, Op::Update);
    assert_eq!(names(upd), ["标题", "状态"]);
    assert_eq!(
        (upd.fields[0].before.as_ref(), upd.fields[0].after.as_ref()),
        (Some(&json!("买菜")), Some(&json!("买菜和拖地")))
    );
    assert_eq!(
        upd.fields[1].before,
        Some(json!(choice_id(&t, "状态", "待办")))
    );
    assert_eq!(ins.op, Op::Insert);

    // ── 筛选：op、fieldId
    let only_inserts = history::record_revisions(
        &pools.meta,
        rec.id,
        &HistoryQuery {
            op: Some(Op::Insert),
            ..q(50)
        },
    )
    .await
    .unwrap();
    assert_eq!(only_inserts.revisions.len(), 1);
    // 金额只在新增和删除里出现（修改没动它）
    let by_amount = history::record_revisions(
        &pools.meta,
        rec.id,
        &HistoryQuery {
            field_id: Some(amount),
            ..q(50)
        },
    )
    .await
    .unwrap();
    assert_eq!(by_amount.revisions.len(), 2);
    let by_done = history::record_revisions(
        &pools.meta,
        rec.id,
        &HistoryQuery {
            field_id: Some(done),
            ..q(50)
        },
    )
    .await
    .unwrap();
    assert!(by_done.revisions.is_empty());

    // ── 游标翻页：最新的两条 → 剩下一条 → 没有了
    let p1 = history::record_revisions(&pools.meta, rec.id, &q(2))
        .await
        .unwrap();
    assert_eq!(p1.revisions.len(), 2);
    let cursor = p1.next_cursor.expect("还有下一页");
    let p2 = history::record_revisions(
        &pools.meta,
        rec.id,
        &HistoryQuery {
            cursor: Some(mt_core::history::Cursor::decode(&cursor).unwrap()),
            ..q(2)
        },
    )
    .await
    .unwrap();
    assert_eq!(p2.revisions.len(), 1);
    assert_eq!(p2.revisions[0].op, Op::Insert);
    assert!(p2.next_cursor.is_none());

    // 不存在的记录：空列表，不是 404
    let none = history::record_revisions(&pools.meta, Uuid::now_v7(), &q(50))
        .await
        .unwrap();
    assert!(none.revisions.is_empty());
}

#[tokio::test]
async fn bulk_writes_share_one_bulk_id_and_cascades_are_flagged() {
    let Some((pools, actor, _serial)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let (status, title) = (fid(&t, "状态"), fid(&t, "标题"));

    // ── 一次批量：三条变更共享同一个 bulkId
    let req: BulkRequest = input(json!({
        "inserts": [
            { "data": new_record(&t, "甲", "待办", 1.0, "2026-12-01") },
            { "data": new_record(&t, "乙", "待办", 2.0, "2026-12-02") } ]
    }));
    let out = records::bulk(&pools.data, &schema, actor, req)
        .await
        .unwrap();
    assert_eq!(drain(&pools).await, 2);
    let a = history::record_revisions(&pools.meta, out.inserted[0].id, &q(10))
        .await
        .unwrap();
    let b = history::record_revisions(&pools.meta, out.inserted[1].id, &q(10))
        .await
        .unwrap();
    assert_eq!(a.revisions[0].bulk_id, b.revisions[0].bulk_id);
    assert!(a.revisions[0].bulk_id.is_some());

    // ── 元数据连带修改：单选删掉「待办」→ 记录里的值被清空，历史里标 isCascade，不是用户编辑
    let f = tables::patch_field(
        &pools.data,
        status,
        input(json!({ "options": { "choices": [
            { "id": choice_id(&t, "状态", "进行中"), "name": "进行中" },
            { "id": choice_id(&t, "状态", "完成"), "name": "完成" } ] } })),
        actor,
    )
    .await
    .unwrap();
    assert_eq!(f.choices().len(), 2);
    let n = drain(&pools).await;
    assert_eq!(n, 2, "两条记录各一条连带变更");
    let page = history::record_revisions(&pools.meta, out.inserted[0].id, &q(10))
        .await
        .unwrap();
    assert_eq!(page.revisions.len(), 2);
    let c = &page.revisions[0];
    assert_eq!(c.op, Op::Update);
    assert!(c.is_cascade);
    assert_eq!(names(c), ["状态"]);
    assert_eq!(
        (c.fields[0].before.as_ref(), c.fields[0].after.as_ref()),
        (Some(&json!(choice_id(&t, "状态", "待办"))), None)
    );
    // 连带修改不占版本号
    let after = records::get(&pools.data, &schema, out.inserted[0].id)
        .await
        .unwrap();
    assert_eq!(c.version, after.version);
    assert_eq!(v(&after, title), "甲");

    // 事件流里也带着标记
    let events = history::table_events(&pools.meta, t.id, &eq(100))
        .await
        .unwrap();
    assert_eq!(events.events.len(), 4, "2 新增 + 2 连带");
    assert!(
        events
            .events
            .iter()
            .skip(2)
            .all(|e| e.is_cascade && e.changed_field_ids == vec![status])
    );
}

#[tokio::test]
async fn events_carry_whole_records_paging_and_source() {
    let Some((pools, actor, _serial)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let (title, status) = (fid(&t, "标题"), fid(&t, "状态"));

    // 以公开表单的身份写：事件带来源，历史的操作者种类是 public_form
    let view_id = Uuid::now_v7();
    let ctx = WriteCtx::from(actor.as_kind(ActorKind::PublicForm))
        .with_source(json!({ "formViewId": view_id }));
    let rec = records::insert(
        &pools.data,
        &schema,
        ctx,
        new_record(&t, "报名", "待办", 10.0, "2026-12-20"),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        None,
        json!({ title.to_string(): "报名（已确认）" }),
    )
    .await
    .unwrap();
    records::delete(&pools.data, &schema, actor, rec.id, None)
        .await
        .unwrap();
    assert_eq!(drain(&pools).await, 3);

    let page = history::table_events(&pools.meta, t.id, &eq(100))
        .await
        .unwrap();
    assert_eq!(page.events.len(), 3, "按发生顺序");
    let (ins, upd, del) = (&page.events[0], &page.events[1], &page.events[2]);
    assert_eq!(
        (
            ins.op,
            ins.before.as_ref(),
            ins.after.as_ref().map(|r| r.version)
        ),
        (Op::Insert, None, Some(1))
    );
    assert_eq!(ins.source, Some(json!({ "formViewId": view_id })));
    assert_eq!(ins.actor.kind, ActorKind::PublicForm);
    assert_eq!(ins.changed_field_ids.len(), 5);
    assert_eq!(v(ins.after.as_ref().unwrap(), title), "报名");

    assert_eq!(
        (
            upd.op,
            upd.before.as_ref().map(|r| r.version),
            upd.after.as_ref().map(|r| r.version)
        ),
        (Op::Update, Some(1), Some(2))
    );
    assert_eq!(upd.changed_field_ids, vec![title]);
    assert_eq!(v(upd.before.as_ref().unwrap(), title), "报名");
    assert_eq!(v(upd.after.as_ref().unwrap(), title), "报名（已确认）");
    assert_eq!(
        v(upd.after.as_ref().unwrap(), status),
        json!(choice_id(&t, "状态", "待办")),
        "整行都带，不只变化的字段"
    );
    assert!(upd.source.is_none());

    assert_eq!(
        (
            del.op,
            del.before.as_ref().map(|r| r.version),
            del.after.as_ref()
        ),
        (Op::Delete, Some(2), None)
    );

    // 历史里同一次写入的操作者也是 public_form
    let revs = history::record_revisions(&pools.meta, rec.id, &q(10))
        .await
        .unwrap();
    assert_eq!(revs.revisions[2].actor.kind, ActorKind::PublicForm);

    // ── ops 筛选 + 游标翻页
    let only = history::table_events(
        &pools.meta,
        t.id,
        &EventsQuery {
            ops: Some(vec![Op::Update]),
            ..eq(100)
        },
    )
    .await
    .unwrap();
    assert_eq!(only.events.len(), 1);
    let p1 = history::table_events(&pools.meta, t.id, &eq(2))
        .await
        .unwrap();
    assert_eq!(p1.events.len(), 2);
    let since = mt_core::history::Cursor::decode(p1.next_cursor.as_deref().unwrap()).unwrap();
    let p2 = history::table_events(
        &pools.meta,
        t.id,
        &EventsQuery {
            since: Some(since),
            ..eq(2)
        },
    )
    .await
    .unwrap();
    assert_eq!(p2.events.len(), 1);
    assert_eq!(p2.events[0].id, del.id);
    assert!(p2.next_cursor.is_none());

    // 别的表看不到；不存在的表是空列表
    let other = task_table(&pools, actor).await;
    let none = history::table_events(&pools.meta, other.id, &eq(10))
        .await
        .unwrap();
    assert!(none.events.is_empty());
    let none = history::table_events(&pools.meta, Uuid::now_v7(), &eq(10))
        .await
        .unwrap();
    assert!(none.events.is_empty());
}

#[tokio::test]
async fn damaged_buffer_rows_are_dropped_and_never_block_the_queue() {
    let Some((pools, actor, _serial)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();

    // 一条坏行（before 缺列）排在一條好行前面
    sqlx::query(
        "INSERT INTO mt_meta.capture_buffer (id, table_id, record_id, op, actor_kind, before, after, occurred_at)
         VALUES ($1, $2, $3, 'update', 'user', $4, $4, now() - interval '1 second')",
    )
    .bind(Uuid::now_v7())
    .bind(t.id)
    .bind(Uuid::now_v7())
    .bind(json!({ "id": "not-a-row" }))
    .execute(&pools.meta)
    .await
    .unwrap();
    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "好行", "待办", 1.0, "2026-12-01"),
    )
    .await
    .unwrap();

    // 坏行被丢弃（计进取到的行数），好行照常落表，缓冲清空
    assert_eq!(drain(&pools).await, 2);
    assert_eq!(drain(&pools).await, 0);
    let page = history::record_revisions(&pools.meta, rec.id, &q(10))
        .await
        .unwrap();
    assert_eq!(page.revisions.len(), 1);
    let events = history::table_events(&pools.meta, t.id, &eq(10))
        .await
        .unwrap();
    assert_eq!(events.events.len(), 1);
}

#[tokio::test]
async fn prune_drops_expired_history_and_events() {
    let Some((pools, actor, _serial)) = fresh().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = task_table(&pools, actor).await;
    let schema = t.schema();
    let rec = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "旧账", "待办", 1.0, "2026-12-01"),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &schema,
        actor,
        rec.id,
        None,
        json!({ fid(&t, "标题").to_string(): "旧账（改）" }),
    )
    .await
    .unwrap();
    assert_eq!(drain(&pools).await, 2);

    // 截止时间早于这两条变更：它们留着（库里还有别的测试留下的旧数据，不拿全局计数断言）
    let past = Utc::now() - Duration::seconds(3600);
    history::prune(&pools.meta, past, past).await.unwrap();
    assert_eq!(
        history::record_revisions(&pools.meta, rec.id, &q(10))
            .await
            .unwrap()
            .revisions
            .len(),
        2
    );
    assert_eq!(
        history::table_events(&pools.meta, t.id, &eq(10))
            .await
            .unwrap()
            .events
            .len(),
        2
    );

    // 截止时间晚于所有变更：全删，字段明细级联删除
    let future = Utc::now() + Duration::seconds(1);
    let gone = history::prune(&pools.meta, future, future).await.unwrap();
    assert!(gone.revisions >= 2 && gone.events >= 2, "{:?}", gone);
    // 但更早的旧数据还在：只删了截止时间之前的
    assert_eq!(
        history::prune(&pools.meta, past, past).await.unwrap(),
        history::Pruned {
            revisions: 0,
            events: 0
        }
    );
    assert!(
        history::record_revisions(&pools.meta, rec.id, &q(10))
            .await
            .unwrap()
            .revisions
            .is_empty()
    );
    assert!(
        history::table_events(&pools.meta, t.id, &eq(10))
            .await
            .unwrap()
            .events
            .is_empty()
    );
    let fields: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.record_revision_field WHERE revision_id = $1",
    )
    .bind(rec.id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(fields, 0, "头删了明细也要删");
}
