//! 仪表盘筛选在真实 PostgreSQL 上的合并、锚点和粒度。
mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::scope::Scope;
use mt_db::{dashboard_filters as filters, dashboards, records, tables};
use serde_json::{Value, json};

fn item(items: &[Value], id: uuid::Uuid) -> &Value {
    items.iter().find(|v| v["id"] == json!(id)).unwrap()
}

#[tokio::test]
async fn configured_options_limit_values_and_survive_updates() {
    let (pools, actor) = run!();
    let table = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &table).await;
    let dash = dashboards::create(
        &pools.meta,
        table.base_id,
        actor.user_id,
        input(json!({"name":"选项测试"})),
    )
    .await
    .unwrap();
    let widget = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"metric", "source":{"tableId":table.id,"aggregate":{"fieldId":fid(&table,"金额"),"fn":"sum"}}
    }))).await.unwrap();
    let f = filters::create(&pools.meta, dash.id, input(json!({
        "label":"日期", "kind":"date", "bindings":{table.id.to_string():fid(&table,"截止日")},
        "value":{"preset":"this_month"}, "options":[{"preset":"this_month"},{"preset":"this_year"}]
    }))).await.unwrap();
    assert_eq!(f.options.as_ref().unwrap().len(), 2);
    let default = result(&pools, dash.id, &Default::default(), &Scope::all()).await;
    let mut state = filters::FilterState::new();
    state.insert(f.id, json!({"preset":"last_month"}));
    let stale = result(&pools, dash.id, &state, &Scope::all()).await;
    assert_eq!(
        item(&stale, widget.id)["filter"],
        item(&default, widget.id)["filter"]
    );
    state.insert(f.id, json!({"preset":"this_year"}));
    let selected = result(&pools, dash.id, &state, &Scope::all()).await;
    assert_ne!(
        item(&selected, widget.id)["filter"],
        item(&default, widget.id)["filter"]
    );
    assert!(
        filters::patch(
            &pools.meta,
            f.id,
            input(json!({"value":{"preset":"last_month"}}))
        )
        .await
        .is_err()
    );
    assert!(
        filters::patch(&pools.meta, f.id, input(json!({"options":[]})))
            .await
            .is_err()
    );
    let updated = filters::patch(
        &pools.meta,
        f.id,
        input(json!({
            "options":[{"preset":"this_year"}],"value":{"preset":"this_year"}
        })),
    )
    .await
    .unwrap();
    assert_eq!(
        updated.options.unwrap(),
        vec![json!({"preset":"this_year"})]
    );
    assert!(
        filters::patch(&pools.meta, f.id, input(json!({"options":null})))
            .await
            .unwrap()
            .options
            .is_none()
    );
}

async fn result(
    pools: &mt_db::Pools,
    id: uuid::Uuid,
    state: &filters::FilterState,
    scope: &Scope,
) -> Vec<Value> {
    dashboards::data_with_filters(&pools.meta, &pools.data, id, TZ, scope, state)
        .await
        .unwrap()
        .into_iter()
        .map(|v| serde_json::to_value(v).unwrap())
        .collect()
}

#[tokio::test]
async fn dashboard_filters_merge_across_tables_and_preserve_scope() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let second = tables::create(&pools.meta, &pools.ddl, t.base_id, actor.user_id, input(json!({
        "name":"第二张表", "fields":[
            {"name":"日期","type":"date"},
            {"name":"状态","type":"singleSelect","options":{"choices":[{"name":"待办"},{"name":"完成"}]}},
            {"name":"金额","type":"number"}
        ]
    }))).await.unwrap();
    records::insert(
        &pools.data,
        &second.schema(),
        actor,
        json!({
            fid(&second, "日期").to_string():"2026-12-03",
            fid(&second, "状态").to_string():choice_id(&second,"状态","待办"),
            fid(&second, "金额").to_string():7
        }),
    )
    .await
    .unwrap();
    let plain = tables::create(
        &pools.meta,
        &pools.ddl,
        t.base_id,
        actor.user_id,
        input(json!({"name":"无日期"})),
    )
    .await
    .unwrap();
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({"name":"筛选测试"})),
    )
    .await
    .unwrap();
    let metric = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"metric", "source":{"tableId":t.id,"aggregate":{"fieldId":fid(&t,"金额"),"fn":"sum"},
        "filter":group(vec![rule(fid(&t,"状态"), "eq", json!(choice_id(&t,"状态","待办")))])}
    }))).await.unwrap();
    let line = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"line", "source":{"tableId":second.id,"groupBy":{"fieldId":fid(&second,"日期"),"granularity":"month"},
        "aggregate":{"fieldId":fid(&second,"金额"),"fn":"sum"}}
    }))).await.unwrap();
    let plain_widget = dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({
            "type":"table", "source":{"tableId":plain.id}
        })),
    )
    .await
    .unwrap();
    let date = filters::create(&pools.meta, dash.id, input(json!({
        "label":"日期范围","kind":"date",
        "bindings":{t.id.to_string():fid(&t,"截止日"),second.id.to_string():fid(&second,"日期")},
        "value":{"from":"2026-12-01","to":"2026-12-31"}
    }))).await.unwrap();
    let selection = filters::create(
        &pools.meta,
        dash.id,
        input(json!({
            "label":"状态","kind":"select",
            "bindings":{t.id.to_string():fid(&t,"状态"),second.id.to_string():fid(&second,"状态")},
            "value":{"values":[choice_id(&t,"状态","待办")]}
        })),
    )
    .await
    .unwrap();
    let grain = filters::create(
        &pools.meta,
        dash.id,
        input(json!({
            "label":"粒度","kind":"timeGrain","value":{"grain":"quarter"}
        })),
    )
    .await
    .unwrap();
    let rows = result(&pools, dash.id, &Default::default(), &Scope::all()).await;
    assert_eq!(item(&rows, metric.id)["data"]["value"], 30.0);
    assert_eq!(item(&rows, line.id)["data"]["points"][0]["key"], "2026-Q4");
    assert_eq!(
        item(&rows, plain_widget.id)["notFiltered"]["reason"],
        "noGrain"
    );
    assert!(item(&rows, metric.id)["filter"].is_object());

    let mut state = filters::FilterState::new();
    state.insert(date.id, Value::Null);
    state.insert(selection.id, Value::Null);
    state.insert(grain.id, Value::Null);
    let rows = result(&pools, dash.id, &state, &Scope::all()).await;
    assert_eq!(item(&rows, metric.id)["data"]["value"], 40.0);
    assert_eq!(item(&rows, line.id)["data"]["points"][0]["key"], "2026-12");

    filters::patch(&pools.meta, date.id, input(json!({"required":true})))
        .await
        .unwrap();
    let rows = result(&pools, dash.id, &state, &Scope::all()).await;
    assert_eq!(
        item(&rows, metric.id)["needsValue"]["filterId"],
        json!(date.id)
    );
    assert!(item(&rows, metric.id).get("data").is_none());

    filters::patch(
        &pools.meta,
        date.id,
        input(json!({"value":{
            "direction":"last","count":30,"unit":"day","anchor":"lastDateInData","includeToday":true
        }})),
    )
    .await
    .unwrap();
    state.remove(&date.id);
    let rows = result(&pools, dash.id, &state, &Scope::all()).await;
    // 每张表分别以自己的最后一天为锚点。
    assert_eq!(item(&rows, metric.id)["data"]["value"], 0.0);
    assert_eq!(item(&rows, line.id)["data"]["points"][0]["key"], "2026-12");

    let hidden = Scope {
        hidden: [fid(&t, "截止日")].into_iter().collect(),
        ..Scope::all()
    };
    let rows = result(&pools, dash.id, &state, &hidden).await;
    assert_eq!(
        item(&rows, metric.id)["error"]["code"],
        "FILTER_FIELD_UNKNOWN"
    );

    let bad = filters::create(
        &pools.meta,
        dash.id,
        input(json!({
            "label":"错误","kind":"date","bindings":{t.id.to_string():fid(&t,"金额")}
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.code, ErrorCode::FilterBindingInvalid);
    filters::delete(&pools.meta, date.id).await.unwrap();
    // 旧链接保留已删筛选的键时忽略它。
    state.insert(date.id, json!({"preset":"last_month"}));
    let rows = result(&pools, dash.id, &state, &Scope::all()).await;
    assert_eq!(item(&rows, metric.id)["data"]["value"], 40.0);
}

#[tokio::test]
async fn cascade_checks_ancestors_and_rejects_stale_values() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({"name":"级联"})),
    )
    .await
    .unwrap();
    let parent = filters::create(
        &pools.meta,
        dash.id,
        input(json!({"label":"状态","kind":"select","bindings":{t.id.to_string():fid(&t,"状态")}})),
    )
    .await
    .unwrap();
    let child=filters::create(&pools.meta,dash.id,input(json!({"label":"标签","kind":"select","bindings":{t.id.to_string():fid(&t,"标签")},"parentId":parent.id}))).await.unwrap();
    assert_eq!(child.parent_id, Some(parent.id));
    assert!(
        filters::patch(&pools.meta, parent.id, input(json!({"parentId":child.id})))
            .await
            .is_err()
    );
    assert!(filters::delete(&pools.meta, parent.id).await.is_err());
    let mut state = filters::FilterState::new();
    state.insert(parent.id, json!({"values":[choice_id(&t,"状态","进行中")]}));
    state.insert(child.id, json!({"values":[choice_id(&t,"标签","急")]}));
    dashboards::data_with_filters(&pools.meta, &pools.data, dash.id, TZ, &Scope::all(), &state)
        .await
        .unwrap();
    state.insert(child.id, json!({"values":[choice_id(&t,"标签","重要")]}));
    assert!(
        dashboards::data_with_filters(&pools.meta, &pools.data, dash.id, TZ, &Scope::all(), &state)
            .await
            .is_err()
    );
    let option = |field, value| json!({"values":[choice_id(&t, field, value)]});
    filters::patch(
        &pools.meta,
        parent.id,
        input(json!({"options":[option("状态","进行中")]})),
    )
    .await
    .unwrap();
    filters::patch(
        &pools.meta,
        child.id,
        input(json!({"options":[option("标签","急"), option("标签","重要")]})),
    )
    .await
    .unwrap();
    let metric = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"metric","source":{"tableId":t.id,"aggregate":{"fieldId":fid(&t,"金额"),"fn":"sum"}}
    }))).await.unwrap();
    let published = [child.id, parent.id];
    let parent_only = std::collections::BTreeMap::from([(parent.id, 0)]);
    let (pinned, report) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &[metric.id],
        TZ,
        &Scope::all(),
        dashboards::ReportOptions {
            pinned: None,
            public_filters: Some(&published),
            selections: Some(&parent_only),
        },
    )
    .await
    .unwrap();
    assert_eq!(report["controls"][0]["id"], json!(parent.id));
    assert_eq!(report["controls"][1]["options"], json!(["急", null]));
    let forged = std::collections::BTreeMap::from([(parent.id, 0), (child.id, 1)]);
    assert!(
        dashboards::report(
            &pools.meta,
            &pools.data,
            dash.id,
            &[metric.id],
            TZ,
            &Scope::all(),
            dashboards::ReportOptions {
                pinned: Some(&pinned),
                public_filters: Some(&published),
                selections: Some(&forged),
            }
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn daily_issue_claimed_once_per_local_day() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let d = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({"name":"日报"})),
    )
    .await
    .unwrap();
    let w=dashboards::create_widget(&pools.meta,d.id,input(json!({"type":"metric","source":{"tableId":t.id,"aggregate":{"fieldId":fid(&t,"金额"),"fn":"sum"}}}))).await.unwrap();
    sqlx::query(
        "INSERT INTO mt_meta.daily_report VALUES($1,$2,'Asia/Shanghai','00:00',$3,true,false)",
    )
    .bind(d.id)
    .bind(actor.user_id)
    .bind(vec![w.id])
    .execute(&pools.meta)
    .await
    .unwrap();
    let issue = mt_db::reports::claim(&pools.meta).await.unwrap().unwrap();
    let (_, content) = mt_db::reports::render(&pools, &issue).await.unwrap();
    assert!(content["snapshot"]["items"][0]["data"]["value"].is_number());
    mt_db::reports::finish(
        &pools.meta,
        &issue,
        "done",
        Some(&content),
        Some(b"%PDF-test"),
    )
    .await
    .unwrap();
    assert_eq!(
        mt_db::reports::pdf(&pools.meta, d.id, actor.user_id, issue.day)
            .await
            .unwrap(),
        b"%PDF-test"
    );
    assert!(mt_db::reports::claim(&pools.meta).await.unwrap().is_none());
}
