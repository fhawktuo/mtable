//! M2 存储层：视图、分组查询、汇总、看板、事件、表单分享。跑真 PostgreSQL（D16）。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::events::{EventsQuery, KanbanQuery};
use mt_core::meta::{Table, View, ViewKind, ViewOrder};
use mt_core::stats::StatsQuery;
use mt_db::{Actor, Pools, records, stats, tables, views};
use serde_json::{Value, json};
use uuid::Uuid;

async fn new_view(pools: &Pools, actor: Actor, t: &Table, body: Value) -> View {
    views::create_view(&pools.meta, t.id, actor.user_id, input(body))
        .await
        .unwrap()
}

async fn try_view(pools: &Pools, actor: Actor, t: &Table, body: Value) -> mt_core::AppError {
    views::create_view(&pools.meta, t.id, actor.user_id, input(body))
        .await
        .expect_err("应当建不了")
}

async fn patch_view(pools: &Pools, view_id: Uuid, body: Value) -> View {
    tables::patch_view(&pools.meta, view_id, input(body))
        .await
        .unwrap()
}

async fn run_stats(
    pools: &Pools,
    t: &Table,
    body: Value,
) -> Result<Vec<mt_core::dashboard::GroupStat>, mt_core::AppError> {
    let q: StatsQuery = input(body);
    stats::stats(&pools.data, &t.schema(), &q, None, TZ).await
}

/// (组的名字, 记录数) 一眼看完一串组。空值组没有名字，记作 <空>。
fn brief(g: &[mt_core::dashboard::GroupStat]) -> Vec<(&str, i64)> {
    g.iter()
        .map(|g| (g.label.as_deref().unwrap_or("<空>"), g.count))
        .collect()
}

#[tokio::test]
async fn views_come_with_sensible_defaults_and_the_last_one_stays() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;

    // 建表自带的网格视图：行高 36
    let all = views::list_views(&pools.meta, t.id).await.unwrap();
    assert_eq!(all.len(), 1);
    let grid = &all[0];
    assert_eq!(grid.kind, ViewKind::Grid);
    assert_eq!(grid.config.row_height, Some(36));

    // 看板：默认按第一个单选分组，不带网格才有的配置
    let kanban = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "看板" }),
    )
    .await;
    assert_eq!(kanban.kind, ViewKind::Kanban);
    assert_eq!(kanban.config.group_field_id, Some(fid(&t, "状态")));
    assert!(
        kanban.config.field_order.is_empty() && kanban.config.hidden_field_ids.is_empty(),
        "非网格视图不带网格的配置"
    );

    // 日历：默认第一个日期类字段当开始
    let cal = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "calendar", "name": "日历" }),
    )
    .await;
    assert_eq!(cal.config.start_field_id, Some(fid(&t, "截止日")));
    assert_eq!(cal.config.include_weekends, None);

    // 甘特：默认连周末一起画
    let gantt = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "gantt", "name": "甘特" }),
    )
    .await;
    assert_eq!(gantt.config.include_weekends, Some(true));

    // 表单：全部可写字段，必填不放宽
    let form = new_view(&pools, actor, &t, json!({ "type": "form", "name": "报名" })).await;
    let cfg = form.config.form.clone().expect("表单视图要有 form 配置");
    assert_eq!(cfg.title, "报名");
    let ids: Vec<Uuid> = cfg.fields.iter().map(|f| f.field_id).collect();
    assert!(!ids.contains(&fid(&t, "编号")), "自动编号只读，不进表单");
    assert!(
        cfg.required_for(field(&t, "截止日")),
        "字段必填，表单至少同样必填"
    );
    assert!(!cfg.required_for(field(&t, "金额")));

    // 建错了：指出是哪个键
    let e = try_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "x", "config": { "groupFieldId": fid(&t, "金额") } }),
    )
    .await;
    assert_eq!(
        (e.code, e.details.unwrap()["field"].clone()),
        (ErrorCode::ValidationFailed, json!("config.groupFieldId"))
    );
    let e = try_view(
        &pools,
        actor,
        &t,
        json!({ "type": "grid", "name": "x", "config": { "startFieldId": fid(&t, "截止日") } }),
    )
    .await;
    assert_eq!(
        e.details.unwrap()["field"],
        "config.startFieldId",
        "网格视图不认识日历的键"
    );

    // 排序：必须给全部视图，顺序落库
    let want = [form.id, grid.id, kanban.id, cal.id, gantt.id];
    let sorted = views::reorder_views(
        &pools.meta,
        t.id,
        ViewOrder {
            view_ids: want.to_vec(),
        },
    )
    .await
    .unwrap();
    let order = |v: &[View]| v.iter().map(|v| v.id).collect::<Vec<_>>();
    assert_eq!(order(&sorted), want);
    assert_eq!(
        order(&views::list_views(&pools.meta, t.id).await.unwrap()),
        want,
        "重排要落库"
    );
    let e = views::reorder_views(
        &pools.meta,
        t.id,
        ViewOrder {
            view_ids: want[..4].to_vec(),
        },
    )
    .await
    .expect_err("少给一个视图要拒绝");
    assert_eq!(
        (e.code, e.details.unwrap()["field"].clone()),
        (ErrorCode::ValidationFailed, json!("viewIds"))
    );

    // 改名 + 改配置：只动传的键
    let v = patch_view(
        &pools,
        kanban.id,
        json!({ "name": "进度", "config": { "hideEmptyStacks": true } }),
    )
    .await;
    assert_eq!(v.name, "进度");
    assert_eq!(v.config.group_field_id, Some(fid(&t, "状态")));
    assert_eq!(v.config.hide_empty_stacks, Some(true));
    // 看板视图塞网格的键
    let e = tables::patch_view(
        &pools.meta,
        kanban.id,
        input(json!({ "config": { "rowHeight": 56 } })),
    )
    .await
    .expect_err("看板没有行高");
    assert_eq!(e.details.unwrap()["field"], "config.rowHeight");

    // 删到只剩一个：最后一个删不掉
    for v in [form.id, cal.id, gantt.id, kanban.id] {
        views::delete_view(&pools.meta, v).await.unwrap();
    }
    assert_eq!(views::list_views(&pools.meta, t.id).await.unwrap().len(), 1);
    let e = views::delete_view(&pools.meta, grid.id)
        .await
        .expect_err("最后一个视图要留着");
    assert_eq!(e.code, ErrorCode::LastView);
}

#[tokio::test]
async fn group_count_order_uses_full_filtered_set_before_cursor() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let make = |order: &str| {
        query(json!({"groupBy":[{"fieldId":fid(&t,"标签"),"order":order}],"limit":2}))
    };
    let mut max_keys = make("count_asc");
    max_keys.sort = mt_core::query::Maybe::Set(Some(
        (0..mt_core::query::MAX_SORT_KEYS)
            .map(|_| input(json!({"fieldId":fid(&t,"标题")})))
            .collect(),
    ));
    let first = search(&pools, &t, max_keys.clone()).await.unwrap();
    assert!(first.next_cursor.is_some());
    max_keys.cursor = first.next_cursor;
    assert!(
        !search(&pools, &t, max_keys)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    let mut q = make("count_asc");
    let mut groups = Vec::new();
    loop {
        let p = search(&pools, &t, q.clone()).await.unwrap();
        groups.extend(p.groups.unwrap());
        let Some(c) = p.next_cursor else { break };
        let mut other = make("count_desc");
        other.cursor = Some(c.clone());
        assert!(search(&pools, &t, other).await.is_err());
        q.cursor = Some(c);
    }
    let ji = Some(choice_id(&t, "标签", "急"));
    let zhong = Some(choice_id(&t, "标签", "重要"));
    assert_eq!(groups, vec![None, ji.clone(), ji, zhong.clone(), zhong]);
}

#[tokio::test]
async fn grouped_search_repeats_a_record_in_each_stack_and_pages_by_group() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let r = seed_tasks(&pools, actor, &t).await;
    let (ji, zhong) = (choice_id(&t, "标签", "急"), choice_id(&t, "标签", "重要"));

    // 每页 2 条：急（甲、乙）→ 重要（甲、丁）→ 空（丙）
    let mut q = query(json!({ "groupBy": fid(&t, "标签"), "limit": 2 }));
    let mut seen: Vec<(Uuid, Option<String>)> = Vec::new();
    let mut pages = 0;
    loop {
        let p = search(&pools, &t, q.clone()).await.unwrap();
        pages += 1;
        if pages == 1 {
            assert_eq!(p.total, Some(4), "total 数记录，不数展开后的行");
        }
        let g = p.groups.clone().expect("分组查询要带 recordGroups");
        assert_eq!(g.len(), p.records.len());
        for (rec, key) in p.records.iter().zip(g) {
            seen.push((rec.id, key));
        }
        match p.next_cursor {
            Some(c) => q.cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(
        seen,
        vec![
            (r[0].id, Some(ji.clone())),
            (r[1].id, Some(ji)),
            (r[0].id, Some(zhong.clone())),
            (r[3].id, Some(zhong)),
            (r[2].id, None),
        ],
        "一条记录在每个标签各出现一次；没标签的落进空值组，排在最后"
    );

    // 单选：按选项顺序排，不看记录先后
    let p = search(&pools, &t, query(json!({ "groupBy": fid(&t, "状态") })))
        .await
        .unwrap();
    assert_eq!(p.total, Some(4));
    let ids: Vec<Uuid> = p.records.iter().map(|x| x.id).collect();
    assert_eq!(ids, vec![r[0].id, r[2].id, r[1].id, r[3].id]);
    assert!(
        p.groups.unwrap().iter().all(|g| g.is_some()),
        "四条都有状态"
    );
}

#[tokio::test]
async fn stats_fill_missing_choices_and_hand_out_a_drill_filter() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;

    // 筛掉「完成」的记录：这个选项照样出现，count 为 0
    let done = choice_id(&t, "状态", "完成");
    let g = run_stats(
        &pools,
        &t,
        json!({
            "groupBy": [fid(&t, "状态")],
            "filter": { "conj": "and", "children": [{ "fieldId": fid(&t, "状态"), "op": "neq", "value": done }] },
            "aggregates": [
                { "fieldId": fid(&t, "标题"), "fn": "count" },
                { "fieldId": fid(&t, "金额"), "fn": "sum" },
                { "fieldId": fid(&t, "金额"), "fn": "max" }
            ]
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        brief(&g),
        vec![("待办", 2), ("进行中", 1), ("完成", 0)],
        "没有记录的选项也出现，空值组没记录就不出现"
    );
    assert_eq!(g[0].key, Some(choice_id(&t, "状态", "待办")));
    assert_eq!(g[0].color.as_deref(), Some("gray"));
    assert_eq!(num(g[0].values["0"].as_ref()), 2.0);
    assert_eq!(num(g[0].values["1"].as_ref()), 40.0);
    assert_eq!(num(g[0].values["2"].as_ref()), 30.0);
    assert_eq!(
        (
            num(g[2].values["1"].as_ref()),
            g[2].values["2"].as_ref().is_none()
        ),
        (0.0, true),
        "空组求和是 0，最大值没有定义"
    );

    // 每组带下钻筛选：拿去查，条数对得上
    let f = g[0].filter.clone().expect("有下钻筛选");
    let page = search(
        &pools,
        &t,
        query(json!({ "filter": { "conj": "and", "children": [f] } })),
    )
    .await
    .unwrap();
    assert_eq!(page.total, Some(2));

    // 多选：一条记录在每个标签各算一次，没标签的进空值组
    let g = run_stats(
        &pools,
        &t,
        json!({ "groupBy": [fid(&t, "标签")], "aggregates": [{ "fieldId": fid(&t, "标题"), "fn": "count" }] }),
    )
    .await
    .unwrap();
    assert_eq!(brief(&g), vec![("急", 2), ("重要", 2), ("<空>", 1)]);
    assert!(g[2].key.is_none());

    // 复选框：两组永远都在，先已勾选
    let g = run_stats(
        &pools,
        &t,
        json!({ "groupBy": [fid(&t, "完成")], "aggregates": [{ "fieldId": fid(&t, "完成"), "fn": "checked" }] }),
    )
    .await
    .unwrap();
    assert_eq!(brief(&g), vec![("已勾选", 0), ("未勾选", 4)]);
    assert_eq!(num(g[0].values["0"].as_ref()), 0.0);

    // 日期按月分桶，键升序
    let g = run_stats(
        &pools,
        &t,
        json!({
            "groupBy": [{ "fieldId": fid(&t, "截止日"), "granularity": "month" }],
            "aggregates": [{ "fieldId": fid(&t, "金额"), "fn": "sum" }]
        }),
    )
    .await
    .unwrap();
    let keys: Vec<&str> = g.iter().map(|g| g.key.as_deref().unwrap()).collect();
    assert_eq!(keys, vec!["2026-11", "2026-12", "2027-02"]);
    assert_eq!(num(g[1].values["0"].as_ref()), 50.0);

    // 不分组：恰好一组
    let g = run_stats(
        &pools,
        &t,
        json!({ "aggregates": [{ "fieldId": fid(&t, "标题"), "fn": "count" }] }),
    )
    .await
    .unwrap();
    assert_eq!((g.len(), g[0].key.clone(), g[0].count), (1, None, 4));

    // 两层分组 / 函数不适用 → 400
    let e = run_stats(
        &pools,
        &t,
        json!({ "groupBy": [fid(&t, "状态"), fid(&t, "标签")], "aggregates": [] }),
    )
    .await
    .expect_err("公开接口只支持一层分组");
    assert_eq!(
        (e.code, e.details.unwrap()["field"].clone()),
        (ErrorCode::ValidationFailed, json!("groupBy"))
    );
    let e = run_stats(
        &pools,
        &t,
        json!({ "aggregates": [{ "fieldId": fid(&t, "标题"), "fn": "sum" }] }),
    )
    .await
    .expect_err("文本不能求和");
    assert_eq!(e.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn kanban_preserves_empty_choices_and_paginates_at_filter_limit() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let v = new_view(
        &pools,
        actor,
        &t,
        json!({"type":"kanban","name":"空组","config":{"hideEmptyStacks":true}}),
    )
    .await;
    let empty = views::kanban(&pools.data, &t.schema(), &v, &input(json!({})), TZ)
        .await
        .unwrap();
    assert_eq!(empty.len(), 3);
    assert!(
        empty
            .iter()
            .all(|s| s.count == 0 && s.records.is_empty() && s.next_cursor.is_none())
    );

    let seeded = seed_tasks(&pools, actor, &t).await;
    let key = choice_id(&t, "状态", "待办");
    let rule = json!({"fieldId":fid(&t,"状态"), "op":"eq","value":key});
    let query =
        |n: usize| json!({"limit":1,"filter":{"conj":"or","children":vec![rule.clone();n]}});
    for n in [25, 26, 49, 50] {
        let first = views::kanban(&pools.data, &t.schema(), &v, &input(query(n)), TZ)
            .await
            .unwrap();
        assert_eq!(first.iter().map(|s| s.count).collect::<Vec<_>>(), [2, 0, 0]);
        assert_eq!(first[0].records[0].id, seeded[0].id);
        let mut page = query(n);
        page["page"] = json!({"key":first[0].key,"cursor":first[0].next_cursor});
        let second = views::kanban(&pools.data, &t.schema(), &v, &input(page), TZ)
            .await
            .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].records[0].id, seeded[2].id);
        assert!(second[0].next_cursor.is_none());
        if n == 50 {
            let mut wrong_stack = query(n);
            wrong_stack["page"] = json!({"key":first[1].key,"cursor":first[0].next_cursor});
            let mut empty = query(n);
            empty["page"] = json!({"key":first[0].key,"cursor":first[0].next_cursor});
            empty["filter"] = json!({"conj":"and","children":[{"fieldId":fid(&t,"状态"),"op":"eq","value":first[1].key}]});
            for stale in [wrong_stack, empty] {
                let err = views::kanban(&pools.data, &t.schema(), &v, &input(stale), TZ)
                    .await
                    .unwrap_err();
                assert_eq!(err.code, ErrorCode::CursorStale);
            }
        }
    }
    let invalid = views::kanban(&pools.data, &t.schema(), &v, &input(query(51)), TZ)
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn kanban_pool_acquisitions_do_not_grow_with_empty_stacks() {
    check_kanban_reads(1).await;
}

#[tokio::test]
#[ignore = "按需运行，使用 --ignored --nocapture 查看耗时分位数"]
async fn kanban_read_latency() {
    check_kanban_reads(20).await;
}

async fn check_kanban_reads(samples: usize) {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };
    let (pools, actor) = run!();
    let base = mt_db::bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({"name":format!("看板空列 {}",Uuid::now_v7())})),
    )
    .await
    .unwrap();
    // 独立单连接池只统计连接借用次数，一次借用可以执行多条 SQL。
    let acquisitions = Arc::new(AtomicUsize::new(0));
    let counter = acquisitions.clone();
    let data = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .min_connections(1)
        .test_before_acquire(false)
        .before_acquire(move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(true) })
        })
        .connect(&test_db_url().unwrap())
        .await
        .unwrap();
    let mut expected = None;
    for n in [3, 100] {
        let choices: Vec<_> = (0..n).map(|i| json!({"name":format!("状态{i}")})).collect();
        let table = tables::create(
            &pools.meta,
            &pools.ddl,
            base.id,
            actor.user_id,
            input(json!({
                "name":format!("任务{n}"),"primaryFieldName":"名称",
                "fields":[{"name":"状态","type":"singleSelect","options":{"choices":choices}}]
            })),
        )
        .await
        .unwrap();
        let view = new_view(
            &pools,
            actor,
            &table,
            json!({"type":"kanban","name":"看板"}),
        )
        .await;
        let schema = table.schema();
        let query = KanbanQuery::default();
        acquisitions.store(0, Ordering::Relaxed);
        let empty = views::kanban(&data, &schema, &view, &query, TZ)
            .await
            .unwrap();
        assert_eq!(empty.len(), n);
        assert!(
            empty
                .iter()
                .all(|stack| stack.count == 0 && stack.next_cursor.is_none())
        );
        assert_eq!(acquisitions.load(Ordering::Relaxed), 1);
        records::insert(
            &pools.data,
            &schema,
            actor,
            json!({
                fid(&table,"名称").to_string():"仅一行",
                fid(&table,"状态").to_string():choice_id(&table,"状态","状态0")
            }),
        )
        .await
        .unwrap();
        let mut elapsed = Vec::new();
        for _ in 0..samples {
            acquisitions.store(0, Ordering::Relaxed);
            let started = Instant::now();
            let stacks = views::kanban(&data, &schema, &view, &query, TZ)
                .await
                .unwrap();
            elapsed.push(started.elapsed());
            let count = acquisitions.load(Ordering::Relaxed);
            assert!(count > 0);
            assert_eq!(*expected.get_or_insert(count), count);
            assert_eq!(stacks.len(), n);
            assert_eq!(stacks[0].records.len(), 1);
            assert!(
                stacks[1..]
                    .iter()
                    .all(|stack| stack.records.is_empty() && stack.next_cursor.is_none())
            );
        }
        if samples > 1 {
            elapsed.sort_unstable();
            eprintln!(
                "看板 {n} 列，1 条记录，每次借用连接 {} 次，p50 {:?}，p95 {:?}",
                expected.unwrap(),
                elapsed[(samples - 1) / 2],
                elapsed[(samples * 95).div_ceil(100) - 1]
            );
        }
    }
    data.close().await;
}

#[tokio::test]
async fn kanban_lists_every_stack_with_its_records() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let r = seed_tasks(&pools, actor, &t).await;
    let v = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "看板" }),
    )
    .await;
    let q: KanbanQuery = input(json!({}));

    let stacks = views::kanban(&pools.data, &t.schema(), &v, &q, TZ)
        .await
        .unwrap();
    let shape: Vec<(&str, i64, usize)> = stacks
        .iter()
        .map(|s| {
            (
                s.label.as_deref().unwrap_or("<空>"),
                s.count,
                s.records.len(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![("待办", 2, 2), ("进行中", 1, 1), ("完成", 1, 1)],
        "全部选项都出现；没有空值记录就没有空值列"
    );
    assert!(
        stacks.iter().all(|s| s.values.is_none()),
        "没配列底汇总就没有值"
    );
    let ids: Vec<Uuid> = stacks[0].records.iter().map(|x| x.id).collect();
    assert_eq!(ids, vec![r[0].id, r[2].id]);

    // 配上列底汇总（金额求和）
    let v = patch_view(
        &pools,
        v.id,
        json!({ "config": { "stackFieldId": fid(&t, "金额"), "stackFn": "sum" } }),
    )
    .await;
    let stacks = views::kanban(&pools.data, &t.schema(), &v, &q, TZ)
        .await
        .unwrap();
    let val = |i: usize| num(stacks[i].values.as_ref().expect("有列底汇总")["0"].as_ref());
    assert_eq!((val(0), val(1), val(2)), (40.0, 20.0, 5.0));

    // 每列条数上限：count 是整列的条数，records 被截断并给游标
    let stacks = views::kanban(
        &pools.data,
        &t.schema(),
        &v,
        &input(json!({ "limit": 1 })),
        TZ,
    )
    .await
    .unwrap();
    assert_eq!((stacks[0].records.len(), stacks[0].count), (1, 2));
    assert!(stacks[0].next_cursor.is_some());
    assert!(stacks[2].next_cursor.is_none());

    // 筛掉「完成」：这一列照样在，count 为 0、没有记录、列底汇总求和为 0
    let done = choice_id(&t, "状态", "完成");
    let q: KanbanQuery = input(json!({ "filter": { "conj": "and", "children": [
        { "fieldId": fid(&t, "状态"), "op": "neq", "value": done } ] } }));
    let stacks = views::kanban(&pools.data, &t.schema(), &v, &q, TZ)
        .await
        .unwrap();
    let shape: Vec<(&str, i64, usize)> = stacks
        .iter()
        .map(|s| {
            (
                s.label.as_deref().unwrap_or("<空>"),
                s.count,
                s.records.len(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![("待办", 2, 2), ("进行中", 1, 1), ("完成", 0, 0)]
    );
    assert_eq!(
        num(stacks[2].values.as_ref().expect("有列底汇总")["0"].as_ref()),
        0.0
    );

    // 隐藏空列
    let v = patch_view(
        &pools,
        v.id,
        json!({ "config": { "hideEmptyStacks": true } }),
    )
    .await;
    let stacks = views::kanban(&pools.data, &t.schema(), &v, &input(json!({})), TZ)
        .await
        .unwrap();
    assert_eq!(stacks.len(), 3, "只留有记录的列");
}

#[tokio::test]
async fn events_are_clipped_to_the_range() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let r = seed_tasks(&pools, actor, &t).await;
    let v = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "calendar", "name": "日历" }),
    )
    .await;
    let range = |from: &str, to: &str| input(json!({ "from": from, "to": to }));

    let (events, truncated) = views::events(
        &pools.data,
        &t.schema(),
        &v,
        &range("2026-11-01", "2026-12-31"),
        TZ,
    )
    .await
    .unwrap();
    assert!(!truncated);
    let shape: Vec<(&str, &str, bool)> = events
        .iter()
        .map(|e| (e.title.as_str(), e.start.as_str(), e.all_day))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("甲", "2026-11-05", true),
            ("乙", "2026-12-01", true),
            ("丙", "2026-12-15", true)
        ]
    );
    assert!(events.iter().all(|e| e.end.is_none()), "没配结束字段");
    assert_eq!(
        (events[0].record_id, events[0].version),
        (r[0].id, r[0].version)
    );

    // 截断
    let q: EventsQuery = input(json!({ "from": "2026-11-01", "to": "2026-12-31", "limit": 2 }));
    let (events, truncated) = views::events(&pools.data, &t.schema(), &v, &q, TZ)
        .await
        .unwrap();
    assert_eq!((events.len(), truncated), (2, true));

    // 区间太宽 / 头在尾后 → 400
    let e = views::events(
        &pools.data,
        &t.schema(),
        &v,
        &range("2026-01-01", "2026-12-31"),
        TZ,
    )
    .await
    .expect_err("一次最多看 92 天");
    assert_eq!(e.code, ErrorCode::ValidationFailed);
    let e = views::events(
        &pools.data,
        &t.schema(),
        &v,
        &range("2026-12-31", "2026-11-01"),
        TZ,
    )
    .await
    .expect_err("头在尾后");
    assert_eq!(e.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn datetime_events_use_the_requested_timezone() {
    let (pools, actor) = run!();
    let table = task_table(&pools, actor).await;
    let mut dates = Vec::new();
    for name in ["开始时间", "结束时间"] {
        dates.push(
            tables::add_field(
                &pools.meta,
                table.id,
                actor.user_id,
                input(json!({ "name": name, "type": "dateTime" })),
            )
            .await
            .unwrap()
            .id,
        );
    }
    let table = tables::get(&pools.meta, table.id).await.unwrap();
    for (title, start, end) in [
        ("跨日", "2026-12-01T16:30:00Z", Some("2026-12-02T17:00:00Z")),
        ("次日", "2026-12-02T16:30:00Z", None),
        ("前日", "2026-12-01T15:30:00Z", None),
    ] {
        records::insert(
            &pools.data,
            &table.schema(),
            actor,
            input(json!({
                fid(&table, "标题").to_string(): title,
                fid(&table, "截止日").to_string(): "2026-12-01",
                dates[0].to_string(): start,
                dates[1].to_string(): end
            })),
        )
        .await
        .unwrap();
    }
    for kind in ["calendar", "gantt"] {
        let view = new_view(
            &pools,
            actor,
            &table,
            json!({"type": kind, "name": kind, "config": {
                "startFieldId": dates[0], "endFieldId": dates[1]
            }}),
        )
        .await;
        let query: EventsQuery = input(json!({
            "from": "2026-12-02", "to": "2026-12-02", "timeZone": "Asia/Shanghai"
        }));
        let (events, truncated) = views::events(&pools.data, &table.schema(), &view, &query, TZ)
            .await
            .unwrap();
        assert!(!truncated);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "跨日");
        assert!(!events[0].all_day);
        assert!(events[0].end.is_some());

        let query: EventsQuery = input(json!({
            "from": "2026-12-02", "to": "2026-12-02", "timeZone": "UTC"
        }));
        let (events, _) = views::events(&pools.data, &table.schema(), &view, &query, TZ)
            .await
            .unwrap();
        assert_eq!(
            events.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(),
            vec!["跨日", "次日"]
        );
    }
}

/// V3-2（存储层）：同表复制排到末尾、不带分享 token，只多一个视图；
/// 已删的来源 404；不适用于该类型的维度 400。（审计在 HTTP 层验，这里没有请求上下文不写日志。）
#[tokio::test]
async fn v3_2_duplicate_view_in_store() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let grid = views::list_views(&pools.meta, t.id)
        .await
        .unwrap()
        .remove(0);
    let kanban = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "看板", "config": { "hideEmptyStacks": true } }),
    )
    .await;
    let dup: View = mt_db::views::duplicate_view_scoped(
        &pools.meta,
        kanban.id,
        actor.user_id,
        input(json!({ "name": "看板 副本", "parts": ["grouping", "typeSpecific"] })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(dup.kind, ViewKind::Kanban);
    assert_eq!(dup.table_id, t.id);
    assert!(dup.share_token.is_none());
    assert!(dup.position > kanban.position && kanban.position > grid.position);
    assert_eq!(dup.config.group_field_id, kanban.config.group_field_id);
    assert_eq!(
        dup.config.hide_empty_stacks,
        Some(true),
        "收起空列随分组一起带走"
    );
    let all = views::list_views(&pools.meta, t.id).await.unwrap();
    assert_eq!(all.last().unwrap().id, dup.id, "排到同表最后");
    assert_eq!(all.len(), 3, "不复制记录与历史，只多一个视图");

    let err = mt_db::views::duplicate_view_scoped(
        &pools.meta,
        kanban.id,
        actor.user_id,
        input(json!({ "name": "x", "parts": ["rowHeight"] })),
        None,
    )
    .await
    .expect_err("看板没有行高");
    assert_eq!(err.details.unwrap()["field"], "parts");

    views::delete_view_by(&pools.meta, dup.id, Some(actor.user_id))
        .await
        .unwrap();
    let err = mt_db::views::duplicate_view_scoped(
        &pools.meta,
        dup.id,
        actor.user_id,
        input(json!({ "name": "x" })),
        None,
    )
    .await
    .expect_err("已删的来源");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn form_share_is_stable_rotatable_and_revocable() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let form = new_view(&pools, actor, &t, json!({ "type": "form", "name": "报名" })).await;

    let token = views::share(&pools.meta, form.id).await.unwrap();
    assert_eq!(token.len(), 32);
    assert_eq!(
        views::share(&pools.meta, form.id).await.unwrap(),
        token,
        "重复分享拿同一个"
    );
    assert_eq!(
        views::get_view(&pools.meta, form.id)
            .await
            .unwrap()
            .share_token
            .as_deref(),
        Some(token.as_str())
    );
    let found = views::public_form_by_token(&pools.meta, &token)
        .await
        .unwrap()
        .expect("凭 token 找得到");
    assert_eq!((found.0.id, found.1.as_str()), (form.id, "任务"));

    // 换一个：旧链接立刻失效
    let next = views::rotate_share(&pools.meta, form.id).await.unwrap();
    assert_ne!(next, token);
    assert!(
        views::public_form_by_token(&pools.meta, &token)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        views::public_form_by_token(&pools.meta, &next)
            .await
            .unwrap()
            .is_some()
    );

    // 收回：幂等
    views::revoke_share(&pools.meta, form.id).await.unwrap();
    views::revoke_share(&pools.meta, form.id).await.unwrap();
    assert!(
        views::public_form_by_token(&pools.meta, &next)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        views::get_view(&pools.meta, form.id)
            .await
            .unwrap()
            .share_token
            .is_none()
    );

    // 网格视图不能分享
    let grid = &views::list_views(&pools.meta, t.id).await.unwrap()[0];
    let e = views::share(&pools.meta, grid.id)
        .await
        .expect_err("只有表单能分享");
    assert_eq!(e.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn deleting_a_field_cleans_every_view_that_used_it() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let (amount, title, status) = (fid(&t, "金额"), fid(&t, "标题"), fid(&t, "状态"));
    let todo = choice_id(&t, "状态", "待办");
    let amount_key = amount.to_string();

    let grid = &views::list_views(&pools.meta, t.id).await.unwrap()[0];
    patch_view(
        &pools,
        grid.id,
        json!({ "config": {
            "summaries": { amount_key: "sum" },
            "filter": { "conj": "and", "children": [
                { "fieldId": amount, "op": "gt", "value": 5 },
                { "fieldId": status, "op": "eq", "value": todo } ] },
            "sort": [{ "fieldId": amount, "direction": "desc" }],
            "hiddenFieldIds": [amount] } }),
    )
    .await;
    let kanban = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "kanban", "name": "看板", "config": { "stackFieldId": amount, "stackFn": "sum", "cardFieldIds": [title, amount] } }),
    )
    .await;
    let form = new_view(
        &pools,
        actor,
        &t,
        json!({ "type": "form", "name": "报名", "config": { "form": { "title": "报名", "fields": [
            { "fieldId": amount, "label": "花多少" }, { "fieldId": title } ] } } }),
    )
    .await;

    tables::delete_field(&pools.data, amount).await.unwrap();

    let all = views::list_views(&pools.meta, t.id).await.unwrap();
    let by = |id: Uuid| all.iter().find(|v| v.id == id).expect("视图还在");
    let g = &by(grid.id).config;
    assert!(
        g.summaries.as_ref().expect("列底汇总还在").is_empty(),
        "列底汇总里不再有它"
    );
    assert_eq!(
        g.filter.as_ref().expect("还有一条规则").children.len(),
        1,
        "只摘掉用到金额的那条规则"
    );
    assert!(g.sort.is_empty() && !g.hidden_field_ids.contains(&amount));
    let k = &by(kanban.id).config;
    assert!(
        k.stack_field_id.is_none() && k.stack_fn.is_none(),
        "字段和函数不成对就一起清掉"
    );
    assert_eq!(k.card_field_ids(), &[title][..]);
    let f = by(form.id).config.form.clone().unwrap();
    assert_eq!(f.fields.len(), 1);
}

#[tokio::test]
async fn calendar_composed_titles_and_daily_summaries_use_derived_values_and_permissions() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let end = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"结束日","type":"date"})),
    )
    .await
    .unwrap();
    let amount = fid(&t, "金额");
    let formula = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"双倍金额","type":"formula","options":{
            "expression": format!("{{{amount}}} * 2"), "resultType":"number"
        }})),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    for (name, amount, start, finish) in [
        ("甲", 10.0, "2026-12-01", Some("2026-12-03")),
        ("乙", 30.0, "2026-12-02", Some("2026-12-03")),
        ("丙", 5.0, "2026-12-03", None),
    ] {
        let mut data = new_record(&t, name, "待办", amount, start);
        data[end.id.to_string()] = json!(finish);
        records::insert(&pools.data, &t.schema(), actor, data)
            .await
            .unwrap();
    }
    let v = new_view(&pools, actor, &t, json!({
        "type":"calendar", "name":"组合",
        "config":{
            "startFieldId":fid(&t,"截止日"), "endFieldId":end.id,
            "titleFieldIds":[fid(&t,"标题"), fid(&t,"状态"), formula.id],
            "titleSeparator":" / ",
            "dailySummaries":[{"fn":"count"},{"fn":"sum","fieldId":amount},{"fn":"avg","fieldId":formula.id}]
        }
    })).await;
    let q: EventsQuery =
        input(json!({"from":"2026-12-02","to":"2026-12-03","limit":1,"timeZone":"Asia/Shanghai"}));
    let result = views::events_data_in(
        &pools.data,
        &t.schema(),
        &v,
        &q,
        TZ,
        &mt_core::scope::Scope::all(),
    )
    .await
    .unwrap();
    assert!(result.truncated);
    assert_eq!(result.events[0].title, "甲 / 待办 / 20");
    assert_eq!(result.events[0].title_parts[2].value, json!(20.0));
    assert_eq!(
        result.daily_summaries["2026-12-02"],
        vec![Some(2.0), Some(40.0), Some(40.0)]
    );
    assert_eq!(
        result.daily_summaries["2026-12-03"],
        vec![Some(3.0), Some(45.0), Some(30.0)]
    );

    let scope = mt_core::scope::Scope {
        hidden: [amount].into_iter().collect(),
        ..Default::default()
    };
    let result = views::events_data_in(&pools.data, &t.schema(), &v, &q, TZ, &scope)
        .await
        .unwrap();
    assert_eq!(
        result.events[0].title_parts.len(),
        2,
        "依赖隐藏字段的公式也不可见"
    );
    assert_eq!(
        result.daily_summaries["2026-12-03"],
        vec![Some(3.0), None, None]
    );

    let mut reversed = new_record(&t, "日期倒置", "待办", 1.0, "2026-12-05");
    reversed[end.id.to_string()] = json!("2026-12-01");
    records::insert(&pools.data, &t.schema(), actor, reversed)
        .await
        .unwrap();
    let reversed_query: EventsQuery = input(json!({"from":"2026-12-05","to":"2026-12-05"}));
    let reversed_result = views::events_data_in(
        &pools.data,
        &t.schema(),
        &v,
        &reversed_query,
        TZ,
        &mt_core::scope::Scope::all(),
    )
    .await
    .unwrap();
    assert_eq!(reversed_result.daily_summaries["2026-12-05"][0], Some(1.0));

    let err = try_view(&pools, actor, &t, json!({
        "type":"calendar","name":"错误统计","config":{"dailySummaries":[{"fn":"sum","fieldId":fid(&t,"标题")}]}
    })).await;
    assert_eq!(err.details.unwrap()["field"], "config.dailySummaries");
    let err = try_view(
        &pools,
        actor,
        &t,
        json!({
            "type":"gantt","name":"错误统计","config":{"dailySummaries":[{"fn":"count"}]}
        }),
    )
    .await;
    assert_eq!(err.details.unwrap()["field"], "config.dailySummaries");
    let removed = v.config.remove_field(formula.id);
    assert_eq!(removed.title_field_ids.unwrap().len(), 2);
    assert_eq!(removed.daily_summaries.unwrap().len(), 2);
}

#[tokio::test]
async fn grouped_cursor_binds_zone_and_dst_buckets_select_the_same_rows() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let field = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"发生时间","type":"dateTime"})),
    )
    .await
    .unwrap()
    .id;
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    for instant in [
        "2026-09-06T03:59:59Z",
        "2026-09-06T04:00:00Z",
        "2026-09-07T02:59:59Z",
        "2026-09-07T03:00:00Z",
    ] {
        let mut data = new_record(&t, instant, "待办", 0.0, "2026-09-06");
        data[field.to_string()] = json!(instant);
        records::insert(&pools.data, &t.schema(), actor, data)
            .await
            .unwrap();
    }
    // 午夜跳过、午夜重复和常规日期。最后一毫秒以次日首个有效时刻为准。
    for (zone, day, from, to) in [
        (
            "America/Santiago",
            "2026-09-06",
            "2026-09-06T04:00:00.000Z",
            "2026-09-07T02:59:59.999Z",
        ),
        (
            "America/Havana",
            "2026-11-01",
            "2026-11-01T04:00:00.000Z",
            "2026-11-02T04:59:59.999Z",
        ),
        (
            "Asia/Shanghai",
            "2026-09-06",
            "2026-09-05T16:00:00.000Z",
            "2026-09-06T15:59:59.999Z",
        ),
    ] {
        let rule = mt_core::stats::date_group_filter(
            t.schema().get(field).unwrap(),
            mt_core::stats::Granularity::Day,
            Some(day),
            zone.parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            (rule.value, rule.value2),
            (Some(json!(from)), Some(json!(to)))
        );
    }
    let zone = "America/Santiago";
    let mut body = json!({"groupBy":[{"fieldId":field,"granularity":"day"}],"timeZone":zone});
    let mut q = query(body.clone());
    q.limit = Some(2);
    let page = search(&pools, &t, q.clone()).await.unwrap();
    q.cursor = Some(page.next_cursor.unwrap());
    let next = search(&pools, &t, q.clone()).await.unwrap();
    let ids = page
        .records
        .iter()
        .chain(&next.records)
        .map(|r| r.id)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), 4);
    q.time_zone = Some("Pacific/Kiritimati".into());
    assert_eq!(
        search(&pools, &t, q).await.unwrap_err().code,
        ErrorCode::CursorStale
    );
    body["aggregates"] = json!([{"fieldId":fid(&t,"标题"),"fn":"count"}]);
    let groups = run_stats(&pools, &t, body).await.unwrap();
    assert_eq!(
        groups.iter().map(|g| g.count).collect::<Vec<_>>(),
        vec![1, 2, 1]
    );
    for g in groups {
        let drill =
            query(json!({"filter":{"conj":"and","children":[g.filter.unwrap()]},"timeZone":zone}));
        let hits = search(&pools, &t, drill).await.unwrap();
        assert_eq!(hits.records.len() as i64, g.count);
    }
}
