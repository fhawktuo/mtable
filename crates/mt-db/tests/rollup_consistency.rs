//! 写响应与读取共用派生值逻辑。覆盖出错回滚、模板分组、依赖失效和恢复。
mod common;

use common::*;
use mt_core::{error::ErrorCode, meta::Table, scope::Scope, trash::TrashKind};
use mt_db::{Pools, bases, bootstrap::Actor, capture::WriteCtx, records, tables, trash, undo};
use serde_json::{Value, json};
use uuid::Uuid;

struct Fixture {
    accounts: Table,
    flows: Table,
    amount: Uuid,
    category: Uuid,
    alias: Uuid,
    balance: Uuid,
}

async fn fixture(pools: &Pools, actor: Actor) -> Fixture {
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({"name":tail()})),
    )
    .await
    .unwrap();
    let accounts = tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({"name":"账户","fields":[{"name":"别名","type":"singleLineText"}]})),
    )
    .await
    .unwrap();
    let flows = tables::create(&pools.meta, &pools.ddl, base.id, actor.user_id,
        input(json!({"name":"流水","fields":[{"name":"金额","type":"number"},{"name":"类别","type":"singleLineText"}]}))).await.unwrap();
    let category = fid(&flows, "类别");
    let amount = fid(&flows, "金额");
    let alias = fid(&accounts, "别名");
    let balance = tables::add_field(&pools.meta, accounts.id, actor.user_id, input(json!({
        "name":"余额","type":"conditionalRollup",
        "options":{"tableId":flows.id,"targetFieldId":amount,"agg":"sum","filter":{
            "conj":"and","children":[{"fieldId":category,"op":"eq","value":format!("{{{{{alias}}}}}")}]
        }}
    }))).await.unwrap().id;
    for (key, money) in [
        (Some("A"), 100),
        (Some("A"), -10),
        (Some("B"), 20),
        (None, 999),
    ] {
        records::insert(
            &pools.data,
            &flows.schema(),
            actor,
            json!({category.to_string():key,amount.to_string():money}),
        )
        .await
        .unwrap();
    }
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    Fixture {
        accounts,
        flows,
        category,
        amount,
        alias,
        balance,
    }
}

fn derived(row: &mt_core::Record, id: Uuid) -> &Value {
    &row.derived.as_ref().unwrap()[&id.to_string()]
}

#[tokio::test]
async fn empty_templates_never_match_null_targets_and_writes_are_undoable() {
    let (pools, actor) = run!();
    let s = fixture(&pools, actor).await;
    let or = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({
            "name":"并集","type":"conditionalRollup",
            "options":{"tableId":s.flows.id,"targetFieldId":s.amount,"agg":"sum",
                "filter":{"conj":"or","children":[
                    {"fieldId":s.category,"op":"eq","value":format!("{{{{{}}}}}", s.alias)},
                    {"fieldId":s.category,"op":"eq","value":"B"}
                ]}}
        })),
    )
    .await
    .unwrap();
    let schema = tables::load_schema(&pools.meta, s.accounts.id)
        .await
        .unwrap();
    let input_a = json!({s.alias.to_string():"A"});
    let row = records::insert(&pools.data, &schema, actor, input_a.clone())
        .await
        .unwrap();
    assert_eq!(derived(&row, s.balance), 90);
    assert_eq!(derived(&row, or.id), 110);
    let txn = Uuid::now_v7();
    let changed = records::update(
        &pools.data,
        &schema,
        WriteCtx::from(actor).in_transaction(txn),
        row.id,
        Some(1),
        json!({s.alias.to_string():null,s.accounts.primary_field_id.to_string():"改名"}),
    )
    .await
    .unwrap();
    assert_eq!(derived(&changed, s.balance), 0);
    assert_eq!(derived(&changed, or.id), 20);
    assert_eq!(changed.version, 2);
    undo::apply(&pools.data, txn, actor, &Scope::all(), TZ)
        .await
        .unwrap();
    assert_eq!(
        derived(
            &records::get(&pools.data, &schema, row.id).await.unwrap(),
            s.balance
        ),
        90
    );
    let empty = records::insert(&pools.data, &schema, actor, json!({}))
        .await
        .unwrap();
    assert_eq!(derived(&empty, s.balance), 0);

    let bulk = records::bulk(&pools.data,&schema,actor,input(json!({
        "inserts":[{"data":input_a},{"data":{}},{"data":{s.alias.to_string():"B"}},{"data":input_a}],
        "updates":[{"id":empty.id,"data":{s.alias.to_string():"X"}}]
    }))).await.unwrap();
    for (row, total) in bulk
        .inserted
        .iter()
        .chain(&bulk.updated)
        .zip([90, 0, 20, 90, 0])
    {
        assert_eq!(derived(row, s.balance), total);
        assert!(row.formula_errors.is_none());
    }
    let page = records::search(&pools.data, &schema, &Default::default(), None, vec![], TZ)
        .await
        .unwrap();
    assert_eq!(page.records.len(), 6);
    for row in page.records {
        let expected = match row.data[&s.alias.to_string()].as_str() {
            Some("A") => 90,
            Some("B") => 20,
            _ => 0,
        };
        assert_eq!(derived(&row, s.balance), expected);
    }
}

#[tokio::test]
async fn invalid_filter_is_rejected_and_removed_dependencies_are_isolated() {
    let (pools, actor) = run!();
    let s = fixture(&pools, actor).await;
    let bad = tables::add_field(&pools.meta,s.accounts.id,actor.user_id,input(json!({
        "name":"无效","type":"conditionalRollup","options":{"tableId":s.flows.id,"targetFieldId":s.amount,
        "agg":"sum","filter":{"children":[{"fieldId":s.category,"op":"eq"}]}}
    }))).await.unwrap_err();
    assert_eq!(bad.code, ErrorCode::ValidationFailed);
    let all=tables::add_field(&pools.meta,s.accounts.id,actor.user_id,input(json!({
        "name":"全部","type":"conditionalRollup","options":{"tableId":s.flows.id,"targetFieldId":s.amount,"agg":"sum"}
    }))).await.unwrap();
    let row = records::insert(
        &pools.data,
        &s.accounts.schema(),
        actor,
        json!({s.alias.to_string():"A"}),
    )
    .await
    .unwrap();
    for id in [s.category, s.alias, s.amount] {
        tables::delete_field(&pools.data, id).await.unwrap();
        let schema = tables::load_schema(&pools.meta, s.accounts.id)
            .await
            .unwrap();
        assert!(schema.get(s.balance).unwrap().invalidated);
        let page = records::search(&pools.data, &schema, &Default::default(), None, vec![], TZ)
            .await
            .unwrap();
        assert_eq!(derived(&page.records[0], s.balance), &Value::Null);
        assert!(
            page.records[0]
                .formula_errors
                .as_ref()
                .unwrap()
                .contains_key(&s.balance.to_string())
        );
        if id != s.amount {
            assert_eq!(derived(&page.records[0], all.id), 1109);
        }
        trash::restore(&pools, TrashKind::Field, id, actor.user_id)
            .await
            .unwrap();
        let schema = tables::load_schema(&pools.meta, s.accounts.id)
            .await
            .unwrap();
        assert_eq!(
            derived(
                &records::get(&pools.data, &schema, row.id).await.unwrap(),
                s.balance
            ),
            90
        );
    }
}

#[tokio::test]
async fn target_table_in_trash_is_empty_not_zero_and_restore_revives_data() {
    let (pools, actor) = run!();
    let s = fixture(&pools, actor).await;
    let link = tables::add_field(
        &pools.meta,
        s.accounts.id,
        actor.user_id,
        input(json!({
            "name":"明细","type":"link","options":{"tableId":s.flows.id,"bidirectional":false}
        })),
    )
    .await
    .unwrap();
    let sum=tables::add_field(&pools.meta,s.accounts.id,actor.user_id,input(json!({
        "name":"合计","type":"rollup","options":{"linkFieldId":link.id,"targetFieldId":s.amount,"agg":"sum"}
    }))).await.unwrap();
    let flow = records::insert(
        &pools.data,
        &s.flows.schema(),
        actor,
        json!({s.amount.to_string():50}),
    )
    .await
    .unwrap();
    let schema = tables::load_schema(&pools.meta, s.accounts.id)
        .await
        .unwrap();
    let row = records::insert(
        &pools.data,
        &schema,
        actor,
        json!({link.id.to_string():[flow.id],s.alias.to_string():"A"}),
    )
    .await
    .unwrap();
    assert_eq!(derived(&row, sum.id), 50);
    let query = input(json!({"groupBy":[{"fieldId":link.id}],"aggregates":[
        {"fieldId":link.id,"fn":"count"},{"fieldId":link.id,"fn":"empty"},{"fieldId":link.id,"fn":"distinct"}
    ]}));
    tables::delete(&pools.meta, s.flows.id).await.unwrap();
    for schema in [
        tables::load_schema(&pools.meta, s.accounts.id)
            .await
            .unwrap(),
        tables::get(&pools.meta, s.accounts.id)
            .await
            .unwrap()
            .schema(),
    ] {
        for id in [link.id, sum.id, s.balance] {
            assert!(schema.get(id).unwrap().invalidated);
        }
        let read = records::get(&pools.data, &schema, row.id).await.unwrap();
        assert_eq!(read.data[&link.id.to_string()], json!([]));
        assert_eq!(derived(&read, sum.id), &Value::Null);
        assert_eq!(derived(&read, s.balance), &Value::Null);
        let groups = mt_db::stats::stats(&pools.data, &schema, &query, None, TZ)
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].count, 1);
        assert!(groups[0].key.is_none());
        assert_eq!(json!(groups[0].values), json!({"0":0,"1":1,"2":0}));
        for (op, hits) in [
            ("is_empty", 1),
            ("is_not_empty", 0),
            ("contains", 0),
            ("not_contains", 1),
        ] {
            let mut rule = json!({"fieldId":link.id,"op":op});
            if op.ends_with("contains") {
                rule["value"] = json!([flow.id]);
            }
            let page = records::search(
                &pools.data,
                &schema,
                &input(json!({
                    "groupBy":{"fieldId":link.id},
                    "filter":{"conj":"and","children":[rule]}
                })),
                None,
                vec![],
                TZ,
            )
            .await
            .unwrap();
            assert_eq!(page.records.len(), hits, "{op}");
            assert_eq!(page.groups.unwrap(), vec![None; hits]);
        }
    }
    trash::restore(&pools, TrashKind::Table, s.flows.id, actor.user_id)
        .await
        .unwrap();
    let schema = tables::load_schema(&pools.meta, s.accounts.id)
        .await
        .unwrap();
    let read = records::get(&pools.data, &schema, row.id).await.unwrap();
    assert_eq!(read.data[&link.id.to_string()], json!([flow.id]));
    let groups = mt_db::stats::stats(&pools.data, &schema, &query, None, TZ)
        .await
        .unwrap();
    assert_eq!(groups[0].key, Some(flow.id.to_string()));
    assert_eq!(json!(groups[0].values), json!({"0":1,"1":0,"2":1}));
    assert_eq!(derived(&read, sum.id), 50);
    assert_eq!(derived(&read, s.balance), 90);
}

#[tokio::test]
async fn derivation_infrastructure_failure_rolls_back_writes_and_enrollment() {
    let (pools, actor) = run!();
    let s = fixture(&pools, actor).await;
    let schema = s.accounts.schema();
    let row = records::insert(
        &pools.data,
        &schema,
        actor,
        json!({s.alias.to_string():"A"}),
    )
    .await
    .unwrap();
    // 只破坏本测试自己的目标字段元数据，强制写成功后的派生读取抛出内部错误。
    let original: Value = sqlx::query_scalar("SELECT options FROM mt_meta.field WHERE id=$1")
        .bind(s.category)
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_meta.field SET options='false'::jsonb WHERE id=$1")
        .bind(s.category)
        .execute(&pools.meta)
        .await
        .unwrap();
    let txn = Uuid::now_v7();
    let ctx = || WriteCtx::from(actor).in_transaction(txn);
    let patch = json!({s.alias.to_string():"B"});
    // 先收集结果，恢复共享库中的元数据之后才断言。后续 worker 要读取此表的历史。
    let writes = [
        records::insert(&pools.data, &schema, ctx(), patch.clone())
            .await
            .map(|_| ()),
        records::update(&pools.data, &schema, ctx(), row.id, Some(1), patch.clone())
            .await
            .map(|_| ()),
        records::bulk(
            &pools.data,
            &schema,
            ctx(),
            input(json!({
                "inserts":[{"data":{}},{"data":patch}],"updates":[{"id":row.id,"data":patch}]
            })),
        )
        .await
        .map(|_| ()),
    ];
    sqlx::query("UPDATE mt_meta.field SET options=$2 WHERE id=$1")
        .bind(s.category)
        .bind(original)
        .execute(&pools.meta)
        .await
        .unwrap();
    for write in writes {
        assert_eq!(write.unwrap_err().code, ErrorCode::InternalError);
    }
    let recovered = records::get(&pools.data, &schema, row.id).await.unwrap();
    assert_eq!(derived(&recovered, s.balance), 90);
    let rows: Vec<(Uuid, i32, Value)> =
        sqlx::query_as("SELECT id,version,data FROM mt_data.record WHERE table_id=$1")
            .bind(s.accounts.id)
            .fetch_all(&pools.data)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![(
            row.id,
            1,
            json!({field(&s.accounts,"别名").key.clone():"A"})
        )]
    );
    let actions: i64 = sqlx::query_scalar("SELECT count(*) FROM mt_meta.undo_action WHERE id=$1")
        .bind(txn)
        .fetch_one(&pools.meta)
        .await
        .unwrap();
    assert_eq!(actions, 0);
}
