//! 集成测试的公共脚手架：连真库、跑迁移、建一张覆盖各字段类型的「任务」表。

#![allow(dead_code)]

use chrono_tz::Tz;
use mt_core::field::FieldDef;
use mt_core::meta::Table;
use mt_core::query::RecordQuery;
use mt_core::record::Record;
use mt_db::bootstrap::{self, Actor};
use mt_db::{DbConfig, Pools, bases, migrate, records, tables};
use serde_json::{Value, json};
use std::ops::Deref;
use std::sync::{Arc, LazyLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

/// 并发槽：PG 锁表按「平均每事务 64 把锁」预分配，测试全并行时每个事务都碰十来张表，
/// 抢满就报 53200 out of shared memory。限 4 个测试同时跑，pools 被 drop（测试结束）才还。
static SLOTS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));

/// 带着并发槽的连接组：Deref 到 Pools，用法和裸 Pools 一样。
pub struct GuardedPools(pub Pools, #[allow(dead_code)] OwnedSemaphorePermit);

impl Deref for GuardedPools {
    type Target = Pools;
    fn deref(&self) -> &Pools {
        &self.0
    }
}

pub const TZ: Tz = chrono_tz::Asia::Shanghai;

/// 测试库地址。没设 TEST_DATABASE_URL 返回 None（调用方跳过）。
/// 库名必须以 _test 结尾：测试会建库建表写数据，拒绝指向开发库。
pub fn test_db_url() -> Option<String> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let name = url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    assert!(
        name.ends_with("_test"),
        "拒绝：测试库库名必须以 _test 结尾（现在是 {name:?}），别把开发库当试验田"
    );
    Some(url)
}

/// 连测试库并跑迁移。没设 TEST_DATABASE_URL 返回 None（调用方跳过）。
pub async fn pools() -> Option<(GuardedPools, Actor)> {
    let url = test_db_url()?;
    let permit = SLOTS.clone().acquire_owned().await.unwrap();
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Pools::connect(&cfg).await.expect("connect");
    migrate::run(&pools.ddl).await.expect("migrate");
    let actor = bootstrap::ensure_default_workspace(&pools.meta)
        .await
        .unwrap();
    Some((GuardedPools(pools, permit), actor))
}

#[allow(unused_macros)] // 不是每个测试文件都用它，clippy -D warnings 下别报
macro_rules! run {
    () => {
        match crate::common::pools().await {
            Some(x) => x,
            None => {
                eprintln!("skip: TEST_DATABASE_URL 未设置");
                return;
            }
        }
    };
}
#[allow(unused_imports)]
pub(crate) use run;

pub fn input<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// 一张「任务」表：标题（主）/ 状态（单选）/ 金额（数字，默认 0）/ 完成（复选）/ 截止日（日期，必填）/
/// 编号（自动编号）/ 标签（多选）。每个测试各建各的 Base（名字带随机 UUID），互不干扰。
pub async fn task_table(pools: &Pools, actor: Actor) -> Table {
    let base = bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        input(json!({ "name": format!("b-{}", Uuid::now_v7()) })),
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
                { "name": "状态", "type": "singleSelect", "options": { "choices": [
                    { "name": "待办", "color": "gray" },
                    { "name": "进行中", "color": "blue" },
                    { "name": "完成", "color": "green" } ] } },
                { "name": "金额", "type": "number", "defaultValue": 0 },
                { "name": "完成", "type": "checkbox" },
                { "name": "截止日", "type": "date", "isRequired": true },
                { "name": "编号", "type": "autoNumber" },
                { "name": "标签", "type": "multiSelect", "options": { "choices": [
                    { "name": "急" }, { "name": "重要" } ] } }
            ]
        })),
    )
    .await
    .unwrap()
}

/// 随机尾巴，给需要唯一的名字用。取 UUID 的尾巴不取开头——UUIDv7 的开头是时间戳。
pub fn tail() -> String {
    Uuid::now_v7().simple().to_string()[26..].to_string()
}

pub fn fid(t: &Table, name: &str) -> Uuid {
    t.fields.iter().find(|f| f.name == name).unwrap().id
}

pub fn field<'a>(t: &'a Table, name: &str) -> &'a FieldDef {
    t.fields.iter().find(|f| f.name == name).unwrap()
}

pub fn choice_id(t: &Table, field_name: &str, choice_name: &str) -> String {
    field(t, field_name)
        .choices()
        .iter()
        .find(|c| c.name == choice_name)
        .unwrap()
        .id
        .clone()
}

pub fn v(rec: &Record, id: Uuid) -> Value {
    rec.data[id.to_string()].clone()
}

pub fn query(v: Value) -> RecordQuery {
    serde_json::from_value(v).unwrap()
}

pub fn rule(field: Uuid, op: &str, value: Value) -> Value {
    json!({ "fieldId": field, "op": op, "value": value })
}

pub fn group(rules: Vec<Value>) -> Value {
    json!({ "conj": "and", "children": rules })
}

pub fn new_record(t: &Table, title: &str, status: &str, amount: f64, day: &str) -> Value {
    json!({
        fid(t, "标题").to_string(): title,
        fid(t, "状态").to_string(): choice_id(t, "状态", status),
        fid(t, "金额").to_string(): amount,
        fid(t, "截止日").to_string(): day,
    })
}

/// 给「任务」表放四条记录，状态、标签、金额、月份各沾一点（M2 的分组 / 汇总 / 仪表盘都拿它当样本）：
/// 甲 待办 急+重要 10 元 2026-11-05 / 乙 进行中 急 20 元 2026-12-01 /
/// 丙 待办 没标签 30 元 2026-12-15 / 丁 完成 重要 5 元 2027-02-05
pub async fn seed_tasks(pools: &Pools, actor: Actor, t: &Table) -> Vec<Record> {
    let (ji, zhong) = (choice_id(t, "标签", "急"), choice_id(t, "标签", "重要"));
    let rows = [
        with_tags(t, "甲", "待办", 10.0, "2026-11-05", json!([ji, zhong])),
        with_tags(t, "乙", "进行中", 20.0, "2026-12-01", json!([ji])),
        with_tags(t, "丙", "待办", 30.0, "2026-12-15", Value::Null),
        with_tags(t, "丁", "完成", 5.0, "2027-02-05", json!([zhong])),
    ];
    let mut out = Vec::new();
    for r in rows {
        out.push(
            records::insert(&pools.data, &t.schema(), actor, r)
                .await
                .unwrap(),
        );
    }
    out
}

pub fn with_tags(
    t: &Table,
    title: &str,
    status: &str,
    amount: f64,
    day: &str,
    tags: Value,
) -> Value {
    let mut d = new_record(t, title, status, amount, day);
    d[fid(t, "标签").to_string()] = tags;
    d
}

/// 汇总值当数字读；null / 不是数字给 NaN，断言一眼能看出来。
pub fn num(v: Option<&Value>) -> f64 {
    v.and_then(|v| v.as_f64()).unwrap_or(f64::NAN)
}

/// 不带视图保存的筛选 / 排序，直接查。
pub async fn search(
    pools: &Pools,
    t: &Table,
    q: RecordQuery,
) -> Result<records::Page, mt_core::AppError> {
    records::search(&pools.data, &t.schema(), &q, None, Vec::new(), TZ).await
}

pub fn take(p: &records::Page, i: usize, id: Uuid) -> Value {
    v(&p.records[i], id)
}
