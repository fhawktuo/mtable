//! M1 存储层：记录的录入、查询编译、翻页、乐观锁、批量。跑真 PostgreSQL（D16）。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::record::BulkRequest;
use mt_db::{records, tables};
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[tokio::test]
async fn insert_applies_defaults_and_required_rules() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let rec = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "交物业费", "待办", 300.5, "2026-12-20"),
    )
    .await
    .unwrap();
    assert_eq!(rec.version, 1);
    assert_eq!(rec.table_id, t.id);
    assert_eq!(rec.created_by, Some(actor.user_id));
    // data 里每个字段都在：没给值的用默认值，没有默认值的是 null
    assert_eq!(rec.data.as_object().unwrap().len(), 7);
    assert_eq!(v(&rec, fid(&t, "金额")), 300.5);
    assert_eq!(v(&rec, fid(&t, "编号")), 1, "自动编号从 1 开始");
    assert!(v(&rec, fid(&t, "标签")).is_null());

    // 必填缺失 → 422，指出是哪些字段
    let mut bad = new_record(&t, "没有日期", "待办", 1.0, "2026-12-20");
    bad.as_object_mut()
        .unwrap()
        .remove(&fid(&t, "截止日").to_string());
    let err = records::insert(&pools.data, &t.schema(), actor, bad)
        .await
        .expect_err("必填缺失");
    assert_eq!(err.code, ErrorCode::RequiredNullValues);
    assert_eq!(
        err.details.unwrap()["fieldIds"],
        json!([fid(&t, "截止日")].map(|u| u.to_string()).to_vec())
    );

    // 默认值生效：没给金额 → 0
    let mut rec2 = new_record(&t, "买灯泡", "完成", 20.0, "2026-12-21");
    rec2.as_object_mut()
        .unwrap()
        .remove(&fid(&t, "金额").to_string());
    let rec2 = records::insert(&pools.data, &t.schema(), actor, rec2)
        .await
        .unwrap();
    assert_eq!(v(&rec2, fid(&t, "金额")), 0);
    assert_eq!(v(&rec2, fid(&t, "编号")), 2, "自动编号递增");
    assert!(rec2.id > rec.id, "UUIDv7 随时间递增");

    // 不认识的字段 id → 400
    let mut bad = new_record(&t, "x", "待办", 1.0, "2026-12-20");
    bad["00000000-0000-0000-0000-000000000000"] = json!(1);
    let err = records::insert(&pools.data, &t.schema(), actor, bad)
        .await
        .expect_err("未知字段");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    assert_eq!(
        err.details.unwrap()["field"],
        format!("data.{}", Uuid::nil())
    );

    // 值不合法（单选给了不存在的选项）→ 400
    let mut bad = new_record(&t, "x", "待办", 1.0, "2026-12-20");
    bad[fid(&t, "状态").to_string()] = json!("no-such-choice");
    let err = records::insert(&pools.data, &t.schema(), actor, bad)
        .await
        .expect_err("未知选项");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 日期格式不对 → 400；只读字段（自动编号）忽略，不报错
    let mut bad = new_record(&t, "x", "待办", 1.0, "2026-13-40");
    bad[fid(&t, "编号").to_string()] = json!(999);
    let err = records::insert(&pools.data, &t.schema(), actor, bad)
        .await
        .expect_err("坏日期");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // data 不是对象 → 400
    let err = records::insert(&pools.data, &t.schema(), actor, json!([1, 2]))
        .await
        .expect_err("不是对象");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn search_filters_sorts_and_pages_without_gaps_or_repeats() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let statuses = ["待办", "进行中", "完成"];
    for i in 0..25u32 {
        let rec = new_record(
            &t,
            &format!("任务 {i:02}"),
            statuses[(i % 3) as usize],
            f64::from(i) * 1.5,
            "2026-12-31",
        );
        records::insert(&pools.data, &t.schema(), actor, rec)
            .await
            .unwrap();
    }
    let title = fid(&t, "标题");
    let status = fid(&t, "状态");
    let amount = fid(&t, "金额");
    let due = fid(&t, "截止日");
    let todo = choice_id(&t, "状态", "待办");

    // 默认：按插入顺序，一页装得下就没有下一页游标
    let p = search(&pools, &t, query(json!({}))).await.unwrap();
    assert_eq!(p.records.len(), 25);
    assert_eq!(p.total, Some(25));
    assert!(p.next_cursor.is_none());
    assert_eq!(take(&p, 0, title), "任务 00");

    // 筛选：状态 = 待办 → 9 条；日期等于某天
    let p = search(
        &pools,
        &t,
        query(json!({ "filter": group(vec![rule(status, "eq", json!(todo))]) })),
    )
    .await
    .unwrap();
    assert_eq!(p.total, Some(9));
    let p = search(
        &pools,
        &t,
        query(json!({ "filter": group(vec![rule(due, "eq", json!("2026-12-31"))]) })),
    )
    .await
    .unwrap();
    assert_eq!(p.total, Some(25));

    // 文本子串（忽略大小写）：标题含「任务 1」→ 任务 10..19
    let p = search(
        &pools,
        &t,
        query(json!({ "filter": group(vec![rule(title, "contains", json!("任务 1"))]) })),
    )
    .await
    .unwrap();
    assert_eq!(p.total, Some(10));

    // 嵌套组：状态 ≠ 待办 且（金额 >= 20 或 标题为空）→ i=14,16,17,19,20,22,23
    let p = search(
        &pools,
        &t,
        query(json!({ "filter": { "conj": "and", "children": [
            { "fieldId": status, "op": "neq", "value": todo },
            { "conj": "or", "children": [
                { "fieldId": amount, "op": "gte", "value": 20 },
                { "fieldId": title, "op": "is_empty" } ] } ] } })),
    )
    .await
    .unwrap();
    assert_eq!(p.total, Some(7));

    // 按金额降序翻页：limit 10 → 10 / 10 / 5，无重无漏，total 只在首页
    let mut cursor = None;
    let mut sizes = Vec::new();
    let mut seen = HashSet::new();
    for page in 0.. {
        let mut q = json!({ "sort": [{ "fieldId": amount, "direction": "desc" }], "limit": 10 });
        if let Some(c) = &cursor {
            q["cursor"] = json!(c);
        }
        let p = search(&pools, &t, query(q)).await.unwrap();
        if page == 0 {
            assert_eq!(p.total, Some(25));
        } else {
            assert_eq!(p.total, None, "非首页不算 total");
        }
        sizes.push(p.records.len());
        for r in &p.records {
            assert!(seen.insert(r.id), "记录重复出现");
        }
        cursor = p.next_cursor.clone();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(sizes, vec![10, 10, 5]);
    assert_eq!(seen.len(), 25);

    // 排序键不唯一（状态）时靠 id 决胜：翻页同样无重无漏，状态按选项顺序（待办 → 进行中 → 完成）
    let choices = field(&t, "状态").choices().to_vec();
    let rank = |id: &str| choices.iter().position(|c| c.id == id).unwrap();
    let mut cursor = None;
    let mut seen2 = HashSet::new();
    let mut order = Vec::new();
    loop {
        let mut q = json!({ "sort": [{ "fieldId": status, "direction": "asc" }], "limit": 4 });
        if let Some(c) = &cursor {
            q["cursor"] = json!(c);
        }
        let p = search(&pools, &t, query(q)).await.unwrap();
        for r in &p.records {
            assert!(seen2.insert(r.id), "记录重复出现");
            order.push(v(r, status).as_str().unwrap().to_string());
        }
        match p.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(seen2.len(), 25);
    assert!(order.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])));

    // 空值排最后：只有前 4 条有标签
    let tags = fid(&t, "标签");
    let urgent = choice_id(&t, "标签", "急");
    let all = search(&pools, &t, query(json!({}))).await.unwrap();
    for r in &all.records[..4] {
        let mut patch = json!({});
        patch[tags.to_string()] = json!([urgent]);
        records::update(&pools.data, &t.schema(), actor, r.id, None, patch)
            .await
            .unwrap();
    }
    let p = search(
        &pools,
        &t,
        query(json!({ "sort": [{ "fieldId": tags, "direction": "desc" }], "limit": 6 })),
    )
    .await
    .unwrap();
    assert!(!v(&p.records[3], tags).is_null());
    assert!(v(&p.records[4], tags).is_null(), "降序时空值仍在最后");

    // 游标与排序不匹配 / 坏游标
    let good = search(&pools, &t, query(json!({ "limit": 5 })))
        .await
        .unwrap()
        .next_cursor
        .unwrap();
    let err = search(
        &pools,
        &t,
        query(json!({ "limit": 5, "cursor": good, "sort": [{ "fieldId": amount, "direction": "asc" }] })),
    )
    .await
    .expect_err("排序变了游标就失效");
    assert_eq!(err.code, ErrorCode::CursorStale);
    let err = search(&pools, &t, query(json!({ "cursor": "not-a-cursor" })))
        .await
        .expect_err("坏游标");
    assert_eq!(err.code, ErrorCode::CursorInvalid);

    // 未知字段 / 不适用的算子 / 超过上限
    let err = search(
        &pools,
        &t,
        query(json!({ "filter": group(vec![rule(Uuid::now_v7(), "eq", json!(1))]) })),
    )
    .await
    .expect_err("未知字段");
    assert_eq!(err.code, ErrorCode::FilterFieldUnknown);
    let err = search(
        &pools,
        &t,
        query(json!({ "filter": group(vec![rule(status, "gte", json!(1))]) })),
    )
    .await
    .expect_err("单选不支持 gte");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    let err = search(
        &pools,
        &t,
        query(json!({ "sort": [{ "fieldId": Uuid::now_v7(), "direction": "asc" }] })),
    )
    .await
    .expect_err("排序字段未知");
    assert_eq!(err.code, ErrorCode::SortFieldUnknown);
    let err = search(&pools, &t, query(json!({ "limit": 1001 })))
        .await
        .expect_err("超限");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn view_filter_and_sort_apply_unless_the_request_overrides() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    for i in 1..=6 {
        let rec = new_record(&t, &format!("t{i}"), "待办", f64::from(i), "2026-12-31");
        records::insert(&pools.data, &t.schema(), actor, rec)
            .await
            .unwrap();
    }
    let amount = fid(&t, "金额");
    let view = tables::patch_view(
        &pools.meta,
        t.views[0].id,
        input(json!({ "config": {
            "filter": { "conj": "and", "children": [{ "fieldId": amount, "op": "gte", "value": 3 }] },
            "sort": [{ "fieldId": amount, "direction": "desc" }] } })),
    )
    .await
    .unwrap();
    let schema = t.schema();
    let run = |q: Value| {
        let q = query(q);
        let f = view.config.filter.clone();
        let s = view.config.sort.clone();
        let schema = &schema;
        let data = &pools.data;
        async move { records::search(data, schema, &q, f, s, TZ).await }
    };
    let amounts = |p: &records::Page| {
        p.records
            .iter()
            .map(|r| v(r, amount).as_f64().unwrap())
            .collect::<Vec<_>>()
    };

    // 没传 filter / sort：用视图保存的
    assert_eq!(
        amounts(&run(json!({})).await.unwrap()),
        vec![6.0, 5.0, 4.0, 3.0]
    );
    // 传 null：明确不用视图的筛选；排序仍用视图的
    assert_eq!(
        amounts(&run(json!({ "filter": null })).await.unwrap()),
        vec![6.0, 5.0, 4.0, 3.0, 2.0, 1.0]
    );
    // 传 []：明确不排序（回到默认顺序）；筛选仍用视图的
    assert_eq!(
        amounts(&run(json!({ "sort": [] })).await.unwrap()),
        vec![3.0, 4.0, 5.0, 6.0]
    );
    // 请求里的排序覆盖视图的
    assert_eq!(
        amounts(
            &run(json!({ "sort": [{ "fieldId": amount, "direction": "asc" }] }))
                .await
                .unwrap()
        ),
        vec![3.0, 4.0, 5.0, 6.0]
    );
    // 请求里的筛选覆盖视图的
    assert_eq!(
        amounts(
            &run(json!({ "filter": group(vec![rule(amount, "lt", json!(2))]) }))
                .await
                .unwrap()
        ),
        vec![1.0]
    );
}

#[tokio::test]
async fn empty_first_page_reports_zero_total() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let title = fid(&t, "标题");

    // 表里没有记录：首页的 total 是 0，不是缺省
    let p = search(&pools, &t, query(json!({}))).await.unwrap();
    assert_eq!((p.records.len(), p.total), (0, Some(0)));

    // 有记录但筛选不中：同样是 0；翻到第二页就没有 total
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "任务", "待办", 1.0, "2026-12-31"),
    )
    .await
    .unwrap();
    let miss = json!({ "filter": { "conj": "and", "children": [
        { "fieldId": title, "op": "eq", "value": "不存在的标题" }
    ] } });
    let p = search(&pools, &t, query(miss)).await.unwrap();
    assert_eq!((p.records.len(), p.total), (0, Some(0)));
    let hit = json!({ "filter": { "conj": "and", "children": [
        { "fieldId": title, "op": "eq", "value": "任务" }
    ] } });
    assert_eq!(search(&pools, &t, query(hit)).await.unwrap().total, Some(1));
}

#[tokio::test]
async fn update_delete_and_version_conflicts() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let title = fid(&t, "标题");
    let tags = fid(&t, "标签");
    let rec = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "交物业费", "待办", 300.0, "2026-12-20"),
    )
    .await
    .unwrap();

    // 版本不符 → 409，带上「别人改成什么样」
    let err = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        Some(99),
        json!({ title.to_string(): "被改了" }),
    )
    .await
    .expect_err("版本不符");
    assert_eq!(err.code, ErrorCode::WriteConflict);
    let d = err.details.unwrap();
    assert_eq!(d["expectedVersion"], 99);
    assert_eq!(d["currentVersion"], 1);
    assert_eq!(d["current"]["data"][title.to_string()], "交物业费");
    assert_eq!(
        d["current"]["data"][fid(&t, "编号").to_string()],
        1,
        "冲突详情也是对外的记录形状"
    );

    // 版本正确：只改传了的字段，version +1，updatedAt 往后走
    let before = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let updated = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        Some(1),
        json!({
        title.to_string(): "交物业费（已交）", tags.to_string(): [choice_id(&t, "标签", "急")] }),
    )
    .await
    .unwrap();
    assert_eq!(updated.version, 2);
    assert_eq!(v(&updated, title), "交物业费（已交）");
    assert_eq!(v(&updated, fid(&t, "金额")), 300.0, "没传的字段保持");
    assert!(updated.updated_at > before.updated_at);
    assert_eq!(updated.updated_by, Some(actor.user_id));
    // 等了 5ms，createdAt 与 updatedAt 至少差 1ms（毫秒精度存得下）
    assert!(updated.updated_at > updated.created_at);

    // 传 null 清空；不认识的字段 → 400；自动编号只读，改不动
    let updated = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        None,
        json!({ tags.to_string(): null }),
    )
    .await
    .unwrap();
    assert!(v(&updated, tags).is_null());
    let err = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        None,
        json!({ "nope": 1 }),
    )
    .await
    .expect_err("未知字段");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    let same = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        None,
        json!({ fid(&t, "编号").to_string(): 42 }),
    )
    .await
    .unwrap();
    assert_eq!(v(&same, fid(&t, "编号")), 1);

    // 必填字段清不掉
    let err = records::update(
        &pools.data,
        &t.schema(),
        actor,
        rec.id,
        None,
        json!({ fid(&t, "截止日").to_string(): null }),
    )
    .await
    .expect_err("必填不能清空");
    assert_eq!(err.code, ErrorCode::RequiredNullValues);

    // 删除也要校验版本
    let err = records::delete(&pools.data, &t.schema(), actor, rec.id, Some(1))
        .await
        .expect_err("删除版本不符");
    assert_eq!(err.code, ErrorCode::WriteConflict);
    let version = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap()
        .version;
    records::delete(&pools.data, &t.schema(), actor, rec.id, Some(version))
        .await
        .unwrap();
    let err = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .expect_err("已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    let err = records::schema_of(&pools.meta, rec.id)
        .await
        .expect_err("已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);

    // 软删后同名 / 同位置都不碍事：名字本来就不唯一；自动编号继续往前
    let next = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(&t, "新任务", "待办", 1.0, "2026-12-31"),
    )
    .await
    .unwrap();
    assert_eq!(v(&next, fid(&t, "编号")), 2);
    let page = search(&pools, &t, query(json!({}))).await.unwrap();
    assert_eq!(page.total, Some(1), "软删的记录不出现在列表里");
}

#[tokio::test]
async fn bulk_is_all_or_nothing_and_reports_the_item_path() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let title = fid(&t, "标题");
    let amount = fid(&t, "金额");
    let due = fid(&t, "截止日");
    let schema = t.schema();

    // 一批：插 3 条 + 改 1 条 + 删 1 条
    let keep = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "保留", "待办", 1.0, "2026-12-31"),
    )
    .await
    .unwrap();
    let gone = records::insert(
        &pools.data,
        &schema,
        actor,
        new_record(&t, "删除", "待办", 2.0, "2026-12-31"),
    )
    .await
    .unwrap();
    let req: BulkRequest = input(json!({
        "inserts": [
            { "data": new_record(&t, "批量1", "进行中", 10.0, "2026-12-31") },
            { "data": { due.to_string(): "2026-12-30", title.to_string(): "批量2" } } ],
        "updates": [{ "id": keep.id, "expectedVersion": 1, "data": { amount.to_string(): 500 } }],
        "deletes": [{ "id": gone.id, "expectedVersion": 1 }]
    }));
    let out = records::bulk(&pools.data, &schema, actor, req)
        .await
        .unwrap();
    assert_eq!(out.inserted.len(), 2);
    assert_eq!(out.updated.len(), 1);
    assert_eq!(out.deleted, vec![gone.id.to_string()]);
    assert_eq!(
        v(&out.inserted[1], fid(&t, "编号")),
        4,
        "批量插入也取自动编号：前面已有 保留 / 删除 / 批量1 三条"
    );
    assert_eq!(out.updated[0].version, 2);
    assert_eq!(v(&out.updated[0], amount), 500.0);
    let page = search(&pools, &t, query(json!({}))).await.unwrap();
    assert_eq!(page.total, Some(3));

    // 第二批第 2 条缺必填：整批回滚，错误指到 inserts[1]
    let before = search(&pools, &t, query(json!({}))).await.unwrap().total;
    let mut bad = new_record(&t, "坏数据", "待办", 3.0, "2026-12-31");
    bad.as_object_mut().unwrap().remove(&due.to_string());
    let req: BulkRequest = input(json!({
        "inserts": [{ "data": new_record(&t, "不该出现", "待办", 4.0, "2026-12-31") }, { "data": bad }] }));
    let err = records::bulk(&pools.data, &schema, actor, req)
        .await
        .expect_err("整批失败");
    assert_eq!(err.code, ErrorCode::RequiredNullValues);
    let d = err.details.unwrap();
    assert_eq!(d["field"], format!("inserts[1].data.{due}"));
    assert_eq!(d["fieldIds"], json!([due.to_string()]));
    let after = search(&pools, &t, query(json!({}))).await.unwrap().total;
    assert_eq!(before, after, "回滚后一条也没多");

    // 批量里版本不符：指到 updates[0]，并带上当前记录
    let req: BulkRequest = input(json!({ "updates": [
        { "id": keep.id, "expectedVersion": 7, "data": { title.to_string(): "x" } }] }));
    let err = records::bulk(&pools.data, &schema, actor, req)
        .await
        .expect_err("版本不符");
    assert_eq!(err.code, ErrorCode::WriteConflict);
    assert!(err.details.unwrap().get("current").is_some());

    // 超过 1000 条 → 400
    let one = new_record(&t, "x", "待办", 1.0, "2026-12-31");
    let req: BulkRequest = input(json!({ "inserts": vec![json!({ "data": one }); 1001] }));
    let err = records::bulk(&pools.data, &schema, actor, req)
        .await
        .expect_err("超限");
    assert_eq!(err.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn unique_fields_are_enforced_for_create_update_and_existing_values() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let unique = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "外部编号", "type": "singleLineText", "isUnique": true })),
    )
    .await
    .unwrap();
    let schema = tables::get(&pools.meta, t.id).await.unwrap().schema();
    let key = unique.id.to_string();

    let mut first_data = new_record(&t, "第一条", "待办", 1.0, "2026-12-20");
    first_data[&key] = json!("A-001");
    let first = records::insert(&pools.data, &schema, actor, first_data)
        .await
        .unwrap();

    let mut duplicate_data = new_record(&t, "重复编号", "待办", 1.0, "2026-12-20");
    duplicate_data[&key] = json!("A-001");
    let err = records::insert(&pools.data, &schema, actor, duplicate_data)
        .await
        .expect_err("重复值必须被数据库约束拒绝");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["fieldId"], unique.id.to_string());

    // 空字符串会被规范化为空值，多条记录可同时为空。
    let mut empty_data = new_record(&t, "空编号一", "待办", 1.0, "2026-12-20");
    empty_data[&key] = json!("");
    records::insert(&pools.data, &schema, actor, empty_data.clone())
        .await
        .unwrap();
    empty_data[fid(&t, "标题").to_string()] = json!("空编号二");
    records::insert(&pools.data, &schema, actor, empty_data)
        .await
        .unwrap();

    // 更新到已占用值也返回字段级冲突。
    let mut other_data = new_record(&t, "第二条", "待办", 1.0, "2026-12-20");
    other_data[&key] = json!("A-002");
    let other = records::insert(&pools.data, &schema, actor, other_data)
        .await
        .unwrap();
    let err = records::update(
        &pools.data,
        &schema,
        actor,
        other.id,
        Some(other.version),
        json!({ (key.clone()): "A-001" }),
    )
    .await
    .expect_err("更新不能占用已有唯一值");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["fieldId"], unique.id.to_string());

    // 已有重复值时不能开启约束。
    let ordinary = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "批次", "type": "singleLineText" })),
    )
    .await
    .unwrap();
    let schema = tables::get(&pools.meta, t.id).await.unwrap().schema();
    let ordinary_key = ordinary.id.to_string();
    let mut duplicates = Vec::new();
    for title in ["重复批次一", "重复批次二"] {
        let mut data = new_record(&t, title, "待办", 1.0, "2026-12-20");
        data[&ordinary_key] = json!("same");
        duplicates.push(
            records::insert(&pools.data, &schema, actor, data)
                .await
                .unwrap(),
        );
    }
    let err = tables::patch_field(
        &pools.data,
        ordinary.id,
        input(json!({ "isUnique": true })),
        actor,
    )
    .await
    .expect_err("已有重复值时不能创建唯一索引");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["fieldId"], ordinary.id.to_string());

    // 只读、附件和关联字段不允许设置唯一值。
    let err = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "不支持唯一", "type": "autoNumber", "isUnique": true })),
    )
    .await
    .expect_err("只读字段不能设置唯一值");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 关闭约束会删除动态索引，之后相同值可以写入。
    tables::patch_field(
        &pools.data,
        unique.id,
        input(json!({ "isUnique": false })),
        actor,
    )
    .await
    .unwrap();
    let mut reused_data = new_record(&t, "可复用编号", "待办", 1.0, "2026-12-20");
    reused_data[&key] = json!("A-001");
    records::insert(&pools.data, &schema, actor, reused_data)
        .await
        .unwrap();
    assert_eq!(v(&first, unique.id), "A-001");
    assert_eq!(duplicates.len(), 2);
}
