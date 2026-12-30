//! M1 存储层：Base、表、字段、视图配置。跑真 PostgreSQL（D16）。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::meta::PatchView;
use mt_db::{bases, records, tables};
use serde_json::json;
use uuid::Uuid;

// ───────────── Base ─────────────

#[tokio::test]
async fn base_create_rename_and_duplicate_name() {
    let (pools, actor) = run!();
    // 名字带随机尾巴：上一轮没跑完留下的库，不会让这一轮撞重名
    let want = format!("家庭经营 {}", tail());
    let b = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("  {want}  "), "icon": "🏠", "color": "blueLight" })),
    )
    .await
    .unwrap();
    assert_eq!(b.name, want, "名字裁掉首尾空白");
    assert_eq!(b.icon, "🏠");
    assert_eq!(b.color, "blueLight");

    // 调色板外的颜色 → 400
    let err = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": "x", "color": "neon" })),
    )
    .await
    .expect_err("非法颜色必须失败");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 同空间重名 → 409，并指出是 name
    let err = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": want })),
    )
    .await
    .expect_err("重名必须失败");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["field"], "name");

    // PATCH：改名 + icon 传 null 清空；没传的键保持
    let short = format!("家庭 {}", tail());
    let p = bases::patch(
        &pools.meta,
        b.id,
        input(json!({ "name": short, "icon": null })),
    )
    .await
    .unwrap();
    assert_eq!(p.name, short);
    assert_eq!(p.icon, "");
    assert_eq!(p.color, "blueLight", "没传的键保持不变");

    let all = bases::list(&pools.meta, actor.workspace_id).await.unwrap();
    assert!(all.iter().any(|x| x.id == b.id));

    // 改不存在的 Base → 404
    let err = bases::patch(
        &pools.meta,
        Uuid::now_v7(),
        input(json!({ "name": "没人" })),
    )
    .await
    .expect_err("不存在");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);

    bases::delete(&pools.meta, b.id).await.unwrap();
    let err = bases::get(&pools.meta, b.id).await.expect_err("已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    // 名字被软删的 Base 占着不算：同名可以再建
    bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": short })),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn table_is_created_with_primary_field_and_default_view() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    assert_eq!(t.fields.len(), 7);
    assert_eq!(t.views.len(), 1);
    assert_eq!(t.views[0].kind, mt_core::meta::ViewKind::Grid);
    assert_eq!(t.views[0].name, "表格");
    assert_eq!(t.primary_field_id, fid(&t, "标题"));
    assert!(field(&t, "标题").is_primary);
    // 短键：3 位、表内唯一
    let keys: std::collections::HashSet<&str> = t.fields.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys.len(), 7);
    assert!(keys.iter().all(|k| k.len() == 3));
    // 对外的 JSON 不暴露短键
    let wire = serde_json::to_value(&t).unwrap();
    assert!(wire["fields"][0].get("key").is_none());
    assert_eq!(wire["fields"][0]["isUnique"], false);
    assert_eq!(wire["fields"][0]["type"], "singleLineText");
    // 默认视图按字段顺序列出全部字段
    assert_eq!(
        t.views[0].config.field_order,
        t.fields.iter().map(|f| f.id).collect::<Vec<_>>()
    );

    // 同一 Base 内表重名 → 409
    let err = tables::create(
        &pools.meta,
        &pools.ddl,
        t.base_id,
        actor.user_id,
        input(json!({ "name": "任务" })),
    )
    .await
    .expect_err("重名必须失败");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["field"], "name");

    // 改表名与说明；说明传 null 清空
    let p = tables::patch(
        &pools.meta,
        t.id,
        input(json!({ "name": "家庭任务", "description": "所有家务" })),
    )
    .await
    .unwrap();
    assert_eq!(p.name, "家庭任务");
    assert_eq!(p.description.as_deref(), Some("所有家务"));
    let p = tables::patch(&pools.meta, t.id, input(json!({ "description": null })))
        .await
        .unwrap();
    assert_eq!(p.name, "家庭任务");
    assert!(p.description.is_none());

    // 列表里能看到它，带字段和视图
    let list = tables::list_by_base(&pools.meta, t.base_id).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].fields.len(), 7);
    assert_eq!(list[0].views.len(), 1);

    // 加字段：必填 + 默认值，排在最后
    let f = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "负责人", "type": "singleLineText", "isRequired": true, "defaultValue": "我" })),
    )
    .await
    .unwrap();
    assert_eq!(f.position, field(&t, "标签").position + 1024);
    assert_eq!(f.key.len(), 3);
    assert_eq!(f.default_value, Some(json!("我")));

    // 每表最多一个自动编号
    let err = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "编号2", "type": "autoNumber" })),
    )
    .await
    .expect_err("第二个自动编号必须失败");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 字段重名 → 409
    let err = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({ "name": "金额", "type": "number" })),
    )
    .await
    .expect_err("字段重名必须失败");
    assert_eq!(err.code, ErrorCode::DuplicateValue);
    assert_eq!(err.details.unwrap()["field"], "name");

    // 主字段不能删；别的字段能删，删了就查不到
    let err = tables::delete_field(&pools.data, fid(&t, "标题"))
        .await
        .expect_err("主字段不可删");
    assert_eq!(err.code, ErrorCode::DisplayFieldInUse);
    tables::delete_field(&pools.data, f.id).await.unwrap();
    let err = tables::delete_field(&pools.data, f.id)
        .await
        .expect_err("已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);

    // 改字段类型不支持
    let err = tables::patch_field(
        &pools.data,
        fid(&t, "金额"),
        input(json!({ "type": "singleLineText" })),
        actor,
    )
    .await
    .expect_err("改类型必须失败");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 删表：连带字段与视图
    tables::delete(&pools.meta, t.id).await.unwrap();
    let err = tables::get(&pools.meta, t.id).await.expect_err("已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
    let err = tables::get_view(&pools.meta, t.views[0].id)
        .await
        .expect_err("视图已删");
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn removing_a_choice_clears_it_from_records_without_bumping_version() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let status = fid(&t, "状态");
    let tags = fid(&t, "标签");
    let todo = choice_id(&t, "状态", "待办");
    let mut rec = new_record(&t, "换水龙头", "待办", 120.0, "2026-12-31");
    rec[tags.to_string()] = json!([choice_id(&t, "标签", "急"), choice_id(&t, "标签", "重要")]);
    let rec = records::insert(&pools.data, &t.schema(), actor, rec)
        .await
        .unwrap();
    assert_eq!(v(&rec, tags).as_array().unwrap().len(), 2);

    // 单选删掉「待办」：这条记录的状态被清空，version 不变（不是用户的编辑）
    let f = tables::patch_field(
        &pools.data,
        status,
        input(json!({
            "options": { "choices": [
                { "id": choice_id(&t, "状态", "进行中"), "name": "进行中" },
                { "id": choice_id(&t, "状态", "完成"), "name": "完成" } ] },
            "description": "改成两档"
        })),
        actor,
    )
    .await
    .unwrap();
    assert_eq!(f.choices().len(), 2);
    assert_eq!(f.description.as_deref(), Some("改成两档"));
    let after = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    assert_eq!(after.version, 1);
    assert!(v(&after, status).is_null(), "被删选项的值要清空");
    assert_eq!(v(&after, fid(&t, "标题")), "换水龙头", "别的字段不受影响");

    // 被删的选项不能再写进去（先重新读表：旧 schema 里还留着那个选项）
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    let mut stale = new_record(&t, "x", "进行中", 1.0, "2026-12-31");
    stale[status.to_string()] = json!(todo);
    let err = records::insert(&pools.data, &t.schema(), actor, stale)
        .await
        .expect_err("已删选项");
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 多选删掉「急」：只摘这一项，保留其余
    let urgent = choice_id(&t, "标签", "急");
    let important = choice_id(&t, "标签", "重要");
    tables::patch_field(
        &pools.data,
        tags,
        input(json!({ "options": { "choices": [{ "id": important, "name": "重要" }, { "name": "可延后" }] } })),
        actor,
    )
    .await
    .unwrap();
    let after = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    assert_eq!(v(&after, tags), json!([important]));
    // 再删到一项不剩：整个清空（不是留一个空数组）
    tables::patch_field(
        &pools.data,
        tags,
        input(json!({ "options": { "choices": [{ "name": "可延后" }] } })),
        actor,
    )
    .await
    .unwrap();
    let after = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    assert!(v(&after, tags).is_null());
    let _ = urgent;

    // 默认值指向被删的选项：默认值跟着清掉
    let prio = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(
            json!({ "name": "优先级", "type": "singleSelect", "options": { "choices": [
            { "id": "high0001", "name": "高" }, { "id": "low00001", "name": "低" }] },
            "defaultValue": "high0001" }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(prio.default_value, Some(json!("high0001")));
    let prio = tables::patch_field(
        &pools.data,
        prio.id,
        input(json!({ "options": { "choices": [{ "id": "low00001", "name": "低" }] } })),
        actor,
    )
    .await
    .unwrap();
    assert!(prio.default_value.is_none());
}

#[tokio::test]
async fn view_config_is_partially_merged_and_normalized() {
    let (pools, actor) = run!();
    let t = task_table(&pools, actor).await;
    let view = &t.views[0];
    let amount = fid(&t, "金额");
    let title = fid(&t, "标题");

    // 只传 config.filter 与 config.sort：其它键保持
    let patch: PatchView = input(json!({
        "name": "大额",
        "config": {
            "filter": { "conj": "and", "children": [{ "fieldId": amount, "op": "gte", "value": 100 }] },
            "sort": [{ "fieldId": amount, "direction": "desc" }]
        }
    }));
    let v1 = tables::patch_view(&pools.meta, view.id, patch)
        .await
        .unwrap();
    assert_eq!(v1.name, "大额");
    assert_eq!(
        v1.config.field_order, view.config.field_order,
        "没传的键保持"
    );
    assert_eq!(v1.config.sort.len(), 1);

    // 传 null 清空筛选、[] 清空排序；隐藏主字段无效（服务端摘掉）；未知字段被丢弃；列宽被夹到 60..1000
    let patch: PatchView = input(json!({
        "config": {
            "filter": null,
            "sort": [],
            "hiddenFieldIds": [title, amount, Uuid::now_v7()],
            "columnWidth": { amount.to_string(): 5000, title.to_string(): 10 }
        }
    }));
    let v2 = tables::patch_view(&pools.meta, view.id, patch)
        .await
        .unwrap();
    assert!(v2.config.filter.is_none());
    assert!(v2.config.sort.is_empty());
    assert_eq!(
        v2.config.hidden_field_ids,
        vec![amount],
        "主字段不可隐藏，未知 id 丢弃"
    );
    assert_eq!(v2.config.column_width.get(&amount), Some(&1000));
    assert_eq!(v2.config.column_width.get(&title), Some(&60));
    assert!(
        !v2.config.field_order.contains(&amount),
        "隐藏的字段从列顺序里摘掉"
    );
    assert!(v2.config.field_order.contains(&title));

    // 存进去的能原样读回来（视图配置是前端持久化的东西）
    let got = tables::get_view(&pools.meta, view.id).await.unwrap();
    assert_eq!(got.config, v2.config);

    // 筛选引用了不属于这张表的字段 → 400
    let patch: PatchView = input(json!({
        "config": { "filter": { "conj": "and", "children": [{ "fieldId": Uuid::now_v7(), "op": "eq", "value": 1 }] } }
    }));
    let err = tables::patch_view(&pools.meta, view.id, patch)
        .await
        .expect_err("未知字段");
    assert_eq!(err.code, ErrorCode::FilterFieldUnknown);
}
