//! M3-C：自动化的落库一侧（真库，合同 docs/API-M3.md §4、§5）：配置与草稿 / 发布、
//! 事件扇出与条件过滤、认领与结果写回、手动跑 / 按钮点击 / 重新运行、节拍、去重、清理，
//! 以及删表 / 删 Base 时的连带软删。
//!
//! 每个 tokio::test 都是单线程运行时；测试之间用 std 锁串行——drain、claim_due、enqueue_due
//! 都是全库范围的，不串行就没法精确断言「取到几条」。
#![allow(clippy::await_holding_lock, unused_imports, unused_macros)]

mod common;

use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use common::*;
use mt_core::automation::{
    Automation, RunError, RunStatus, StepResult, StepStatus, StepType, TriggerType,
};
use mt_core::error::ErrorCode;
use mt_core::meta::Table;
use mt_core::record::Record;
use mt_db::automations::{self, RunQuery};
use mt_db::{bases, history, records, tables};
use serde_json::{Value, json};
use uuid::Uuid;

static SERIAL: Mutex<()> = Mutex::new(());

type Guard = MutexGuard<'static, ()>;

/// 拿锁、连库、把缓冲清空、把别的测试留下的自动化与运行日志清掉：每个测试从零开始。
async fn fresh() -> Option<(common::GuardedPools, mt_db::Actor, Guard)> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (pools, actor) = common::pools().await?;
    while drain(&pools).await > 0 {}
    for sql in [
        "DELETE FROM mt_meta.automation_fired",
        "DELETE FROM mt_meta.notification",
        "DELETE FROM mt_meta.automation_run",
        "DELETE FROM mt_meta.automation",
    ] {
        sqlx::query(sql).execute(&pools.meta).await.unwrap();
    }
    Some((pools, actor, guard))
}

async fn drain(pools: &mt_db::Pools) -> usize {
    history::drain_once(&pools.meta, 500, TZ).await.unwrap()
}

async fn runs(pools: &mt_db::Pools, id: Uuid) -> Vec<mt_core::automation::Run> {
    automations::list_runs(
        &pools.meta,
        id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: None,
        },
    )
    .await
    .unwrap()
    .0
}

fn fld(e: &mt_core::AppError) -> Value {
    e.details
        .as_ref()
        .and_then(|d| d.get("field"))
        .cloned()
        .unwrap_or(Value::Null)
}

async fn add_record(
    pools: &mt_db::Pools,
    actor: mt_db::Actor,
    t: &Table,
    title: &str,
    amount: f64,
) -> Record {
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(t, title, "待办", amount, "2026-12-20"),
    )
    .await
    .unwrap()
}

async fn set(pools: &mt_db::Pools, actor: mt_db::Actor, t: &Table, id: Uuid, patch: Value) {
    records::update(&pools.data, &t.schema(), actor, id, None, patch)
        .await
        .unwrap();
}

async fn create(
    pools: &mt_db::Pools,
    actor: mt_db::Actor,
    t: &Table,
    name: &str,
    trigger: Value,
    steps: Vec<Value>,
) -> Result<Automation, mt_core::AppError> {
    automations::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "tableId": t.id, "name": name, "trigger": trigger, "steps": steps })),
        false,
    )
    .await
}

/// 建好 → 发布 → 启用：能被事件触发的状态。
async fn live(
    pools: &mt_db::Pools,
    actor: mt_db::Actor,
    t: &Table,
    name: &str,
    trigger: Value,
    steps: Vec<Value>,
) -> Automation {
    let a = create(pools, actor, t, name, trigger, steps)
        .await
        .unwrap_or_else(|e| panic!("{name} 建不起来：{e:?}"));
    let a = automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    automations::patch(&pools.meta, a.id, input(json!({ "active": true })), TZ)
        .await
        .unwrap()
}

fn upd(t: &Table, title: &str) -> Value {
    json!({
        "key": "u",
        "type": "update_record",
        "config": { "tableId": t.id, "target": { "kind": "trigger" },
                    "fields": { fid(t, "标题").to_string(): title } }
    })
}

/// 最省事的一个步骤：给 Base 成员发条站内通知（不引用别的表，哪张表当上下文都合法）。
fn note() -> Value {
    json!({ "key": "n", "type": "send_notification",
            "config": { "to": { "kind": "base" }, "title": "有新记录" } })
}

fn ok_step() -> StepResult {
    StepResult {
        key: "u".into(),
        name: None,
        kind: StepType::UpdateRecord,
        status: StepStatus::Success,
        ms: 12,
        error: None,
        detail: Some(json!({ "updated": 1 })),
    }
}

/// 把一条自动化的下一拍改到一小时前，让它「到点了」。返回改之前的下一拍。
async fn force_due(pools: &mt_db::Pools, id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar(
        "UPDATE mt_meta.automation SET next_run_at = now() - interval '1 hour' \
         WHERE id = $1 RETURNING next_run_at",
    )
    .bind(id)
    .fetch_one(&pools.meta)
    .await
    .unwrap()
}

/// 日志里的时间只到毫秒
fn to_ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t - Duration::microseconds(i64::from(t.timestamp_subsec_micros() % 1000))
}

async fn next_run(pools: &mt_db::Pools, id: Uuid) -> Option<DateTime<Utc>> {
    sqlx::query_scalar("SELECT next_run_at FROM mt_meta.automation WHERE id = $1")
        .bind(id)
        .fetch_one(&pools.meta)
        .await
        .unwrap()
}

#[tokio::test]
async fn run_timing_is_frozen_when_claimed_even_if_republished() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let a = live(
        &pools,
        actor,
        &t,
        "长运行",
        json!({"type":"manual"}),
        vec![json!({"key":"drop","type":"drop_columns","config":{
            "input":"{{trigger.rows}}","columns":["备注"]
        }})],
    )
    .await;
    let enqueue = || automations::enqueue_manual(&pools.meta, a.id, None, actor.user_id);
    let first = enqueue().await.unwrap();
    let claimed = automations::claim_due(&pools.meta, 1).await.unwrap();
    assert_eq!(claimed[0].id, first);
    // 即使线上改成普通流程，仍在执行的数据流程也要保留原有时限。
    automations::replace(
        &pools.meta,
        a.id,
        input(
            json!({"tableId":t.id, "name":"短运行", "trigger":{"type":"manual"}, "steps":[note()]}),
        ),
        false,
        TZ,
    )
    .await
    .unwrap();
    automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    let second = enqueue().await.unwrap();
    let age = |id: Uuid, seconds: f64| {
        let meta = &pools.meta;
        async move {
            sqlx::query_scalar::<_, i32>(
                "UPDATE mt_meta.automation_run SET started_at=now()-make_interval(secs => $2)
                 WHERE id=$1 RETURNING stale_after_secs",
            )
            .bind(id)
            .bind(seconds)
            .fetch_one(meta)
            .await
            .unwrap()
        }
    };
    assert_eq!(age(first, 600.0).await, 7200);
    assert!(
        automations::claim_due(&pools.meta, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        automations::get_run(&pools.meta, a.id, first)
            .await
            .unwrap()
            .status,
        RunStatus::Running
    );
    age(first, 7201.0).await;
    let next = automations::claim_due(&pools.meta, 1).await.unwrap();
    assert_eq!(next[0].id, second);
    // 已被回收的旧执行者不能覆盖终态。
    automations::finish(&pools.meta, first, RunStatus::Success, &[], None)
        .await
        .unwrap();
    assert_eq!(
        automations::get_run(&pools.meta, a.id, first)
            .await
            .unwrap()
            .status,
        RunStatus::Failed
    );
    assert_eq!(age(second, 301.0).await, 300);
    assert!(
        automations::claim_due(&pools.meta, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        automations::get_run(&pools.meta, a.id, second)
            .await
            .unwrap()
            .status,
        RunStatus::Failed
    );
}

#[tokio::test]
async fn config_goes_through_draft_and_publish() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let t2 = tables::create(
        &pools.meta,
        &pools.ddl,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "另一张", "primaryFieldName": "标题" })),
    )
    .await
    .unwrap();

    // 新建：未发布、停用，但触发器 / 步骤已经能读回来
    let a = create(
        &pools,
        actor,
        &t,
        "催办",
        json!({ "type": "record_created" }),
        vec![upd(&t, "自动改过")],
    )
    .await
    .unwrap();
    assert!(a.published_at.is_none() && !a.has_draft && !a.active);
    assert!(a.last_run_at.is_none() && a.last_run_status.is_none() && a.next_run_at.is_none());
    assert_eq!(
        (a.trigger.kind(), a.steps.len()),
        (TriggerType::RecordCreated, 1)
    );
    assert_eq!(
        automations::list(&pools.meta, t.base_id)
            .await
            .unwrap()
            .len(),
        1
    );

    // 没发布：不能启用，也不能手动跑
    let on = input(json!({ "active": true }));
    let e = automations::patch(&pools.meta, a.id, on, TZ)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::AutomationNotPublished);
    let e = automations::enqueue_manual(&pools.meta, a.id, None, actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::AutomationNotPublished);

    // 引用校验：步骤里的表不在这个 Base、字段不存在、拿普通字段当按钮
    let e = create(
        &pools,
        actor,
        &t,
        "表不对",
        json!({ "type": "record_created" }),
        vec![json!({
            "key": "c", "type": "create_record",
            "config": { "tableId": Uuid::now_v7(),
                        "fields": { fid(&t, "标题").to_string(): "x" } } })],
    )
    .await
    .unwrap_err();
    assert_eq!(fld(&e), json!("steps[0].config.tableId"));
    let ghost = Uuid::now_v7().to_string();
    let e = create(
        &pools,
        actor,
        &t,
        "字段不对",
        json!({ "type": "record_created" }),
        vec![json!({
            "key": "c", "type": "create_record",
            "config": { "tableId": t2.id, "fields": { ghost.clone(): "x" } } })],
    )
    .await
    .unwrap_err();
    assert_eq!(fld(&e), json!(format!("steps[0].config.fields.{ghost}")));
    let e = create(
        &pools,
        actor,
        &t,
        "按钮不对",
        json!({ "type": "button_clicked", "config": { "fieldId": fid(&t, "标题") } }),
        vec![note()],
    )
    .await
    .unwrap_err();
    assert_eq!(fld(&e), json!("trigger.config.fieldId"));

    // 首次发布之前，整体替换就是直接改
    let v2 = input(json!({
        "tableId": t.id, "name": "催办 v2", "description": "改了名字",
        "trigger": { "type": "record_updated" }, "steps": [note()] }));
    let a2 = automations::replace(&pools.meta, a.id, v2, false, TZ)
        .await
        .unwrap();
    assert_eq!(
        (a2.name.as_str(), a2.description.as_deref(), a2.has_draft),
        ("催办 v2", Some("改了名字"), false)
    );
    assert!(a2.published_at.is_none() && a2.steps.len() == 1);

    // 发布 → 才能启用；改名立即生效
    let a3 = automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    assert!(a3.published_at.is_some() && !a3.has_draft && !a3.active);
    let a4 = automations::patch(
        &pools.meta,
        a.id,
        input(json!({ "active": true, "name": "催办 v2.1" })),
        TZ,
    )
    .await
    .unwrap();
    assert!(a4.active && a4.published_at.is_some());
    assert_eq!(a4.name, "催办 v2.1");

    // 发布之后再改：进草稿，线上的那份不动
    let draft = automations::replace(
        &pools.meta,
        a.id,
        input(json!({
            "tableId": t.id, "name": "催办 v2.1",
            "trigger": { "type": "record_created" }, "steps": [upd(&t, "来自草稿")] })),
        false,
        TZ,
    )
    .await
    .unwrap();
    assert!(draft.has_draft && draft.active);
    assert_eq!(draft.trigger.kind(), TriggerType::RecordCreated);
    assert_eq!(draft.steps.len(), 1);
    let on_air = automations::get_live(&pools.meta, a.id).await.unwrap();
    assert_eq!(on_air.trigger.kind(), TriggerType::RecordUpdated);
    assert!(on_air.steps.len() == 1 && on_air.has_draft);

    // 丢掉草稿 = 回到线上那份；没有草稿可丢也照样成功（合同 §4.5）
    let back = automations::delete_draft(&pools.meta, a.id).await.unwrap();
    assert!(!back.has_draft);
    assert_eq!(back.trigger.kind(), TriggerType::RecordUpdated);
    let again = automations::delete_draft(&pools.meta, a.id).await.unwrap();
    assert!(!again.has_draft);

    // 再改一次并发布：线上换成草稿，开关不动
    automations::replace(
        &pools.meta,
        a.id,
        input(json!({
            "tableId": t.id, "name": "催办 v2.1",
            "trigger": { "type": "record_created" }, "steps": [upd(&t, "来自草稿")] })),
        false,
        TZ,
    )
    .await
    .unwrap();
    let shipped = automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    assert!(shipped.active && !shipped.has_draft);
    assert_eq!(shipped.trigger.kind(), TriggerType::RecordCreated);
    assert_eq!(shipped.steps.len(), 1);
    assert!(shipped.published_at >= a3.published_at);

    // 删除是软删：读不回来，列表里也没有，再删一次 404
    automations::delete(&pools.meta, a.id).await.unwrap();
    let e = automations::get(&pools.meta, a.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);
    assert!(
        automations::list(&pools.meta, t.base_id)
            .await
            .unwrap()
            .is_empty()
    );
    let e = automations::delete(&pools.meta, a.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn calls_are_idempotent_and_bounded() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let manual = json!({"type":"manual"});
    let call = |id: Uuid| json!({"type":"run_automation","key":"child","config":{"automationId":id,"variables":{}}});
    let c = live(&pools, actor, &t, "丙", manual.clone(), vec![note()]).await;
    let b = live(&pools, actor, &t, "乙", manual.clone(), vec![call(c.id)]).await;
    let a = live(&pools, actor, &t, "甲", manual.clone(), vec![call(b.id)]).await;
    assert!(
        create(&pools, actor, &t, "超限", manual.clone(), vec![call(a.id)])
            .await
            .is_err()
    );
    let root = automations::enqueue_manual(&pools.meta, a.id, None, actor.user_id)
        .await
        .unwrap();
    let child = automations::enqueue_child(&pools.meta, root, "child", b.id, Default::default())
        .await
        .unwrap();
    assert_eq!(
        automations::enqueue_child(&pools.meta, root, "child", b.id, Default::default())
            .await
            .unwrap(),
        child
    );
    assert!(
        automations::enqueue_child(&pools.meta, child, "again", a.id, Default::default())
            .await
            .is_err()
    );
    let leaf = automations::enqueue_child(&pools.meta, child, "child", c.id, Default::default())
        .await
        .unwrap();
    assert!(
        automations::enqueue_child(&pools.meta, leaf, "more", a.id, Default::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn delete_snapshot_is_filtered_before_execution() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let amount = fid(&t, "金额");
    let a = live(&pools, actor, &t, "删除大额", json!({"type":"record_deleted","config":{"condition":group(vec![rule(amount,"gt",json!(100))])}}),vec![note()]).await;
    for n in [10., 500.] {
        let r = add_record(&pools, actor, &t, "已删", n).await;
        records::delete(&pools.data, &t.schema(), actor, r.id, None)
            .await
            .unwrap();
    }
    drain(&pools).await;
    let queued = runs(&pools, a.id).await;
    assert_eq!(queued.len(), 1);
    let (data, _) = automations::flow_input(&pools.meta, queued[0].id)
        .await
        .unwrap();
    assert_eq!(
        data["before"]["data"][amount.to_string()].as_f64(),
        Some(500.)
    );
    assert!(data["after"].is_null());
}

#[tokio::test]
async fn events_fan_out_and_conditions_are_pruned() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let (f_status, f_amount, f_done) = (fid(&t, "状态"), fid(&t, "金额"), fid(&t, "完成"));

    let any = live(
        &pools,
        actor,
        &t,
        "任何新记录",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await;
    let big = live(
        &pools, actor, &t, "大额才跑",
        json!({ "type": "record_created", "config": { "condition": group(vec![rule(f_amount, "gt", json!(100))]) } }),
        vec![note()],
    )
    .await;
    let watched = live(
        &pools,
        actor,
        &t,
        "改状态才跑",
        json!({ "type": "record_updated", "config": { "watchFieldIds": [f_status] } }),
        vec![note()],
    )
    .await;
    let enters = live(
        &pools, actor, &t, "勾上完成才跑",
        json!({ "type": "record_enters_condition", "config": { "condition": group(vec![json!({ "fieldId": f_done, "op": "is_checked" })]) } }),
        vec![note()],
    )
    .await;

    // 新建两条：无条件的两条都排、带条件的那条只排大额的
    let small = add_record(&pools, actor, &t, "小额", 10.0).await;
    let large = add_record(&pools, actor, &t, "大额", 500.0).await;
    drain(&pools).await;
    let any_runs = runs(&pools, any.id).await;
    assert_eq!(any_runs.len(), 2);
    assert_eq!(
        (
            any_runs[0].status,
            any_runs[0].trigger.kind,
            any_runs[0].trigger.record_id,
            any_runs[0].trigger.manual
        ),
        (
            RunStatus::Queued,
            TriggerType::RecordCreated,
            Some(large.id),
            false
        )
    );
    assert_eq!(
        runs(&pools, big.id).await[0].trigger.record_id,
        Some(large.id)
    );
    assert_eq!(runs(&pools, big.id).await.len(), 1);
    assert_eq!(runs(&pools, watched.id).await.len(), 0);
    assert_eq!(runs(&pools, enters.id).await.len(), 0);
    let _ = small;

    // 只改金额：没盯着这个字段，不跑；改状态：跑
    set(
        &pools,
        actor,
        &t,
        large.id,
        json!({ f_amount.to_string(): 7.0 }),
    )
    .await;
    drain(&pools).await;
    assert_eq!(runs(&pools, watched.id).await.len(), 0);
    set(
        &pools,
        actor,
        &t,
        large.id,
        json!({ f_status.to_string(): choice_id(&t, "状态", "进行中") }),
    )
    .await;
    drain(&pools).await;
    assert_eq!(runs(&pools, watched.id).await.len(), 1);

    // 进入条件：勾上才算，再勾一次不算；取消后重新勾上又算
    set(
        &pools,
        actor,
        &t,
        large.id,
        json!({ f_done.to_string(): true }),
    )
    .await;
    drain(&pools).await;
    assert_eq!(runs(&pools, enters.id).await.len(), 1);
    set(
        &pools,
        actor,
        &t,
        large.id,
        json!({ f_done.to_string(): false }),
    )
    .await;
    drain(&pools).await;
    assert_eq!(runs(&pools, enters.id).await.len(), 1);
    set(
        &pools,
        actor,
        &t,
        large.id,
        json!({ f_done.to_string(): true }),
    )
    .await;
    drain(&pools).await;
    assert_eq!(runs(&pools, enters.id).await.len(), 2);

    // 停用之后不再扇出
    automations::patch(&pools.meta, any.id, input(json!({ "active": false })), TZ)
        .await
        .unwrap();
    add_record(&pools, actor, &t, "停用之后", 1.0).await;
    drain(&pools).await;
    assert_eq!(runs(&pools, any.id).await.len(), 2);

    // 认领：不同自动化并行、同一自动化一次一条；停用那条排队中的被记成失败
    let (left, right) = tokio::join!(
        automations::claim_due(&pools.meta, 10),
        automations::claim_due(&pools.meta, 10)
    );
    let mut claimed = left.unwrap();
    claimed.extend(right.unwrap());
    assert_eq!(claimed.len(), 3);
    let ids: Vec<Uuid> = claimed.iter().map(|c| c.automation.id).collect();
    for id in [big.id, watched.id, enters.id] {
        assert!(ids.contains(&id), "{id}");
    }
    let c = claimed
        .iter()
        .find(|c| c.automation.id == enters.id)
        .unwrap()
        .id;
    let any_runs = runs(&pools, any.id).await;
    assert!(any_runs.iter().all(|r| r.status == RunStatus::Failed));
    assert!(
        any_runs[0].error.as_ref().unwrap().message.contains("停用"),
        "{}",
        any_runs[0].error.as_ref().unwrap().message
    );
    assert_eq!(
        automations::claim_due(&pools.meta, 10).await.unwrap().len(),
        0
    );
    let one = automations::get_run(&pools.meta, enters.id, c)
        .await
        .unwrap();
    assert_eq!(
        (one.status, one.started_at.is_some()),
        (RunStatus::Running, true)
    );

    // 这条结束，同一自动化的下一条才轮得到
    automations::finish(&pools.meta, c, RunStatus::Success, &[ok_step()], None)
        .await
        .unwrap();
    let next = automations::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!((next[0].automation.id, next[0].id != c), (enters.id, true));
    let done = automations::get_run(&pools.meta, enters.id, c)
        .await
        .unwrap();
    assert_eq!(
        (
            done.status,
            done.steps.len(),
            done.finished_at.is_some(),
            done.error.is_none()
        ),
        (RunStatus::Success, 1, true, true)
    );
    assert_eq!(done.steps[0].detail.as_ref().unwrap()["updated"], json!(1));

    // 失败：记下是哪一步、为什么；步骤日志里只有状态 / 耗时 / 错误
    let failed = StepResult {
        key: "u".into(),
        name: Some("更新记录".into()),
        kind: StepType::UpdateRecord,
        status: StepStatus::Failed,
        ms: 3,
        error: Some("字段不存在".into()),
        detail: None,
    };
    let err = RunError {
        step: "u".into(),
        step_name: Some("更新记录".into()),
        message: "字段不存在".into(),
    };
    automations::finish(
        &pools.meta,
        next[0].id,
        RunStatus::Failed,
        &[failed],
        Some(&err),
    )
    .await
    .unwrap();
    let bad = automations::get_run(&pools.meta, enters.id, next[0].id)
        .await
        .unwrap();
    assert_eq!(bad.status, RunStatus::Failed);
    assert_eq!(bad.error.as_ref().unwrap().step, "u");
    assert_eq!(bad.steps[0].error.as_deref(), Some("字段不存在"));
    // 节点名随日志存下来，运行日志里显示「更新记录」而不是只显示 key
    assert_eq!(bad.steps[0].name.as_deref(), Some("更新记录"));
    assert_eq!(
        bad.error.as_ref().unwrap().step_name.as_deref(),
        Some("更新记录")
    );
    let statuses: Vec<RunStatus> = runs(&pools, enters.id)
        .await
        .iter()
        .map(|r| r.status)
        .collect();
    assert_eq!(statuses, vec![RunStatus::Failed, RunStatus::Success]);
}

#[tokio::test]
async fn manual_button_and_rerun() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let rec = add_record(&pools, actor, &t, "要催的", 1.0).await;

    // 按钮字段绑定的自动化必须存在
    let a = create(
        &pools,
        actor,
        &t,
        "催办",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await
    .unwrap();
    let btn_input = |automation_id: Uuid| {
        input(json!({
            "name": "催一下", "type": "button",
            "options": { "label": "催一下", "color": "blue", "automationId": automation_id } }))
    };
    let e = tables::add_field(&pools.meta, t.id, actor.user_id, btn_input(Uuid::now_v7()))
        .await
        .unwrap_err();
    assert_eq!(fld(&e), json!("options.automationId"));
    // 别的 Base 里的自动化也不行
    let base2 = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b2-{}", tail()) })),
    )
    .await
    .unwrap();
    let t2 = tables::create(
        &pools.meta,
        &pools.ddl,
        base2.id,
        actor.user_id,
        input(json!({ "name": "别的 Base", "primaryFieldName": "标题" })),
    )
    .await
    .unwrap();
    let foreign = automations::create(
        &pools.meta,
        base2.id,
        actor.user_id,
        input(json!({ "tableId": t2.id, "name": "别的", "trigger": { "type": "record_created" }, "steps": [note()] })),
        false,
    )
    .await
    .unwrap();
    let e = tables::add_field(&pools.meta, t.id, actor.user_id, btn_input(foreign.id))
        .await
        .unwrap_err();
    assert_eq!(fld(&e), json!("options.automationId"));
    let btn = tables::add_field(&pools.meta, t.id, actor.user_id, btn_input(a.id))
        .await
        .unwrap();
    assert_eq!(btn.ty, mt_core::field::FieldType::Button);

    // 把触发器换成这个按钮：没发布、停用的时候点 → 409 AUTOMATION_NOT_ACTIVE
    let a = automations::replace(
        &pools.meta,
        a.id,
        input(json!({
            "tableId": t.id, "name": "催办",
            "trigger": { "type": "button_clicked", "config": { "fieldId": btn.id } },
            "steps": [upd(&t, "催过了")] })),
        false,
        TZ,
    )
    .await
    .unwrap();
    let a = automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    let e = automations::enqueue_button(&pools.meta, a.id, rec.id, btn.id, actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::AutomationNotActive);
    let a = automations::patch(&pools.meta, a.id, input(json!({ "active": true })), TZ)
        .await
        .unwrap();
    assert!(a.active);

    // 同人、同记录、同字段 1 秒内合并成一条
    let (first, merged) =
        automations::enqueue_button(&pools.meta, a.id, rec.id, btn.id, actor.user_id)
            .await
            .unwrap();
    assert!(!merged);
    let (again, merged) =
        automations::enqueue_button(&pools.meta, a.id, rec.id, btn.id, actor.user_id)
            .await
            .unwrap();
    assert!(merged && again == first);
    let run = automations::get_run(&pools.meta, a.id, first)
        .await
        .unwrap();
    assert_eq!(
        (
            run.trigger.kind,
            run.trigger.field_id,
            run.trigger.record_id,
            run.trigger.manual
        ),
        (
            TriggerType::ButtonClicked,
            Some(btn.id),
            Some(rec.id),
            false
        )
    );

    // 手动跑：定时触发器不用带记录，停用了也能跑；带记录反而报错
    let sched = automations::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({
            "tableId": t.id, "name": "每天",
            "trigger": { "type": "schedule", "config": { "every": "day", "time": "09:00" } },
            "steps": [note()] })),
        false,
    )
    .await
    .unwrap();
    let sched = automations::publish(&pools.meta, sched.id, TZ)
        .await
        .unwrap();
    assert!(!sched.active);
    let e = automations::enqueue_manual(&pools.meta, sched.id, Some(rec.id), actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(fld(&e), json!("recordId"));
    let timed = automations::enqueue_manual(&pools.meta, sched.id, None, actor.user_id)
        .await
        .unwrap();
    let run = automations::get_run(&pools.meta, sched.id, timed)
        .await
        .unwrap();
    assert!(run.trigger.manual && run.trigger.time.is_some());
    assert_eq!(run.trigger.record_id, None);

    // 记录类触发器必须带一条记录
    let rc = live(
        &pools,
        actor,
        &t,
        "记录来了",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await;
    let e = automations::enqueue_manual(&pools.meta, rc.id, None, actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(fld(&e), json!("recordId"));
    let manual = automations::enqueue_manual(&pools.meta, rc.id, Some(rec.id), actor.user_id)
        .await
        .unwrap();
    let run = automations::get_run(&pools.meta, rc.id, manual)
        .await
        .unwrap();
    assert_eq!(
        (run.trigger.manual, run.trigger.record_id),
        (true, Some(rec.id))
    );

    // 重新运行 = 用同样的上下文再排一条；别人的运行日志读不到、也不能拿它重跑
    let again = automations::rerun(&pools.meta, rc.id, manual, actor.user_id)
        .await
        .unwrap();
    assert_ne!(again, manual);
    let run = automations::get_run(&pools.meta, rc.id, again)
        .await
        .unwrap();
    assert_eq!(
        (run.trigger.manual, run.trigger.record_id, run.status),
        (true, Some(rec.id), RunStatus::Queued)
    );
    let e = automations::get_run(&pools.meta, sched.id, again)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);
    let e = automations::rerun(&pools.meta, sched.id, again, actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);

    // 停用的手动运行照样能被认领（手动的不看开关）
    let claimed = automations::claim_due(&pools.meta, 10).await.unwrap();
    let claimed_ids: Vec<Uuid> = claimed.iter().map(|c| c.id).collect();
    assert_eq!(claimed_ids.len(), 3, "{claimed_ids:?}");
    assert!(claimed_ids.contains(&timed) && claimed_ids.contains(&first));
    let _ = a;
}

#[tokio::test]
async fn schedule_ticks_relative_reminders_and_orphans() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;

    // 启用时就算出了下一拍
    let daily = live(
        &pools,
        actor,
        &t,
        "每天",
        json!({ "type": "schedule", "config": { "every": "day", "time": "09:00" } }),
        vec![note()],
    )
    .await;
    let first = next_run(&pools, daily.id).await.unwrap();
    assert!(first > Utc::now());
    // 对外的形状也带出这一拍（启用之后取一次）
    assert_eq!(
        automations::get(&pools.meta, daily.id)
            .await
            .unwrap()
            .next_run_at,
        Some(first)
    );

    // 到点了：排一条，下一拍往后推；trigger.time 是这一拍的时刻
    let due = to_ms(force_due(&pools, daily.id).await);
    let (n, relative) = automations::enqueue_due(&pools.meta, Utc::now(), TZ, 10)
        .await
        .unwrap();
    assert_eq!((n, relative.len()), (1, 0));
    let run = &runs(&pools, daily.id).await[0];
    assert_eq!(
        (run.status, run.trigger.manual, run.trigger.time),
        (RunStatus::Queued, false, Some(due))
    );
    let pushed = next_run(&pools, daily.id).await.unwrap();
    assert!(pushed > Utc::now());
    // 没到点就不动
    let (n, relative) = automations::enqueue_due(&pools.meta, Utc::now(), TZ, 10)
        .await
        .unwrap();
    assert_eq!((n, relative.len()), (0, 0));
    assert_eq!(runs(&pools, daily.id).await.len(), 1);

    // 相对日期：到点了不直接排队，交给 worker 去扫记录；同一条记录同一天只提醒一次
    let rel = live(
        &pools,
        actor,
        &t,
        "截止前三天",
        json!({
            "type": "relative_date",
            "config": { "fieldId": fid(&t, "截止日"), "daysBefore": 3, "time": "08:30" } }),
        vec![note()],
    )
    .await;
    assert_eq!(runs(&pools, rel.id).await.len(), 0);
    let due = to_ms(force_due(&pools, rel.id).await);
    let (n, relative) = automations::enqueue_due(&pools.meta, Utc::now(), TZ, 10)
        .await
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(relative.len(), 1);
    assert_eq!(relative[0].automation_id, rel.id);
    assert_eq!(
        (relative[0].at, relative[0].date),
        (due, due.with_timezone(&TZ).date_naive())
    );
    let rec = add_record(&pools, actor, &t, "要到期", 1.0).await;
    // 顺手把这条记录的事件消化掉，免得后面新建的自动化把它也当成「刚来的记录」
    drain(&pools).await;
    assert!(
        automations::mark_fired(&pools.meta, rel.id, rec.id, "2026-12-08")
            .await
            .unwrap()
    );
    assert!(
        !automations::mark_fired(&pools.meta, rel.id, rec.id, "2026-12-08")
            .await
            .unwrap()
    );
    assert!(
        automations::mark_fired(&pools.meta, rel.id, rec.id, "2026-12-09")
            .await
            .unwrap()
    );

    // 执行方失联的 running 会被收掉，免得这条自动化一直被卡住
    let claimed = automations::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].automation.id, daily.id);
    sqlx::query(
        "UPDATE mt_meta.automation_run SET started_at = now() - interval '10 minutes' WHERE id = $1",
    )
    .bind(claimed[0].id)
    .execute(&pools.meta)
    .await
    .unwrap();
    assert!(
        automations::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let run = &runs(&pools, daily.id).await[0];
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.finished_at.is_some());
    assert!(
        run.error.as_ref().unwrap().message.contains("失联"),
        "{}",
        run.error.as_ref().unwrap().message
    );

    // 停用后排队中的运行不会再跑：下一轮认领时记成失败
    let rc = live(
        &pools,
        actor,
        &t,
        "记录来了",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await;
    add_record(&pools, actor, &t, "来不及跑", 1.0).await;
    drain(&pools).await;
    assert_eq!(runs(&pools, rc.id).await.len(), 1);
    automations::patch(&pools.meta, rc.id, input(json!({ "active": false })), TZ)
        .await
        .unwrap();
    assert!(
        automations::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let run = &runs(&pools, rc.id).await[0];
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_ref().unwrap().step, "");
    assert!(
        run.error.as_ref().unwrap().message.contains("停用"),
        "{}",
        run.error.as_ref().unwrap().message
    );

    // 删掉自动化也一样
    let gone = live(
        &pools,
        actor,
        &t,
        "马上删",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await;
    add_record(&pools, actor, &t, "再建一条", 1.0).await;
    drain(&pools).await;
    assert_eq!(runs(&pools, gone.id).await.len(), 1);
    automations::delete(&pools.meta, gone.id).await.unwrap();
    assert!(
        automations::claim_due(&pools.meta, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // 删掉的自动化：排队项被结算成失败；它的运行日志跟着不可见（404）
    let status: String =
        sqlx::query_scalar("SELECT status FROM mt_meta.automation_run WHERE automation_id = $1")
            .bind(gone.id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(status, "failed");
    let gone_runs = automations::list_runs(
        &pools.meta,
        gone.id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: None,
        },
    )
    .await;
    assert_eq!(
        gone_runs.unwrap_err().code,
        mt_core::error::ErrorCode::ResourceNotFound
    );

    // 过期的运行日志清掉（去重键没到期，不动）
    sqlx::query(
        "UPDATE mt_meta.automation_run SET created_at = now() - interval '40 days' \
         WHERE automation_id = $1",
    )
    .bind(rc.id)
    .execute(&pools.meta)
    .await
    .unwrap();
    assert_eq!(
        automations::prune(&pools.meta, Utc::now() - Duration::days(30))
            .await
            .unwrap(),
        (1, 0)
    );
    assert!(runs(&pools, rc.id).await.is_empty());
    assert_eq!(runs(&pools, daily.id).await.len(), 1);
}

#[tokio::test]
async fn runs_page_by_cursor_and_cascade_with_table_and_base() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let rc = live(
        &pools,
        actor,
        &t,
        "记录来了",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await;
    for title in ["一", "二", "三"] {
        add_record(&pools, actor, &t, title, 1.0).await;
    }
    drain(&pools).await;
    let all = runs(&pools, rc.id).await;
    assert_eq!(all.len(), 3);
    assert!(all[0].created_at >= all[1].created_at && all[1].created_at >= all[2].created_at);

    // 游标翻页：新的在前，每页 limit 条，最后一页没有下一页
    let (page, next) = automations::list_runs(
        &pools.meta,
        rc.id,
        &RunQuery {
            limit: 2,
            cursor: None,
            status: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(page.len(), 2);
    let next = next.unwrap();
    let cursor = mt_core::history::Cursor {
        at: page[1].created_at,
        id: page[1].id,
    }
    .encode();
    assert_eq!(next, cursor);
    let (rest, next) = automations::list_runs(
        &pools.meta,
        rc.id,
        &RunQuery {
            limit: 2,
            cursor: Some(mt_core::history::Cursor::decode(&next).unwrap()),
            status: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].id, all[2].id);
    assert!(next.is_none());

    // 按状态筛；认领一条并写回成功
    let queued = automations::list_runs(
        &pools.meta,
        rc.id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: Some(RunStatus::Queued),
        },
    )
    .await
    .unwrap()
    .0;
    assert_eq!(queued.len(), 3);
    let claimed = automations::claim_due(&pools.meta, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    automations::finish(&pools.meta, claimed[0].id, RunStatus::Success, &[], None)
        .await
        .unwrap();
    let won = automations::list_runs(
        &pools.meta,
        rc.id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: Some(RunStatus::Success),
        },
    )
    .await
    .unwrap()
    .0;
    assert_eq!(won.len(), 1);
    assert_eq!(won[0].id, claimed[0].id);
    assert!(won[0].steps.is_empty());
    // 最近一次运行
    let after = automations::get(&pools.meta, rc.id).await.unwrap();
    // 最近一次运行 = 最新排的那条（它还在排队）；刚跑完的是最早的那条
    assert_eq!(after.last_run_status, Some(RunStatus::Queued));
    assert_eq!(after.last_run_at, Some(all[0].created_at));
    assert_eq!(won[0].created_at, all[2].created_at);

    // 删表：挂在表上的自动化一起软删
    tables::delete(&pools.meta, t.id).await.unwrap();
    let e = automations::get(&pools.meta, rc.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);
    assert!(
        automations::list(&pools.meta, t.base_id)
            .await
            .unwrap()
            .is_empty()
    );
    let e = automations::list_runs(
        &pools.meta,
        rc.id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);

    // 删 Base 也一样
    let base2 = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b3-{}", tail()) })),
    )
    .await
    .unwrap();
    let t2 = tables::create(
        &pools.meta,
        &pools.ddl,
        base2.id,
        actor.user_id,
        input(json!({ "name": "另一张", "primaryFieldName": "标题" })),
    )
    .await
    .unwrap();
    let a2 = create(
        &pools,
        actor,
        &t2,
        "跟着 Base 走",
        json!({ "type": "record_created" }),
        vec![note()],
    )
    .await
    .unwrap();
    assert!(a2.base_id == base2.id);
    bases::delete(&pools.meta, base2.id).await.unwrap();
    let e = automations::get(&pools.meta, a2.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceNotFound);
    assert!(
        automations::list(&pools.meta, base2.id)
            .await
            .unwrap()
            .is_empty()
    );
}
