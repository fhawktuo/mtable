//! 自动化执行器（mt-worker::executor）：按顺序跑步骤、模板取值、禁链、失败后跳过、相对日期提醒。
#![allow(clippy::await_holding_lock, unused_imports, unused_macros)]

mod common;

use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use common::*;
use mt_core::automation::Run;
use mt_core::automation::{Automation, RunStatus, StepStatus, TriggerType};
use mt_core::record::Record;
use mt_db::automations::{self, RunQuery};
use mt_db::{history, records, tables};
use serde_json::{Value, json};
use uuid::Uuid;

static SERIAL: Mutex<()> = Mutex::new(());
type Guard = MutexGuard<'static, ()>;

async fn fresh() -> Option<(common::GuardedPools, mt_db::Actor, Guard)> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (pools, actor) = common::pools().await?;
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}
    for sql in [
        "DELETE FROM mt_meta.automation_fired",
        "DELETE FROM mt_meta.notification",
        "DELETE FROM mt_meta.automation_run",
        "DELETE FROM mt_meta.automation",
    ] {
        sqlx::query(sql).execute(&pools.meta).await.unwrap();
    }
    // send_notification 的「发给 Base 成员」是按成员表发的：别的测试留下的成员会让通知翻倍
    sqlx::query("DELETE FROM mt_meta.workspace_member WHERE user_id <> $1")
        .bind(mt_db::DEFAULT_USER_ID)
        .execute(&pools.meta)
        .await
        .unwrap();
    Some((pools, actor, guard))
}

async fn runs(pools: &mt_db::Pools, id: Uuid) -> Vec<Run> {
    automations::list_runs(
        &pools.meta,
        id,
        &RunQuery {
            limit: 50,
            cursor: None,
            status: None,
        },
    )
    .await
    .unwrap()
    .0
}

async fn add_record(
    pools: &mt_db::Pools,
    actor: mt_db::Actor,
    t: &mt_core::meta::Table,
    title: &str,
    day: &str,
) -> Record {
    records::insert(
        &pools.data,
        &t.schema(),
        actor,
        new_record(t, title, "待办", 5.0, day),
    )
    .await
    .unwrap()
}

async fn live(
    pools: &mt_db::Pools,
    actor: mt_db::Actor,
    t: &mt_core::meta::Table,
    trigger: Value,
    steps: Vec<Value>,
) -> Automation {
    let a = automations::create(
        &pools.meta,
        t.base_id,
        actor.user_id,
        input(json!({ "tableId": t.id, "name": "执行器", "trigger": trigger, "steps": steps })),
        true,
    )
    .await
    .unwrap_or_else(|e| panic!("建不起来：{e:?}"));
    let a = automations::publish(&pools.meta, a.id, TZ).await.unwrap();
    automations::patch(&pools.meta, a.id, input(json!({ "active": true })), TZ)
        .await
        .unwrap()
}

/// 起一个只接一次请求的本地服务：读完整个请求 → 回给定状态行与正文 → 把 (请求头小写, 请求体) 送回来。
async fn serve_once(
    status_line: &'static str,
    body: &'static str,
) -> (String, tokio::sync::oneshot::Receiver<(String, String)>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break buf.len();
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < head_end + 4 + len {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let req_body = String::from_utf8_lossy(&buf[head_end + 4..]).into_owned();
        let resp = format!(
            "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = tx.send((head, req_body));
    });
    (format!("http://127.0.0.1:{port}/hook"), rx)
}

/// 按给定次序回复多个 HTTP 请求，收集每次的请求体。
async fn serve_sequence(
    statuses: Vec<&'static str>,
) -> (String, tokio::sync::oneshot::Receiver<Vec<String>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut bodies = Vec::new();
        for status_line in statuses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let head_end = loop {
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i;
                }
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break buf.len();
                }
                buf.extend_from_slice(&tmp[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0);
            while buf.len() < head_end + 4 + len {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            bodies.push(String::from_utf8_lossy(&buf[head_end + 4..]).into_owned());
            let body = "{}";
            let resp = format!(
                "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
        let _ = tx.send(bodies);
    });
    (format!("http://127.0.0.1:{port}/hook"), rx)
}

#[tokio::test]
async fn executor_runs_steps_in_order() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let rec = add_record(&pools, actor, &t, "原始", "2026-12-20").await;
    // 这条记录的新建事件先消化掉：扇出按 drain 的时刻匹配，留着会被后面建的自动化接住
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}
    let (url, got) = serve_once("200 OK", "{\"ok\":true}").await;
    let title = fid(&t, "标题").to_string();
    let amount = fid(&t, "金额").to_string();
    let steps = vec![
        json!({ "key": "u", "type": "update_record", "config": { "tableId": t.id,
            "target": { "kind": "trigger" },
            "fields": { fid(&t, "状态").to_string(): choice_id(&t, "状态", "进行中") } } }),
        json!({ "key": "f", "type": "find_records", "config": { "tableId": t.id, "sort": [], "limit": 5,
            "filter": { "conj": "and", "children": [
                { "fieldId": title, "op": "eq", "value": format!("{{{{{title}}}}}") } ] } } }),
        json!({ "key": "m", "type": "create_record", "config": { "tableId": t.id, "fields": {
            fid(&t, "标题").to_string(): "副本 {{record.id}}",
            amount.clone(): format!("{{{{{amount}}}}}"),
            fid(&t, "截止日").to_string(): "2027-01-01" } } }),
        json!({ "key": "n", "type": "send_notification", "config": { "to": { "kind": "base" },
            "title": "找到 {{steps.f.count}} 条", "recordId": "{{record.id}}" } }),
        json!({ "key": "h", "type": "http_request", "config": { "url": url, "method": "POST",
            "headers": { "x-test": "abc" },
            "body": r#"{"count": {{steps.f.count}}, "made": "{{steps.m.recordId}}"}"# } }),
    ];
    let a = live(
        &pools,
        actor,
        &t,
        json!({ "type": "record_created" }),
        steps,
    )
    .await;
    let run_id = automations::enqueue_manual(&pools.meta, a.id, Some(rec.id), actor.user_id)
        .await
        .unwrap();
    let client = mt_worker::http_client().unwrap();
    assert_eq!(
        mt_worker::run_once(&pools, &client, TZ, 10, Default::default())
            .await
            .unwrap(),
        1
    );

    let run = automations::get_run(&pools.meta, a.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Success, "{run:?}");
    assert_eq!(run.error, None);
    let statuses: Vec<StepStatus> = run.steps.iter().map(|s| s.status).collect();
    assert!(
        statuses.iter().all(|s| *s == StepStatus::Success),
        "{run:?}"
    );
    // 日志里只有条数 / 状态码这类摘要，不存查到的记录和响应正文
    assert_eq!(run.steps[0].detail, Some(json!({ "updated": 1 })));
    assert_eq!(run.steps[1].detail, Some(json!({ "count": 1 })));
    assert_eq!(run.steps[4].detail, Some(json!({ "status": 200 })));
    assert!(
        run.steps[3]
            .detail
            .as_ref()
            .unwrap()
            .get("notified")
            .is_some()
    );

    // 触发记录被改了：状态变成进行中，操作人还是默认用户
    let after = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    assert_eq!(v(&after, fid(&t, "状态")), choice_id(&t, "状态", "进行中"));
    assert_eq!(after.updated_by, Some(actor.user_id));

    // 创建出的副本：标题带原记录 id，金额原样（数字，不是字符串）
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, data FROM mt_data.record WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(t.id)
    .fetch_all(&pools.data)
    .await
    .unwrap();
    let title_key = field(&t, "标题").key.clone();
    let amount_key = field(&t, "金额").key.clone();
    let copies: Vec<(Uuid, Value)> = rows
        .iter()
        .filter(|(_, d)| {
            d[&title_key]
                .as_str()
                .is_some_and(|s| s.starts_with("副本 "))
        })
        .cloned()
        .collect();
    assert_eq!(copies.len(), 1);
    let copy_id = copies[0].0;
    assert_eq!(copies[0].1[&title_key], format!("副本 {}", rec.id));
    assert_eq!(copies[0].1[&amount_key], json!(5.0));

    // 通知：标题里的模板换成了条数，带的是触发记录
    let notes: Vec<(String, Option<Uuid>)> =
        sqlx::query_as("SELECT title, record_id FROM mt_meta.notification")
            .fetch_all(&pools.meta)
            .await
            .unwrap();
    assert_eq!(notes, vec![("找到 1 条".to_owned(), Some(rec.id))]);

    // HTTP：POST、带 x-mt-automation 与自动加的 content-type，正文里的模板都换掉了
    let (head, body) = got.await.unwrap();
    assert!(head.starts_with("post /hook http/1.1"), "{head}");
    assert!(head.contains("\r\nx-mt-automation: "), "{head}");
    assert!(head.contains(&format!("\r\nx-mt-automation: {}", a.id)));
    assert!(head.contains("\r\nx-test: abc"));
    assert!(head.contains("content-type: application/json"));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "count": 1, "made": copy_id.to_string() })
    );

    // 禁链：自动化的写入不触发自动化；事件里记的是自动化身份
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}
    assert_eq!(runs(&pools, a.id).await.len(), 1);
    let (kind, source): (String, Option<Value>) = sqlx::query_as(
        "SELECT actor_kind, source FROM mt_meta.change_event WHERE record_id = $1 \
         ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(copy_id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(kind, "automation");
    assert_eq!(source.unwrap()["automationId"], json!(a.id));
}

#[tokio::test]
async fn nested_loop_resume_skips_successful_paths_and_reuses_query_output() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let table = task_table(&pools, actor).await;
    add_record(&pools, actor, &table, "第一项", "2026-12-20").await;
    add_record(&pools, actor, &table, "第二项", "2026-12-21").await;
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}

    let (url, requests) =
        serve_sequence(vec!["200 OK", "500 Internal Server Error", "200 OK"]).await;
    let amount_field = fid(&table, "金额");
    let automation = live(
        &pools,
        actor,
        &table,
        json!({ "type": "manual" }),
        vec![
            json!({ "key": "find", "type": "find_records", "config": {
                "tableId": table.id, "filter": null, "sort": [], "limit": 2
            }}),
            json!({ "key": "each", "type": "loop", "config": {
                "findStepKey": "find", "steps": [{
                    "key": "check", "type": "branch", "config": {
                        "source": { "kind": "item" },
                        "condition": { "conj": "and", "children": [
                            { "fieldId": amount_field, "op": "gt", "value": 0 }
                        ]},
                        "thenSteps": [{ "key": "request", "type": "http_request", "config": {
                            "url": url, "method": "POST", "body": "{{item.id}}"
                        }}],
                        "elseSteps": []
                    }
                }]
            }}),
        ],
    )
    .await;
    let run_id = automations::enqueue_manual(&pools.meta, automation.id, None, actor.user_id)
        .await
        .unwrap();
    let client = mt_worker::http_client().unwrap();
    mt_worker::tick(
        &pools,
        &client,
        TZ,
        10,
        true,
        Default::default(),
        Default::default(),
    )
    .await
    .unwrap();
    let failed = automations::get_run(&pools.meta, automation.id, run_id)
        .await
        .unwrap();
    assert_eq!(failed.status, RunStatus::Failed, "{failed:?}");

    automations::resume(&pools.meta, automation.id, run_id, actor.user_id)
        .await
        .unwrap();
    mt_worker::tick(
        &pools,
        &client,
        TZ,
        10,
        true,
        Default::default(),
        Default::default(),
    )
    .await
    .unwrap();
    let resumed = automations::get_run(&pools.meta, automation.id, run_id)
        .await
        .unwrap();
    assert_eq!(resumed.status, RunStatus::Success, "{resumed:?}");
    let bodies = requests.await.unwrap();
    assert_eq!(bodies.len(), 3);
    assert_ne!(bodies[0], bodies[1]);
    assert_eq!(bodies[1], bodies[2]);
}

#[tokio::test]
async fn notification_templates_show_link_names_from_trigger_and_search() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let source = task_table(&pools, actor).await;
    let target = tables::create(
        &pools.meta,
        &pools.ddl,
        source.base_id,
        actor.user_id,
        input(json!({ "name": "客户", "primaryFieldName": "名称", "fields": [] })),
    )
    .await
    .unwrap();
    let tier = tables::add_field(
        &pools.meta,
        target.id,
        actor.user_id,
        input(json!({ "name": "评级", "type": "singleSelect", "options": { "choices": [{ "name": "重点" }] } })),
    )
    .await
    .unwrap();
    let target = tables::get(&pools.meta, target.id).await.unwrap();
    let customer = records::insert(
        &pools.data,
        &target.schema(),
        actor,
        json!({ target.primary_field_id.to_string(): "甲公司", tier.id.to_string(): tier.choices()[0].id }),
    )
    .await
    .unwrap();
    let link = tables::add_field(
        &pools.meta,
        source.id,
        actor.user_id,
        input(json!({ "name": "客户", "type": "link", "options": { "tableId": target.id } })),
    )
    .await
    .unwrap();
    tables::add_field(
        &pools.meta,
        source.id,
        actor.user_id,
        input(json!({ "name": "客户评级", "type": "rollup", "options": {
            "linkFieldId": link.id, "targetFieldId": tier.id, "agg": "values" } })),
    )
    .await
    .unwrap();
    let source = tables::get(&pools.meta, source.id).await.unwrap();
    let mut data = new_record(&source, "订单", "待办", 5.0, "2026-12-20");
    data[link.id.to_string()] = json!([customer.id]);
    let rec = records::insert(&pools.data, &source.schema(), actor, data)
        .await
        .unwrap();
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}
    let title = fid(&source, "标题");
    let steps = vec![
        json!({ "key": "f", "type": "find_records", "config": {
            "tableId": source.id, "sort": [], "limit": 1,
            "filter": { "conj": "and", "children": [{ "fieldId": title, "op": "eq", "value": "订单" }] }
        }}),
        json!({ "key": "n", "type": "send_notification", "config": {
            "to": { "kind": "base" },
            "title": format!("客户 {{{{{}}}}}", link.id),
            "body": format!("查询 {{{{steps.f.records.0.data.{}}}}} / {{{{trigger.rows.0.客户}}}} / {{{{steps.f.rows.0.客户}}}} / {{{{steps.f.rows.0.客户评级}}}}", link.id)
        }}),
    ];
    let auto = live(
        &pools,
        actor,
        &source,
        json!({ "type": "record_created" }),
        steps,
    )
    .await;
    let run_id = automations::enqueue_manual(&pools.meta, auto.id, Some(rec.id), actor.user_id)
        .await
        .unwrap();
    mt_worker::run_once(
        &pools,
        &mt_worker::http_client().unwrap(),
        TZ,
        10,
        Default::default(),
    )
    .await
    .unwrap();
    let run = automations::get_run(&pools.meta, auto.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Success, "{run:?}");
    let note: (String, Option<String>) =
        sqlx::query_as("SELECT title, body FROM mt_meta.notification")
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert_eq!(
        note,
        (
            "客户 甲公司".into(),
            Some("查询 甲公司 / 甲公司 / 甲公司 / 重点".into())
        )
    );
}

#[tokio::test]
async fn step_target_updates_every_found_record() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    // 甲（触发记录）乙 丙：甲乙是待办、丙是进行中；乙的金额另给，好认
    let rec_a = add_record(&pools, actor, &t, "甲", "2026-12-20").await;
    let rec_b = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        with_tags(&t, "乙", "待办", 8.0, "2026-12-21", Value::Null),
    )
    .await
    .unwrap();
    let rec_c = records::insert(
        &pools.data,
        &t.schema(),
        actor,
        with_tags(&t, "丙", "进行中", 5.0, "2026-12-22", Value::Null),
    )
    .await
    .unwrap();
    // 这几条的新建事件先消化掉：别让它们被等下的自动化接住
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}

    let status_id = fid(&t, "状态");
    let amount_id = fid(&t, "金额");
    let steps = vec![
        // f：按触发记录的状态查 → 甲、乙两条
        json!({ "key": "f", "type": "find_records", "config": { "tableId": t.id, "sort": [], "limit": 10,
            "filter": { "conj": "and", "children": [
                { "fieldId": status_id, "op": "eq", "value": format!("{{{{{status_id}}}}}") } ] } } }),
        // u：更新「f 查到的每一条」——合同的原意，一次更新 2 条
        json!({ "key": "u", "type": "update_record", "config": { "tableId": t.id,
            "target": { "kind": "step", "stepKey": "f" },
            "fields": { amount_id.to_string(): 66.6 } } }),
        // f2：按不存在金额查 → 0 条；u2 更新 0 条，不算失败
        json!({ "key": "f2", "type": "find_records", "config": { "tableId": t.id, "sort": [], "limit": 10,
            "filter": { "conj": "and", "children": [
                { "fieldId": amount_id, "op": "eq", "value": 999.0 } ] } } }),
        json!({ "key": "u2", "type": "update_record", "config": { "tableId": t.id,
            "target": { "kind": "step", "stepKey": "f2" },
            "fields": { amount_id.to_string(): 1.0 } } }),
        // m：建一条副本；u3 引用新建步骤（旧语义）→ 更新建出的那一条
        json!({ "key": "m", "type": "create_record", "config": { "tableId": t.id, "fields": {
            fid(&t, "标题").to_string(): "副本",
            amount_id.to_string(): 3.0,
            fid(&t, "截止日").to_string(): "2027-01-01" } } }),
        json!({ "key": "u3", "type": "update_record", "config": { "tableId": t.id,
            "target": { "kind": "step", "stepKey": "m" },
            "fields": { amount_id.to_string(): 7.0 } } }),
    ];
    let a = live(
        &pools,
        actor,
        &t,
        json!({ "type": "record_created" }),
        steps,
    )
    .await;
    let run_id = automations::enqueue_manual(&pools.meta, a.id, Some(rec_a.id), actor.user_id)
        .await
        .unwrap();
    let client = mt_worker::http_client().unwrap();
    assert_eq!(
        mt_worker::run_once(&pools, &client, TZ, 10, Default::default())
            .await
            .unwrap(),
        1
    );

    let run = automations::get_run(&pools.meta, a.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Success, "{run:?}");
    assert_eq!(run.error, None);
    let statuses: Vec<StepStatus> = run.steps.iter().map(|s| s.status).collect();
    assert!(
        statuses.iter().all(|s| *s == StepStatus::Success),
        "{run:?}"
    );
    assert_eq!(run.steps[0].detail, Some(json!({ "count": 2 })));
    assert_eq!(run.steps[1].detail, Some(json!({ "updated": 2 })));
    assert_eq!(run.steps[2].detail, Some(json!({ "count": 0 })));
    assert_eq!(run.steps[3].detail, Some(json!({ "updated": 0 })));
    assert_eq!(run.steps[5].detail, Some(json!({ "updated": 1 })));

    // 甲乙都改成 66.6，丙原样
    for (rec, want) in [
        (&rec_a, json!(66.6)),
        (&rec_b, json!(66.6)),
        (&rec_c, json!(5.0)),
    ] {
        let after = records::get(&pools.data, &t.schema(), rec.id)
            .await
            .unwrap();
        assert_eq!(v(&after, amount_id), want, "record {}", rec.id);
    }
    // u3 改的是新建出的那条副本
    let title_key = field(&t, "标题").key.clone();
    let amount_key = field(&t, "金额").key.clone();
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, data FROM mt_data.record WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(t.id)
    .fetch_all(&pools.data)
    .await
    .unwrap();
    let copies: Vec<&(Uuid, Value)> = rows
        .iter()
        .filter(|(_, d)| d[&title_key] == json!("副本"))
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].1[&amount_key], json!(7.0));
}

#[tokio::test]
async fn find_records_compares_templated_values_by_field_type() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    // 甲 5、乙 8、丙 12.5（进行中）
    add_record(&pools, actor, &t, "甲", "2026-12-20").await;
    for (title, status, amount, day) in [
        ("乙", "待办", 8.0, "2026-12-21"),
        ("丙", "进行中", 12.5, "2026-12-22"),
    ] {
        records::insert(
            &pools.data,
            &t.schema(),
            actor,
            with_tags(&t, title, status, amount, day, Value::Null),
        )
        .await
        .unwrap();
    }
    while history::drain_once(&pools.meta, 500, TZ).await.unwrap() > 0 {}
    let amount_id = fid(&t, "金额");
    let status_id = fid(&t, "状态");
    let steps = vec![
        // 变量填进来是文本：数字按数字比、选项列表按逗号拆 → 乙、丙
        json!({ "key": "f", "type": "find_records", "config": { "tableId": t.id, "sort": [], "limit": 10,
            "filter": { "conj": "and", "children": [
                { "fieldId": amount_id, "op": "gte", "value": "{{vars.threshold}}" },
                { "fieldId": status_id, "op": "in", "value": "{{vars.states}}" } ] } } }),
        // 换出来不是数字 → 这一步失败，错误里点名字段
        json!({ "key": "bad", "type": "find_records", "config": { "tableId": t.id, "sort": [], "limit": 10,
            "filter": { "conj": "and", "children": [
                { "fieldId": amount_id, "op": "eq", "value": "{{vars.threshold}}x" } ] } } }),
    ];
    let a = live(
        &pools,
        actor,
        &t,
        json!({ "type": "manual", "config": { "variables": [
            { "key": "threshold", "required": true }, { "key": "states", "required": true } ] } }),
        steps,
    )
    .await;
    let states = format!(
        "{}, {}",
        choice_id(&t, "状态", "待办"),
        choice_id(&t, "状态", "进行中")
    );
    let vars = std::collections::HashMap::from([
        ("threshold".to_string(), "8".to_string()),
        ("states".to_string(), states),
    ]);
    let run_id =
        automations::enqueue_manual_with_vars(&pools.meta, a.id, None, actor.user_id, vars)
            .await
            .unwrap();
    let client = mt_worker::http_client().unwrap();
    assert_eq!(
        mt_worker::run_once(&pools, &client, TZ, 10, Default::default())
            .await
            .unwrap(),
        1
    );
    let run = automations::get_run(&pools.meta, a.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.steps[0].detail, Some(json!({ "count": 2 })), "{run:?}");
    assert_eq!(run.steps[1].status, StepStatus::Failed, "{run:?}");
    assert!(
        run.steps[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("金额")),
        "{run:?}"
    );
}

#[tokio::test]
async fn failing_step_skips_the_rest() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    let rec = add_record(&pools, actor, &t, "别改我", "2026-12-20").await;
    // 一个没人监听的端口：连不上
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let a = live(
        &pools,
        actor,
        &t,
        json!({ "type": "record_created" }),
        vec![
            json!({ "key": "h", "type": "http_request",
                    "config": { "url": format!("http://127.0.0.1:{port}/x"), "method": "GET" } }),
            json!({ "key": "u", "type": "update_record", "config": { "tableId": t.id,
                    "target": { "kind": "trigger" },
                    "fields": { fid(&t, "标题").to_string(): "被改了" } } }),
        ],
    )
    .await;
    let run_id = automations::enqueue_manual(&pools.meta, a.id, Some(rec.id), actor.user_id)
        .await
        .unwrap();
    let client = mt_worker::http_client().unwrap();
    mt_worker::run_once(&pools, &client, TZ, 10, Default::default())
        .await
        .unwrap();

    let run = automations::get_run(&pools.meta, a.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.steps[0].status, StepStatus::Failed);
    assert!(
        run.steps[0].error.as_deref().unwrap().contains("连不上"),
        "{run:?}"
    );
    assert_eq!(run.steps[1].status, StepStatus::Skipped);
    assert_eq!(run.error.as_ref().map(|e| e.step.as_str()), Some("h"));
    let after = records::get(&pools.data, &t.schema(), rec.id)
        .await
        .unwrap();
    assert_eq!(v(&after, fid(&t, "标题")), "别改我");
    assert_eq!(run.steps.len(), 2);

    // 触发记录删了：步骤全部跳过，直接算失败
    records::delete(&pools.data, &t.schema(), actor, rec.id, None)
        .await
        .unwrap();
    let run_id = automations::enqueue_manual(&pools.meta, a.id, Some(rec.id), actor.user_id)
        .await
        .unwrap();
    mt_worker::run_once(&pools, &client, TZ, 10, Default::default())
        .await
        .unwrap();
    let run = automations::get_run(&pools.meta, a.id, run_id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.steps.iter().all(|s| s.status == StepStatus::Skipped));
    assert!(run.error.unwrap().message.contains("触发记录已删除"));
}

#[tokio::test]
async fn relative_date_reminder_fires_once_per_record_per_day() {
    let Some((pools, actor, _g)) = fresh().await else {
        return;
    };
    let t = task_table(&pools, actor).await;
    // 到点时刻按 now - 1 小时算，提醒的那一天 = 它在服务端时区的日期 + 3
    let due_at = Utc::now() - Duration::hours(1);
    // 日志里的时间只到毫秒
    let due_at_ms =
        due_at - Duration::nanoseconds(i64::from(due_at.timestamp_subsec_nanos() % 1_000_000));
    let day = (due_at.with_timezone(&TZ).date_naive() + Duration::days(3))
        .format("%Y-%m-%d")
        .to_string()
        .to_string();
    let other = (due_at.with_timezone(&TZ).date_naive() + Duration::days(9))
        .format("%Y-%m-%d")
        .to_string();
    let hit = add_record(&pools, actor, &t, "三天后到期", &day).await;
    let miss = add_record(&pools, actor, &t, "九天后才到期", &other).await;
    let a = live(
        &pools,
        actor,
        &t,
        json!({ "type": "relative_date", "config": {
            "fieldId": fid(&t, "截止日"), "daysBefore": 3, "time": "08:30" } }),
        vec![
            json!({ "key": "u", "type": "update_record", "config": { "tableId": t.id,
                "target": { "kind": "trigger" },
                "fields": { fid(&t, "标题").to_string(): "要到期了" } } }),
        ],
    )
    .await;
    sqlx::query("UPDATE mt_meta.automation SET next_run_at = $2 WHERE id = $1")
        .bind(a.id)
        .bind(due_at)
        .execute(&pools.meta)
        .await
        .unwrap();

    let client = mt_worker::http_client().unwrap();
    // 第一轮：节拍到点 → 扫到一条 → 排队并执行
    assert_eq!(
        mt_worker::tick(
            &pools,
            &client,
            TZ,
            10,
            true,
            Default::default(),
            Default::default(),
        )
        .await
        .unwrap(),
        (1, 1)
    );
    let list = runs(&pools, a.id).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, RunStatus::Success, "{:?}", list[0]);
    assert_eq!(list[0].trigger.kind, TriggerType::RelativeDate);
    assert_eq!(list[0].trigger.record_id, Some(hit.id));
    assert_eq!(list[0].trigger.time, Some(due_at_ms));
    let hit_now = records::get(&pools.data, &t.schema(), hit.id)
        .await
        .unwrap();
    assert_eq!(v(&hit_now, fid(&t, "标题")), "要到期了");
    let miss_now = records::get(&pools.data, &t.schema(), miss.id)
        .await
        .unwrap();
    assert_eq!(v(&miss_now, fid(&t, "标题")), "九天后才到期");
    // 节拍已经推到下一拍（晚于现在），再看也不会重复提醒
    let next: DateTime<Utc> =
        sqlx::query_scalar("SELECT next_run_at FROM mt_meta.automation WHERE id = $1")
            .bind(a.id)
            .fetch_one(&pools.meta)
            .await
            .unwrap();
    assert!(next > Utc::now());
    assert_eq!(
        mt_worker::tick(
            &pools,
            &client,
            TZ,
            10,
            true,
            Default::default(),
            Default::default(),
        )
        .await
        .unwrap(),
        (0, 0)
    );
    let fired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.automation_fired WHERE automation_id = $1 AND record_id = $2",
    )
    .bind(a.id)
    .bind(hit.id)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(fired, 1);
}
