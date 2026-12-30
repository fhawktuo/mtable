//! M7-A 关联字段：建字段（目标表检查 / 双向反向字段 / options 锁定）与失效标记。
//! 跑真 PostgreSQL（TEST_DATABASE_URL，库名必须以 _test 结尾）。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::meta::Table;
use mt_core::trash::TrashKind;
use mt_db::{bases, tables, trash};
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn dynamic_link_candidates_match_parent_and_search() {
    let (pools, actor) = run!();
    let (parents, projects, actor) = two_tables(&pools, actor).await;
    let contracts = tables::create(
        &pools.meta,
        &pools.ddl,
        parents.base_id,
        actor.user_id,
        input(json!({ "name": "合同", "primaryFieldName": "合同名", "fields": [] })),
    )
    .await
    .unwrap();
    let add_link = |table_id: Uuid, name: &str, target: Uuid| {
        (
            table_id,
            json!({
                "name": name, "type": "link", "options": { "tableId": target, "bidirectional": false }
            }),
        )
    };
    let (tid, body) = add_link(contracts.id, "客户", parents.id);
    let source = tables::add_field(&pools.meta, tid, actor.user_id, input(body))
        .await
        .unwrap();
    let (tid, body) = add_link(projects.id, "所属客户", parents.id);
    let target = tables::add_field(&pools.meta, tid, actor.user_id, input(body))
        .await
        .unwrap();
    let child = tables::add_field(
        &pools.meta,
        contracts.id,
        actor.user_id,
        input(json!({
            "name": "项目", "type": "link", "options": { "tableId": projects.id,
            "filter": { "sourceFieldId": source.id, "targetFieldId": target.id } }
        })),
    )
    .await
    .unwrap();
    assert!(matches!(
        &child.options,
        mt_core::field::FieldOptions::Link {
            filter: Some(_),
            ..
        }
    ));
    let parent_schema = tables::get(&pools.meta, parents.id).await.unwrap().schema();
    let project_schema = tables::get(&pools.meta, projects.id)
        .await
        .unwrap()
        .schema();
    let a = records::insert(&pools.data, &parent_schema, actor, json!({}))
        .await
        .unwrap();
    let b = records::insert(&pools.data, &parent_schema, actor, json!({}))
        .await
        .unwrap();
    let primary = projects.primary_field_id;
    let p = records::insert(
        &pools.data,
        &project_schema,
        actor,
        json!({ primary.to_string(): "项目甲", target.id.to_string(): [a.id] }),
    )
    .await
    .unwrap();
    records::insert(
        &pools.data,
        &project_schema,
        actor,
        json!({ primary.to_string(): "项目乙", target.id.to_string(): [b.id] }),
    )
    .await
    .unwrap();
    let scope = mt_core::scope::Scope::all();
    let out = mt_db::links::filtered_candidates(
        &pools.data,
        &project_schema,
        &scope,
        &child,
        Some(&json!([a.id]).to_string()),
        "甲",
        10,
        None,
        common::TZ,
    )
    .await
    .unwrap();
    assert_eq!(
        out.items.iter().map(|v| v.0).collect::<Vec<_>>(),
        vec![p.id]
    );
    let empty = mt_db::links::filtered_candidates(
        &pools.data,
        &project_schema,
        &scope,
        &child,
        None,
        "",
        10,
        None,
        common::TZ,
    )
    .await
    .unwrap();
    assert!(empty.items.is_empty());
    let invalid = tables::patch_field(&pools.data, source.id, input(json!({ "options": {
        "tableId": parents.id, "filter": { "sourceFieldId": child.id, "targetFieldId": target.id }
    }})), actor).await;
    assert!(invalid.is_err());
}

/// 一个 Base 里两张表：账户（户名主字段）/ 流水（事项主字段）。
async fn two_tables(
    pools: &mt_db::Pools,
    actor: mt_db::bootstrap::Actor,
) -> (Table, Table, mt_db::bootstrap::Actor) {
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
    (accounts, flows, actor)
}

#[tokio::test]
async fn link_bidirectional_creates_reverse_field_and_backfills() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;

    let f = tables::add_field(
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
    let Some((_, true, Some(rev_id))) = f.link_options() else {
        panic!("双向字段必须由服务端回填反向字段 id");
    };
    assert!(!f.invalidated);

    // 反向字段出现在账户表里：默认名 = 本表显示名「流水」，指回本字段。
    let a = tables::get(&pools.meta, accounts.id).await.unwrap();
    let rev = a
        .fields
        .iter()
        .find(|x| x.id == rev_id)
        .expect("反向字段要建在目标表里");
    assert_eq!(rev.name, "流水");
    assert_eq!(rev.link_options(), Some((flows.id, true, Some(f.id))));
    assert!(!rev.invalidated);

    // 请求方自己带 reverseFieldId → 拒绝：那个键由服务端回填。
    let err = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "再关联",
            "type": "link",
            "options": { "tableId": accounts.id, "bidirectional": true, "reverseFieldId": rev_id }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);
}

#[tokio::test]
async fn link_target_checks() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;

    // 跨 Base 的目标表 → 拒绝。
    let other = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b-{}", Uuid::now_v7()) })),
    )
    .await
    .unwrap();
    let other_table = tables::create(
        &pools.meta,
        &pools.ddl,
        other.id,
        actor.user_id,
        input(json!({ "name": "别的Base的表", "primaryFieldName": "名", "fields": [] })),
    )
    .await
    .unwrap();
    let err = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "坏链",
            "type": "link",
            "options": { "tableId": other_table.id }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 目标表不存在 → 同一个码。
    let err = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "坏链",
            "type": "link",
            "options": { "tableId": Uuid::now_v7() }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 自表双向 → 拒绝（反向字段就是自己）。
    let err = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "自环",
            "type": "link",
            "options": { "tableId": flows.id, "bidirectional": true }
        })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetInvalid);

    // 自表单向允许（自引用）。
    let ok = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "自引用",
            "type": "link",
            "options": { "tableId": flows.id }
        })),
    )
    .await
    .unwrap();
    assert_eq!(ok.link_options(), Some((flows.id, false, None)));

    // 没给 options → 建不出来。
    let err = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({ "name": "没目标", "type": "link" })),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    let _ = accounts; // 前面的检查已经用过它
}

#[tokio::test]
async fn link_options_locked_after_create() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;

    let f = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户",
            "type": "link",
            "options": { "tableId": accounts.id }
        })),
    )
    .await
    .unwrap();

    // 改指向 → 拒绝。
    let err = tables::patch_field(
        &pools.data,
        f.id,
        input(json!({ "options": { "tableId": flows.id } })),
        actor,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);

    // 改名 → 允许。
    let renamed = tables::patch_field(
        &pools.data,
        f.id,
        input(json!({ "name": "改成别名" })),
        actor,
    )
    .await
    .unwrap();
    assert_eq!(renamed.name, "改成别名");
    assert_eq!(renamed.link_options(), Some((accounts.id, false, None)));
}

#[tokio::test]
async fn single_link_checks_existing_values_and_reverse_writes() {
    let (pools, actor) = run!();
    let (flows, accounts, link_id, reverse_id, actor) = linked_pair(&pools, actor).await;
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let a2 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let flow = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ link_id.to_string(): [a1.id, a2.id] }),
    )
    .await
    .unwrap();
    let options = json!({ "options": { "tableId": accounts.table_id, "bidirectional": true, "multiple": false } });
    let err = tables::patch_field(&pools.data, link_id, input(options.clone()), actor)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    records::update(
        &pools.data,
        &flows,
        actor,
        flow.id,
        None,
        json!({ link_id.to_string(): [a1.id] }),
    )
    .await
    .unwrap();
    let single = tables::patch_field(&pools.data, link_id, input(options), actor)
        .await
        .unwrap();
    assert_eq!(single.link_multiple(), Some(false));
    tables::patch_field(
        &pools.data,
        reverse_id,
        input(json!({ "options": { "tableId": flows.table_id, "bidirectional": true, "multiple": false } })),
        actor,
    )
    .await
    .unwrap();
    let flows = tables::get(&pools.meta, flows.table_id)
        .await
        .unwrap()
        .schema();
    let err = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ link_id.to_string(): [a1.id] }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn link_invalidated_when_target_trashed() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;

    let f = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户",
            "type": "link",
            "options": { "tableId": accounts.id }
        })),
    )
    .await
    .unwrap();
    assert!(!f.invalidated);

    tables::delete(&pools.meta, accounts.id).await.unwrap();
    let t = tables::get(&pools.meta, flows.id).await.unwrap();
    let g = t.fields.iter().find(|x| x.id == f.id).unwrap();
    assert!(g.invalidated, "目标表进回收站 → 读时标失效");

    trash::restore(&pools, TrashKind::Table, accounts.id, actor.user_id)
        .await
        .unwrap();
    let t = tables::get(&pools.meta, flows.id).await.unwrap();
    let g = t.fields.iter().find(|x| x.id == f.id).unwrap();
    assert!(!g.invalidated, "目标表恢复 → 失效标记消失");
}

// ===== 写路径：镜像写与摘链（切片2，合同 API-M7 §1）=====

use mt_core::record::TableSchema;
use mt_core::scope::Scope;
use mt_db::{capture::WriteCtx, records, undo};

/// 双向关联的一对表 + 已建好的 link 字段。返回（账户 schema、流水 schema、字段、反向字段 id）。
async fn linked_pair(
    pools: &mt_db::Pools,
    actor: mt_db::bootstrap::Actor,
) -> (
    TableSchema,
    TableSchema,
    uuid::Uuid,
    uuid::Uuid,
    mt_db::bootstrap::Actor,
) {
    let (accounts, flows, actor) = two_tables(pools, actor).await;
    let f = tables::add_field(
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
    let Some((_, true, Some(rev_id))) = f.link_options() else {
        panic!("双向字段必须由服务端回填反向字段 id");
    };
    // 建完反向字段再查一遍：上面拿到的 Table 是建字段前的快照，schema 里还没有反向字段。
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    let accounts = tables::get(&pools.meta, accounts.id).await.unwrap();
    (flows.schema(), accounts.schema(), f.id, rev_id, actor)
}

#[tokio::test]
async fn insert_with_link_mirrors_reverse_field() {
    let (pools, actor) = run!();
    let (flows, accounts, link_id, rev_id, actor) = linked_pair(&pools, actor).await;
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let f1 = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ link_id.to_string(): [a1.id.to_string()] }),
    )
    .await
    .unwrap();

    // 对端格子被这次插入连带改了：值翻过来、版本 +1。
    let a1 = records::get(&pools.data, &accounts, a1.id).await.unwrap();
    assert_eq!(v(&a1, rev_id), json!([f1.id.to_string()]));
    assert_eq!(a1.version, 2);

    // 捕获：镜像写记成 system + cascade（不触发自动化），webhook 照常扇出（0006/0005）。
    let (kind, cascade): (String, bool) = sqlx::query_as(
        "SELECT actor_kind, is_cascade FROM mt_meta.capture_buffer
         WHERE record_id = $1 AND op = 'update'",
    )
    .bind(a1.id)
    .fetch_one(&pools.data)
    .await
    .unwrap();
    assert_eq!(kind, "system");
    assert!(cascade);
}

#[tokio::test]
async fn update_link_adds_and_removes_on_both_sides() {
    let (pools, actor) = run!();
    let (flows, accounts, link_id, rev_id, actor) = linked_pair(&pools, actor).await;
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let a2 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let a3 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let f1 = records::insert(&pools.data, &flows, actor, json!({}))
        .await
        .unwrap();

    // 空 → [a1, a2]：两端都翻。
    let f1 = records::update(
        &pools.data,
        &flows,
        actor,
        f1.id,
        None,
        json!({ link_id.to_string(): [a1.id.to_string(), a2.id.to_string()] }),
    )
    .await
    .unwrap();
    assert_eq!(
        v(&f1, link_id),
        json!([a1.id.to_string(), a2.id.to_string()])
    );
    for (a, ver) in [(&a1, 2i32), (&a2, 2i32)] {
        let got = records::get(&pools.data, &accounts, a.id).await.unwrap();
        assert_eq!(v(&got, rev_id), json!([f1.id.to_string()]));
        assert_eq!(got.version, ver);
    }

    // [a1, a2] → [a2, a3]：a1 摘掉、a3 加上，留下的 a2 不动。
    records::update(
        &pools.data,
        &flows,
        actor,
        f1.id,
        None,
        json!({ link_id.to_string(): [a2.id.to_string(), a3.id.to_string()] }),
    )
    .await
    .unwrap();
    let a1 = records::get(&pools.data, &accounts, a1.id).await.unwrap();
    assert!(
        v(&a1, rev_id).is_null(),
        "摘掉的端：空了就整个键摘掉，读回空值"
    );
    let a2 = records::get(&pools.data, &accounts, a2.id).await.unwrap();
    assert_eq!(a2.version, 2, "没动的对端不再翻（版本不变）");
    let a3 = records::get(&pools.data, &accounts, a3.id).await.unwrap();
    assert_eq!(v(&a3, rev_id), json!([f1.id.to_string()]));

    // 清空：所有对端都摘掉。
    records::update(
        &pools.data,
        &flows,
        actor,
        f1.id,
        None,
        json!({ link_id.to_string(): [] }),
    )
    .await
    .unwrap();
    for a in [&a1, &a2, &a3] {
        let got = records::get(&pools.data, &accounts, a.id).await.unwrap();
        let raw = got.data.get(rev_id.to_string());
        assert!(
            raw.is_none() || raw == Some(&json!([])) || raw == Some(&Value::Null),
            "清空后对端不应还挂着 {}：{:?}",
            a.id,
            raw
        );
    }
}

async fn commit_when_blocking(mut holder: sqlx::Transaction<'_, sqlx::Postgres>) {
    use tokio::time::{Duration, timeout};
    timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *holder)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("并发操作应等待本事务提交");
    holder.commit().await.unwrap();
}

#[tokio::test]
async fn link_insert_waits_for_pending_target_delete() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name":"账户","type":"link","options":{"tableId":accounts.id,"bidirectional":false}
        })),
    )
    .await
    .unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap().schema();
    let a = records::insert(&pools.data, &accounts.schema(), actor, json!({}))
        .await
        .unwrap();
    let mut removing = pools.data.begin().await.unwrap();
    // 与 delete_tx 相同，先锁定待删除记录，再软删。
    sqlx::query("SELECT id FROM mt_data.record WHERE id=$1 FOR UPDATE")
        .bind(a.id)
        .fetch_one(&mut *removing)
        .await
        .unwrap();
    sqlx::query("UPDATE mt_data.record SET deleted_at=now() WHERE id=$1")
        .bind(a.id)
        .execute(&mut *removing)
        .await
        .unwrap();
    let insert = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({link.id.to_string():[a.id]}),
    );
    let (result, ()) = tokio::join!(insert, commit_when_blocking(removing));
    assert_eq!(result.unwrap_err().code, ErrorCode::LinkTargetNotFound);
}

#[tokio::test]
async fn link_delete_waits_for_concurrent_append_and_undo_restores_the_latest_list() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let link = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({"name":"账户","type":"link","isRequired":true,
            "options":{"tableId":accounts.id,"bidirectional":false}})),
    )
    .await
    .unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap().schema();
    let accounts = accounts.schema();
    let a = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let b = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let row = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({link.id.to_string():[a.id]}),
    )
    .await
    .unwrap();
    // 暂停在追加乙已写、尚未提交的时刻，保证删除真正等待了指向甲的这条记录。
    let mut editor = pools.data.begin().await.unwrap();
    sqlx::query("UPDATE mt_data.record SET data=jsonb_set(data, ARRAY[$2::text], $3), version=version+1 WHERE id=$1")
        .bind(row.id).bind(&link.key).bind(json!([a.id,b.id])).execute(&mut *editor).await.unwrap();
    let txn = Uuid::now_v7();
    let delete = records::delete(
        &pools.data,
        &accounts,
        WriteCtx::from(actor).in_transaction(txn),
        a.id,
        None,
    );
    let (result, ()) = tokio::join!(delete, commit_when_blocking(editor));
    result.unwrap();
    let current = records::get(&pools.data, &flows, row.id).await.unwrap();
    assert_eq!(v(&current, link.id), json!([b.id]));
    assert_eq!(current.version, row.version + 1);
    let (before, after): (Value, Value) = sqlx::query_as(
        "SELECT before->'data'->$3::text, after->'data'->$3::text FROM mt_meta.capture_buffer
         WHERE txn_id=$1 AND record_id=$2 AND is_cascade AND actor_kind='system'",
    )
    .bind(txn)
    .bind(row.id)
    .bind(&link.key)
    .fetch_one(&pools.data)
    .await
    .unwrap();
    assert_eq!(before, json!([a.id, b.id]));
    assert_eq!(after, json!([b.id]));
    undo::apply(&pools.data, txn, actor, &Scope::all(), TZ)
        .await
        .unwrap();
    assert_eq!(
        v(
            &records::get(&pools.data, &flows, row.id).await.unwrap(),
            link.id
        ),
        json!([a.id, b.id])
    );
    let err = records::bulk(
        &pools.data,
        &accounts,
        actor,
        input(json!({"deletes":[{"id":a.id},{"id":b.id}]})),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::RequiredNullValues);
    assert_eq!(
        v(
            &records::get(&pools.data, &flows, row.id).await.unwrap(),
            link.id
        ),
        json!([a.id, b.id])
    );
}

#[tokio::test]
async fn link_required_reverse_checks_final_state_for_remove_delete_rebind_and_undo() {
    let (pools, actor) = run!();
    let (flows, accounts, link, reverse, actor) = linked_pair(&pools, actor).await;
    tables::patch_field(&pools.data, link, input(json!({"isRequired":true})), actor)
        .await
        .unwrap();
    let a = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let b = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let row = records::insert(&pools.data, &flows, actor, json!({link.to_string():[a.id]}))
        .await
        .unwrap();
    let other = records::insert(&pools.data, &flows, actor, json!({link.to_string():[a.id]}))
        .await
        .unwrap();
    let original = records::get(&pools.data, &accounts, a.id).await.unwrap();
    let remove = records::update(
        &pools.data,
        &accounts,
        actor,
        a.id,
        None,
        json!({reverse.to_string():[]}),
    )
    .await
    .unwrap_err();
    assert_eq!(remove.code, ErrorCode::RequiredNullValues);
    assert_eq!(remove.details.unwrap()["fieldIds"], json!([link]));
    let delete = records::delete(&pools.data, &accounts, actor, a.id, None)
        .await
        .unwrap_err();
    assert_eq!(delete.code, ErrorCode::RequiredNullValues);
    assert_eq!(
        records::get(&pools.data, &accounts, a.id).await.unwrap(),
        original
    );
    assert_eq!(
        records::get(&pools.data, &flows, row.id).await.unwrap(),
        row
    );
    // 同一反向字段清空两格，只换绑其中一条仍须整批回滚。
    let rebind = |ids: &[Uuid]| {
        input(json!({"updates":[
            {"id":a.id,"data":{reverse.to_string():[]}},
            {"id":b.id,"data":{reverse.to_string():ids}}
        ]}))
    };
    for partial in [row.id, other.id] {
        let err = records::bulk(&pools.data, &accounts, actor, rebind(&[partial]))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::RequiredNullValues);
        assert_eq!(
            records::get(&pools.data, &accounts, a.id).await.unwrap(),
            original
        );
    }
    let txn = Uuid::now_v7();
    records::bulk(
        &pools.data,
        &accounts,
        WriteCtx::from(actor).in_transaction(txn),
        rebind(&[row.id, other.id]),
    )
    .await
    .unwrap();
    assert_eq!(
        v(
            &records::get(&pools.data, &flows, row.id).await.unwrap(),
            link
        ),
        json!([b.id])
    );
    undo::apply(&pools.data, txn, actor, &Scope::all(), TZ)
        .await
        .unwrap();
    assert_eq!(
        v(
            &records::get(&pools.data, &flows, row.id).await.unwrap(),
            link
        ),
        json!([a.id])
    );
    records::update(
        &pools.data,
        &accounts,
        actor,
        b.id,
        None,
        json!({reverse.to_string():[row.id, other.id]}),
    )
    .await
    .unwrap();
    records::delete(&pools.data, &accounts, actor, a.id, None)
        .await
        .unwrap();
    assert_eq!(
        v(
            &records::get(&pools.data, &flows, row.id).await.unwrap(),
            link
        ),
        json!([b.id])
    );
}

#[tokio::test]
async fn delete_unlinks_inbound_and_does_not_bump_version() {
    let (pools, actor) = run!();
    let (flows, accounts, link_id, rev_id, actor) = linked_pair(&pools, actor).await;
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let f1 = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ link_id.to_string(): [a1.id.to_string()] }),
    )
    .await
    .unwrap();

    records::delete(&pools.data, &flows, actor, f1.id, None)
        .await
        .unwrap();

    // D4：软删同事务摘链。对端值清了，但**不占版本**——批量摘链 bump 版本会让对端表的
    // 乐观锁全线冲突（模块注释；strip_removed_choices 的先例）。
    let a1 = records::get(&pools.data, &accounts, a1.id).await.unwrap();
    let raw = a1.data.get(rev_id.to_string());
    assert!(
        raw.is_none() || raw == Some(&json!([])) || raw == Some(&Value::Null),
        "删除后对端要摘链：{:?}",
        raw
    );
    assert_eq!(
        a1.version, 2,
        "摘链不 bump 对端版本（插入镜像的 2 保持不变）"
    );
}

#[tokio::test]
async fn write_rejects_missing_target_and_trashed_target_table() {
    let (pools, actor) = run!();
    let (flows, accounts, link_id, _rev_id, actor) = linked_pair(&pools, actor).await;

    // 不存在的目标记录。
    let err = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ link_id.to_string(): [uuid::Uuid::now_v7().to_string()] }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::LinkTargetNotFound);

    // 目标表进回收站 → 字段失效，写入被拦（哪怕值本身合法）。
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    tables::delete(&pools.meta, accounts.table_id)
        .await
        .unwrap();
    let err = records::update(
        &pools.data,
        &flows,
        actor,
        {
            let f1 = records::insert(&pools.data, &flows, actor, json!({}))
                .await
                .unwrap();
            f1.id
        },
        None,
        json!({ link_id.to_string(): [a1.id.to_string()] }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::FieldInvalidated);
}

#[tokio::test]
async fn one_way_link_writes_value_without_mirror() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let f = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "单向账户",
            "type": "link",
            "options": { "tableId": accounts.id }
        })),
    )
    .await
    .unwrap();
    let flows = tables::get(&pools.meta, flows.id).await.unwrap();
    let flows = flows.schema();
    let accounts = accounts.schema();
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let f1 = records::insert(
        &pools.data,
        &flows,
        actor,
        json!({ f.id.to_string(): [a1.id.to_string()] }),
    )
    .await
    .unwrap();

    // 本端存值；对端（账户表）不建反向字段也不镜像——单向只有校验。
    assert_eq!(v(&f1, f.id), json!([a1.id.to_string()]));
    let a1 = records::get(&pools.data, &accounts, a1.id).await.unwrap();
    assert_eq!(a1.version, 1, "单向不翻对端");
}

#[tokio::test]
async fn picker_candidates_search_paginate_and_scope() {
    let (pools, actor) = run!();
    let (_flows, accounts, link_id, _rev_id, actor) = linked_pair(&pools, actor).await;
    let _ = (link_id, _flows);
    // 目标表放三行：甲乙丙
    let a1 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let a2 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    let a3 = records::insert(&pools.data, &accounts, actor, json!({}))
        .await
        .unwrap();
    // 主字段补名字：直接 update（主字段是文本）
    let primary = accounts.primary().unwrap().id;
    for (r, name) in [&a1, &a2, &a3].iter().zip(["甲公司", "乙公司", "丙公司"]) {
        records::update(
            &pools.data,
            &accounts,
            actor,
            r.id,
            None,
            json!({ primary.to_string(): name }),
        )
        .await
        .unwrap();
    }
    let sc = mt_core::scope::Scope::all();
    let tz = common::TZ;

    let labels = mt_db::links::record_labels(&pools.data, &accounts, &sc, &[a2.id], tz)
        .await
        .unwrap();
    assert_eq!(labels, vec![(a2.id, "乙公司".to_string())]);
    let hidden = mt_core::scope::Scope {
        hidden: [primary].into_iter().collect(),
        ..sc.clone()
    };
    assert!(
        mt_db::links::record_labels(&pools.data, &accounts, &hidden, &[a2.id], tz)
            .await
            .unwrap()
            .is_empty()
    );
    let filtered = mt_core::scope::Scope {
        row_filter: Some(
            serde_json::from_value(json!({
                "conj": "and", "children": [{ "fieldId": primary, "op": "eq", "value": "甲公司" }]
            }))
            .unwrap(),
        ),
        ..sc.clone()
    };
    assert!(
        mt_db::links::record_labels(&pools.data, &accounts, &filtered, &[a2.id], tz)
            .await
            .unwrap()
            .is_empty()
    );

    // 全量：按 position 顺序
    let out = mt_db::links::candidates(&pools.data, &accounts, &sc, "", 10, None, tz)
        .await
        .unwrap();
    assert_eq!(
        out.items.iter().map(|x| x.0).collect::<Vec<_>>(),
        vec![a1.id, a2.id, a3.id]
    );
    assert!(out.next_cursor.is_none());

    // 模糊搜
    let out = mt_db::links::candidates(&pools.data, &accounts, &sc, "公司", 10, None, tz)
        .await
        .unwrap();
    assert_eq!(out.items.len(), 3);
    let out = mt_db::links::candidates(&pools.data, &accounts, &sc, "乙", 10, None, tz)
        .await
        .unwrap();
    assert_eq!(out.items, vec![(a2.id, "乙公司".to_string())]);

    // 游标翻页：limit=2 第一页 + 第二页
    let p1 = mt_db::links::candidates(&pools.data, &accounts, &sc, "", 2, None, tz)
        .await
        .unwrap();
    assert_eq!(p1.items.len(), 2);
    let c = p1.next_cursor.expect("还有下一页");
    let p2 = mt_db::links::candidates(&pools.data, &accounts, &sc, "", 2, Some(&c), tz)
        .await
        .unwrap();
    assert_eq!(p2.items, vec![(a3.id, "丙公司".to_string())]);
    assert!(p2.next_cursor.is_none());

    // 行级过滤：一行都看不见的 scope → 空
    let out = mt_db::links::candidates(
        &pools.data,
        &accounts,
        &mt_core::scope::Scope::nothing(),
        "",
        10,
        None,
        tz,
    )
    .await
    .unwrap();
    assert!(out.items.is_empty());

    // 目标表进回收站 → FIELD_INVALIDATED
    let (accounts_t, flows_t, _) = two_tables(&pools, actor).await;
    let _ = (accounts_t, flows_t);
    let at = tables::get(&pools.meta, accounts.table_id).await.unwrap();
    tables::delete(&pools.meta, at.id).await.unwrap();
    let err = mt_db::links::candidates(&pools.data, &accounts, &sc, "", 10, None, tz)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::FieldInvalidated);
}

// ===== 删字段降级（D2）与 purge 引用检查（合同 §1.3）=====

struct NoStore;
impl mt_storage::Storage for NoStore {
    fn put<'a>(
        &'a self,
        _: &'a str,
        _: bytes::Bytes,
    ) -> mt_storage::BoxFut<'a, Result<(), mt_core::error::AppError>> {
        Box::pin(async { Ok(()) })
    }
    fn get<'a>(
        &'a self,
        _: &'a str,
    ) -> mt_storage::BoxFut<'a, Result<Option<bytes::Bytes>, mt_core::error::AppError>> {
        Box::pin(async { Ok(None) })
    }
    fn open<'a>(
        &'a self,
        _: &'a str,
    ) -> mt_storage::BoxFut<'a, Result<Option<mt_storage::BoxReader>, mt_core::error::AppError>>
    {
        Box::pin(async { Ok(None) })
    }
    fn create<'a>(
        &'a self,
        _: &'a str,
    ) -> mt_storage::BoxFut<'a, Result<mt_storage::BoxWriter, mt_core::error::AppError>> {
        Box::pin(async { Err(mt_core::error::AppError::internal("测试不写文件")) })
    }
    fn delete<'a>(
        &'a self,
        _: &'a str,
    ) -> mt_storage::BoxFut<'a, Result<(), mt_core::error::AppError>> {
        Box::pin(async { Ok(()) })
    }
    fn size<'a>(
        &'a self,
        _: &'a str,
    ) -> mt_storage::BoxFut<'a, Result<Option<u64>, mt_core::error::AppError>> {
        Box::pin(async { Ok(None) })
    }
    fn list(
        &self,
    ) -> mt_storage::BoxFut<'_, Result<Vec<mt_storage::StorageEntry>, mt_core::error::AppError>>
    {
        Box::pin(async { Ok(vec![]) })
    }
}

fn rev_options_of(
    t: &mt_core::meta::Table,
    name: &str,
) -> Option<(uuid::Uuid, bool, Option<uuid::Uuid>)> {
    t.fields
        .iter()
        .find(|f| f.name == name)
        .and_then(|f| f.link_options())
}

#[tokio::test]
async fn delete_link_field_degrades_reverse_to_single_direction() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let f = tables::add_field(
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

    // 删流水端 → 账户端的反向字段降级为单向（D2：bidirectional=false、reverseFieldId 摘掉）
    tables::delete_field_by(&pools.data, f.id, Some(actor.user_id))
        .await
        .unwrap();
    let a = tables::get(&pools.meta, accounts.id).await.unwrap();
    let rev = rev_options_of(&a, "流水").expect("反向字段还在");
    assert_eq!(rev, (flows.id, false, None), "对端降级为单向");

    // 对称：删反向那一端，正向也降级
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let f = tables::add_field(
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
    let a = tables::get(&pools.meta, accounts.id).await.unwrap();
    let rev_id = a.fields.iter().find(|x| x.name == "流水").unwrap().id;
    tables::delete_field_by(&pools.data, rev_id, Some(actor.user_id))
        .await
        .unwrap();
    let t = tables::get(&pools.meta, flows.id).await.unwrap();
    let fwd = t
        .fields
        .iter()
        .find(|x| x.id == f.id)
        .unwrap()
        .link_options();
    assert_eq!(
        fwd,
        Some((accounts.id, false, None)),
        "删反向端 → 正向降级为单向"
    );
}

#[tokio::test]
async fn purge_table_refused_while_referenced_then_allowed() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    let f = tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户", "type": "link",
            "options": { "tableId": accounts.id }
        })),
    )
    .await
    .unwrap();
    let _flows = tables::get(&pools.meta, flows.id).await.unwrap();
    let accounts_s = accounts.schema();
    let _a1 = records::insert(&pools.data, &accounts_s, actor, json!({}))
        .await
        .unwrap();

    tables::delete(&pools.meta, accounts.id).await.unwrap();
    let err = trash::purge(&pools, &NoStore, TrashKind::Table, accounts.id)
        .await
        .unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::TableReferenced,
        "还有 link 指着它，不许彻底删"
    );

    // 摘掉引用（删 link 字段）后就能彻底删
    tables::delete_field_by(&pools.data, f.id, Some(actor.user_id))
        .await
        .unwrap();
    trash::purge(&pools, &NoStore, TrashKind::Table, accounts.id)
        .await
        .unwrap();
}

#[tokio::test]
async fn purge_base_allows_internal_references() {
    let (pools, actor) = run!();
    let (accounts, flows, actor) = two_tables(&pools, actor).await;
    tables::add_field(
        &pools.meta,
        flows.id,
        actor.user_id,
        input(json!({
            "name": "账户", "type": "link",
            "options": { "tableId": accounts.id }
        })),
    )
    .await
    .unwrap();
    let base_id = accounts.base_id;
    // 整个 Base 一起删：互相关联的两张表都在里面，不算「被引用」。
    bases::delete(&pools.meta, base_id).await.unwrap();
    trash::purge(&pools, &NoStore, TrashKind::Base, base_id)
        .await
        .unwrap();
    // 彻底删完：Base 和它的表都没了
    let err = bases::get(&pools.meta, base_id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceNotFound);
}
