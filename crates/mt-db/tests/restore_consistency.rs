//! 回收站、事务撤销、字段约束和迁移包的 PostgreSQL 回归。
mod common;
use common::*;
use mt_core::{error::ErrorCode, meta::Table, scope::Scope, trash::TrashKind};
use mt_db::{
    Pools, archive, bases, bootstrap::Actor, capture::WriteCtx, records, tables, trash, undo,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

async fn fixture(pools: &Pools, actor: Actor) -> Table {
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({"name":tail()})),
    )
    .await
    .unwrap();
    tables::create(
        &pools.meta,
        &pools.ddl,
        base.id,
        actor.user_id,
        input(json!({
            "name":"客户","fields":[{"name":"邮件","type":"singleLineText"}]
        })),
    )
    .await
    .unwrap()
}

fn txn(actor: Actor) -> (WriteCtx, Uuid) {
    let id = Uuid::now_v7();
    (WriteCtx::from(actor).in_transaction(id), id)
}

#[tokio::test]
async fn required_checks_live_rows_then_rejects_invalid_restore_and_undo() {
    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let f = fid(&t, "邮件");
    let row = records::insert(&pools.data, &t.schema(), actor, json!({}))
        .await
        .unwrap();
    let patch = || input(json!({"isRequired":true}));
    let blocked = tables::patch_field(&pools.data, f, patch(), actor)
        .await
        .unwrap_err();
    assert_eq!(blocked.code, ErrorCode::RequiredNullValues);
    assert_eq!(blocked.details.unwrap()["count"], 1);
    assert!(
        !tables::load_schema(&pools.meta, t.id)
            .await
            .unwrap()
            .get(f)
            .unwrap()
            .is_required
    );
    let (ctx, id) = txn(actor);
    records::delete(&pools.data, &t.schema(), ctx, row.id, None)
        .await
        .unwrap();
    tables::patch_field(&pools.data, f, patch(), actor)
        .await
        .unwrap();
    let error = undo::apply(&pools.data, id, actor, &Scope::all(), TZ)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::UndoConflict);
    assert_eq!(error.details.unwrap()["reason"], "required_field");
    assert_eq!(
        trash::restore(&pools, TrashKind::Record, row.id, actor.user_id)
            .await
            .unwrap_err()
            .code,
        ErrorCode::RestoreConflict
    );
    assert!(
        records::get(&pools.data, &t.schema(), row.id)
            .await
            .is_err()
    );
    tables::patch_field(&pools.data, f, input(json!({"isRequired":false})), actor)
        .await
        .unwrap();
    trash::restore(&pools, TrashKind::Record, row.id, actor.user_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn email_tightening_blocks_deleted_values_and_incompatible_bulk_undo() {
    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let f = fid(&t, "邮件");
    let bad = json!({f.to_string():"bad"});
    let good = json!({f.to_string():"ok@example.test"});
    let a = records::insert(&pools.data, &t.schema(), actor, bad.clone())
        .await
        .unwrap();
    let b = records::insert(&pools.data, &t.schema(), actor, good.clone())
        .await
        .unwrap();
    let deleted = records::insert(&pools.data, &t.schema(), actor, bad)
        .await
        .unwrap();
    let (ctx, del) = txn(actor);
    records::delete(&pools.data, &t.schema(), ctx, deleted.id, None)
        .await
        .unwrap();
    let (ctx, bulk) = txn(actor);
    records::bulk(
        &pools.data,
        &t.schema(),
        ctx,
        input(json!({"updates":[
            {"id":a.id,"data":good},
            {"id":b.id,"data":{f.to_string():"other@example.test"}}
        ]})),
    )
    .await
    .unwrap();
    tables::patch_field(
        &pools.data,
        f,
        input(json!({"options":{"format":"email"}})),
        actor,
    )
    .await
    .unwrap();
    for id in [bulk, del] {
        let err = undo::apply(&pools.data, id, actor, &Scope::all(), TZ)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UndoConflict);
        assert_eq!(err.details.unwrap()["fieldId"], json!(f));
    }
    assert_eq!(
        trash::restore(&pools, TrashKind::Record, deleted.id, actor.user_id)
            .await
            .unwrap_err()
            .code,
        ErrorCode::RestoreConflict
    );
    for row in [a, b] {
        assert_eq!(
            records::get(&pools.data, &t.schema(), row.id)
                .await
                .unwrap()
                .version,
            2
        );
    }
}

#[tokio::test]
async fn deleted_field_cannot_restore_second_counter_or_required_holes() {
    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let old = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"旧","type":"autoNumber"})),
    )
    .await
    .unwrap();
    tables::delete_field(&pools.data, old.id).await.unwrap();
    let new = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({"name":"新","type":"autoNumber"})),
    )
    .await
    .unwrap();
    let err = trash::restore(&pools, TrashKind::Field, old.id, actor.user_id)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::RestoreConflict);
    let email = fid(&t, "邮件");
    tables::patch_field(&pools.data, email, input(json!({"isRequired":true})), actor)
        .await
        .unwrap();
    tables::delete_field(&pools.data, email).await.unwrap();
    let schema = tables::load_schema(&pools.meta, t.id).await.unwrap();
    let row = records::insert(&pools.data, &schema, actor, json!({}))
        .await
        .unwrap();
    assert_eq!(row.data[new.id.to_string()], 1);
    assert!(schema.get(old.id).is_none());
    assert_eq!(
        trash::restore(&pools, TrashKind::Field, email, actor.user_id)
            .await
            .unwrap_err()
            .code,
        ErrorCode::RequiredNullValues
    );
    assert_eq!(
        tables::add_field(
            &pools.meta,
            t.id,
            actor.user_id,
            input(json!({"name":"必填","type":"singleLineText","isRequired":true}))
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::RequiredNullValues
    );
}

#[tokio::test]
async fn undo_replays_mirrors_but_trash_does_not_and_field_restore_checks_edits() {
    let (pools, actor) = run!();
    let accounts = fixture(&pools, actor).await;
    let flows = tables::create(
        &pools.meta,
        &pools.ddl,
        accounts.base_id,
        actor.user_id,
        input(json!({
            "name":"流水","fields":[{"name":"金额","type":"number"}]
        })),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name":"账户","type":"link","options":{"tableId":accounts.id,"bidirectional":true}
        })),
    )
    .await
    .unwrap()
    .id;
    let flow = tables::load_schema(&pools.meta, flows.id).await.unwrap();
    let reverse = flow.get(link).unwrap().link_options().unwrap().2.unwrap();
    let amount = fid(&flows, "金额");
    let sum=tables::add_field(&pools.meta,accounts.id,actor.user_id,input(json!({
        "name":"余额","type":"rollup","options":{"targetFieldId":amount,"linkFieldId":reverse,"agg":"sum"}
    }))).await.unwrap().id;
    let account = tables::load_schema(&pools.meta, accounts.id).await.unwrap();
    let a = records::insert(&pools.data, &account, actor, json!({}))
        .await
        .unwrap();
    let patch = json!({amount.to_string():100,link.to_string():[a.id]});
    let b = records::insert(&pools.data, &flow, actor, patch.clone())
        .await
        .unwrap();
    let (ctx, id) = txn(actor);
    records::delete(&pools.data, &flow, ctx, b.id, None)
        .await
        .unwrap();
    undo::apply(&pools.data, id, actor, &Scope::all(), TZ)
        .await
        .unwrap();
    let read = records::get(&pools.data, &account, a.id).await.unwrap();
    assert_eq!(read.data[reverse.to_string()], json!([b.id]));
    assert_eq!(read.derived.unwrap()[&sum.to_string()], 100);
    records::delete(&pools.data, &flow, actor, b.id, None)
        .await
        .unwrap();
    trash::restore(&pools, TrashKind::Record, b.id, actor.user_id)
        .await
        .unwrap();
    assert!(records::get(&pools.data, &flow, b.id).await.unwrap().data[link.to_string()].is_null());
    let read = records::get(&pools.data, &account, a.id).await.unwrap();
    assert!(read.data[reverse.to_string()].is_null());
    assert_eq!(read.derived.unwrap()[&sum.to_string()], 0);
    records::update(&pools.data, &flow, actor, b.id, None, patch)
        .await
        .unwrap();
    for edited in [false, true] {
        tables::delete_field(&pools.data, link).await.unwrap();
        if edited {
            let schema = tables::load_schema(&pools.meta, accounts.id).await.unwrap();
            records::update(
                &pools.data,
                &schema,
                actor,
                a.id,
                None,
                json!({reverse.to_string():[]}),
            )
            .await
            .unwrap();
        }
        trash::restore(&pools, TrashKind::Field, link, actor.user_id)
            .await
            .unwrap();
        for (table, id) in [(accounts.id, reverse), (flows.id, link)] {
            let schema = tables::load_schema(&pools.meta, table).await.unwrap();
            let opts = schema.get(id).unwrap().link_options().unwrap();
            assert_eq!(opts.1, !edited);
            assert_eq!(opts.2.is_some(), !edited);
        }
    }
}

#[tokio::test]
async fn archive_preflights_required_members_and_never_returns_deleted_destination() {
    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let member = tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({
            "name":"成员","type":"collaborator","isRequired":true
        })),
    )
    .await
    .unwrap();
    let schema = tables::load_schema(&pools.meta, t.id).await.unwrap();
    records::insert(
        &pools.data,
        &schema,
        actor,
        json!({member.id.to_string():[actor.user_id]}),
    )
    .await
    .unwrap();
    let package = archive::export(&pools.meta, t.base_id, actor)
        .await
        .unwrap();
    let name = tail();
    let run = async |commit: bool, mapping: BTreeMap<Uuid, Option<Uuid>>| {
        archive::restore_with_assets(
            &pools.meta,
            actor,
            package.clone(),
            &name,
            commit,
            &mapping,
            None,
        )
        .await
    };
    let preview = run(false, BTreeMap::new()).await.unwrap();
    assert_eq!(preview["sourceMembers"][0]["requiredRows"], 1);
    for commit in [false, true] {
        let err = run(commit, BTreeMap::from([(actor.user_id, None)]))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::RequiredNullValues);
        assert_eq!(err.details.unwrap()["count"], 1);
    }
    let mapped = BTreeMap::from([(actor.user_id, Some(actor.user_id))]);
    let created = run(true, mapped.clone()).await.unwrap();
    let base = serde_json::from_value::<Uuid>(created["baseId"].clone()).unwrap();
    assert_eq!(created, run(true, mapped.clone()).await.unwrap());
    bases::delete(&pools.meta, base).await.unwrap();
    for commit in [false, true] {
        assert_eq!(
            run(commit, mapped.clone()).await.unwrap_err().code,
            ErrorCode::RestoreConflict
        );
    }
    let renamed =
        archive::restore_with_assets(&pools.meta, actor, package, &tail(), true, &mapped, None)
            .await
            .unwrap();
    assert_ne!(renamed["baseId"], json!(base));
    assert_ne!(renamed["baseId"], Value::Null);
}

#[tokio::test]
async fn purge_notifies_other_trash_pages_with_pre_delete_location() {
    use mt_core::live::{CHANNEL, Signal};
    use sqlx::postgres::PgListener;
    use tokio::time::{Duration, timeout};

    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let dir = tempfile::tempdir().unwrap();
    let storage = mt_storage::LocalDir::new(dir.path());
    let mut listener = PgListener::connect_with(&pools.meta).await.unwrap();
    listener.listen(CHANNEL).await.unwrap();
    let f = fid(&t, "邮件");
    tables::delete_field_by(&pools.data, f, Some(actor.user_id))
        .await
        .unwrap();
    for (kind, id, table_id) in [
        (TrashKind::Field, f, Some(t.id)),
        (TrashKind::Base, t.base_id, None),
    ] {
        if kind == TrashKind::Base {
            bases::delete(&pools.meta, id).await.unwrap();
        }
        trash::purge(&pools, &storage, kind, id).await.unwrap();
        timeout(Duration::from_secs(3), async {
            loop {
                let event = listener.recv().await.unwrap();
                if let Some(Signal::Meta {
                    entity,
                    op,
                    base_id,
                    table_id: location,
                    id: purged,
                    ..
                }) = Signal::parse(event.payload())
                    && purged == id
                    && op == "purge"
                {
                    assert_eq!(entity, kind.as_str());
                    assert_eq!(base_id, t.base_id);
                    assert_eq!(location, table_id);
                    break;
                }
            }
        })
        .await
        .expect("彻底删除后应通知其他回收站页面");
    }
}

#[tokio::test]
async fn purge_rechecks_deleted_state_after_waiting_for_restore() {
    use tokio::time::{Duration, timeout};

    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let dir = tempfile::tempdir().unwrap();
    let storage = mt_storage::LocalDir::new(dir.path());
    let f = fid(&t, "邮件");
    tables::delete_field_by(&pools.data, f, Some(actor.user_id))
        .await
        .unwrap();

    let mut restoring = pools.meta.begin().await.unwrap();
    sqlx::query("UPDATE mt_meta.field SET deleted_at=NULL, deleted_by=NULL WHERE id=$1")
        .bind(f)
        .execute(&mut *restoring)
        .await
        .unwrap();
    let purge = trash::purge(&pools, &storage, TrashKind::Field, f);
    let restore = async {
        // 确认并发删除已在等待本事务的行锁，避免依赖机器速度。
        timeout(Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *restoring)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("删除应等待并发恢复的提交");
        restoring.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(purge, restore);
    assert_eq!(result.unwrap_err().code, ErrorCode::ResourceNotFound);
    assert_eq!(
        fid(&tables::get(&pools.meta, t.id).await.unwrap(), "邮件"),
        f
    );
}

#[tokio::test]
async fn archive_preserves_uuid_text_and_maps_real_field_references() {
    let (pools, actor) = run!();
    let t = fixture(&pools, actor).await;
    let title = t.primary_field_id;
    let label = format!("来源：{}", t.id);
    let email = fid(&t, "邮件");
    let literal = format!("{{{title}}}");
    let formula = format!(r#"CONCAT({{{title}}}, "{literal}")"#);
    tables::add_field(
        &pools.meta,
        t.id,
        actor.user_id,
        input(json!({
          "name":"重复引用","type":"formula","options":{"expression":formula,"resultType":"text"}
        })),
    )
    .await
    .unwrap();
    let t = tables::get(&pools.meta, t.id).await.unwrap();
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        json!({title.to_string():label,email.to_string():t.id}),
    )
    .await
    .unwrap();
    tables::patch_view(
        &pools.meta,
        t.views[0].id,
        input(json!({"config":{"filter":{"conj":"and","children":[
           {"fieldId":title,"op":"eq","value":label},{"fieldId":email,"op":"eq","value":t.id}
        ]}}})),
    )
    .await
    .unwrap();
    let package = archive::export(&pools.meta, t.base_id, actor)
        .await
        .unwrap();
    let restored = archive::restore(&pools.meta, actor, package, &tail(), true)
        .await
        .unwrap();
    let tables = tables::list_by_base(&pools.meta, input(restored["baseId"].clone()))
        .await
        .unwrap();
    let table = &tables[0];
    let filter = table.views[0].config.filter.clone().unwrap();
    let page = search(&pools, table, query(json!({"filter":filter})))
        .await
        .unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(v(&page.records[0], table.primary_field_id), json!(label));
    assert_eq!(v(&page.records[0], fid(table, "邮件")), json!(t.id));
    let options = json!(field(table, "重复引用").options);
    assert_eq!(
        options["expression"],
        format!(r#"CONCAT({{{}}}, "{literal}")"#, table.primary_field_id)
    );
}
