//! V2 甘特依赖：图校验（真库）、跨路径闸门、events 连线 / 冲突、清理。
//! 跑真 PostgreSQL（TEST_DATABASE_URL，库名必须以 _test 结尾）。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::events::EventsQuery;
use mt_core::meta::{Table, View};
use mt_core::record::{BulkRequest, Record};
use mt_core::scope::Scope;
use mt_core::trash::TrashKind;
use mt_db::{Actor, Pools, records, tables, trash, views};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// 一张带「前置」自关联字段的任务表 + 配好前置字段的甘特视图。
async fn setup(pools: &Pools, actor: Actor) -> (Table, View, Uuid) {
    let t = task_table(pools, actor).await;
    tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "前置", "type": "link", "options": { "tableId": t.id, "bidirectional": false } })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let view = gantt_view(pools, actor, &t).await;
    let pre = fid(&t, "前置");
    (t, view, pre)
}

async fn gantt_view(pools: &Pools, actor: Actor, t: &Table) -> View {
    views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({
            "type": "gantt", "name": "甘特",
            "config": { "startFieldId": fid(t, "截止日"), "endFieldId": fid(t, "截止日"),
                        "predecessorFieldId": fid(t, "前置") }
        })),
    )
    .await
    .unwrap()
}

/// 三条任务：甲 1/5、乙 1/6、丙 1/7（都没有前置）。
async fn three_tasks(pools: &Pools, actor: Actor, t: &Table) -> Vec<Record> {
    let mut out = Vec::new();
    for (title, day) in [
        ("甲", "2026-01-05"),
        ("乙", "2026-01-06"),
        ("丙", "2026-01-07"),
    ] {
        out.push(
            records::insert(
                &pools.data,
                &t.schema(),
                actor,
                new_record(t, title, "待办", 0.0, day),
            )
            .await
            .unwrap(),
        );
    }
    out
}

fn set_pre(t: &Table, _record: &Record, preds: &[&Record]) -> Value {
    let ids: Vec<String> = preds.iter().map(|p| p.id.to_string()).collect();
    json!({ fid(t, "前置").to_string(): ids })
}

fn pre_of(t: &Table, rec: &Record) -> BTreeSet<Uuid> {
    v(rec, fid(t, "前置"))
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                .collect()
        })
        .unwrap_or_default()
}

fn window(from: &str, to: &str) -> EventsQuery {
    input(json!({ "from": from, "to": to }))
}

/// 这个前置字段名下的边属性条数（其它测试并行跑，只数自己的）。
async fn edges(pools: &Pools, pre: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM mt_data.dependency_edge WHERE field_id = $1")
        .bind(pre)
        .fetch_one(&pools.data)
        .await
        .unwrap()
}

#[tokio::test]
async fn v2_1_chain_then_closing_edge_is_rejected_and_nothing_changes() {
    let (pools, actor) = run!();
    let (t, _view, pre) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    let b = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b]),
    )
    .await
    .unwrap();

    // 甲 → 乙 → 丙 之后再想加 丙 → 甲：拒绝，点名环上的记录
    let e = records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&c]),
    )
    .await
    .expect_err("会成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    let details = e.details.clone().unwrap_or(Value::Null);
    assert_eq!(details["field"], format!("data.{pre}"));
    assert_eq!(details["reason"], "dependency_cycle");
    assert!(e.message.contains("循环依赖"), "{}", e.message);
    let a_after = records::get(&pools.data, &t.schema(), a.id).await.unwrap();
    assert!(pre_of(&t, &a_after).is_empty(), "被拒的写入一行都不留");
    assert_eq!(a_after.version, a.version, "版本也没动");
}

#[tokio::test]
async fn v2_1_self_loop_is_rejected_on_the_spot() {
    let (pools, actor) = run!();
    let (t, _view, pre) = setup(&pools, actor).await;
    let [a, _, _] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    let e = records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&a]),
    )
    .await
    .expect_err("不能以自己为前置");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    assert!(e.message.contains("自己"), "{}", e.message);
    assert_eq!(e.details.unwrap()["field"], format!("data.{pre}"));
}

#[tokio::test]
async fn v2_1_concurrent_opposite_edges_let_exactly_one_through() {
    let (pools, actor) = run!();
    let (t, _view, _pre) = setup(&pools, actor).await;
    let [a, b, _] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    // 事务 A 先拿到这张表的图修改锁（与写路径同一把：'mtable.dep:<tableId>'），在里面写下 乙 ← 甲
    // （记录里的键是字段的 data 短键，检环也按它读），但先不提交——模拟一个正在改依赖边、还没提交的并发写。
    let mut holder = pools.data.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('mtable.dep:' || $1::text, 0))")
        .bind(t.id)
        .execute(&mut *holder)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_data.record SET data = jsonb_set(data, ARRAY[$2::text], $3::jsonb) WHERE id = $1")
        .bind(b.id)
        .bind(field(&t, "前置").key.clone())
        .bind(json!([a.id.to_string()]))
        .execute(&mut *holder)
        .await
        .unwrap();

    // 事务 B 走正常写路径写反向边 甲 ← 乙：必须卡在锁上，直到 A 提交
    let writer = tokio::spawn({
        let (data, schema) = (pools.data.clone(), t.schema());
        let patch = set_pre(&t, &a, &[&b]);
        async move { records::update(&data, &schema, actor, a.id, None, patch).await }
    });
    let mut waiting = false;
    for _ in 0..200 {
        let waiting_locks: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted",
        )
        .fetch_one(&pools.data)
        .await
        .unwrap();
        if waiting_locks > 0 {
            waiting = true;
            break;
        }
        assert!(!writer.is_finished(), "A 持锁期间 B 不该完成");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(waiting, "B 应在 advisory 锁上等待，而不是绕过去各自检环");
    holder.commit().await.unwrap();

    // A 的边已提交：B 拿到锁后按最终边集检环 → 恰一个成功
    let e = writer
        .await
        .unwrap()
        .expect_err("B 晚到：甲 ← 乙 与已提交的 乙 ← 甲 成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    let (a2, b2) = (
        records::get(&pools.data, &t.schema(), a.id).await.unwrap(),
        records::get(&pools.data, &t.schema(), b.id).await.unwrap(),
    );
    assert!(pre_of(&t, &a2).is_empty(), "被拒的一行都不留");
    assert_eq!(
        pre_of(&t, &b2),
        [a.id].into_iter().collect(),
        "先到的那条留下"
    );
}

/// review-v2 MINOR-2：从前置列表里摘掉一条边，它的类型 / 缓冲属性同事务清掉；日后重新连上按默认 FS / 0 起算。
#[tokio::test]
async fn removing_a_predecessor_deletes_its_edge_attributes() {
    let (pools, actor) = run!();
    let (t, view, pre) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    let b = records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a, &c]),
    )
    .await
    .unwrap();
    for from in [a.id, c.id] {
        sqlx::query(
            "INSERT INTO mt_data.dependency_edge (field_id, from_record_id, to_record_id, kind, lag_days) VALUES ($1, $2, $3, 'SS', 3)",
        )
        .bind(pre)
        .bind(from)
        .bind(b.id)
        .execute(&pools.data)
        .await
        .unwrap();
    }
    assert_eq!(edges(&pools, pre).await, 2);
    // 摘掉 丙 → 乙：只剩 甲 → 乙 的属性
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    let left: Vec<Uuid> = sqlx::query_scalar(
        "SELECT from_record_id FROM mt_data.dependency_edge WHERE field_id = $1",
    )
    .bind(pre)
    .fetch_all(&pools.data)
    .await
    .unwrap();
    assert_eq!(left, vec![a.id], "摘掉的边属性一起清掉");
    // 批量路径也一样：一次批量把 甲 → 乙 换成 丙 → 乙
    let b = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    let req: BulkRequest = input(json!({ "updates": [
        { "id": b.id, "data": set_pre(&t, &b, &[&c]) },
    ] }));
    records::bulk(&pools.data, &t.schema(), actor, req)
        .await
        .unwrap();
    assert_eq!(edges(&pools, pre).await, 0, "甲 → 乙 的属性随边一起没了");
    // 重新连上 丙 → 乙：按默认 FS / 0
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a, &c]),
    )
    .await
    .unwrap();
    let r = views::events_data_in(
        &pools.data,
        &t.schema(),
        &view,
        &window("2026-01-01", "2026-01-31"),
        TZ,
        &Scope::all(),
    )
    .await
    .unwrap();
    let kinds: Vec<(Uuid, mt_core::dependency::DependencyKind, i32)> = r
        .dependencies
        .iter()
        .map(|e| (e.from_record_id, e.kind, e.lag_days))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (a.id, mt_core::dependency::DependencyKind::FS, 0),
            (c.id, mt_core::dependency::DependencyKind::FS, 0),
        ],
        "重新连上的边不复活旧的 SS / 3"
    );
}

/// review-v2 HIGH-1：环经过当前身份看不见的记录（行级权限隐藏 丁）→ 报错消息里占位、details 里没有它的 ID。
#[tokio::test]
async fn v2_2_cycle_through_a_row_hidden_record_leaks_neither_name_nor_id() {
    let (pools, actor) = run!();
    let (t, _view, _pre) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    let d = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "丁", "待办", 0.0, "2026-01-08"),
    )
    .await
    .unwrap();
    // 环体 甲 → 丁 → 乙 → 丙（丁 以 甲 为前置、乙 以 丁、丙 以 乙），只差 丙 → 甲 这条边
    for (succ, preds) in [(&d, &[&a]), (&b, &[&d]), (&c, &[&b])] {
        records::update(
            &pools.data,
            &t.schema(),
            actor,
            succ.id,
            None,
            set_pre(&t, succ, preds),
        )
        .await
        .unwrap();
    }
    let scope = Scope {
        row_filter: Some(input(group(vec![rule(
            fid(&t, "标题"),
            "neq",
            json!("丁"),
        )]))),
        ..Scope::all()
    };
    // 甲 再以 丙 为前置 → 甲 → 丁 → 乙 → 丙 → 甲，环上有被藏的 丁
    let e = records::update_in(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&c]),
        &scope,
        TZ,
    )
    .await
    .expect_err("会成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    assert!(
        !e.message.contains('丁'),
        "被藏记录的名字不进消息：{}",
        e.message
    );
    assert!(
        e.message.contains(mt_core::dependency::HIDDEN_RECORD),
        "{}",
        e.message
    );
    let details = e.details.clone().unwrap_or(Value::Null);
    assert_eq!(details["reason"], "dependency_cycle");
    let ids: Vec<String> = details["records"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        ids.contains(&a.id.to_string())
            && ids.contains(&b.id.to_string())
            && ids.contains(&c.id.to_string())
    );
    let shown = serde_json::to_string(&(&e.message, &e.details)).unwrap();
    let hidden_id = d.id.to_string();
    assert!(
        !shown.contains(&hidden_id) && !ids.contains(&hidden_id),
        "被藏记录的 ID 一个都不出现：{shown}"
    );
    let a2 = records::get(&pools.data, &t.schema(), a.id).await.unwrap();
    assert!(pre_of(&t, &a2).is_empty(), "被拒的写入一行都不留");
}

/// 配置前置字段时扫既有边（scan_dependency_tx 也走 access）：环上有被藏记录同样不点名。
#[tokio::test]
async fn configuring_with_a_hidden_record_on_the_cycle_hides_it_too() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "前置", "type": "link", "options": { "tableId": t.id, "bidirectional": false } })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    let d = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "丁", "待办", 0.0, "2026-01-08"),
    )
    .await
    .unwrap();
    // 环体 甲 → 丁 → 乙 → 丙 → 甲（丁 以 甲 为前置、乙 以 丁、丙 以 乙、甲 以 丙）
    for (succ, preds) in [(&d, &[&a]), (&b, &[&d]), (&c, &[&b]), (&a, &[&c])] {
        records::update(
            &pools.data,
            &t.schema(),
            actor,
            succ.id,
            None,
            set_pre(&t, succ, preds),
        )
        .await
        .unwrap();
    }
    let scope = Scope {
        row_filter: Some(input(group(vec![rule(
            fid(&t, "标题"),
            "neq",
            json!("丁"),
        )]))),
        ..Scope::all()
    };
    let e = views::create_view_scoped(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "gantt", "name": "甘特", "config": {
            "startFieldId": fid(&t, "截止日"), "predecessorFieldId": fid(&t, "前置") } })),
        Some((&scope, TZ)),
    )
    .await
    .expect_err("既有边成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    assert!(!e.message.contains('丁'), "{}", e.message);
    assert!(e.message.contains(mt_core::dependency::HIDDEN_RECORD));
    assert!(
        !serde_json::to_string(&(&e.message, &e.details))
            .unwrap()
            .contains(&d.id.to_string())
    );
    // 不带身份（系统路径 / 普通内部调用）：照常点名
    let e = views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "gantt", "name": "甘特", "config": {
            "startFieldId": fid(&t, "截止日"), "predecessorFieldId": fid(&t, "前置") } })),
    )
    .await
    .expect_err("既有边成环");
    assert!(e.message.contains('丁'), "{}", e.message);
}

#[tokio::test]
async fn v2_1_bulk_is_judged_on_the_final_edge_set() {
    let (pools, actor) = run!();
    let (t, _view, _) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b]),
    )
    .await
    .unwrap();
    let b = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    assert!(a.id < b.id, "批量按 id 排序处理：甲的改动先于乙落下去");
    // 同一批里：先给甲加 丙 → 甲（此刻 乙 → 丙 还在，中间态成环），再拆掉 甲 → 乙。最终边集合法。
    let req: BulkRequest = input(json!({ "updates": [
        { "id": a.id, "data": set_pre(&t, &a, &[&c]) },
        { "id": b.id, "data": set_pre(&t, &b, &[]) },
    ] }));
    records::bulk(&pools.data, &t.schema(), actor, req)
        .await
        .unwrap();
    let (a2, b2) = (
        records::get(&pools.data, &t.schema(), a.id).await.unwrap(),
        records::get(&pools.data, &t.schema(), b.id).await.unwrap(),
    );
    assert_eq!(pre_of(&t, &a2), [c.id].into_iter().collect());
    assert!(pre_of(&t, &b2).is_empty());

    // 最终态成环：整批回滚
    let req: BulkRequest = input(json!({ "updates": [
        { "id": b.id, "data": set_pre(&t, &b2, &[&a]) },
    ] }));
    let e = records::bulk(&pools.data, &t.schema(), actor, req)
        .await
        .expect_err("乙 → 甲 与 甲 → 丙 → 乙 成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    let b3 = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    assert!(pre_of(&t, &b3).is_empty(), "整批回滚");
}

#[tokio::test]
async fn configuring_the_field_scans_existing_edges() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "前置", "type": "link", "options": { "tableId": t.id, "bidirectional": false } })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let [a, b, _] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    // 还没配成依赖字段：两个方向都能写（不是依赖字段就不校验）
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&b]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();

    // 建视图时就指到这个字段：既有边成环，拒绝
    let e = views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "gantt", "name": "甘特", "config": {
            "startFieldId": fid(&t, "截止日"), "predecessorFieldId": fid(&t, "前置") } })),
    )
    .await
    .expect_err("既有边成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);

    // 先建一个不带前置的甘特视图，再 patch 配置：同样拒绝
    let view = views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "gantt", "name": "甘特", "config": { "startFieldId": fid(&t, "截止日") } })),
    )
    .await
    .unwrap();
    let e = tables::patch_view(
        &pools.meta,
        view.id,
        input(json!({ "config": { "predecessorFieldId": fid(&t, "前置") } })),
    )
    .await
    .expect_err("既有边成环");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
    let unchanged = views::get_view(&pools.meta, view.id).await.unwrap();
    assert!(unchanged.config.predecessor_field_id.is_none());

    // 拆掉一条边后再配：成功，此后写路径开始校验
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[]),
    )
    .await
    .unwrap();
    tables::patch_view(
        &pools.meta,
        view.id,
        input(json!({ "config": { "predecessorFieldId": fid(&t, "前置") } })),
    )
    .await
    .unwrap();
    let e = records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&b]),
    )
    .await
    .expect_err("配置后写路径开始校验");
    assert_eq!(e.code, ErrorCode::DependencyCycle);
}

#[tokio::test]
async fn trash_restore_drops_predecessors_and_preserves_later_dependency_edits() {
    let (pools, actor) = run!();
    let (t, _view, _) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b]),
    )
    .await
    .unwrap();
    let b = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    assert_eq!(pre_of(&t, &b), [a.id].into_iter().collect());
    records::delete(&pools.data, &t.schema(), actor, b.id, Some(b.version))
        .await
        .unwrap();
    // 乙在回收站：丙的前置被摘掉；此时给甲加 丙 → 甲 合法
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        a.id,
        None,
        set_pre(&t, &a, &[&c]),
    )
    .await
    .unwrap();
    let restored = trash::restore(&pools, TrashKind::Record, b.id, actor.user_id)
        .await
        .unwrap();
    assert_eq!(restored.id, b.id);
    let (b2, c2) = (
        records::get(&pools.data, &t.schema(), b.id).await.unwrap(),
        records::get(&pools.data, &t.schema(), c.id).await.unwrap(),
    );
    // API-M7 D4 对甘特的单向自关联也适用。回收站不回放旧链接，仍可手动重建。
    assert!(pre_of(&t, &b2).is_empty(), "不复活原前置");
    assert!(pre_of(&t, &c2).is_empty(), "被摘掉的入边不恢复");
    let a2 = records::get(&pools.data, &t.schema(), a.id).await.unwrap();
    assert_eq!(pre_of(&t, &a2), [c.id].into_iter().collect());
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b2, &[&a2]),
    )
    .await
    .unwrap();
    let err = records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c2, &[&b2]),
    )
    .await
    .expect_err("恢复后手动重建的前置关系仍需检环");
    assert_eq!(err.code, ErrorCode::DependencyCycle);
}

#[tokio::test]
async fn deleting_record_or_field_clears_edge_attributes() {
    let (pools, actor) = run!();
    let (t, view, pre) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b]),
    )
    .await
    .unwrap();
    for (from, to) in [(a.id, b.id), (b.id, c.id)] {
        sqlx::query(
            "INSERT INTO mt_data.dependency_edge (field_id, from_record_id, to_record_id, kind, lag_days) VALUES ($1, $2, $3, 'SS', 3)",
        )
        .bind(pre)
        .bind(from)
        .bind(to)
        .execute(&pools.data)
        .await
        .unwrap();
    }
    assert_eq!(edges(&pools, pre).await, 2);

    let b = records::get(&pools.data, &t.schema(), b.id).await.unwrap();
    records::delete(&pools.data, &t.schema(), actor, b.id, Some(b.version))
        .await
        .unwrap();
    assert_eq!(
        edges(&pools, pre).await,
        0,
        "删记录：以它为端的边属性一起清"
    );

    tables::delete_field(&pools.meta, pre).await.unwrap();
    assert_eq!(edges(&pools, pre).await, 0);
    let v = views::get_view(&pools.meta, view.id).await.unwrap();
    assert!(
        v.config.predecessor_field_id.is_none(),
        "删字段：视图配置置空"
    );
}

#[tokio::test]
async fn multi_to_single_demotes_the_predecessor_field() {
    let (pools, actor) = run!();
    let (t, view, pre) = setup(&pools, actor).await;
    let [a, b, _] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO mt_data.dependency_edge (field_id, from_record_id, to_record_id, kind, lag_days) VALUES ($1, $2, $3, 'FF', -1)",
    )
    .bind(pre)
    .bind(a.id)
    .bind(b.id)
    .execute(&pools.data)
    .await
    .unwrap();
    tables::patch_field(
        &pools.meta,
        pre,
        input(json!({ "options": { "tableId": t.id, "bidirectional": false, "multiple": false } })),
        actor,
    )
    .await
    .unwrap();
    let v = views::get_view(&pools.meta, view.id).await.unwrap();
    assert!(
        v.config.predecessor_field_id.is_none(),
        "不再是多条：自动摘掉"
    );
    assert_eq!(edges(&pools, pre).await, 0);
}

#[tokio::test]
async fn v2_2_events_return_visible_lines_truncation_and_conflicts() {
    let (pools, actor) = run!();
    let (t, view, pre) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    // 丁在窗口外（去年十二月，结束了很久），也是丙的前置：只给截断线，不冲突
    let d = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "丁", "待办", 0.0, "2025-12-28"),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b, &d]),
    )
    .await
    .unwrap();
    // 甲 → 乙 设成 FS +2：乙 1/6 开始，最早 1/7 → 冲突
    sqlx::query(
        "INSERT INTO mt_data.dependency_edge (field_id, from_record_id, to_record_id, kind, lag_days) VALUES ($1, $2, $3, 'FS', 2)",
    )
    .bind(pre)
    .bind(a.id)
    .bind(b.id)
    .execute(&pools.data)
    .await
    .unwrap();

    let r = views::events_data_in(
        &pools.data,
        &t.schema(),
        &view,
        &window("2026-01-01", "2026-01-31"),
        TZ,
        &Scope::all(),
    )
    .await
    .unwrap();
    assert_eq!(r.events.len(), 3);
    let lines: Vec<(
        Uuid,
        Uuid,
        Option<String>,
        mt_core::dependency::DependencyKind,
        i32,
    )> = r
        .dependencies
        .iter()
        .map(|e| {
            (
                e.from_record_id,
                e.to_record_id,
                e.truncated.clone(),
                e.kind,
                e.lag_days,
            )
        })
        .collect();
    assert_eq!(
        lines,
        vec![
            (a.id, b.id, None, mt_core::dependency::DependencyKind::FS, 2),
            (b.id, c.id, None, mt_core::dependency::DependencyKind::FS, 0),
            (
                d.id,
                c.id,
                Some("from".into()),
                mt_core::dependency::DependencyKind::FS,
                0
            ),
        ]
    );
    let conflicts: Vec<(Uuid, Uuid, String, String)> = r
        .conflicts
        .iter()
        .map(|c| {
            (
                c.from_record_id,
                c.to_record_id,
                c.earliest.to_string(),
                c.actual.to_string(),
            )
        })
        .collect();
    assert_eq!(
        conflicts,
        vec![(a.id, b.id, "2026-01-07".into(), "2026-01-06".into())]
    );
    // 序列化形状（给前端的）
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["dependencies"][2]["truncated"], "from");
    assert_eq!(json["conflicts"][0]["kind"], "FS");
    assert_eq!(json["conflicts"][0]["earliest"], "2026-01-07");
    assert_eq!(json["conflicts"][0]["lagDays"], 2);

    // 不配前置字段的甘特视图：没有连线，键都不出现
    let plain = views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "gantt", "name": "普通", "config": { "startFieldId": fid(&t, "截止日") } })),
    )
    .await
    .unwrap();
    let r = views::events_data_in(
        &pools.data,
        &t.schema(),
        &plain,
        &window("2026-01-01", "2026-01-31"),
        TZ,
        &Scope::all(),
    )
    .await
    .unwrap();
    assert!(r.dependencies.is_empty() && r.conflicts.is_empty());
    let json = serde_json::to_value(&r).unwrap();
    assert!(json.get("dependencies").is_none(), "空数组不序列化");
}

#[tokio::test]
async fn v2_2_hidden_predecessor_is_never_returned() {
    let (pools, actor) = run!();
    let (t, view, _) = setup(&pools, actor).await;
    let [a, b, c] = three_tasks(&pools, actor, &t).await.try_into().unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        b.id,
        None,
        set_pre(&t, &b, &[&a]),
    )
    .await
    .unwrap();
    records::update(
        &pools.data,
        &t.schema(),
        actor,
        c.id,
        None,
        set_pre(&t, &c, &[&b]),
    )
    .await
    .unwrap();
    // 行级权限：甲不可见（标题 = 甲 的行看不见）
    let scope = Scope {
        row_filter: Some(input(group(vec![rule(
            fid(&t, "标题"),
            "neq",
            json!("甲"),
        )]))),
        ..Scope::all()
    };
    let r = views::events_data_in(
        &pools.data,
        &t.schema(),
        &view,
        &window("2026-01-01", "2026-01-31"),
        TZ,
        &scope,
    )
    .await
    .unwrap();
    assert_eq!(
        r.events
            .iter()
            .map(|e| e.title.as_str())
            .collect::<Vec<_>>(),
        vec!["乙", "丙"]
    );
    let lines: Vec<(Uuid, Uuid)> = r
        .dependencies
        .iter()
        .map(|e| (e.from_record_id, e.to_record_id))
        .collect();
    assert_eq!(lines, vec![(b.id, c.id)], "以甲为端的线整条不返回");
    assert!(
        !serde_json::to_string(&r)
            .unwrap()
            .contains(&a.id.to_string()),
        "甲的 ID 一个都不出现"
    );

    // 前置字段本身不可见：当没配
    let scope = Scope {
        hidden: [fid(&t, "前置")].into_iter().collect(),
        ..Scope::all()
    };
    let r = views::events_data_in(
        &pools.data,
        &t.schema(),
        &view,
        &window("2026-01-01", "2026-01-31"),
        TZ,
        &scope,
    )
    .await
    .unwrap();
    assert!(r.dependencies.is_empty());
}

#[tokio::test]
async fn mixed_gantt_anchors_match_for_visible_and_filtered_predecessors() {
    let (pools, actor) = run!();
    let (t, _, pre) = setup(&pools, actor).await;
    let mut ids = vec![];
    for (name, ty) in [
        ("开始", "date"),
        ("开始时间", "dateTime"),
        ("结束", "date"),
        ("结束时间", "dateTime"),
    ] {
        ids.push(
            tables::add_field(
                &pools.meta,
                t.id,
                actor.user_id,
                input(json!({"name":name,"type":ty})),
            )
            .await
            .unwrap()
            .id,
        );
    }
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let mut preds = vec![];
    for (title, start, end, utc_start, utc_end) in [
        (
            "甲",
            "2026-09-01",
            "2026-09-15",
            "2026-08-31T18:00:00Z",
            "2026-09-14T19:00:00Z",
        ),
        (
            "乙",
            "2026-09-05",
            "2026-09-06",
            "2026-09-04T18:00:00Z",
            "2026-09-05T19:00:00Z",
        ),
    ] {
        let mut data = new_record(&t, title, "待办", 0.0, start);
        for (field, value) in ids.iter().zip([start, utc_start, end, utc_end]) {
            data[field.to_string()] = json!(value);
        }
        data[pre.to_string()] = json!(preds);
        preds.push(
            records::insert(&pools.data, &t.schema(), actor, data)
                .await
                .unwrap()
                .id,
        );
    }
    for start in &ids[..2] {
        for end in &ids[2..] {
            let view = views::create_view(
                &pools.meta,
                t.id,
                actor.user_id,
                input(
                    json!({"type":"gantt","name":format!("甘特 {}",uuid::Uuid::now_v7()),"config":{
                        "startFieldId":start,"endFieldId":end,"predecessorFieldId":pre
                    }}),
                ),
            )
            .await
            .unwrap();
            for filtered in [false, true] {
                let mut common = json!({});
                if filtered {
                    common["filter"] = json!({"conj":"and","children":[{"fieldId":fid(&t,"标题"),"op":"eq","value":"乙"}]});
                }
                let dep = views::dependencies_in(
                    &pools.data,
                    &t.schema(),
                    &view,
                    &input(common.clone()),
                    TZ,
                    &Scope::all(),
                )
                .await
                .unwrap();
                common["from"] = json!("2026-09-01");
                common["to"] = json!("2026-09-30");
                let result = views::events_data_in(
                    &pools.data,
                    &t.schema(),
                    &view,
                    &input(common),
                    TZ,
                    &Scope::all(),
                )
                .await
                .unwrap();
                assert_eq!(result.events.len(), if filtered { 1 } else { 2 });
                for (lines, conflicts) in [
                    (dep.dependencies, dep.conflicts),
                    (result.dependencies, result.conflicts),
                ] {
                    assert_eq!(lines.len(), 1);
                    assert_eq!(lines[0].truncated.as_deref(), filtered.then_some("from"));
                    assert_eq!(conflicts.len(), 1);
                    assert_eq!(conflicts[0].earliest.to_string(), "2026-09-15");
                    assert_eq!(conflicts[0].actual.to_string(), "2026-09-05");
                }
            }
        }
    }
}
