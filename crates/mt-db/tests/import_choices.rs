//! 真库并发回归：选项编辑尚未提交时，导入已经加载了旧结构。
mod common;

use common::*;
use mt_core::{export::cell, import::ImportLimits};
use mt_db::{imports, jobs::JobStatus, records, tables};
use mt_storage::LocalDir;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn import_keeps_concurrent_choices_and_reuses_matching_ids() {
    let (pools, actor) = run!();
    let table = task_table(&pools, actor).await;
    let status = fid(&table, "状态");
    let tags = fid(&table, "标签");
    let prior_id = choice_id(&table, "状态", "待办");
    let prior = records::insert(
        &pools.data,
        &table.schema(),
        actor,
        new_record(&table, "历史", "待办", 1.0, "2026-09-01"),
    )
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalDir::new(dir.path());
    let limits = ImportLimits::default();
    let uploaded = imports::upload(
        &pools,
        &storage,
        imports::Upload {
            file_name: "数据.csv",
            delimiter: None,
            bytes:
                "标题,状态,标签,截止日\n导入甲,共同,红|蓝,2026-09-01\n导入乙,新状态,蓝,2026-09-02"
                    .as_bytes(),
            base_id: table.base_id,
            requested_by: actor.user_id,
        },
        &limits,
    )
    .await
    .unwrap();

    // 修改保留历史引用的选项，并新增两种选项：与文件同名、与文件无关。
    // 先不提交，让导入读到旧快照，并在准备写入选项时等待本事务。
    let mut editor = pools.data.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *editor)
        .await
        .unwrap();
    for (name, id, shared) in [("状态", status, "共同"), ("标签", tags, "红")] {
        let mut options = json!(field(&table, name).options);
        let choices = options["choices"].as_array_mut().unwrap();
        if id == status {
            choices[0]["name"] = json!("待处理");
        }
        choices.push(json!({"id":"manual01","name":"手工新增","color":"green"}));
        choices.push(json!({"id":"shared01","name":shared,"color":"blue"}));
        sqlx::query("UPDATE mt_meta.field SET options=$2,updated_at=now() WHERE id=$1")
            .bind(id)
            .bind(options)
            .execute(&mut *editor)
            .await
            .unwrap();
    }
    let mapping: Vec<_> = [table.primary_field_id, status, tags, fid(&table, "截止日")]
        .iter()
        .enumerate()
        .map(|(column, id)| json!({"column":column,"to":{"fieldId":id}}))
        .collect();
    let import = imports::commit(
        &pools,
        &storage,
        uploaded.id,
        actor.user_id,
        input(
            json!({"targets":[{"sheet":0,"tableId":table.id,"mapping":mapping}],"newChoices":true,"onError":"skip"}),
        ),
        imports::CommitContext {
            scopes: None,
            limits: &limits,
            default_tz: TZ,
        },
    );
    let edit =
        async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                     AND $1 = ANY(pg_blocking_pids(pid)))",
                ).bind(pid).fetch_one(&pools.meta).await.unwrap();
                    if waiting {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("导入应等待正在编辑的字段");
            editor.commit().await.unwrap();
        };
    let (done, ()) = tokio::join!(import, edit);
    let job = done.unwrap().job;
    assert_eq!(job.status, JobStatus::Done);
    assert_eq!(job.rows, Some(2));
    assert_eq!(job.detail["result"]["tables"][0]["createdChoices"], 2);
    let saved = tables::get(&pools.meta, table.id).await.unwrap();
    for (name, shared) in [("状态", "共同"), ("标签", "红")] {
        assert_eq!(choice_id(&saved, name, "手工新增"), "manual01");
        assert_eq!(choice_id(&saved, name, shared), "shared01");
        let choices = field(&saved, name).choices();
        assert_eq!(choices.iter().filter(|c| c.name == shared).count(), 1);
        assert_eq!(
            choices
                .iter()
                .find(|c| c.name == shared)
                .unwrap()
                .color
                .as_deref(),
            Some("blue")
        );
    }
    let page = search(&pools, &saved, query(json!({}))).await.unwrap();
    assert_eq!(page.records.len(), 3);
    assert_eq!(page.records[0].id, prior.id);
    assert_eq!(take(&page, 0, status), prior_id);
    assert_eq!(take(&page, 1, status), "shared01");
    assert_eq!(
        take(&page, 1, tags),
        json!(["shared01", choice_id(&saved, "标签", "蓝")])
    );
    for (i, expected) in ["待处理", "共同", "新状态"].iter().enumerate() {
        assert_eq!(
            cell(field(&saved, "状态"), &take(&page, i, status)).text(),
            *expected
        );
    }
    assert_eq!(
        cell(field(&saved, "标签"), &take(&page, 1, tags)).text(),
        "红, 蓝"
    );
}
