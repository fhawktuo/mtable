//! M7-B 汇总（rollup）：读时直算的聚合语义、空集口径、写保护、失效联动。
//! 跑真 PostgreSQL（TEST_DATABASE_URL，库名必须以 _test 结尾）。

mod common;

use chrono_tz::Tz;
use common::*;
use mt_core::error::ErrorCode;
use mt_core::trash::TrashKind;
use mt_db::bootstrap::Actor;
use mt_db::{Pools, bases, dashboards, records, stats, tables, trash, views};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// 一个 Base 里两张表：账户（户名主字段）/ 流水（事项主字段 + 金额数字）。
async fn two_tables(pools: &Pools, actor: &Actor) -> (Table, Table) {
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b-{}", Uuid::now_v7()) })),
    )
    .await
    .unwrap();
    let accounts = tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({ "name": "账户", "primaryFieldName": "户名", "fields": [] })),
    )
    .await
    .unwrap();
    let flows = tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({ "name": "流水", "primaryFieldName": "事项", "fields": [] })),
    )
    .await
    .unwrap();
    (accounts, flows)
}

struct Setup {
    /// 重取后的账户表（含金额反向、全部 rollup 字段）。
    accounts: Table,
    /// 重取后的流水表（含金额、正向 link 字段）。
    flows: Table,
    actor: Actor,
}

/// 建账户/流水、金额、双向 link，再在账户上挂一批 rollup 字段（名字 → options 补全 link/target）。
async fn setup(pools: &Pools, actor: Actor, rollups: Vec<(&str, Value)>) -> Setup {
    let (accounts, flows) = two_tables(pools, &actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户",
            "type": "link",
            "options": { "tableId": accounts.id, "bidirectional": true }
        })),
    )
    .await
    .unwrap();
    // rollup 建在账户表上，引用的必须是账户表自己的反向 link 字段。
    let reverse = link
        .link_options()
        .unwrap()
        .2
        .expect("双向 link 必须回填反向字段");
    for (name, mut options) in rollups {
        if let Value::Object(o) = &mut options {
            o.insert("linkFieldId".into(), json!(reverse));
            o.insert("targetFieldId".into(), json!(amount.id));
        }
        tables::add_field(
            &pools.meta,
            accounts.id,
            actor.user_id,
            input(json!({ "name": name, "type": "rollup", "options": options })),
        )
        .await
        .unwrap();
    }
    // schema() 是建字段前的快照，必须重取（m7_link 的老教训）。
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    Setup {
        accounts,
        flows,
        actor,
    }
}

/// 账户记录的派生值（derived.<rollupFieldId>）。
fn derived(rec: &mt_core::record::Record) -> &serde_json::Map<String, Value> {
    rec.derived.as_ref().expect("rollup 字段必须产出 derived")
}

#[tokio::test]
async fn public_report_projects_number_formats() {
    use mt_core::scope::Scope;
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("余额", json!({"agg":"sum"}))]).await;
    let amount = fid(&s.flows, "金额");
    tables::patch_field(
        &pools.data,
        amount,
        input(json!({
            "options":{"format":"currency","symbol":"USD","precision":2}
        })),
        actor,
    )
    .await
    .unwrap();
    let ratio = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({
            "name":"比例", "type":"conditionalRollup", "options":{
                "tableId":s.flows.id,"targetFieldId":amount,"agg":"sum",
                "display":{"format":"percent","precision":1}
            }
        })),
    )
    .await
    .unwrap();
    let account = records::insert(
        &pools.data,
        &s.accounts.schema(),
        actor,
        input(json!({key(&s.accounts,"户名"):"甲"})),
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &s.flows.schema(),
        actor,
        input(json!({
            key(&s.flows,"事项"):"支出",key(&s.flows,"金额"):12.34,key(&s.flows,"账户"):[account.id]
        })),
    )
    .await
    .unwrap();
    let dash = dashboards::create(
        &pools.meta,
        s.accounts.base_id,
        actor.user_id,
        input(json!({"name":"已选指标"})),
    )
    .await
    .unwrap();
    let balance = fid(&s.accounts, "余额");
    let metric = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"metric","title":"支出","source":{"tableId":s.flows.id,"aggregate":{"fieldId":amount,"fn":"sum"}}
    }))).await.unwrap();
    let chart = dashboards::create_widget(&pools.meta, dash.id, input(json!({
        "type":"bar","title":"按户名","source":{"tableId":s.accounts.id,
        "groupBy":{"fieldId":fid(&s.accounts,"户名")},"aggregate":{"fieldId":balance,"fn":"sum"},
        "additionalAggregates":[{"fieldId":ratio.id,"fn":"max"},{"fieldId":balance,"fn":"count"}]}
    }))).await.unwrap();
    let options = || dashboards::ReportOptions {
        public_filters: Some(&[]),
        ..Default::default()
    };
    let (_, report) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &[metric.id, chart.id],
        TZ,
        &Scope::all(),
        options(),
    )
    .await
    .unwrap();
    let money = json!({"format":"currency","symbol":"USD","precision":2});
    assert_eq!(report["cards"][0]["numberFormats"], json!([money]));
    assert_eq!(report["cards"][0]["rows"][0]["value"], json!(12.34));
    let card = &report["cards"][1];
    assert_eq!(
        card["numberFormats"],
        json!([money,{"format":"percent","precision":1},{"format":"number","precision":0}])
    );
    let rows = card["rows"].as_array().unwrap();
    for (index, expected) in [(0, 12.34), (1, 12.34), (2, 1.0)] {
        let row = rows.iter().find(|r| r["formatIndex"] == index).unwrap();
        assert_eq!(row["value"].as_f64(), Some(expected));
    }
    for id in [s.flows.id, amount, s.accounts.id, balance, ratio.id] {
        assert!(!report.to_string().contains(&id.to_string()));
    }
    let mut restricted = Scope::all();
    restricted
        .tables
        .entry(s.flows.id)
        .or_default()
        .hidden
        .insert(amount);
    assert!(
        dashboards::report(
            &pools.meta,
            &pools.data,
            dash.id,
            &[metric.id],
            TZ,
            &restricted,
            options()
        )
        .await
        .is_err()
    );
    let (_, projected) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &[chart.id],
        TZ,
        &restricted,
        options(),
    )
    .await
    .unwrap();
    assert!(!projected.to_string().contains("USD"));
}

#[tokio::test]
async fn dashboard_groups_links_and_derived_values() {
    let (pools, actor) = run!();
    let s = setup(
        &pools,
        actor,
        vec![
            ("余额", json!({ "agg": "sum" })),
            ("金额清单", json!({ "agg": "values" })),
        ],
    )
    .await;
    let conditional = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({
            "name": "全表金额", "type": "conditionalRollup", "options": {
                "tableId": s.flows.id, "targetFieldId": field(&s.flows, "金额").id, "agg": "sum"
            }
        })),
    )
    .await
    .unwrap();
    let date = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({"name":"日期","type":"date"})),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, s.accounts.id).await.unwrap();
    let a = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "甲", key(&accounts, "日期"): "2026-12-01" })),
    )
    .await
    .unwrap();
    let b = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "乙", key(&accounts, "日期"): "2026-11-01" })),
    )
    .await
    .unwrap();
    let _empty = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "丙" })),
    )
    .await
    .unwrap();
    for (name, amount, links) in [("一", 100, vec![a.id, b.id]), ("二", 200, vec![a.id])] {
        records::insert(&pools.data, &s.flows.schema(), actor, input(json!({
            key(&s.flows, "事项"): name, key(&s.flows, "金额"): amount, key(&s.flows, "账户"): links
        }))).await.unwrap();
    }
    let dash = dashboards::create(
        &pools.meta,
        accounts.base_id,
        actor.user_id,
        input(json!({"name": "关联统计"})),
    )
    .await
    .unwrap();
    let link = field(&s.flows, "账户").id;
    let balance = field(&accounts, "余额").id;
    let values = field(&accounts, "金额清单").id;
    let amount = field(&s.flows, "金额").id;
    let by_account = dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({"type":"bar","source":{
            "tableId":s.flows.id, "groupBy":{"fieldId":field(&s.flows,"事项").id},
            "seriesBy":[{"fieldId":link}],"aggregate":{"fieldId":amount,"fn":"sum"}
        }})),
    )
    .await
    .unwrap();
    let mut ids = Vec::new();
    for ty in ["pie", "bar", "hbar"] {
        let w = dashboards::create_widget(&pools.meta, dash.id, input(json!({ "type": ty, "source": {
            "tableId": s.flows.id, "groupBy": {"fieldId": link}, "aggregate": {"fieldId": amount, "fn": "sum"}
        }}))).await.unwrap();
        ids.push(w.id);
    }
    for group in [balance, values, conditional.id] {
        let w = dashboards::create_widget(&pools.meta, dash.id, input(json!({ "type": "pie", "source": {
            "tableId": accounts.id, "groupBy": {"fieldId": group}, "aggregate": {"fieldId": balance, "fn": "sum"}
        }}))).await.unwrap();
        ids.push(w.id);
    }
    let pivot = dashboards::create_widget(&pools.meta, dash.id, input(json!({ "type": "pivot", "source": {
        "tableId": accounts.id, "rowFieldId": balance, "colFieldId": values, "aggregate": {"fieldId": balance, "fn": "sum"}
    }}))).await.unwrap();
    let multi = dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({ "type": "line", "source": {
            "tableId": accounts.id, "groupBy": {"fieldId": date.id, "granularity": "month"},
            "seriesBy": [{"fieldId": balance}, {"fieldId": conditional.id}],
            "aggregate": {"fieldId": balance, "fn": "sum"},
            "additionalAggregates": [{"fieldId": balance, "fn": "count"}]
        }})),
    )
    .await
    .unwrap();
    let funnel=dashboards::create_widget(&pools.meta,dash.id,input(json!({"type":"funnel","source":{"tableId":s.flows.id,"groupBy":link,"aggregate":{"fieldId":amount,"fn":"sum"},"stageOrder":[a.id,b.id]}}))).await.unwrap();
    let gauge=dashboards::create_widget(&pools.meta,dash.id,input(json!({"type":"gauge","source":{"tableId":accounts.id,"aggregate":{"fieldId":balance,"fn":"sum"},"min":0,"max":500,"thresholds":[100,200]}}))).await.unwrap();
    let radar=dashboards::create_widget(&pools.meta,dash.id,input(json!({"type":"radar","source":{"tableId":s.flows.id,"groupBy":link,"aggregate":{"fieldId":amount,"fn":"sum"},"additionalAggregates":[{"fieldId":amount,"fn":"avg"},{"fieldId":amount,"fn":"count"}],"axisRanges":[{"min":0,"max":1000},null,{"min":0,"max":10}]}}))).await.unwrap();
    let scatter=dashboards::create_widget(&pools.meta,dash.id,input(json!({"type":"scatter","source":{"tableId":accounts.id,"fieldIds":[balance,conditional.id],"scatterGroupFieldId":values,"limit":100}}))).await.unwrap();
    let data = dashboards::data(&pools.meta, &pools.data, dash.id, TZ)
        .await
        .unwrap();
    let data: Vec<Value> = data
        .iter()
        .map(|w| serde_json::to_value(w).unwrap())
        .collect();
    let get = |id: Uuid| data.iter().find(|w| w["id"] == json!(id)).unwrap()["data"].clone();
    assert_eq!(get(funnel.id)["points"][0]["agg"], 300);
    assert_eq!(get(gauge.id)["value"], 400);
    assert_eq!(get(radar.id)["series"].as_array().unwrap().len(), 3);
    assert_eq!(get(scatter.id)["records"].as_array().unwrap().len(), 3);
    assert!(
        get(scatter.id)["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["derived"][values.to_string()] == json!([100, 200]))
    );
    assert!(
        get(scatter.id)["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["derived"][balance.to_string()] == 300)
    );
    for id in &ids[..3] {
        let points = get(*id)["points"].as_array().unwrap().clone();
        let point = |id: Uuid| points.iter().find(|p| p["key"] == json!(id)).unwrap();
        assert_eq!(point(a.id)["agg"], json!(300));
        assert_eq!(point(b.id)["agg"], json!(100));
        assert_eq!(point(a.id)["filter"]["value"], json!([a.id]));
    }
    let published = [ids[0], by_account.id, radar.id];
    let options = || dashboards::ReportOptions {
        public_filters: Some(&[]),
        ..Default::default()
    };
    let (_, report) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &published,
        TZ,
        &mt_core::scope::Scope::all(),
        options(),
    )
    .await
    .unwrap();
    assert_eq!(report["cards"][0]["rows"][0]["label"], "甲");
    let rows = report["cards"][1]["rows"].as_array().unwrap();
    for label in ["指标 1 · 甲 · 一", "指标 1 · 乙 · 一", "指标 1 · 甲 · 二"] {
        assert!(rows.iter().any(|row| row["label"] == label), "{rows:?}");
    }
    assert_eq!(report["cards"][2]["rows"][0]["label"], "指标 1 · 甲");
    let mut hidden = mt_core::scope::Scope::all();
    hidden
        .tables
        .entry(accounts.id)
        .or_default()
        .hidden
        .insert(accounts.primary_field_id);
    let (_, restricted) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &published,
        TZ,
        &hidden,
        options(),
    )
    .await
    .unwrap();
    assert_eq!(restricted["cards"][0]["rows"][0]["label"], "关联记录不可用");
    for id in [a.id, b.id] {
        for data in [&report, &restricted] {
            assert!(!data.to_string().contains(&id.to_string()));
        }
    }
    let link_page = records::search(
        &pools.data,
        &s.flows.schema(),
        &input(json!({"filter": {"conj": "and", "children": [
            {"fieldId": link, "op": "contains", "value": [a.id]}
        ]}})),
        None,
        vec![],
        TZ,
    )
    .await
    .unwrap();
    assert_eq!(
        link_page.records.len(),
        2,
        "关联图表下钻返回包含该关联的记录"
    );
    let balance_points = get(ids[3])["points"].as_array().unwrap().clone();
    assert!(
        balance_points
            .iter()
            .any(|p| p["key"] == "300" && p["agg"] == 300 && p["filter"].is_null())
    );
    assert!(
        balance_points
            .iter()
            .any(|p| p["key"] == "100" && p["agg"] == 100)
    );
    assert!(
        get(ids[4])["points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["key"] == "200")
    );
    assert!(
        get(ids[5])["points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["key"] == "300" && p["agg"] == 400)
    );
    let pivot_data = get(pivot.id);
    assert!(!pivot_data["rows"].as_array().unwrap().is_empty());
    assert!(
        pivot_data["columns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["key"] == "200")
    );
    let multi_data = get(multi.id);
    let series = multi_data["series"].as_array().expect("派生维度系列");
    assert!(series.iter().any(|s| {
        s["aggregateIndex"] == 0
            && s["dimensions"][0]["key"] == "300"
            && s["dimensions"][0]["filter"].is_null()
            && s["dimensions"][1]["filter"].is_null()
            && s["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["key"] == "2026-12" && p["agg"] == 300)
    }));
    let global = mt_db::dashboard_filters::create(
        &pools.meta,
        dash.id,
        input(json!({
            "label":"日期范围","kind":"date","bindings":{accounts.id.to_string():date.id},
            "value":{"from":"2026-12-01","to":"2026-12-31"}
        })),
    )
    .await
    .unwrap();
    let filtered = dashboards::data(&pools.meta, &pools.data, dash.id, TZ)
        .await
        .unwrap();
    let filtered: Vec<Value> = filtered
        .iter()
        .map(|w| serde_json::to_value(w).unwrap())
        .collect();
    let balance = filtered.iter().find(|w| w["id"] == json!(ids[3])).unwrap();
    assert_eq!(balance["filter"]["children"][0]["fieldId"], json!(date.id));
    let points = balance["data"]["points"].as_array().unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0]["agg"], 300);
    assert!(
        points[0]["filter"].is_null(),
        "派生字段分组不可生成下钻规则"
    );
    let conditional = filtered.iter().find(|w| w["id"] == json!(ids[5])).unwrap();
    assert_eq!(conditional["data"]["points"][0]["agg"], 300);
    assert!(conditional["data"]["points"][0]["filter"].is_null());
    let filtered_multi = filtered
        .iter()
        .find(|w| w["id"] == json!(multi.id))
        .unwrap();
    assert_eq!(
        filtered_multi["data"]["series"].as_array().unwrap().len(),
        2
    );
    // 迁移包保留关联、派生值、组件与筛选，试运行回滚，重复提交不重复建库。
    let package = mt_db::archive::export(&pools.meta, accounts.base_id, actor)
        .await
        .unwrap();
    let name = format!("copy-{}", Uuid::now_v7());
    let mut bad = package.clone();
    bad["manifest"] = json!("{}");
    assert!(
        mt_db::archive::restore(&pools.meta, actor, bad, &name, true)
            .await
            .is_err()
    );
    let preview = mt_db::archive::restore(&pools.meta, actor, package.clone(), &name, false)
        .await
        .unwrap();
    assert!(preview.get("baseId").is_none());
    let copy = mt_db::archive::restore(&pools.meta, actor, package.clone(), &name, true)
        .await
        .unwrap();
    assert_eq!(
        copy,
        mt_db::archive::restore(&pools.meta, actor, package, &name, true)
            .await
            .unwrap()
    );
    let copy_id = serde_json::from_value(copy["baseId"].clone()).unwrap();
    let copied = dashboards::list(&pools.meta, copy_id).await.unwrap();
    let data = json!(
        dashboards::data(&pools.meta, &pools.data, copied[0].id, Tz::UTC)
            .await
            .unwrap()
    );
    assert!(
        data.as_array()
            .unwrap()
            .iter()
            .all(|i| i.get("error").is_none()),
        "{data}"
    );
    assert!(data.to_string().contains("300"));
    assert!(!data.to_string().contains(&accounts.id.to_string()));
    mt_db::dashboard_filters::delete(&pools.meta, global.id)
        .await
        .unwrap();
}

/// P4-2：中位数 / 标准差 / 极差跑真库。按关联分组、指标是普通数字 / 汇总 / 条件汇总；
/// 分组值与总计都对照明细手算（总计按明细重算，不是各组中位数再平均）；行级权限在统计之前生效。
#[tokio::test]
async fn p4_median_stddev_range_follow_detail_rows() {
    use mt_core::scope::Scope;
    use mt_core::stats::StatsQuery;
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("余额", json!({ "agg": "sum" }))]).await;
    let add =
        |body: Value| tables::add_field(&pools.meta, s.accounts.id, actor.user_id, input(body));
    let conditional = add(
        json!({"name":"全部金额","type":"conditionalRollup","options":{
            "tableId": s.flows.id, "targetFieldId": field(&s.flows, "金额").id, "agg":"sum"
        }}),
    )
    .await
    .unwrap();
    let score = add(json!({"name":"评分","type":"number"})).await.unwrap();
    let tier = add(json!({"name":"档位","type":"singleSelect","options":{"choices":[{"name":"高"},{"name":"低"}]}}))
        .await
        .unwrap();
    let on = add(json!({"name":"启用","type":"checkbox"})).await.unwrap();
    let accounts = tables::get(&pools.meta, s.accounts.id).await.unwrap();
    let mut acc = Vec::new();
    // 评分 [1, 2, 3, 4, null]；档位 高 = 甲乙、低 = 丙丁、戊没有档位
    for (name, sc, tr, on_v) in [
        ("甲", Some(1.0), Some("高"), true),
        ("乙", Some(2.0), Some("高"), true),
        ("丙", Some(3.0), Some("低"), false),
        ("丁", Some(4.0), Some("低"), true),
        ("戊", None, None, false),
    ] {
        let mut data = serde_json::Map::new();
        data.insert(key(&accounts, "户名"), json!(name));
        if let Some(v) = sc {
            data.insert(score.id.to_string(), json!(v));
        }
        if let Some(t) = tr {
            data.insert(tier.id.to_string(), json!(choice_id(&accounts, "档位", t)));
        }
        data.insert(on.id.to_string(), json!(on_v));
        acc.push(
            records::insert(&pools.data, &accounts.schema(), actor, Value::Object(data))
                .await
                .unwrap()
                .id,
        );
    }
    // 流水：甲 [1]、乙 [2, 4]、丙 [3, 3, 9]、丁没有、戊 [7, -1]，另有一条没关联账户的 5
    // → 余额（rollup sum）1 / 6 / 15 / 0 / 6；全部金额（条件汇总）每行都是 38
    let flows: [(f64, Option<usize>); 9] = [
        (1.0, Some(0)),
        (2.0, Some(1)),
        (4.0, Some(1)),
        (3.0, Some(2)),
        (3.0, Some(2)),
        (9.0, Some(2)),
        (7.0, Some(4)),
        (-1.0, Some(4)),
        (10.0, None),
    ];
    for (i, (amount, who)) in flows.into_iter().enumerate() {
        let mut data = serde_json::Map::new();
        data.insert(key(&s.flows, "事项"), json!(format!("流水{i}")));
        data.insert(field(&s.flows, "金额").id.to_string(), json!(amount));
        if let Some(w) = who {
            data.insert(field(&s.flows, "账户").id.to_string(), json!([acc[w]]));
        }
        records::insert(&pools.data, &s.flows.schema(), actor, Value::Object(data))
            .await
            .unwrap();
    }

    // 明细手算的参照（总体口径）
    fn ref_median(mut v: Vec<f64>) -> Option<f64> {
        v.sort_by(f64::total_cmp);
        if v.is_empty() {
            return None;
        }
        let n = v.len();
        Some(if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        })
    }
    fn ref_std(v: &[f64]) -> Option<f64> {
        if v.is_empty() {
            return None;
        }
        let m = v.iter().sum::<f64>() / v.len() as f64;
        Some((v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt())
    }
    fn ref_range(v: &[f64]) -> Option<f64> {
        v.iter()
            .fold(None::<(f64, f64)>, |a, &x| {
                Some(match a {
                    Some((lo, hi)) => (lo.min(x), hi.max(x)),
                    None => (x, x),
                })
            })
            .map(|(lo, hi)| hi - lo)
    }
    fn ref_all(v: Vec<f64>) -> [Option<f64>; 3] {
        [ref_median(v.clone()), ref_std(&v), ref_range(&v)]
    }
    fn expect(got: [Option<f64>; 3], want: [Option<f64>; 3], what: &str) {
        for i in 0..3 {
            match (got[i], want[i]) {
                (None, None) => {}
                (Some(a), Some(b)) => assert!((a - b).abs() < 1e-8, "{what}[{i}]: {a} ≠ {b}"),
                _ => panic!("{what}[{i}]: {got:?} ≠ {want:?}"),
            }
        }
    }
    fn opt(v: Option<&Value>) -> Option<f64> {
        v.and_then(|v| v.as_f64())
    }
    fn vals(g: &mt_core::dashboard::GroupStat, n: usize) -> Vec<Option<f64>> {
        (0..n)
            .map(|i| opt(g.values[&i.to_string()].as_ref()))
            .collect()
    }
    let msc = |id: Uuid| {
        json!([
            { "fn": "median", "fieldId": id },
            { "fn": "std_dev", "fieldId": id },
            { "fn": "range", "fieldId": id }
        ])
    };

    // 1) P4-1 固定向量交给 PostgreSQL：[1,2,3,4,null] → 2.5 / √1.25 / 3（空值忽略）
    let q: StatsQuery = input(json!({ "aggregates": msc(score.id) }));
    let g = &stats::stats(&pools.data, &accounts.schema(), &q, None, TZ)
        .await
        .unwrap()[0];
    expect(
        vals(g, 3).try_into().unwrap(),
        ref_all(vec![1.0, 2.0, 3.0, 4.0]),
        "评分总计",
    );
    assert!((vals(g, 3)[0].unwrap() - 2.5).abs() < 1e-8);
    assert!((vals(g, 3)[1].unwrap() - 1.118_033_988_749_895).abs() < 1e-8);

    // 2) 按档位分组：高 [1,2]、低 [3,4]、空值组只有戊（评分空）→ 三项 null；档位可下钻
    let q: StatsQuery =
        input(json!({ "groupBy": [{ "fieldId": tier.id }], "aggregates": msc(score.id) }));
    let gs = stats::stats(&pools.data, &accounts.schema(), &q, None, TZ)
        .await
        .unwrap();
    assert_eq!(
        gs.iter().map(|g| g.label.clone()).collect::<Vec<_>>(),
        vec![Some("高".to_string()), Some("低".to_string()), None]
    );
    expect(
        vals(&gs[0], 3).try_into().unwrap(),
        ref_all(vec![1.0, 2.0]),
        "高",
    );
    expect(
        vals(&gs[1], 3).try_into().unwrap(),
        ref_all(vec![3.0, 4.0]),
        "低",
    );
    expect(
        vals(&gs[2], 3).try_into().unwrap(),
        [None, None, None],
        "空评分",
    );
    assert!(
        gs.iter().all(|g| g.filter.is_some()),
        "档位是普通字段，可以下钻"
    );
    // 筛到没有行：空组三项仍是 null，不是 0
    let q: StatsQuery = input(
        json!({ "groupBy": [{ "fieldId": tier.id }], "aggregates": msc(score.id),
        "filter": group(vec![rule(score.id, "eq", json!(99))]) }),
    );
    let gs = stats::stats(&pools.data, &accounts.schema(), &q, None, TZ)
        .await
        .unwrap();
    for g in &gs {
        assert_eq!(g.count, 0);
        expect(vals(g, 3).try_into().unwrap(), [None, None, None], "空组");
    }

    // 3) 指标换成汇总（余额）与条件汇总（全部金额，每行都是 33）
    let balance = field(&accounts, "余额").id;
    let q: StatsQuery = input(json!({ "groupBy": [{ "fieldId": tier.id }], "aggregates": [
        { "fn": "median", "fieldId": balance }, { "fn": "std_dev", "fieldId": balance }, { "fn": "range", "fieldId": balance },
        { "fn": "median", "fieldId": conditional.id }, { "fn": "std_dev", "fieldId": conditional.id }, { "fn": "range", "fieldId": conditional.id }
    ] }));
    let gs = stats::stats(&pools.data, &accounts.schema(), &q, None, TZ)
        .await
        .unwrap();
    assert_eq!(gs[2].count, 1, "空值组只有戊");
    expect(
        vals(&gs[0], 6)[..3].try_into().unwrap(),
        ref_all(vec![1.0, 6.0]),
        "高·余额",
    );
    expect(
        vals(&gs[1], 6)[..3].try_into().unwrap(),
        ref_all(vec![15.0, 0.0]),
        "低·余额",
    );
    expect(
        vals(&gs[2], 6)[..3].try_into().unwrap(),
        ref_all(vec![6.0]),
        "空·余额",
    );
    for g in &gs {
        expect(
            vals(g, 6)[3..].try_into().unwrap(),
            ref_all(vec![38.0]),
            "全部金额",
        );
    }

    // 4) 流水表按关联「账户」分组，金额的三项对照直接读出来的明细手算；没关联的是空值组
    let (link, amount) = (field(&s.flows, "账户").id, field(&s.flows, "金额").id);
    let page = records::search(
        &pools.data,
        &s.flows.schema(),
        &input(json!({})),
        None,
        vec![],
        TZ,
    )
    .await
    .unwrap();
    let mut detail: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut all = Vec::new();
    for r in &page.records {
        let v = r.data[amount.to_string()].as_f64().unwrap();
        all.push(v);
        match r.data[link.to_string()].as_array() {
            Some(ids) if !ids.is_empty() => detail
                .entry(ids[0].as_str().unwrap().to_string())
                .or_default()
                .push(v),
            _ => {
                detail.entry(String::new()).or_default().push(v);
            }
        }
    }
    let q: StatsQuery =
        input(json!({ "groupBy": [{ "fieldId": link }], "aggregates": msc(amount) }));
    let gs = stats::stats(&pools.data, &s.flows.schema(), &q, None, TZ)
        .await
        .unwrap();
    assert_eq!(gs.len(), detail.len(), "每个关联账户一组，外加空值组");
    for g in &gs {
        let k = g.key.clone().unwrap_or_default();
        expect(
            vals(g, 3).try_into().unwrap(),
            ref_all(detail[&k].clone()),
            &format!("账户 {k}"),
        );
        assert!(g.filter.is_some(), "关联分组可以下钻");
    }
    // 总计按明细重算：全部 9 条流水的中位数是 3，不是各组中位数 [1, 3, 3, 3, 10] 的平均 4
    let q: StatsQuery = input(json!({ "aggregates": msc(amount) }));
    let g = &stats::stats(&pools.data, &s.flows.schema(), &q, None, TZ)
        .await
        .unwrap()[0];
    let total = vals(g, 3);
    expect(total.clone().try_into().unwrap(), ref_all(all), "流水总计");
    assert!(
        (total[0].unwrap() - 3.0).abs() < 1e-8,
        "中位数 3 ≠ 各组中位数的平均 4"
    );

    // 5) 透视：行 = 档位、列 = 启用，格 = 评分中位数；空格子 null；行头留下钻规则
    let q: StatsQuery = input(
        json!({ "groupBy": [{ "fieldId": tier.id }, { "fieldId": on.id }],
        "aggregates": [{ "fn": "median", "fieldId": score.id }] }),
    );
    let pv = stats::pivot(&pools.data, &accounts.schema(), &q, None, TZ)
        .await
        .unwrap();
    assert_eq!(pv.columns.len(), 2);
    assert_eq!(pv.rows.len(), 3);
    assert_eq!(opt(pv.rows[0].values["true"].as_ref()), Some(1.5));
    assert_eq!(
        opt(pv.rows[0].values["false"].as_ref()),
        None,
        "高·未启用没有行"
    );
    assert_eq!(opt(pv.rows[1].values["true"].as_ref()), Some(4.0));
    assert_eq!(opt(pv.rows[1].values["false"].as_ref()), Some(3.0));
    assert_eq!(
        opt(pv.rows[2].values["false"].as_ref()),
        None,
        "戊的评分是空"
    );
    assert!(
        pv.rows.iter().all(|r| r.filter.is_some()),
        "行头是档位，可以下钻"
    );
    // 合计按明细重算，与行 / 列同序：行合计 高 = median[1, 2, null] = 1.5、低 = median[3, 4] = 3.5、空值组 null；
    // 列合计 启用 = median[1, 2, 4, null] = 2、未启用 = 3；总计 2.5（不是把格子的中位数再平均）
    let t = pv.totals.as_ref().expect("透视给合计");
    let nums =
        |v: &[Option<Value>]| -> Vec<Option<f64>> { v.iter().map(|x| opt(x.as_ref())).collect() };
    assert_eq!(nums(&t.row), vec![Some(1.5), Some(3.5), None]);
    assert_eq!(nums(&t.col), vec![Some(2.0), Some(3.0)]);
    assert_eq!(opt(t.grand.as_ref()), Some(2.5));

    // 6) 看板列底：按档位分列，列底是评分中位数；空值列是 null
    let v = views::create_view(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({ "type": "kanban", "name": "P4 看板", "config": {
            "groupFieldId": tier.id, "stackFieldId": score.id, "stackFn": "median" } })),
    )
    .await
    .unwrap();
    let stacks = views::kanban(&pools.data, &accounts.schema(), &v, &input(json!({})), TZ)
        .await
        .unwrap();
    assert_eq!(stacks.len(), 3);
    let foot = |i: usize| opt(stacks[i].values.as_ref().unwrap()["0"].as_ref());
    assert_eq!((foot(0), foot(1), foot(2)), (Some(1.5), Some(3.5), None));

    // 7) 仪表盘：指标卡 = 总计按明细；按档位分组可下钻；按汇总字段分组没有精确过滤，不下钻；
    //    数字公式按结果类型开放
    let doubled = add(json!({"name":"双倍评分","type":"formula","options":{
        "expression": format!("{{{}}} * 2", score.id), "resultType":"number"}}))
    .await
    .unwrap();
    let current = tables::get(&pools.meta, accounts.id).await.unwrap();
    let empty = records::search_in(
        &pools.data,
        &current.schema(),
        &input(json!({"sort":[{"fieldId":doubled.id,"direction":"desc"}]})),
        None,
        vec![],
        TZ,
        &Scope {
            no_rows: true,
            ..Scope::all()
        },
    )
    .await
    .unwrap();
    assert!(empty.records.is_empty());
    assert_eq!(empty.total, Some(0));
    let dash = dashboards::create(
        &pools.meta,
        accounts.base_id,
        actor.user_id,
        input(json!({ "name": "P4" })),
    )
    .await
    .unwrap();
    let widget = |source: Value| dashboards::create_widget(&pools.meta, dash.id, input(source));
    let metric = widget(json!({ "type": "metric", "title": "评分中位数",
        "source": { "tableId": accounts.id, "aggregate": { "fieldId": score.id, "fn": "median" } } }))
        .await
        .unwrap();
    let formula = widget(json!({ "type": "metric", "title": "双倍评分标准差",
        "source": { "tableId": accounts.id, "aggregate": { "fieldId": doubled.id, "fn": "std_dev" } } }))
        .await
        .unwrap();
    let by_tier = widget(json!({ "type": "bar", "title": "档位极差",
        "source": { "tableId": accounts.id, "groupBy": { "fieldId": tier.id },
            "aggregate": { "fieldId": score.id, "fn": "range" } } }))
    .await
    .unwrap();
    let by_rollup = widget(json!({ "type": "bar", "title": "按余额分组",
        "source": { "tableId": accounts.id, "groupBy": { "fieldId": balance },
            "aggregate": { "fieldId": balance, "fn": "median" } } }))
    .await
    .unwrap();
    async fn data(pools: &Pools, dash: Uuid, scope: &Scope) -> Vec<Value> {
        dashboards::data_in(&pools.meta, &pools.data, dash, TZ, scope)
            .await
            .unwrap()
            .iter()
            .map(|w| serde_json::to_value(w).unwrap())
            .collect()
    }
    let items = data(&pools, dash.id, &Scope::all()).await;
    assert!(items.iter().all(|i| i.get("error").is_none()), "{items:?}");
    let get = |id: Uuid| items.iter().find(|w| w["id"] == json!(id)).unwrap()["data"].clone();
    assert_eq!(get(metric.id)["value"], json!(2.5));
    // 双倍评分 [2,4,6,8] 的总体标准差 = 2 × 1.118…
    let v = get(formula.id)["value"].as_f64().unwrap();
    assert!((v - 2.236_067_977_499_79).abs() < 1e-8, "{v}");
    let points = get(by_tier.id)["points"].as_array().unwrap().clone();
    assert_eq!(points.len(), 3);
    for p in &points {
        let want = match p["label"].as_str() {
            Some("高") | Some("低") => Some(1.0),
            _ => None,
        };
        assert_eq!(p["agg"].as_f64(), want, "{}", p);
    }
    assert!(
        points.iter().all(|p| !p["filter"].is_null()),
        "档位分组可以下钻"
    );
    let rollup_data = get(by_rollup.id);
    let points = rollup_data["points"].as_array().unwrap();
    assert!(
        points.len() == 4,
        "余额 1 / 6 / 15 / 0 各一组（甲与戊都是 6）：{}",
        points.len()
    );
    assert!(
        points.iter().all(|p| p["filter"].is_null()),
        "派生分组没有精确过滤，不下钻"
    );

    // 8) 行级权限在统计之前生效：藏掉丁 → 评分 [1,2,3,null] → 中位数 2（不是先算 2.5 再过滤）
    let scope = Scope {
        row_filter: Some(input(group(vec![rule(
            field(&accounts, "户名").id,
            "neq",
            json!("丁"),
        )]))),
        ..Scope::all()
    };
    let q: StatsQuery = input(json!({ "aggregates": msc(score.id) }));
    let g = &stats::stats_in(&pools.data, &accounts.schema(), &q, None, TZ, &scope)
        .await
        .unwrap()[0];
    expect(
        vals(g, 3).try_into().unwrap(),
        ref_all(vec![1.0, 2.0, 3.0]),
        "藏掉丁",
    );
    let items = data(&pools, dash.id, &scope).await;
    let get = |id: Uuid| items.iter().find(|w| w["id"] == json!(id)).unwrap()["data"].clone();
    assert_eq!(get(metric.id)["value"].as_f64(), Some(2.0));
    let tier_data = get(by_tier.id);
    let low = tier_data["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["label"] == "低")
        .unwrap();
    assert_eq!(
        (low["count"].as_i64(), low["agg"].as_f64()),
        (Some(1), Some(0.0)),
        "丁藏掉后「低」只剩丙，极差 0"
    );
}

#[tokio::test]
async fn rollup_sum_follows_link_writes() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("余额合计", json!({ "agg": "sum" }))]).await;
    let rollup_id = field(&s.accounts, "余额合计").id;
    let a = records::insert(
        &pools.data,
        &s.accounts.schema(),
        s.actor,
        input(json!({ key(&s.accounts, "户名"): "现金" })),
    )
    .await
    .unwrap();

    records::insert(
        &pools.data,
        &s.flows.schema(),
        s.actor,
        input(json!({ key(&s.flows, "事项"): "工资", key(&s.flows, "金额"): 100, key(&s.flows, "账户"): [a.id] })),
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &s.flows.schema(),
        s.actor,
        input(json!({ key(&s.flows, "事项"): "奖金", key(&s.flows, "金额"): 200, key(&s.flows, "账户"): [a.id] })),
    )
    .await
    .unwrap();
    let got = records::get(&pools.data, &s.accounts.schema(), a.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&rollup_id.to_string()], json!(300));

    // 改流水金额 → 账户派生值跟着变。
    let topic = field(&s.flows, "事项").id;
    let row = records::search(
        &pools.data,
        &s.flows.schema(),
        &input(json!({ "filter": { "conj": "and", "children": [ { "fieldId": topic, "op": "eq", "value": "工资" } ] } })),
        None,
        vec![],
        Tz::UTC,
    )
    .await
    .unwrap()
    .records
    .into_iter()
    .next()
    .expect("工资流水必须找得到");
    records::update(
        &pools.data,
        &s.flows.schema(),
        s.actor,
        row.id,
        None,
        json!({ key(&s.flows, "金额"): 500 }),
    )
    .await
    .unwrap();
    let got = records::get(&pools.data, &s.accounts.schema(), a.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&rollup_id.to_string()], json!(700));

    // 列表页也要带派生值。
    let page = records::search(
        &pools.data,
        &s.accounts.schema(),
        &RecordQuery::default(),
        None,
        vec![],
        Tz::UTC,
    )
    .await
    .unwrap();
    let hit = page.records.iter().find(|r| r.id == a.id).unwrap();
    assert_eq!(
        hit.derived.as_ref().unwrap()[&rollup_id.to_string()],
        json!(700)
    );
}

#[tokio::test]
async fn rollup_agg_semantics_on_mixed_rows() {
    let (pools, actor) = run!();
    let s = setup(
        &pools,
        actor,
        vec![
            ("计数", json!({ "agg": "count" })),
            ("非空计数", json!({ "agg": "countFilled" })),
            ("空计数", json!({ "agg": "countEmpty" })),
            ("去重", json!({ "agg": "countUnique" })),
            ("合计", json!({ "agg": "sum" })),
            ("平均", json!({ "agg": "avg" })),
            ("最小", json!({ "agg": "min" })),
            ("最大", json!({ "agg": "max" })),
            ("列表", json!({ "agg": "values" })),
        ],
    )
    .await;
    let id_of = |name: &str| field(&s.accounts, name).id.to_string();
    let a = records::insert(
        &pools.data,
        &s.accounts.schema(),
        s.actor,
        input(json!({ key(&s.accounts, "户名"): "卡" })),
    )
    .await
    .unwrap();
    for amount in [json!(10), Value::Null, json!(30)] {
        records::insert(
            &pools.data,
            &s.flows.schema(),
            s.actor,
            input(json!({ key(&s.flows, "事项"): "x", key(&s.flows, "金额"): amount, key(&s.flows, "账户"): [a.id] })),
        )
        .await
        .unwrap();
    }
    let got = records::get(&pools.data, &s.accounts.schema(), a.id)
        .await
        .unwrap();
    let d = derived(&got);
    assert_eq!(d[&id_of("计数")], json!(3));
    assert_eq!(d[&id_of("非空计数")], json!(2));
    assert_eq!(d[&id_of("空计数")], json!(1));
    assert_eq!(d[&id_of("去重")], json!(2));
    assert_eq!(d[&id_of("合计")], json!(40));
    assert_eq!(d[&id_of("平均")], json!(20));
    assert_eq!(d[&id_of("最小")], json!(10));
    assert_eq!(d[&id_of("最大")], json!(30));
    assert_eq!(d[&id_of("列表")], json!([10, 30]));
}

#[tokio::test]
async fn rollup_empty_set_uses_per_agg_defaults() {
    let (pools, actor) = run!();
    let s = setup(
        &pools,
        actor,
        vec![
            ("计数", json!({ "agg": "count" })),
            ("合计", json!({ "agg": "sum" })),
            ("平均", json!({ "agg": "avg" })),
            ("最小", json!({ "agg": "min" })),
            ("列表", json!({ "agg": "values" })),
        ],
    )
    .await;
    let id_of = |name: &str| field(&s.accounts, name).id.to_string();
    let a = records::insert(
        &pools.data,
        &s.accounts.schema(),
        s.actor,
        input(json!({ key(&s.accounts, "户名"): "空户" })),
    )
    .await
    .unwrap();
    let got = records::get(&pools.data, &s.accounts.schema(), a.id)
        .await
        .unwrap();
    let d = derived(&got);
    assert_eq!(d[&id_of("计数")], json!(0));
    assert_eq!(d[&id_of("合计")], json!(0));
    assert_eq!(d[&id_of("平均")], Value::Null);
    assert_eq!(d[&id_of("最小")], Value::Null);
    assert_eq!(d[&id_of("列表")], json!([]));
}

#[tokio::test]
async fn rollup_filter_narrows_rows() {
    let (pools, actor) = run!();
    let (accounts, flows) = two_tables(&pools, &actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户", "type": "link",
            "options": { "tableId": accounts.id, "bidirectional": true }
        })),
    )
    .await
    .unwrap();
    let reverse = link
        .link_options()
        .unwrap()
        .2
        .expect("双向 link 必须回填反向字段");
    let big = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "大额合计", "type": "rollup",
            "options": {
                "linkFieldId": reverse, "targetFieldId": amount.id, "agg": "sum",
                "filter": { "conj": "and", "children": [
                    { "fieldId": amount.id, "op": "gte", "value": 100 }
                ] }
            }
        })),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    let a = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "筛" })),
    )
    .await
    .unwrap();
    for v in [json!(30), json!(100), json!(200)] {
        records::insert(
            &pools.data,
            &flows.schema(),
            actor,
            input(json!({ key(&flows, "事项"): "x", key(&flows, "金额"): v, key(&flows, "账户"): [a.id] })),
        )
        .await
        .unwrap();
    }
    let got = records::get(&pools.data, &accounts.schema(), a.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&big.id.to_string()], json!(300));
}

#[tokio::test]
async fn rollup_prepare_rejects_bad_references() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("合计", json!({ "agg": "sum" }))]).await;
    let amount = field(&s.flows, "金额").id;
    let link = field(&s.flows, "账户").id;
    let reverse = field(&s.accounts, "流水").id;

    // linkFieldId 不是本表 link → LINK_TARGET_INVALID。
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "x", "type": "rollup",
            "options": { "linkFieldId": Uuid::now_v7(), "targetFieldId": amount, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 被汇总字段不属于目标表（账户表自己的反向 link 不在流水里）→ 类型不匹配。
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "x", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": reverse, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RollupAggTypeMismatch);

    // sum 打在文本上 → 类型不匹配。
    let text = tables::add_field(
        &pools.meta,
        s.flows.id,
        s.actor.user_id,
        input(json!({ "name": "备注", "type": "singleLineText" })),
    )
    .await
    .unwrap();
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "x", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": text.id, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RollupAggTypeMismatch);

    // rollup 套 rollup → 超深。目标必须是目标表上的派生字段：先在流水上建一个
    // rollup（正向 link 汇总账户.信用额度），再让账户上的 rollup 指向它。
    let credit = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({ "name": "信用额度", "type": "number" })),
    )
    .await
    .unwrap();
    let inner = tables::add_field(
        &pools.meta,
        s.flows.id,
        s.actor.user_id,
        input(json!({
            "name": "额度汇总", "type": "rollup",
            "options": { "linkFieldId": link, "targetFieldId": credit.id, "agg": "sum" }
        })),
    )
    .await
    .unwrap();
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "x", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": inner.id, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RollupDepthExceeded);
}

/// 日期类目标的 min / max 结果是日期字符串：请求带 display → 拒（VALIDATION_FAILED 定位
/// options.display，合同 F1 §3）；不带 display 放行；数值目标不受影响；
/// 改字段走 prepare_rollup 的同一套校验，只在请求带 display 时拦。
#[tokio::test]
async fn rollup_display_requires_numeric_target() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("最晚金额", json!({ "agg": "max" }))]).await;
    let deadline = tables::add_field(
        &pools.meta,
        s.flows.id,
        s.actor.user_id,
        input(json!({ "name": "期限", "type": "date" })),
    )
    .await
    .unwrap();
    let at = tables::add_field(
        &pools.meta,
        s.flows.id,
        s.actor.user_id,
        input(json!({ "name": "时刻", "type": "dateTime" })),
    )
    .await
    .unwrap();
    let reverse = field(&s.accounts, "流水").id;

    // date 目标 + min + display → 拒。
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "最早期限", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": deadline.id, "agg": "min",
                         "display": { "format": "percent" } }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    assert!(err.message.contains("options.display"), "{}", err.message);

    // dateTime 目标 + max + display → 同拒。
    let err = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "最晚时刻", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": at.id, "agg": "max",
                         "display": { "format": "currency", "symbol": "¥" } }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 不带 display → 放行。
    let earliest = tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "最早期限", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": deadline.id, "agg": "min" }
        })),
    )
    .await
    .unwrap();

    // 数值目标的 min / max 仍可配 display（防误伤）。
    tables::add_field(
        &pools.meta,
        s.accounts.id,
        s.actor.user_id,
        input(json!({
            "name": "最晚金额率", "type": "rollup",
            "options": { "linkFieldId": reverse, "targetFieldId": field(&s.flows, "金额").id,
                         "agg": "max", "display": { "format": "percent" } }
        })),
    )
    .await
    .unwrap();

    // 改字段：口径不变、只带 display → 同一校验拦下。
    let err = tables::patch_field(
        &pools.data,
        earliest.id,
        input(json!({
            "options": { "linkFieldId": reverse, "targetFieldId": deadline.id, "agg": "min",
                         "display": { "format": "currency", "symbol": "¥" } }
        })),
        s.actor,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    assert!(err.message.contains("options.display"), "{}", err.message);

    // 不带 display 的 PATCH（改名）不受影响，存量不清洗。
    tables::patch_field(
        &pools.data,
        earliest.id,
        input(json!({ "name": "最早期限2" })),
        s.actor,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn rollup_field_is_readonly_on_write() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("合计", json!({ "agg": "sum" }))]).await;
    let rollup_id = field(&s.accounts, "合计").id;
    let mut body = json!({ "户名": "x" });
    body[rollup_id.to_string()] = json!(1);
    let err = records::insert(&pools.data, &s.accounts.schema(), s.actor, input(body))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ReadonlyField);
}

#[tokio::test]
async fn rollup_invalidated_when_link_field_trashed() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("合计", json!({ "agg": "sum" }))]).await;
    let reverse = field(&s.accounts, "流水");
    tables::delete_field_by(&pools.meta, reverse.id, Some(s.actor.user_id))
        .await
        .unwrap();
    let accounts = tables::get(&pools.meta, s.accounts.id).await.unwrap();
    let rollup = accounts.fields.iter().find(|f| f.name == "合计").unwrap();
    assert!(
        rollup.invalidated,
        "rollup 引用的 link 字段进回收站后必须标记失效"
    );
}

fn key(t: &Table, name: &str) -> String {
    field(t, name).id.to_string()
}

fn field(t: &Table, name: &str) -> mt_core::field::FieldDef {
    t.fields.iter().find(|f| f.name == name).unwrap().clone()
}

use mt_core::meta::Table;
use mt_core::query::RecordQuery;

// ===== M7-C 条件汇总：不建关联跨表聚合，筛选值取本行字段 =====

/// 账户（户名主字段 + 条件汇总字段）/ 流水（事项主字段 + 金额 + 账户名文本）。
async fn conditional_pair(
    pools: &Pools,
    actor: &Actor,
    field_name: &str,
    options: Value,
) -> (Table, Table, Uuid) {
    let (accounts, flows) = two_tables(pools, actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .unwrap();
    tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "账户名", "type": "singleLineText" })),
    )
    .await
    .unwrap();
    let mut o = options;
    if let Value::Object(m) = &mut o {
        m.insert("tableId".into(), json!(flows.id));
        m.insert("targetFieldId".into(), json!(amount.id));
    }
    let field = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({ "name": field_name, "type": "conditionalRollup", "options": o })),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    (accounts, flows, field.id)
}

#[tokio::test]
async fn conditional_rollup_resolves_row_templates() {
    let (pools, actor) = run!();
    // 余额 = sum(流水.金额 where 账户名 = 本行.户名)——模板 {{户名id}} 每次读按本行求值。
    let (accounts, flows) = two_tables(&pools, &actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .unwrap();
    let acct_name = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "账户名", "type": "singleLineText" })),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let name_key = key(&accounts, "户名");
    let cid = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "余额", "type": "conditionalRollup",
            "options": {
                "tableId": flows.id, "targetFieldId": amount.id, "agg": "sum",
                "filter": { "conj": "and", "children": [
                    { "fieldId": acct_name.id, "op": "eq", "value": format!("{{{{{name_key}}}}}") }
                ] }
            }
        })),
    )
    .await
    .unwrap();
    let inline=tables::add_field(&pools.meta,accounts.id,actor.user_id,input(json!({"name":"条件公式","type":"formula","options":{"expression":"SUMIF()+COUNTIF()+AVERAGEIF()","resultType":"number","source":{"tableId":flows.id,"targetFieldId":amount.id,"filter":{"conj":"and","children":[{"fieldId":acct_name.id,"op":"eq","value":format!("{{{{{name_key}}}}}")}]}}}}))).await.unwrap();
    let named = tables::add_field(
        &pools.meta, accounts.id, actor.user_id,
        input(json!({"name":"多来源公式","type":"formula","options":{
            "expression":"SUMIF(\"本行\") - AVERAGEIF(\"现金\") + COUNTIF(\"现金\")","resultType":"number",
            "sources":{
              "本行":{"tableId":flows.id,"targetFieldId":amount.id,"filter":{"conj":"and","children":[{"fieldId":acct_name.id,"op":"eq","value":format!("{{{{{name_key}}}}}")}]}},
              "现金":{"tableId":flows.id,"targetFieldId":amount.id,"filter":{"conj":"and","children":[{"fieldId":acct_name.id,"op":"eq","value":"现金"}]}}
            }
        }})),
    ).await.unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();

    let card = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "工资卡" })),
    )
    .await
    .unwrap();
    let cash = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "现金" })),
    )
    .await
    .unwrap();
    let rows = [
        ("工资卡", 100),
        ("工资卡", 200),
        ("现金", 50),
        ("别家", 999),
    ];
    for (who, v) in rows {
        records::insert(
            &pools.data,
            &flows.schema(),
            actor,
            input(json!({
                key(&flows, "事项"): "x",
                key(&flows, "金额"): v,
                key(&flows, "账户名"): who,
            })),
        )
        .await
        .unwrap();
    }
    let got = records::get(&pools.data, &accounts.schema(), card.id)
        .await
        .unwrap();
    assert_eq!(
        got.derived.as_ref().unwrap()[&cid.id.to_string()],
        json!(300)
    );
    assert_eq!(
        got.derived.as_ref().unwrap()[&inline.id.to_string()].as_f64(),
        Some(452.0)
    );
    assert_eq!(
        got.derived.as_ref().unwrap()[&named.id.to_string()].as_f64(),
        Some(251.0)
    );
    assert_eq!(got.derived.as_ref().unwrap().len(), 3);
    let got = records::get(&pools.data, &accounts.schema(), cash.id)
        .await
        .unwrap();
    assert_eq!(
        got.derived.as_ref().unwrap()[&cid.id.to_string()],
        json!(50)
    );

    // 记一笔流水余额立刻变（验收：不建任何关联）。
    records::insert(
        &pools.data,
        &flows.schema(),
        actor,
        input(json!({
            key(&flows, "事项"): "y",
            key(&flows, "金额"): 1000,
            key(&flows, "账户名"): "工资卡",
        })),
    )
    .await
    .unwrap();
    let got = records::get(&pools.data, &accounts.schema(), card.id)
        .await
        .unwrap();
    assert_eq!(
        got.derived.as_ref().unwrap()[&cid.id.to_string()],
        json!(1300)
    );
}

#[tokio::test]
async fn reverse_conditional_rollup_matches_one_way_links_by_record_id() {
    let (pools, actor) = run!();
    let (accounts, flows) = two_tables(&pools, &actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({"name": "金额", "type": "number"})),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({"name": "账户", "type": "link", "options": {
            "tableId": accounts.id, "multiple": false, "bidirectional": false
        }})),
    )
    .await
    .unwrap();
    let first = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({accounts.fields[0].id.to_string(): "同名"})),
    )
    .await
    .unwrap();
    let second = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({accounts.fields[0].id.to_string(): "同名"})),
    )
    .await
    .unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    for (account, n) in [(first.id, 10), (second.id, 20), (first.id, 5)] {
        records::insert(&pools.data, &flows.schema(), actor, input(json!({
            flows.fields[0].id.to_string(): "流水", amount.id.to_string(): n, link.id.to_string(): [account]
        }))).await.unwrap();
    }
    let options = |value: Value| {
        json!({
            "tableId": flows.id, "targetFieldId": amount.id, "agg": "sum",
            "filter": {"conj": "and", "children": [{"fieldId": link.id, "op": "contains", "value": value}]}
        })
    };
    // 旧配置引用主字段，新配置可直接选择本行记录。
    let legacy = format!("{{{{{}}}}}", accounts.fields[0].id);
    let total = tables::add_field(&pools.meta, accounts.id, actor.user_id,
        input(json!({"name": "反向合计", "type": "conditionalRollup", "options": options(json!(legacy))})))
        .await.unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let got = records::get(&pools.data, &accounts.schema(), first.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&total.id.to_string()], json!(15));
    let got = records::get(&pools.data, &accounts.schema(), second.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&total.id.to_string()], json!(20));
    tables::patch_field(
        &pools.data,
        total.id,
        input(json!({"options": options(json!("{{record.id}}"))})),
        actor,
    )
    .await
    .unwrap();
    let got = records::get(&pools.data, &accounts.schema(), first.id)
        .await
        .unwrap();
    assert_eq!(derived(&got)[&total.id.to_string()], json!(15));
    let mut changed = options(json!("{{record.id}}"));
    changed["agg"] = json!("count");
    assert!(
        tables::patch_field(
            &pools.data,
            total.id,
            input(json!({"options": changed})),
            actor
        )
        .await
        .is_err()
    );

    let dash = dashboards::create(
        &pools.meta,
        accounts.base_id,
        actor.user_id,
        input(json!({"name": "反向汇总面板"})),
    )
    .await
    .unwrap();
    dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({
            "type": "table", "source": {"tableId": accounts.id}
        })),
    )
    .await
    .unwrap();
    let widgets = dashboards::data(&pools.meta, &pools.data, dash.id, TZ)
        .await
        .unwrap();
    let widget = serde_json::to_value(&widgets[0]).unwrap();
    assert!(widget.get("error").is_none(), "{widget}");
    let rows = widget["data"]["records"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["id"] == json!(first.id) && r["derived"][total.id.to_string()] == json!(15))
    );
}

#[tokio::test]
async fn conditional_rollup_handles_empty_referenced_links() {
    let (pools, actor) = run!();
    let (accounts, flows) = two_tables(&pools, &actor).await;
    let categories = tables::create(
        &pools.meta,
        &pools.ddl,
        accounts.base_id,
        actor.user_id,
        input(json!({"name": "分类", "fields": []})),
    )
    .await
    .unwrap();
    let mut links = Vec::new();
    for table in [accounts.id, flows.id] {
        links.push(
            tables::add_field(
                &pools.meta,
                table,
                actor.user_id,
                input(json!({"name": "分类", "type": "link", "options": {
                    "tableId": categories.id, "multiple": false, "bidirectional": false
                }})),
            )
            .await
            .unwrap(),
        );
    }
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({"name": "金额", "type": "number"})),
    )
    .await
    .unwrap();
    let category = records::insert(
        &pools.data,
        &categories.schema(),
        actor,
        input(json!({categories.fields[0].id.to_string(): "分类一"})),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    let linked = records::insert(&pools.data, &accounts.schema(), actor,
        input(json!({accounts.fields[0].id.to_string(): "有分类", links[0].id.to_string(): [category.id]}))).await.unwrap();
    let empty = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({accounts.fields[0].id.to_string(): "无分类"})),
    )
    .await
    .unwrap();
    records::insert(&pools.data, &flows.schema(), actor,
        input(json!({flows.fields[0].id.to_string(): "流水", links[1].id.to_string(): [category.id], amount.id.to_string(): 10}))).await.unwrap();
    let mut totals = Vec::new();
    for op in ["contains", "not_contains"] {
        totals.push(
            tables::add_field(
                &pools.meta,
                accounts.id,
                actor.user_id,
                input(json!({"name": op, "type": "conditionalRollup", "options": {
                    "tableId": flows.id, "targetFieldId": amount.id, "agg": "sum",
                    "filter": {"conj": "and", "children": [{"fieldId": links[1].id, "op": op,
                        "value": format!("{{{{{}}}}}", links[0].id)}]}
                }})),
            )
            .await
            .unwrap()
            .id,
        );
    }
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    for (id, expected) in [(linked.id, [10, 0]), (empty.id, [0, 10])] {
        let row = records::get(&pools.data, &accounts.schema(), id)
            .await
            .unwrap();
        for (field_id, value) in totals.iter().zip(expected) {
            assert_eq!(derived(&row)[&field_id.to_string()], json!(value));
        }
    }
}

#[tokio::test]
async fn conditional_rollup_prepare_rejects_bad_references() {
    let (pools, actor) = run!();
    let (accounts, flows, _cid) = conditional_pair(
        &pools,
        &actor,
        "余额",
        json!({ "agg": "sum", "filter": Value::Null }),
    )
    .await;
    let amount = field(&flows, "金额").id;

    // 本表为目标 → 拒。
    let err = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "x", "type": "conditionalRollup",
            "options": { "tableId": accounts.id, "targetFieldId": amount, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 跨 Base → 拒。
    let other_base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b-{}", Uuid::now_v7()) })),
    )
    .await
    .unwrap();
    let other = tables::create(
        &pools.meta,
        &pools.ddl,
        other_base.id,
        actor.user_id,
        input(json!({ "name": "外基地", "primaryFieldName": "名", "fields": [] })),
    )
    .await
    .unwrap();
    let err = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "x", "type": "conditionalRollup",
            "options": { "tableId": other.id, "targetFieldId": amount, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 被汇总字段不在目标表 → 类型不匹配。
    let err = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "x", "type": "conditionalRollup",
            "options": { "tableId": flows.id, "targetFieldId": Uuid::now_v7(), "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RollupAggTypeMismatch);

    // sum 打在文本上 → 类型不匹配。
    let err = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "x", "type": "conditionalRollup",
            "options": { "tableId": flows.id, "targetFieldId": field(&flows, "账户名").id, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RollupAggTypeMismatch);

    // 目标表进回收站 → 拒；恢复后放行。
    tables::delete(&pools.meta, flows.id).await.unwrap();
    let err = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "x", "type": "conditionalRollup",
            "options": { "tableId": flows.id, "targetFieldId": amount, "agg": "sum" }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);
    trash::restore(&pools, TrashKind::Table, flows.id, actor.user_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn conditional_rollup_invalidated_and_revived_with_target() {
    let (pools, actor) = run!();
    let (accounts, flows, cid) = conditional_pair(
        &pools,
        &actor,
        "余额",
        json!({ "agg": "count", "filter": Value::Null }),
    )
    .await;
    let t = tables::get(&pools.meta, accounts.id).await.unwrap();
    assert!(!t.fields.iter().find(|f| f.id == cid).unwrap().invalidated);

    // 目标表进回收站 → 失效标红；恢复 → 复活。
    tables::delete(&pools.meta, flows.id).await.unwrap();
    let t = tables::get(&pools.meta, accounts.id).await.unwrap();
    assert!(t.fields.iter().find(|f| f.id == cid).unwrap().invalidated);
    trash::restore(&pools, TrashKind::Table, flows.id, actor.user_id)
        .await
        .unwrap();
    let t = tables::get(&pools.meta, accounts.id).await.unwrap();
    assert!(!t.fields.iter().find(|f| f.id == cid).unwrap().invalidated);
}

#[tokio::test]
async fn conditional_rollup_values_agg_uses_insertion_order() {
    // 整表聚合的 values 曾引用不存在的 pr.ord（link 路径的别名）直接 SQL 报错——
    // 整表路径排序键应为插入顺序（r.created_at, r.id）。
    let (pools, actor) = run!();
    let (accounts, flows) = two_tables(&pools, &actor).await;
    let amount = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .unwrap();
    let acct_name = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "账户名", "type": "singleLineText" })),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let name_key = key(&accounts, "户名");
    let cid = tables::add_field(
        &pools.meta,
        accounts.id,
        actor.user_id,
        input(json!({
            "name": "明细", "type": "conditionalRollup",
            "options": {
                "tableId": flows.id, "targetFieldId": amount.id, "agg": "values",
                "filter": { "conj": "and", "children": [
                    { "fieldId": acct_name.id, "op": "eq", "value": format!("{{{{{name_key}}}}}") }
                ] }
            }
        })),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();

    let card = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "工资卡" })),
    )
    .await
    .unwrap();
    let cash = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({ key(&accounts, "户名"): "现金" })),
    )
    .await
    .unwrap();
    for (who, v) in [("工资卡", 10), ("现金", 50), ("工资卡", 20)] {
        records::insert(
            &pools.data,
            &flows.schema(),
            actor,
            input(json!({
                key(&flows, "事项"): "x",
                key(&flows, "金额"): v,
                key(&flows, "账户名"): who,
            })),
        )
        .await
        .unwrap();
    }
    let got = records::get(&pools.data, &accounts.schema(), card.id)
        .await
        .unwrap();
    assert_eq!(
        got.derived.as_ref().unwrap()[&cid.id.to_string()],
        json!([10, 20])
    );
    let got = records::get(&pools.data, &accounts.schema(), cash.id)
        .await
        .unwrap();
    assert_eq!(
        got.derived.as_ref().unwrap()[&cid.id.to_string()],
        json!([50])
    );
}

#[tokio::test]
async fn calendar_reads_links_and_both_rollup_types() {
    let (pools, actor) = run!();
    let s = setup(&pools, actor, vec![("余额", json!({"agg":"sum"}))]).await;
    let date = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({"name":"日期","type":"date"})),
    )
    .await
    .unwrap();
    let flow_date = tables::add_field(
        &pools.meta,
        s.flows.id,
        actor.user_id,
        input(json!({"name":"日期","type":"date"})),
    )
    .await
    .unwrap();
    let conditional = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(
            json!({"name":"全表金额","type":"conditionalRollup","options":{
                "tableId":s.flows.id,"targetFieldId":field(&s.flows,"金额").id,"agg":"sum"
            }}),
        ),
    )
    .await
    .unwrap();
    let accounts = tables::get(&pools.meta, s.accounts.id).await.unwrap();
    let flows = tables::get(&pools.meta, s.flows.id).await.unwrap();
    let account = records::insert(
        &pools.data,
        &accounts.schema(),
        actor,
        input(json!({key(&accounts,"户名"):"工资卡", date.id.to_string():"2026-12-10"})),
    )
    .await
    .unwrap();
    let flow = records::insert(
        &pools.data,
        &flows.schema(),
        actor,
        input(json!({key(&flows,"事项"):"收入", key(&flows,"金额"):50,
            key(&flows,"账户"):[account.id], flow_date.id.to_string():"2026-12-10"})),
    )
    .await
    .unwrap();
    let balance = field(&accounts, "余额").id;
    let calendar = mt_db::views::create_view(
        &pools.meta, accounts.id, actor.user_id,
        input(json!({"type":"calendar","name":"汇总日历","config":{
            "startFieldId":date.id,"titleFieldIds":[field(&accounts,"户名").id,balance,conditional.id],
            "dailySummaries":[{"fn":"sum","fieldId":balance},{"fn":"avg","fieldId":conditional.id}]
        }})),
    ).await.unwrap();
    let query = input(json!({"from":"2026-12-10","to":"2026-12-10","timeZone":"Asia/Shanghai"}));
    let result = mt_db::views::events_data_in(
        &pools.data,
        &accounts.schema(),
        &calendar,
        &query,
        TZ,
        &mt_core::scope::Scope::all(),
    )
    .await
    .unwrap();
    assert_eq!(result.events[0].record_id, account.id);
    assert_eq!(result.events[0].title_parts[1].value.as_f64(), Some(50.0));
    assert_eq!(result.events[0].title_parts[2].value.as_f64(), Some(50.0));
    assert_eq!(
        result.daily_summaries["2026-12-10"],
        vec![Some(50.0), Some(50.0)]
    );

    let calendar = mt_db::views::create_view(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({"type":"calendar","name":"关联日历","config":{
            "startFieldId":flow_date.id,"titleFieldIds":[field(&flows,"账户").id]
        }})),
    )
    .await
    .unwrap();
    let result = mt_db::views::events_data_in(
        &pools.data,
        &flows.schema(),
        &calendar,
        &query,
        TZ,
        &mt_core::scope::Scope::all(),
    )
    .await
    .unwrap();
    assert_eq!(result.events[0].record_id, flow.id);
    assert_eq!(result.events[0].title_parts[0].value, json!([account.id]));
    assert!(!result.events[0].title.contains(&account.id.to_string()));
}

#[tokio::test]
async fn archive_restores_record_attachments_and_explicit_member_mapping() {
    use mt_storage::Storage;
    let (pools, actor) = run!();
    let (table, _) = two_tables(&pools, &actor).await;
    let file_field = tables::add_field(
        &pools.meta,
        table.id,
        actor.user_id,
        input(json!({"name":"附件","type":"attachment"})),
    )
    .await
    .unwrap();
    let member = tables::add_field(
        &pools.meta,
        table.id,
        actor.user_id,
        input(json!({"name":"成员","type":"collaborator"})),
    )
    .await
    .unwrap();
    let table = tables::get(&pools.meta, table.id).await.unwrap();
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let source = mt_storage::LocalDir::new(source.path());
    let destination = mt_storage::LocalDir::new(destination.path());
    let file_id = Uuid::now_v7();
    let key = mt_db::files::storage_key(file_id);
    let bytes = b"migration attachment";
    source
        .put(&key, bytes::Bytes::from_static(bytes))
        .await
        .unwrap();
    let mut digest = mt_core::file::Digest::default();
    digest.update(bytes);
    mt_db::files::insert(
        &pools.meta,
        &mt_db::files::NewFile {
            id: file_id,
            base_id: table.base_id,
            table_id: table.id,
            name: "fixture.txt".into(),
            size: bytes.len() as i64,
            mime_type: "text/plain".into(),
            width: None,
            height: None,
            sha256: digest.finish(),
            created_by: actor.user_id,
        },
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &table.schema(),
        actor,
        json!({table.primary_field_id.to_string():"样本",file_field.id.to_string():[{"id":file_id}],
            member.id.to_string():[actor.user_id]}),
    )
    .await
    .unwrap();
    let archive =
        mt_db::archive::export_with_storage(&pools.meta, table.base_id, actor, Some(&source))
            .await
            .unwrap();
    let mut target_actor = actor;
    let target = if let Ok(url) = std::env::var("TEST_ARCHIVE_TARGET_DATABASE_URL") {
        assert_ne!(std::env::var("TEST_DATABASE_URL").unwrap(), url);
        assert!(url.ends_with("_test"), "迁移目标必须为独立的测试库");
        let target = Pools::connect(&mt_db::DbConfig::new(url, 2, 2, 1, 1).unwrap())
            .await
            .unwrap();
        mt_db::migrate::run(&target.ddl).await.unwrap();
        target_actor = mt_db::ensure_default_workspace(&target.meta).await.unwrap();
        let user = mt_core::new_id();
        sqlx::query(
            "INSERT INTO mt_meta.app_user (id, name, status) VALUES ($1, '接收实例成员', 'active')",
        )
        .bind(user)
        .execute(&target.meta)
        .await
        .unwrap();
        sqlx::query("INSERT INTO mt_meta.workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'editor')")
            .bind(target_actor.workspace_id).bind(user).execute(&target.meta).await.unwrap();
        Some((target, user))
    } else {
        None
    };
    let (target_pools, target_user) = target
        .as_ref()
        .map_or((&*pools, actor.user_id), |(pools, user)| (pools, *user));
    let name = format!("archive-files-{}", Uuid::now_v7());
    let dry = mt_db::archive::restore_with_assets(
        &target_pools.meta,
        target_actor,
        archive.clone(),
        &name,
        false,
        &BTreeMap::new(),
        Some(&destination),
    )
    .await
    .unwrap();
    assert_eq!(dry["files"], 1);
    assert_eq!(dry["sourceMembers"][0]["id"], json!(actor.user_id));
    assert!(destination.list().await.unwrap().is_empty());
    let mapped = BTreeMap::from([(actor.user_id, Some(target_user))]);
    let restored = mt_db::archive::restore_with_assets(
        &target_pools.meta,
        target_actor,
        archive,
        &name,
        true,
        &mapped,
        Some(&destination),
    )
    .await
    .unwrap();
    let base = serde_json::from_value(restored["baseId"].clone()).unwrap();
    let copied = tables::list_by_base(&target_pools.meta, base)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.name == table.name)
        .unwrap();
    let page = records::search(
        &target_pools.data,
        &copied.schema(),
        &Default::default(),
        None,
        vec![],
        Tz::UTC,
    )
    .await
    .unwrap();
    let row = &page.records[0];
    assert_eq!(row.data[key_field(&copied, "成员")], json!([target_user]));
    let restored_file: Uuid =
        serde_json::from_value(row.data[key_field(&copied, "附件")][0]["id"].clone()).unwrap();
    assert_ne!(file_id, restored_file);
    let file = mt_db::files::get_live(&target_pools.meta, restored_file)
        .await
        .unwrap();
    assert_eq!(file.attached_record_id, Some(row.id));
    assert_eq!(
        destination
            .get(&file.storage_key)
            .await
            .unwrap()
            .unwrap()
            .as_ref(),
        bytes
    );
}

fn key_field(table: &Table, name: &str) -> String {
    field(table, name).id.to_string()
}

#[tokio::test]
async fn generated_cell_remembers_config_and_detects_changed_inputs() {
    let (pools, actor) = run!();
    let (table, _) = two_tables(&pools, &actor).await;
    let output = tables::add_field(
        &pools.meta,
        table.id,
        actor.user_id,
        input(json!({"name":"摘要","type":"singleLineText","options":{"format":"ai"}})),
    )
    .await
    .unwrap();
    let table = tables::get(&pools.meta, table.id).await.unwrap();
    let schema = table.schema();
    let row = records::insert(
        &pools.data,
        &schema,
        actor,
        json!({table.primary_field_id.to_string():"初稿"}),
    )
    .await
    .unwrap();
    let config = mt_db::ai_cells::Config {
        model_id: Uuid::now_v7(),
        inputs: vec![table.primary_field_id],
        prompt: "总结".into(),
    };
    let mut writable = schema.clone();
    writable
        .fields
        .iter_mut()
        .find(|field| field.id == output.id)
        .unwrap()
        .options = mt_core::field::FieldOptions::Text {
        format: mt_core::text_format::TextFormat::Markdown,
    };
    let row = records::update_ai(
        &pools.data,
        &writable,
        actor.into(),
        row.id,
        records::AiWrite {
            target: output.id,
            config: &config,
            remember: true,
            version: row.version,
            value: json!("摘要"),
        },
        &mt_core::scope::Scope::all(),
        Tz::UTC,
    )
    .await
    .unwrap();
    let current = mt_db::ai_cells::state(&pools.data, &schema, &row)
        .await
        .unwrap();
    assert!(!current[&output.id].stale);
    assert_eq!(current[&output.id].config.as_ref().unwrap().prompt, "总结");
    let changed = records::update(
        &pools.data,
        &schema,
        actor,
        row.id,
        Some(row.version),
        json!({table.primary_field_id.to_string():"修改后的输入"}),
    )
    .await
    .unwrap();
    assert!(
        mt_db::ai_cells::state(&pools.data, &schema, &changed)
            .await
            .unwrap()[&output.id]
            .stale
    );
}

#[tokio::test]
async fn duplicate_lookup_values_count_each_account_once() {
    let (pools, actor) = run!();
    let s = setup(
        &pools,
        actor,
        vec![
            ("余额", json!({"agg":"sum"})),
            ("清单", json!({"agg":"values"})),
        ],
    )
    .await;
    let a = records::insert(
        &pools.data,
        &s.accounts.schema(),
        actor,
        json!({key(&s.accounts,"户名"):"甲"}),
    )
    .await
    .unwrap();
    for name in ["第一笔", "第二笔"] {
        records::insert(
            &pools.data,
            &s.flows.schema(),
            actor,
            json!({
                key(&s.flows,"事项"):name,key(&s.flows,"金额"):100,key(&s.flows,"账户"):[a.id]
            }),
        )
        .await
        .unwrap();
    }
    let list = field(&s.accounts, "清单").id;
    let balance = field(&s.accounts, "余额").id;
    let schema = s.accounts.schema();
    let row = records::get(&pools.data, &schema, a.id).await.unwrap();
    assert_eq!(derived(&row)[&list.to_string()], json!([100, 100]));
    let agg = json!({"fieldId":balance,"fn":"sum"});
    let q = input(json!({"groupBy":[list],"aggregates":[agg]}));
    let groups = stats::stats(&pools.data, &schema, &q, None, TZ)
        .await
        .unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].count, 1);
    assert_eq!(groups[0].values["0"], Some(json!(200)));
    assert!(groups[0].filter.is_none());
    let dash = dashboards::create(
        &pools.meta,
        s.accounts.base_id,
        actor.user_id,
        input(json!({"name":"清单分组"})),
    )
    .await
    .unwrap();
    dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({"type":"bar","source":{
            "tableId":s.accounts.id,"groupBy":list,"aggregate":agg
        }})),
    )
    .await
    .unwrap();
    let widgets = json!(
        dashboards::data(&pools.meta, &pools.data, dash.id, TZ)
            .await
            .unwrap()
    );
    let point = &widgets[0]["data"]["points"][0];
    assert_eq!(point["agg"], 200, "{widgets}");
    assert_eq!(point["count"], 1);
    assert!(point["filter"].is_null());
}
