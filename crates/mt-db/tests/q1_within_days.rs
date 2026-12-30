//! Q1-1 / Q1-2 / Q1-3 的真库部分（docs/实施方案/09-筛选与分组.md#q1）：
//! `is_within` 的 `{kind: next_days | past_days, n}` 在日期列按日比较、在时间戳列按 QueryCtx 时区的两个本地午夜取半开区间。
//! 「现在」由 [records::search_at] 注入，样例与 mt-core 的 within_samples.json 同一批（上海 2026-12-30、纽约 DST 周末）。
//! 需要 TEST_DATABASE_URL，没设则跳过。

mod common;

use chrono::{DateTime, Utc};
use common::{fid, group, input, pools, query, rule, tail};
use mt_core::{field::FieldDef, meta::Table, record::Record};
use mt_db::{bases, records, tables, views};
use serde_json::{Value, json};
use uuid::Uuid;

/// 截止日（date，按日比较）+ 完成时间（dateTime，timestamptz 按本地午夜）。
async fn q1_table(pools: &mt_db::Pools, actor: mt_db::bootstrap::Actor) -> Table {
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("q1-{}", tail()) })),
    )
    .await
    .unwrap();
    tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({
            "name": "任务",
            "primaryFieldName": "标题",
            "fields": [
                { "name": "截止日", "type": "date" },
                { "name": "完成时间", "type": "dateTime" }
            ]
        })),
    )
    .await
    .unwrap()
}

fn cell(r: &Record, f: &FieldDef) -> Value {
    r.data.get(f.id.to_string()).cloned().unwrap_or(Value::Null)
}

fn title_field(t: &Table) -> &FieldDef {
    t.fields.iter().find(|f| f.is_primary).unwrap()
}

fn titles(page: &records::Page, t: &Table) -> Vec<String> {
    let title = title_field(t);
    let mut v: Vec<String> = page
        .records
        .iter()
        .map(|r| cell(r, title).as_str().unwrap_or("").to_string())
        .collect();
    v.sort();
    v
}

/// 期望值按同一规则排序（按码位），断言只看集合。
fn sorted<const N: usize>(names: [&str; N]) -> Vec<String> {
    let mut v: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn within(t: &Table, field: &str, kind: &str, n: u32) -> Value {
    group(vec![rule(
        fid(t, field),
        "is_within",
        json!({ "kind": kind, "n": n }),
    )])
}

async fn at(
    pools: &mt_db::Pools,
    t: &Table,
    filter: Value,
    tz: chrono_tz::Tz,
    now: DateTime<Utc>,
) -> Result<records::Page, mt_core::AppError> {
    let q = query(
        json!({ "filter": filter, "sort": [{ "fieldId": title_field(t).id, "direction": "asc" }] }),
    );
    records::search_at(&pools.data, &t.schema(), &q, None, vec![], tz, now).await
}

/// 上海 2026-12-30 12:30：next 3 = 12-31..01-02，past 3 = 12-27..12-29（与 within_samples.json 同一组）。
fn shanghai_now() -> DateTime<Utc> {
    "2026-12-30T04:30:00Z".parse().unwrap()
}

#[tokio::test]
async fn q1_3_date_column_days_compare_by_calendar_day() {
    let Some((pools, actor)) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = q1_table(&pools, actor).await;
    let due = fid(&t, "截止日");
    // 今天、明后天、区间右端（今天 + n + 1）、过去三天、过去区间左端外
    for (title, day) in [
        ("今天", "2026-12-30"),
        ("明天", "2026-12-31"),
        ("后天", "2027-01-01"),
        ("大后天", "2027-01-02"),
        ("第四天", "2027-01-03"),
        ("昨天", "2026-12-29"),
        ("前天", "2026-12-28"),
        ("三天前", "2026-12-27"),
        ("四天前", "2026-12-26"),
    ] {
        records::insert(
            &pools.data,
            &t.schema(),
            actor,
            json!({ title_field(&t).id.to_string(): title, due.to_string(): day }),
        )
        .await
        .unwrap();
    }
    let page = at(
        &pools,
        &t,
        within(&t, "截止日", "next_days", 3),
        common::TZ,
        shanghai_now(),
    )
    .await
    .unwrap();
    assert_eq!(
        titles(&page, &t),
        sorted(["大后天", "后天", "明天"]),
        "右端 01-03 与今天都不命中"
    );
    assert_eq!(page.total, Some(3));

    let page = at(
        &pools,
        &t,
        within(&t, "截止日", "past_days", 3),
        common::TZ,
        shanghai_now(),
    )
    .await
    .unwrap();
    assert_eq!(
        titles(&page, &t),
        sorted(["三天前", "前天", "昨天"]),
        "今天与 12-26 都不命中"
    );

    // n = 1：只有明天；n = 1000 也能编译（上限内）
    let page = at(
        &pools,
        &t,
        within(&t, "截止日", "next_days", 1),
        common::TZ,
        shanghai_now(),
    )
    .await
    .unwrap();
    assert_eq!(titles(&page, &t), vec!["明天"]);
    let page = at(
        &pools,
        &t,
        within(&t, "截止日", "past_days", 1000),
        common::TZ,
        shanghai_now(),
    )
    .await
    .unwrap();
    assert_eq!(page.total, Some(4), "今天之前的四条");
}

#[tokio::test]
async fn q1_3_timestamp_column_uses_local_midnights_not_24h() {
    let Some((pools, actor)) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = q1_table(&pools, actor).await;
    let done = fid(&t, "完成时间");
    // 上海 next 3 = [12-31 00:00, 01-03 00:00) 本地 = [2026-12-30T16:00Z, 2027-01-02T16:00Z)
    for (title, at) in [
        ("今天最后一秒", Some("2026-12-30T15:59:59Z")),
        ("明天零点", Some("2026-12-30T16:00:00Z")),
        ("最后一秒", Some("2027-01-02T15:59:59Z")),
        ("第四天零点", Some("2027-01-02T16:00:00Z")),
        ("没填", None),
    ] {
        let mut data = json!({ title_field(&t).id.to_string(): title });
        if let Some(a) = at {
            data[done.to_string()] = json!(a);
        }
        records::insert(&pools.data, &t.schema(), actor, data)
            .await
            .unwrap();
    }
    let page = at(
        &pools,
        &t,
        within(&t, "完成时间", "next_days", 3),
        common::TZ,
        shanghai_now(),
    )
    .await
    .unwrap();
    assert_eq!(
        titles(&page, &t),
        vec!["明天零点", "最后一秒"],
        "左闭右开，空值不命中"
    );

    // 纽约 2026-03-06 12:00 EST，next 2 = [03-07 00:00, 03-09 00:00) 本地，中间跨春令时只有 47 小时。
    // 按 n×24h 算会把 03-09 00:30 EDT 也算进去；按本地午夜算不命中。
    let ny = chrono_tz::Tz::America__New_York;
    let now = "2026-03-06T17:00:00Z".parse().unwrap();
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        json!({ t.fields[0].id.to_string(): "春令时周日", done.to_string(): "2026-03-08T07:00:00Z" }),
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        json!({ t.fields[0].id.to_string(): "周一凌晨", done.to_string(): "2026-03-09T04:30:00Z" }),
    )
    .await
    .unwrap();
    let page = at(&pools, &t, within(&t, "完成时间", "next_days", 2), ny, now)
        .await
        .unwrap();
    assert_eq!(
        titles(&page, &t),
        vec!["春令时周日"],
        "47 小时的区间：周一 00:30 EDT 不命中"
    );
}

#[tokio::test]
async fn q1_2_bad_n_is_rejected_before_sql_with_field_path() {
    let Some((pools, actor)) = pools().await else {
        eprintln!("skip: TEST_DATABASE_URL 未设置");
        return;
    };
    let t = q1_table(&pools, actor).await;
    let due = fid(&t, "截止日");
    for (value, field) in [
        (
            json!({ "kind": "next_days", "n": 0 }),
            "filter.is_within.value.n",
        ),
        (
            json!({ "kind": "past_days", "n": -3 }),
            "filter.is_within.value.n",
        ),
        (
            json!({ "kind": "next_days", "n": 1.5 }),
            "filter.is_within.value.n",
        ),
        (
            json!({ "kind": "next_days", "n": 1001 }),
            "filter.is_within.value.n",
        ),
        (json!({ "kind": "next_days" }), "filter.is_within.value.n"),
        (
            json!({ "kind": "tomorrow", "n": 3 }),
            "filter.is_within.value.kind",
        ),
        (json!({ "n": 3 }), "filter.is_within.value.kind"),
        (json!(["next_days", 3]), "filter.is_within.value"),
    ] {
        let err = at(
            &pools,
            &t,
            group(vec![rule(due, "is_within", value.clone())]),
            common::TZ,
            shanghai_now(),
        )
        .await
        .expect_err("应该被拒");
        assert_eq!(err.code.code(), "VALIDATION_FAILED", "{value} -> {err}");
        assert_eq!(
            err.details.as_ref().and_then(|d| d["field"].as_str()),
            Some(field),
            "{value} -> {err}"
        );
    }
}

/// 审查尾项：分享 / 轮换表单视图前把保存的筛选按当前表结构编译一遍——
/// 存量配置里绕过保存时校验的坏条件（n=0、kind 不对、桶名不认识）400 并指到路径，修好后才能分享。
#[tokio::test]
async fn form_share_refuses_a_saved_filter_that_does_not_compile() {
    let (pools, actor) = pools().await.expect("TEST_DATABASE_URL");
    let t = q1_table(&pools, actor).await;
    let due = fid(&t, "截止日");
    let form = views::create_view(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "type": "form", "name": "报名" })),
    )
    .await
    .unwrap();
    // 直接改库，模拟保存时没经过校验的存量配置
    async fn overwrite_filter(meta: &sqlx::PgPool, view_id: Uuid, filter: Value) {
        let mut config: Value =
            sqlx::query_scalar("SELECT config FROM mt_meta.view_def WHERE id = $1")
                .bind(view_id)
                .fetch_one(meta)
                .await
                .unwrap();
        config["filter"] = filter;
        sqlx::query("UPDATE mt_meta.view_def SET config = $1 WHERE id = $2")
            .bind(config)
            .bind(view_id)
            .execute(meta)
            .await
            .unwrap();
    }
    for (value, field) in [
        (
            json!({ "kind": "next_days", "n": 0 }),
            "filter.is_within.value.n",
        ),
        (
            json!({ "kind": "tomorrow", "n": 3 }),
            "filter.is_within.value.kind",
        ),
        (json!("next_weekk"), "filter.is_within.value"),
    ] {
        overwrite_filter(
            &pools.meta,
            form.id,
            group(vec![rule(due, "is_within", value.clone())]),
        )
        .await;
        let err = views::share(&pools.meta, form.id)
            .await
            .expect_err("坏条件不该能分享");
        assert_eq!(err.code.code(), "VALIDATION_FAILED", "{value} -> {err}");
        assert_eq!(
            err.details.as_ref().and_then(|d| d["field"].as_str()),
            Some(field),
            "{value} -> {err}"
        );
        assert!(
            views::rotate_share(&pools.meta, form.id).await.is_err(),
            "{value}：轮换同样要拒"
        );
        assert!(
            views::get_view(&pools.meta, form.id)
                .await
                .unwrap()
                .share_token
                .is_none(),
            "被拒时不该留下 token"
        );
    }
    // 修好后能分享，读到的就是修好的条件
    overwrite_filter(
        &pools.meta,
        form.id,
        group(vec![rule(
            due,
            "is_within",
            json!({ "kind": "next_days", "n": 3 }),
        )]),
    )
    .await;
    let token = views::share(&pools.meta, form.id).await.unwrap();
    assert_eq!(token.len(), 32);
    views::revoke_share(&pools.meta, form.id).await.unwrap();
}
