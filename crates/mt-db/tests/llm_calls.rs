//! LLM 调用记录（方案 docs/LLM调用数据与日志方案.md §3）：落库、读回、核对页纠正只改最新 attempt、按保留期清理。

mod common;

use chrono::{Duration, Utc};
use common::*;
use mt_db::llm_calls::{self, NewCall, Origin, Status};
use serde_json::json;
use uuid::Uuid;

fn call(origin: Origin, run_id: Uuid, row: i64, col: &str, attempt: i16) -> NewCall {
    NewCall {
        origin,
        run_id: Some(run_id),
        row_number: Some(row),
        step_id: Some("s1".into()),
        step_name: Some("分类".into()),
        output_column: col.into(),
        attempt,
        base_id: Some(Uuid::now_v7()),
        actor_id: None,
        connection_id: Uuid::now_v7(),
        model: "qwen-plus".into(),
        endpoint_host: "dashscope.example.com".into(),
        response_model: Some("qwen-plus".into()),
        response_id: Some("resp-1".into()),
        input: json!({ "摘要": "滴滴打车" }),
        instructions: "把交易摘要分类".into(),
        candidates: json!([{ "id": "1", "name": "交通", "path": ["交通"] }]),
        prompt_variant: "numbered",
        prompt_version: 1,
        task_key: "abc".into(),
        status: Status::Success,
        http_status: Some(200),
        raw_content: Some("1".into()),
        category: Some("交通".into()),
        category_path: Some(json!(["交通"])),
        error_code: None,
        error: None,
        latency_ms: 812,
        prompt_tokens: Some(61),
        completion_tokens: Some(5),
    }
}

/// 插入一条时间较早的副本，让审计链按实际写入内容计算哈希。
async fn insert_old_copy(pools: &mt_db::Pools, id: Uuid, days: i32) -> Uuid {
    let old = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO mt_meta.llm_call \
         SELECT (jsonb_populate_record(NULL::mt_meta.llm_call, to_jsonb(c) || \
           jsonb_build_object('id', $1::uuid, 'created_at', now() - make_interval(days => $2)))).* \
         FROM mt_meta.llm_call c WHERE c.id = $3",
    )
    .bind(old)
    .bind(days)
    .bind(id)
    .execute(&pools.meta)
    .await
    .unwrap();
    old
}

#[tokio::test]
async fn insert_get_and_mark_overridden_latest_attempt_only() {
    let (pools, _actor) = run!();
    let run = Uuid::now_v7();
    let first = llm_calls::insert(&pools.meta, &call(Origin::Automation, run, 3, "分类", 1))
        .await
        .unwrap();
    let second = llm_calls::insert(
        &pools.meta,
        &call(Origin::AutomationRetry, run, 3, "分类", 2),
    )
    .await
    .unwrap();
    let other_col = llm_calls::insert(&pools.meta, &call(Origin::Automation, run, 3, "金额", 1))
        .await
        .unwrap();

    let got = llm_calls::get(&pools.meta, second).await.unwrap().unwrap();
    assert_eq!(got.origin, "automation_retry");
    assert_eq!(got.attempt, 2);
    assert_eq!(got.status, "success");
    assert_eq!(got.category.as_deref(), Some("交通"));
    assert_eq!(got.category_path, Some(json!(["交通"])));
    assert_eq!(got.latency_ms, 812);
    assert_eq!(
        (got.prompt_tokens, got.completion_tokens),
        (Some(61), Some(5))
    );
    assert!(
        llm_calls::get(&pools.meta, Uuid::now_v7())
            .await
            .unwrap()
            .is_none()
    );

    // 核对页改了「分类」：只有 attempt 2 被标，attempt 1 与别的列不动
    assert_eq!(
        llm_calls::mark_overridden(&pools.meta, run, 3, "分类", "餐饮")
            .await
            .unwrap(),
        1
    );
    let got = llm_calls::get(&pools.meta, second).await.unwrap().unwrap();
    assert!(got.overridden);
    assert_eq!(got.final_value.as_deref(), Some("餐饮"));
    assert!(
        !llm_calls::get(&pools.meta, first)
            .await
            .unwrap()
            .unwrap()
            .overridden
    );
    assert!(
        !llm_calls::get(&pools.meta, other_col)
            .await
            .unwrap()
            .unwrap()
            .overridden
    );
    // 没调过的 (run, row, column) 改 0 行
    assert_eq!(
        llm_calls::mark_overridden(&pools.meta, run, 99, "分类", "x")
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn prune_removes_only_expired_in_batches() {
    let (pools, _actor) = run!();
    let run = Uuid::now_v7();
    let fresh = llm_calls::insert(&pools.meta, &call(Origin::ImportPlan, run, 2, "分类", 1))
        .await
        .unwrap();
    let old = insert_old_copy(&pools, fresh, 800).await;

    let before = Utc::now() - Duration::days(730);
    assert_eq!(llm_calls::prune(&pools.meta, before).await.unwrap(), 1);
    assert!(llm_calls::get(&pools.meta, old).await.unwrap().is_none());
    assert!(llm_calls::get(&pools.meta, fresh).await.unwrap().is_some());
    assert_eq!(llm_calls::prune(&pools.meta, before).await.unwrap(), 0);
}

#[tokio::test]
async fn page_filters_and_stats_group_by_task() {
    let (pools, _actor) = run!();
    let run = Uuid::now_v7();
    // 测试库共用，task_key 要独一无二
    let nonce = Uuid::now_v7().simple().to_string();
    let (t1, t2) = (format!("t1-{nonce}"), format!("t2-{nonce}"));
    let conn = Uuid::now_v7();
    let base = Uuid::now_v7();
    let mut plain = call(Origin::ImportPlan, run, 1, "分类", 1);
    plain.connection_id = conn;
    plain.base_id = Some(base);
    plain.task_key = t1.clone();
    plain.status = Status::Invalid;
    plain.error_code = Some("MODEL_OUT_OF_RANGE".into());
    plain.latency_ms = 100;
    plain.prompt_tokens = None;
    plain.completion_tokens = None;
    llm_calls::insert(&pools.meta, &plain).await.unwrap();
    let mut ok = call(Origin::Automation, run, 2, "分类", 1);
    ok.connection_id = conn;
    ok.base_id = Some(base);
    ok.task_key = t1.clone();
    ok.latency_ms = 300;
    ok.prompt_tokens = Some(10);
    ok.completion_tokens = Some(2);
    llm_calls::insert(&pools.meta, &ok).await.unwrap();
    let mut other = call(Origin::ConnectionTest, run, 3, "分类", 1);
    other.base_id = Some(base);
    other.task_key = t2.clone();
    other.status = Status::NetworkError;
    other.latency_ms = 25_000;
    llm_calls::insert(&pools.meta, &other).await.unwrap();
    llm_calls::mark_overridden(&pools.meta, run, 2, "分类", "餐饮")
        .await
        .unwrap();

    // 筛选：按任务 + 状态
    let rows = llm_calls::page(
        &pools.meta,
        &llm_calls::Filter {
            task_key: Some(t1.clone()),
            status: Some(Status::Success),
            ..Default::default()
        },
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].row_number, Some(2));
    assert!(rows[0].overridden);
    // 筛选：按 Base
    let rows = llm_calls::page(
        &pools.meta,
        &llm_calls::Filter {
            run_id: Some(run),
            base_id: Some(base),
            ..Default::default()
        },
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    // cursor 翻页：按 id 升序，每页一行
    let all = llm_calls::Filter {
        run_id: Some(run),
        ..Default::default()
    };
    let first = llm_calls::page(&pools.meta, &all, None, 1).await.unwrap();
    let second = llm_calls::page(&pools.meta, &all, Some(first[0].id), 1)
        .await
        .unwrap();
    let third = llm_calls::page(&pools.meta, &all, Some(second[0].id), 1)
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(third.len(), 1);
    assert!(
        llm_calls::page(&pools.meta, &all, Some(third[0].id), 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(first[0].id < second[0].id && second[0].id < third[0].id);

    // 统计：按任务分组 + 总计
    let (tasks, total) = llm_calls::stats(&pools.meta, &all).await.unwrap();
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    assert_eq!(tasks[0].task_key, t1);
    assert_eq!(
        (tasks[0].calls, tasks[0].success, tasks[0].overridden),
        (2, 1, 1)
    );
    assert_eq!(tasks[0].p50_ms as i64, 200);
    assert_eq!(
        (tasks[0].prompt_tokens, tasks[0].completion_tokens),
        (Some(10), Some(2))
    );
    assert_eq!(tasks[0].candidates, 1);
    assert_eq!(tasks[1].task_key, t2);
    assert_eq!(total.calls, 3);
    assert_eq!(total.success, 1);
    assert!((total.success_rate() - 1.0 / 3.0).abs() < 1e-9);
    assert!((total.overridden_rate() - 1.0).abs() < 1e-9);
    assert!(total.p95_ms > 25_000.0 * 0.9);
}
#[test]
fn truncate_raw_keeps_head_by_chars() {
    let long: String = "类".repeat(5000);
    let cut = llm_calls::truncate_raw(&long);
    assert_eq!(cut.chars().count(), 4096);
    assert_eq!(llm_calls::truncate_raw("短"), "短");
}
