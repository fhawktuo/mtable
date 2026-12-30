//! M2 存储层：仪表盘、组件、布局、取数。跑真 PostgreSQL（D16）。

mod common;

use common::*;
use mt_core::dashboard::{Layout, LayoutItem, PatchWidget, Widget};
use mt_core::error::ErrorCode;
use mt_core::query::Maybe;
use mt_db::{Pools, bases, dashboards, tables};
use serde_json::{Value, json};
use uuid::Uuid;

async fn mk(pools: &Pools, dash_id: Uuid, ty: &str, title: &str, source: Value) -> Widget {
    dashboards::create_widget(
        &pools.meta,
        dash_id,
        input(json!({ "type": ty, "title": title, "source": source })),
    )
    .await
    .unwrap()
}

/// 全部组件的数据，按位置排成 JSON（data 或 error）。
async fn data_of(pools: &Pools, dash_id: Uuid) -> Vec<Value> {
    dashboards::data(&pools.meta, &pools.data, dash_id, TZ)
        .await
        .unwrap()
        .iter()
        .map(|i| serde_json::to_value(i).unwrap())
        .collect()
}

#[tokio::test]
async fn ranked_charts_use_the_first_measure_and_keep_empty_values_last() {
    let (pools, actor) = run!();
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({"name":format!("ranking-{}",Uuid::now_v7())})),
    )
    .await
    .unwrap();
    let t = tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({
            "name":"销售","primaryFieldName":"分类","fields":[
                {"name":"金额","type":"number"},{"name":"空列","type":"number"},
                {"name":"日期","type":"date"},{"name":"时间","type":"dateTime"},
                {"name":"渠道","type":"singleLineText"}
            ]
        })),
    )
    .await
    .unwrap();
    let cat = t.primary_field_id;
    let amount = fid(&t, "金额");
    let empty = fid(&t, "空列");
    let day = fid(&t, "日期");
    let instant = fid(&t, "时间");
    let channel = fid(&t, "渠道");
    for (label, n, date, hour) in [
        ("C", None, "2026-09-09", "12"),
        ("A", Some(10), "2026-09-08", "16"),
        ("B", Some(6), "2026-09-07", "09"),
        ("B", Some(6), "2026-09-07", "10"),
    ] {
        mt_db::records::insert(&pools.data,&t.schema(),actor,json!({
            cat.to_string():label, amount.to_string():n, day.to_string():date, channel.to_string():"线上",
            instant.to_string():format!("2026-09-08T{hour}:00:00Z")
        })).await.unwrap();
    }
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({"name":"前一名"})),
    )
    .await
    .unwrap();
    let mut ids = Vec::new();
    let cases = [
        (amount, "avg", "A", "B"),
        (day, "latest", "C", "B"),
        (instant, "latest", "A", "B"),
        (empty, "avg", "A", "A"),
    ];
    let mut expected = Vec::new();
    for (field, func, high, low) in cases {
        for (sort, label) in [("value_desc", high), ("value_asc", low)] {
            let widget=mk(&pools,dash.id,"bar",func,json!({
                "tableId":t.id,"groupBy":{"fieldId":cat},"aggregate":{"fieldId":field,"fn":func},
                "sort":sort,"limit":1
            })).await;
            ids.push(widget.id);
            expected.push(label);
        }
    }
    for series in [json!([]), json!([{"fieldId":channel}])] {
        let widget=mk(&pools,dash.id,"bar","求和和平均",json!({
            "tableId":t.id,"groupBy":{"fieldId":cat},"seriesBy":series,
            "aggregate":{"fieldId":amount,"fn":"sum"},"additionalAggregates":[{"fieldId":amount,"fn":"avg"}],"limit":1
        })).await;
        ids.push(widget.id);
    }
    let data = data_of(&pools, dash.id).await;
    let (_, report) = dashboards::report(
        &pools.meta,
        &pools.data,
        dash.id,
        &ids,
        TZ,
        &mt_core::scope::Scope::all(),
        dashboards::ReportOptions {
            public_filters: Some(&[]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    for (i, label) in expected.iter().enumerate() {
        assert_eq!(data[i]["data"]["points"][0]["label"], *label);
        assert_eq!(report["cards"][i]["rows"][0]["label"], *label);
    }
    for (i, item) in data.iter().enumerate().skip(expected.len()) {
        let series = item["data"]["series"].as_array().unwrap();
        assert_eq!(series.len(), 2);
        for (j, n) in [12.0, 6.0].into_iter().enumerate() {
            let points = series[j]["points"].as_array().unwrap();
            assert_eq!(points.len(), 1);
            assert_eq!(points[0]["label"], "B");
            assert_eq!(points[0]["agg"].as_f64(), Some(n));
            let row = &report["cards"][i]["rows"][j];
            assert_eq!(row["value"].as_f64(), Some(n));
            assert!(row["label"].as_str().unwrap().ends_with(" · B"));
        }
    }
}

#[tokio::test]
async fn chart_series_group_multiple_dimensions_and_keep_drill_filters() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "多维图表" })),
    )
    .await
    .unwrap();
    let (date, status, tags, amount) = (
        fid(&t, "截止日"),
        fid(&t, "状态"),
        fid(&t, "标签"),
        fid(&t, "金额"),
    );
    for ty in ["line", "area", "bar", "hbar", "pie"] {
        mk(
            &pools,
            dash.id,
            ty,
            ty,
            json!({
                "tableId": t.id,
                "groupBy": { "fieldId": date, "granularity": "month" },
                "seriesBy": [{ "fieldId": status }, { "fieldId": tags }],
                "aggregate": { "fieldId": amount, "fn": "sum" },
                "additionalAggregates": [{ "fieldId": amount, "fn": "count" }]
            }),
        )
        .await;
    }
    let data = data_of(&pools, dash.id).await;
    for item in data {
        assert!(item.get("error").is_none(), "{item}");
        let series = item["data"]["series"].as_array().expect("系列");
        assert_eq!(item["data"]["seriesTotal"], 10, "{item}");
        assert_eq!(series.len(), 10);
        let pending = series
            .iter()
            .find(|s| {
                s["dimensions"][0]["label"] == "待办"
                    && s["dimensions"][1]["label"] == "急"
                    && s["aggregateIndex"] == 0
            })
            .expect("待办急");
        let points = pending["points"].as_array().unwrap();
        assert_eq!(
            num(points
                .iter()
                .find(|p| p["key"] == "2026-11")
                .unwrap()
                .get("agg")),
            10.0
        );
        assert_eq!(pending["dimensions"][0]["filter"]["fieldId"], json!(status));
        assert_eq!(pending["dimensions"][1]["filter"]["fieldId"], json!(tags));
        assert_eq!(
            points.iter().find(|p| p["key"] == "2026-11").unwrap()["filter"]["fieldId"],
            json!(date)
        );
        let count = series
            .iter()
            .find(|s| {
                s["dimensions"][0]["label"] == "待办"
                    && s["dimensions"][1]["label"] == "急"
                    && s["aggregateIndex"] == 1
            })
            .unwrap();
        assert_eq!(
            num(count["points"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["key"] == "2026-11")
                .unwrap()
                .get("agg")),
            1.0
        );
    }
    mk(
        &pools,
        dash.id,
        "line",
        "仅多汇总",
        json!({
            "tableId": t.id, "groupBy": { "fieldId": date, "granularity": "month" },
            "aggregate": { "fieldId": amount, "fn": "sum" },
            "additionalAggregates": [{ "fieldId": amount, "fn": "count" }]
        }),
    )
    .await;
    let data = data_of(&pools, dash.id).await;
    let series = data.last().unwrap()["data"]["series"].as_array().unwrap();
    assert_eq!(series.len(), 2);
    assert_eq!(series[0]["aggregateIndex"], 0);
    assert_eq!(series[1]["aggregateIndex"], 1);
    assert_eq!(series[0]["dimensions"], json!([]));
}

#[tokio::test]
async fn two_dimensions_use_independent_axes_and_pie_totals() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "双维图表" })),
    )
    .await
    .unwrap();
    let (status, tags, amount) = (fid(&t, "状态"), fid(&t, "标签"), fid(&t, "金额"));
    for ty in ["line", "area", "bar", "pie"] {
        mk(
            &pools,
            dash.id,
            ty,
            ty,
            json!({
                "tableId": t.id, "groupBy": { "fieldId": status },
                "seriesBy": [{ "fieldId": tags }],
                "aggregate": { "fieldId": amount, "fn": "avg" }
            }),
        )
        .await;
    }
    let data = data_of(&pools, dash.id).await;
    for item in &data {
        assert!(item.get("error").is_none(), "{item}");
        let series = item["data"]["series"].as_array().expect("系列");
        let urgent = series
            .iter()
            .find(|s| s["dimensions"][0]["label"] == "急")
            .unwrap();
        let pending = urgent["points"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["label"] == "待办")
            .unwrap();
        assert_eq!(num(pending.get("agg")), 10.0);
        assert_eq!(pending["filter"]["fieldId"], json!(status));
        assert_eq!(urgent["dimensions"][0]["filter"]["fieldId"], json!(tags));
        let totals = item["data"]["axisTotals"].as_array().expect("维度一汇总");
        let pending = totals.iter().find(|p| p["label"] == "待办").unwrap();
        assert_eq!(num(pending.get("agg")), 20.0);
        assert_eq!(pending["count"], 2);
    }
    let totals = data.last().unwrap()["data"]["axisTotals"]
        .as_array()
        .expect("内环汇总");
    let pending = totals.iter().find(|p| p["label"] == "待办").unwrap();
    assert_eq!(num(pending.get("agg")), 20.0);
    assert_eq!(pending["count"], 2);
    mk(
        &pools,
        dash.id,
        "bar",
        "统一分类轴",
        json!({
            "tableId": t.id, "groupBy": { "fieldId": status },
            "seriesBy": [{ "fieldId": tags }],
            "aggregate": { "fieldId": amount, "fn": "sum" }, "limit": 1
        }),
    )
    .await;
    let data = data_of(&pools, dash.id).await;
    let limited = &data.last().unwrap()["data"];
    let totals = limited["axisTotals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["label"], "待办");
    assert!(limited["series"].as_array().unwrap().iter().all(|s| {
        s["points"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["key"] == totals[0]["key"])
    }));
}

#[tokio::test]
async fn dashboards_hold_widgets_and_compute_their_data() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let (amount, title, status, tags, due) = (
        fid(&t, "金额"),
        fid(&t, "标题"),
        fid(&t, "状态"),
        fid(&t, "标签"),
        fid(&t, "截止日"),
    );

    // ───────────── 仪表盘 ─────────────
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "家庭看板" })),
    )
    .await
    .unwrap();
    let e = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "家庭看板" })),
    )
    .await
    .expect_err("同一个 Base 里不能重名");
    assert_eq!(e.code, ErrorCode::DuplicateValue);

    // ───────────── 六种组件 + 一个数据源在别的 Base 的 ─────────────
    let made = [
        mk(&pools, dash.id, "metric", "总支出", json!({ "tableId": t.id, "aggregate": { "fieldId": amount, "fn": "sum" } })).await,
        mk(&pools, dash.id, "bar", "各状态任务", json!({ "tableId": t.id, "groupBy": status, "aggregate": { "fieldId": title, "fn": "count" } })).await,
        mk(&pools, dash.id, "line", "月度支出", json!({
            "tableId": t.id,
            "groupBy": { "fieldId": due, "granularity": "month" },
            "aggregate": { "fieldId": amount, "fn": "sum" } })).await,
        mk(&pools, dash.id, "table", "明细", json!({ "tableId": t.id, "fieldIds": [title, amount], "limit": 2 })).await,
        mk(&pools, dash.id, "pivot", "状态 × 标签", json!({
            "tableId": t.id, "rowFieldId": status, "colFieldId": tags,
            "aggregate": { "fieldId": amount, "fn": "sum" } })).await,
        mk(&pools, dash.id, "text", "说明", json!({ "text": "每月 1 号对账" })).await,
    ];
    let other = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b-{}", tail()) })),
    )
    .await
    .unwrap();
    let ot = tables::create(
        &pools.meta,
        &pools.ddl,
        other.id,
        actor.user_id,
        input(json!({ "name": "别的表", "primaryFieldName": "标题" })),
    )
    .await
    .unwrap();
    let stray = mk(
        &pools,
        dash.id,
        "metric",
        "外来的",
        json!({ "tableId": ot.id, "aggregate": { "fieldId": ot.fields[0].id, "fn": "count" } }),
    )
    .await;
    assert_eq!(stray.layout.x, 0, "省略布局用默认值");

    let d = data_of(&pools, dash.id).await;
    assert_eq!(d.len(), 7, "一项出错不影响其它项");
    assert_eq!(num(d[0]["data"].get("value")), 65.0, "指标卡：{:?}", d[0]);
    let pts = d[1]["data"]["points"].as_array().expect("点");
    let shape: Vec<(&str, f64)> = pts
        .iter()
        .map(|p| (p["label"].as_str().unwrap_or(""), num(p.get("agg"))))
        .collect();
    assert_eq!(
        shape,
        vec![("待办", 2.0), ("进行中", 1.0), ("完成", 1.0)],
        "默认按聚合值降序"
    );
    let pts = d[2]["data"]["points"].as_array().expect("点");
    let shape: Vec<(&str, f64)> = pts
        .iter()
        .map(|p| (p["key"].as_str().unwrap_or(""), num(p.get("agg"))))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("2026-11", 10.0),
            ("2026-12", 50.0),
            ("2027-01", 0.0),
            ("2027-02", 5.0)
        ],
        "空桶补 0"
    );
    assert_eq!(d[3]["data"]["total"], 4);
    let recs = d[3]["data"]["records"].as_array().expect("记录");
    assert_eq!(recs.len(), 2);
    assert_eq!(
        recs[0]["data"].as_object().unwrap().len(),
        2,
        "fieldIds 限定列"
    );
    let pivot = &d[4]["data"];
    let cols: Vec<&str> = pivot["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["key"].as_str().unwrap_or(""))
        .collect();
    let (ji, zhong) = (choice_id(&t, "标签", "急"), choice_id(&t, "标签", "重要"));
    assert_eq!(cols, vec![ji.as_str(), zhong.as_str(), ""]);
    let rows = pivot["rows"].as_array().unwrap();
    let cell = |row: &str, col: &str| {
        let r = rows
            .iter()
            .find(|r| r["label"] == json!(row))
            .expect("有这一行");
        r["values"][col].as_f64().unwrap_or(f64::NAN)
    };
    assert_eq!(
        (
            cell("待办", ji.as_str()),
            cell("待办", zhong.as_str()),
            cell("待办", "")
        ),
        (10.0, 10.0, 30.0),
        "没标签的丙落在空值列"
    );
    assert_eq!(
        (cell("完成", zhong.as_str()), cell("进行中", ji.as_str())),
        (5.0, 20.0)
    );
    assert!(d[5]["data"].is_null(), "文本块没有数据");
    assert_eq!(
        d[6]["error"]["code"], "VALIDATION_FAILED",
        "数据源必须是同一个 Base 的表：{:?}",
        d[6]
    );

    // ───────────── 布局：必须带全部组件 ─────────────
    let mut ids: Vec<Uuid> = made.iter().map(|w| w.id).collect();
    ids.push(stray.id);
    let items: Vec<LayoutItem> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| LayoutItem {
            id: *id,
            layout: Layout {
                x: (i as i64 % 2) * 6,
                y: (i as i64 / 2) * 8,
                w: 6,
                h: 8,
            },
        })
        .collect();
    let ws = dashboards::set_layout(&pools.meta, dash.id, items.clone())
        .await
        .unwrap();
    assert_eq!(ws[1].layout.x, 6);
    assert_eq!(ws[6].layout.y, 24, "position 按数组序");
    let e = dashboards::set_layout(&pools.meta, dash.id, items[..6].to_vec())
        .await
        .expect_err("少给一个组件要拒绝");
    assert_eq!(
        (e.code, e.details.unwrap()["field"].clone()),
        (ErrorCode::ValidationFailed, json!("layout"))
    );

    // ───────────── 改组件：标题、数据源；数据跟着变 ─────────────
    let w = dashboards::patch_widget(
        &pools.meta,
        made[0].id,
        PatchWidget {
            title: Maybe::Set(Some("最大一笔".into())),
            source: Some(
                json!({ "tableId": t.id, "aggregate": { "fieldId": amount, "fn": "max" } }),
            ),
            layout: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(w.title, "最大一笔");
    assert_eq!(w.source["aggregate"]["fn"], "max");
    let d = data_of(&pools, dash.id).await;
    assert_eq!(num(d[0]["data"].get("value")), 30.0);

    // 删组件、删仪表盘；删 Base 连带删仪表盘
    dashboards::delete_widget(&pools.meta, stray.id)
        .await
        .unwrap();
    assert_eq!(
        dashboards::list_widgets(&pools.meta, dash.id)
            .await
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        dashboards::list(&pools.meta, t.base_id)
            .await
            .unwrap()
            .len(),
        1
    );
    bases::delete(&pools.meta, t.base_id).await.unwrap();
    assert!(
        dashboards::list(&pools.meta, t.base_id)
            .await
            .unwrap()
            .is_empty(),
        "Base 没了仪表盘也看不见"
    );
}
#[tokio::test]
async fn metric_formula_combines_aggregates() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    seed_tasks(&pools, actor, &t).await;
    let dash = dashboards::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "公式看板" })),
    )
    .await
    .unwrap();
    let (amount, title) = (fid(&t, "金额"), fid(&t, "标题"));
    let expr = |s: String| json!({ "tableId": t.id, "aggregate": { "expr": s } });
    let first = mk(
        &pools,
        dash.id,
        "metric",
        "均价",
        expr(format!("SUM({{{amount}}}) / COUNT()")),
    )
    .await;
    for (name, source) in [
        (
            "保留两位",
            expr(format!("ROUND(SUM({{{amount}}}) / COUNT({{{amount}}}), 2)")),
        ),
        ("除零", expr(format!("SUM({{{amount}}}) / (COUNT() - 4)"))),
        (
            "带筛选",
            json!({
                "tableId": t.id,
                "filter": group(vec![rule(amount, "gte", json!(10))]),
                "aggregate": { "expr": format!("SUM({{{amount}}}) / COUNT()") },
            }),
        ),
        (
            "条件",
            expr(format!(
                "IF(SUM({{{amount}}}) > 60, MAX({{{amount}}}) - MIN({{{amount}}}), 0)"
            )),
        ),
        ("字段不适用", expr(format!("SUM({{{title}}})"))),
        (
            "字段不在表里",
            expr(format!("SUM({{{}}})", Uuid::from_u128(42))),
        ),
    ] {
        mk(&pools, dash.id, "metric", name, source).await;
    }
    // 语法错误在建组件时就拒绝，并指到 source.aggregate.expr
    let e = dashboards::create_widget(
        &pools.meta,
        dash.id,
        input(json!({
            "type": "metric",
            "title": "坏公式",
            "source": expr(format!("{{{amount}}} + 1")),
        })),
    )
    .await
    .expect_err("裸字段要拒绝");
    assert_eq!(
        (e.code, e.details.unwrap()["field"].clone()),
        (ErrorCode::ValidationFailed, json!("source.aggregate.expr"))
    );
    // 公式只给指标卡；图表仍要单字段汇总
    assert!(
        dashboards::create_widget(
            &pools.meta,
            dash.id,
            input(json!({
                "type": "bar",
                "title": "图表",
                "source": { "tableId": t.id, "groupBy": title, "aggregate": { "expr": "COUNT()" } },
            })),
        )
        .await
        .is_err()
    );

    let d = data_of(&pools, dash.id).await;
    assert_eq!(num(d[0]["data"].get("value")), 16.25, "{:?}", d[0]);
    assert_eq!(num(d[1]["data"].get("value")), 16.25, "{:?}", d[1]);
    assert!(d[2]["data"]["value"].is_null(), "除零 → null：{:?}", d[2]);
    assert_eq!(num(d[3]["data"].get("value")), 20.0, "筛选后 60 / 3");
    assert_eq!(num(d[4]["data"].get("value")), 25.0, "MAX - MIN = 30 - 5");
    for i in [5, 6] {
        assert_eq!(d[i]["error"]["code"], "VALIDATION_FAILED", "{:?}", d[i]);
        assert!(
            d[i]["error"]["message"].as_str().unwrap().contains("SUM(["),
            "{:?}",
            d[i]
        );
    }

    // 改回单字段汇总照常
    dashboards::patch_widget(
        &pools.meta,
        first.id,
        PatchWidget {
            title: Maybe::Skip,
            source: Some(
                json!({ "tableId": t.id, "aggregate": { "fieldId": amount, "fn": "avg" } }),
            ),
            layout: None,
        },
    )
    .await
    .unwrap();
    let d = data_of(&pools, dash.id).await;
    assert_eq!(num(d[0]["data"].get("value")), 16.25);
}
