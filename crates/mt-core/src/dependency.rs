//! 甘特依赖（设计 docs/实施方案/08 #v2；合同 docs/API-M7 §1.7）：图算法与冲突计算，全部纯函数。
//!
//! 边方向「前置 → 当前」：记录的「前置」字段（同表、多值、单向 link）里存着前置记录的 id，
//! 一条记录可以有多个前置；边的附加属性（类型 FS/SS/FF/SF 与缓冲天数）另存一张表，键是
//! 「字段 + 两端记录」。这里只管两件事：
//!
//! 1. **检环**：自环与间接环都拒绝（[`find_cycle`]），写路径对最终边集跑一遍，配置前置字段时
//!    对既有边跑一遍。`adj` 的键是前置记录、值是它的后继列表（沿边方向走）。
//! 2. **冲突**：四种关系分别比较前置的结束 / 开始与后继的开始 / 结束，按**日历日**算，周末照常
//!    计入；`lag_days` 为负表示允许重叠 N 天。日期缺失的那一端不参与比较。日期字段的结束日
//!    **含当日**（结束 1/5、FS 缓冲 2 天 → 后继最早 1/7 开始，1/6 冲突）；日期时间先按视图时区
//!    落到本地日再比。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::FieldDef;

/// 边类型（合同 API-M7 §1.7）：FS 完成→开始（默认）、SS 开始→开始、FF 完成→完成、SF 开始→完成。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DependencyKind {
    #[default]
    FS,
    SS,
    FF,
    SF,
}

impl DependencyKind {
    pub const ALL: &'static [DependencyKind] = &[Self::FS, Self::SS, Self::FF, Self::SF];

    /// 比较的是前置的哪个锚点：true = 结束，false = 开始。
    fn predecessor_uses_end(self) -> bool {
        matches!(self, Self::FS | Self::FF)
    }

    /// 比较的是后继的哪个锚点。
    fn successor_uses_end(self) -> bool {
        matches!(self, Self::FF | Self::SF)
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| format!("{k:?}") == s)
    }
}

/// 缓冲天数的上限（绝对值），防止把整数边界写进去。
pub const MAX_LAG_DAYS: i32 = 365;

/// 邻接表：键 = 前置记录，值 = 它的后继。只有出现在键或值里的记录才算图里的节点。
pub type Adjacency = BTreeMap<Uuid, Vec<Uuid>>;

/// 从 `start` 出发沿边方向能走到的第一个环；返回环上的记录（第一个与最后一个相同）。
/// 自环返回 `[x, x]`。没有环返回 `None`。
///
/// 迭代实现（显式栈）：几千条任务的链也不会爆栈。
pub fn find_cycle(adj: &Adjacency, start: Uuid) -> Option<Vec<Uuid>> {
    let mut color = BTreeMap::new();
    find_cycle_from(adj, start, &mut color)
}

/// 同 [`find_cycle`]，但「访问状态」表由调用方持有，多个起点之间可以复用：已经彻底走完（2）
/// 的节点后面不会再进，所以整张图只扫一遍。
fn find_cycle_from(
    adj: &Adjacency,
    start: Uuid,
    color: &mut BTreeMap<Uuid, u8>,
) -> Option<Vec<Uuid>> {
    // 0 = 没见过，1 = 在当前路径上，2 = 已完成
    let mut path: Vec<Uuid> = vec![start];
    let mut stack: Vec<(Uuid, usize)> = vec![(start, 0)];
    color.insert(start, 1);
    while let Some(&(node, idx)) = stack.last() {
        let nexts: &[Uuid] = adj.get(&node).map(Vec::as_slice).unwrap_or(&[]);
        if idx >= nexts.len() {
            color.insert(node, 2);
            stack.pop();
            path.pop();
            continue;
        }
        stack.last_mut().expect("上面 last 是 Some").1 = idx + 1;
        let next = nexts[idx];
        match color.get(&next).copied().unwrap_or(0) {
            1 => {
                let at = path.iter().position(|p| *p == next)?;
                let mut cycle = path[at..].to_vec();
                cycle.push(next);
                return Some(cycle);
            }
            2 => {}
            _ => {
                color.insert(next, 1);
                path.push(next);
                stack.push((next, 0));
            }
        }
    }
    None
}

/// 整张图里有没有环（配置前置字段时扫既有边用）：按记录 id 顺序逐个起点找，返回第一个。
/// 所有起点共用一张访问状态表——已走完的节点不再出发，整张图是 O(V + E)，不是每个起点重扫一遍
/// （5000 条链几毫秒；这是在持有表级锁的时候跑的）。
pub fn any_cycle(adj: &Adjacency) -> Option<Vec<Uuid>> {
    let mut nodes: Vec<Uuid> = adj.keys().copied().collect();
    nodes.extend(adj.values().flatten().copied());
    nodes.sort_unstable();
    nodes.dedup();
    let mut color: BTreeMap<Uuid, u8> = BTreeMap::new();
    nodes.into_iter().find_map(|n| {
        if color.get(&n).copied() == Some(2) {
            return None;
        }
        find_cycle_from(adj, n, &mut color)
    })
}

/// 环上对当前身份不可见的记录，在消息里的占位文本。
pub const HIDDEN_RECORD: &str = "（无权查看的记录）";

/// 拒绝环的错误：`details.field = data.<字段 id>`（前端据此恢复原选择），`details.reason =
/// "dependency_cycle"`。`visible` 是环上对当前身份可见的记录、`names` 是其中读得出主字段文本的
/// 那些。不可见的记录在消息里用 [`HIDDEN_RECORD`] 占位、从 `details.records` 里去掉——隐藏的
/// 东西连 ID 都不给（V2-2）；`records` 保持可见段的先后顺序，首尾相同的约定只在首尾都可见时保留。
pub fn cycle_error(
    field_id: Uuid,
    cycle: &[Uuid],
    visible: &BTreeSet<Uuid>,
    names: &BTreeMap<Uuid, String>,
) -> AppError {
    let shown: Vec<String> = cycle
        .iter()
        .map(|id| {
            names
                .get(id)
                .filter(|_| visible.contains(id))
                .cloned()
                .unwrap_or_else(|| HIDDEN_RECORD.to_string())
        })
        .collect();
    let message = if cycle.len() == 2 {
        "任务不能以自己为前置".to_string()
    } else {
        format!("会形成循环依赖：{}", shown.join(" → "))
    };
    let records: Vec<Uuid> = cycle
        .iter()
        .copied()
        .filter(|id| visible.contains(id))
        .collect();
    AppError::new(ErrorCode::DependencyCycle, message).with_details(serde_json::json!({
        "field": format!("data.{field_id}"),
        "reason": "dependency_cycle",
        "records": records,
    }))
}

/// 字段能不能当甘特的前置字段（合同 API-M7 §1.7）：本表、多条、单向的 link。
pub fn usable_as_predecessor(field: &FieldDef, table_id: Uuid) -> bool {
    if field.invalidated || !field.ty.is_link() {
        return false;
    }
    match field.link_options() {
        Some((target, false, None)) => target == table_id && field.link_multiple() == Some(true),
        _ => false,
    }
}

/// 一条任务在比较时用到的日期（都是视图时区下的本地日；结束日含当日）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskDates {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
}

/// 事件接口给的 start / end 字符串落到本地日：`all_day`（date 字段）是 `YYYY-MM-DD` 原样；
/// 否则是 RFC3339，按 `tz` 换到本地日。整日结束边界与 X1 / events 同一口径：都在视图时区划日界。
pub fn anchor_date(value: &str, all_day: bool, tz: Tz) -> Option<NaiveDate> {
    if all_day {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
    } else {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|t| t.with_timezone(&tz).date_naive())
    }
}

/// 按关系与缓冲算后继最早可以落在哪一天；前置那一端的锚点缺失返回 `None`（不比较）。
pub fn earliest_allowed(
    kind: DependencyKind,
    predecessor: TaskDates,
    lag_days: i32,
) -> Option<NaiveDate> {
    let anchor = if kind.predecessor_uses_end() {
        predecessor.end
    } else {
        predecessor.start
    }?;
    anchor.checked_add_signed(Duration::days(i64::from(lag_days)))
}

/// 一次冲突：后继的锚点早于允许的最早日。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub earliest: NaiveDate,
    pub actual: NaiveDate,
}

/// 两端日期齐全时比较；缺任一端 → `None`（日期缺失不参与冲突比较）。
pub fn conflict_of(
    kind: DependencyKind,
    lag_days: i32,
    predecessor: TaskDates,
    successor: TaskDates,
) -> Option<Conflict> {
    let earliest = earliest_allowed(kind, predecessor, lag_days)?;
    let actual = if kind.successor_uses_end() {
        successor.end
    } else {
        successor.start
    }?;
    (actual < earliest).then_some(Conflict { earliest, actual })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn id(n: u8) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }

    fn adj(edges: &[(u8, u8)]) -> Adjacency {
        let mut m = Adjacency::new();
        for (a, b) in edges {
            m.entry(id(*a)).or_default().push(id(*b));
        }
        m
    }

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    // V2-1 图算法：A→B→C 后加入 C→A 必须失败
    #[test]
    fn v2_1_chain_then_closing_edge_is_a_cycle() {
        let g = adj(&[(1, 2), (2, 3)]);
        assert_eq!(find_cycle(&g, id(1)), None);
        assert_eq!(any_cycle(&g), None);
        let closed = adj(&[(1, 2), (2, 3), (3, 1)]);
        assert_eq!(
            find_cycle(&closed, id(3)),
            Some(vec![id(3), id(1), id(2), id(3)])
        );
        assert_eq!(any_cycle(&closed), Some(vec![id(1), id(2), id(3), id(1)]));
    }

    #[test]
    fn v2_1_self_loop_and_diamond() {
        let g = adj(&[(1, 1)]);
        assert_eq!(find_cycle(&g, id(1)), Some(vec![id(1), id(1)]));
        // 菱形不是环：A→B、A→C、B→D、C→D
        let diamond = adj(&[(1, 2), (1, 3), (2, 4), (3, 4)]);
        assert_eq!(any_cycle(&diamond), None);
        // 多个前置里只有一条成环
        let mixed = adj(&[(1, 2), (1, 3), (3, 1)]);
        assert_eq!(find_cycle(&mixed, id(1)), Some(vec![id(1), id(3), id(1)]));
    }

    #[test]
    fn v2_1_long_chain_is_scanned_once_in_bounded_time_and_reverse_edge_is_found() {
        let mut edges = Vec::new();
        for n in 0..5000u32 {
            edges.push((n, n + 1));
        }
        let mut g = Adjacency::new();
        for (a, b) in &edges {
            g.entry(Uuid::from_u128(u128::from(*a)))
                .or_default()
                .push(Uuid::from_u128(u128::from(*b)));
        }
        assert_eq!(find_cycle(&g, Uuid::from_u128(0)), None);
        // 整张图扫一遍：5000 条链在几毫秒内（这是在持有表级锁的时候跑的），上限 200 ms 留给慢机器
        let started = std::time::Instant::now();
        assert_eq!(any_cycle(&g), None);
        let plain = started.elapsed();
        g.entry(Uuid::from_u128(5000))
            .or_default()
            .push(Uuid::from_u128(0));
        let started = std::time::Instant::now();
        let found = any_cycle(&g);
        let closed = started.elapsed();
        // 从 id 最小的节点出发、沿边方向、首尾相同：整条链都成了环体
        let whole: Vec<Uuid> = (0..=5000u32)
            .chain([0])
            .map(|n| Uuid::from_u128(u128::from(n)))
            .collect();
        assert_eq!(
            found,
            Some(whole),
            "从 id 最小的节点出发、沿边方向、首尾相同"
        );
        assert!(
            plain.as_millis() < 200 && closed.as_millis() < 200,
            "any_cycle 线性：无环 {plain:?}、有环 {closed:?}"
        );
        // 环挂在一个更小的非环节点后面：从小节点出发也找得到；走完的节点不会再扫
        let tail = adj(&[(0, 5), (5, 6), (6, 5)]);
        assert_eq!(any_cycle(&tail), Some(vec![id(5), id(6), id(5)]));
    }

    #[test]
    fn v2_1_cycle_error_details() {
        let visible: BTreeSet<Uuid> = [id(1), id(2)].into_iter().collect();
        let err = cycle_error(
            id(7),
            &[id(1), id(2), id(1)],
            &visible,
            &[(id(1), "甲".to_string()), (id(2), "乙".to_string())]
                .into_iter()
                .collect(),
        );
        assert_eq!(err.code, ErrorCode::DependencyCycle);
        assert_eq!(err.message, "会形成循环依赖：甲 → 乙 → 甲");
        let d = err.details.unwrap();
        assert_eq!(d["field"], format!("data.{}", id(7)));
        assert_eq!(d["reason"], "dependency_cycle");
        let self_loop = cycle_error(
            id(7),
            &[id(1), id(1)],
            &[id(1)].into_iter().collect(),
            &BTreeMap::new(),
        );
        assert_eq!(self_loop.message, "任务不能以自己为前置");
    }

    /// review-v2 HIGH-1：环上有当前身份看不见的记录 → 消息里占位、ID 不进 details；首尾相同的
    /// 约定只在首尾都可见时保留。
    #[test]
    fn v2_2_cycle_error_hides_invisible_records() {
        let names: BTreeMap<Uuid, String> = [(id(1), "甲".into()), (id(3), "丙".into())]
            .into_iter()
            .collect();
        let visible: BTreeSet<Uuid> = [id(1), id(3)].into_iter().collect();
        // 甲 → 丁(隐藏) → 丙 → 甲
        let err = cycle_error(id(7), &[id(1), id(4), id(3), id(1)], &visible, &names);
        assert_eq!(
            err.message,
            format!("会形成循环依赖：甲 → {HIDDEN_RECORD} → 丙 → 甲")
        );
        let d = err.details.unwrap();
        assert_eq!(d["records"], serde_json::json!([id(1), id(3), id(1)]));
        assert!(!d.to_string().contains(&id(4).to_string()));

        // 环起点被藏：首尾的 丁 都去掉，不再补一个假的首尾相同
        let err = cycle_error(id(7), &[id(4), id(1), id(4)], &visible, &names);
        assert_eq!(
            err.message,
            format!("会形成循环依赖：{HIDDEN_RECORD} → 甲 → {HIDDEN_RECORD}")
        );
        assert_eq!(err.details.unwrap()["records"], serde_json::json!([id(1)]));

        // 行可见但主字段隐藏：名字读不出来照样占位，ID 可以给
        let err = cycle_error(id(7), &[id(1), id(3), id(1)], &visible, &BTreeMap::new());
        assert_eq!(
            err.message,
            format!("会形成循环依赖：{HIDDEN_RECORD} → {HIDDEN_RECORD} → {HIDDEN_RECORD}")
        );
        assert_eq!(
            err.details.unwrap()["records"],
            serde_json::json!([id(1), id(3), id(1)])
        );
    }

    // V2-2 数据：A 结束第 5 日、FS 缓冲 2 天 → 按结束锚点 +2 天判断：第 6 日冲突、第 7 日合法
    #[test]
    fn v2_2_fs_lag_two_days_boundary() {
        let a = TaskDates {
            start: Some(day("2026-01-01")),
            end: Some(day("2026-01-05")),
        };
        let b6 = TaskDates {
            start: Some(day("2026-01-06")),
            end: None,
        };
        let b7 = TaskDates {
            start: Some(day("2026-01-07")),
            end: None,
        };
        assert_eq!(
            conflict_of(DependencyKind::FS, 2, a, b6),
            Some(Conflict {
                earliest: day("2026-01-07"),
                actual: day("2026-01-06")
            })
        );
        assert_eq!(conflict_of(DependencyKind::FS, 2, a, b7), None);
        // 缓冲 0：后继可以与前置同日结束 / 开始（日历日口径，不隐含 +1）
        let b5 = TaskDates {
            start: Some(day("2026-01-05")),
            end: None,
        };
        assert_eq!(conflict_of(DependencyKind::FS, 0, a, b5), None);
        let b4 = TaskDates {
            start: Some(day("2026-01-04")),
            end: None,
        };
        assert_eq!(
            conflict_of(DependencyKind::FS, 0, a, b4).unwrap().earliest,
            day("2026-01-05")
        );
    }

    #[test]
    fn v2_2_four_kinds_use_their_own_anchors() {
        let a = TaskDates {
            start: Some(day("2026-03-02")),
            end: Some(day("2026-03-06")),
        };
        // SS：比前置开始 + lag 与后继开始
        let ss_ok = TaskDates {
            start: Some(day("2026-03-04")),
            end: None,
        };
        let ss_bad = TaskDates {
            start: Some(day("2026-03-03")),
            end: None,
        };
        assert_eq!(conflict_of(DependencyKind::SS, 2, a, ss_ok), None);
        assert_eq!(
            conflict_of(DependencyKind::SS, 2, a, ss_bad).unwrap(),
            Conflict {
                earliest: day("2026-03-04"),
                actual: day("2026-03-03")
            }
        );
        // FF：比前置结束 + lag 与后继结束
        let ff_ok = TaskDates {
            start: None,
            end: Some(day("2026-03-09")),
        };
        let ff_bad = TaskDates {
            start: None,
            end: Some(day("2026-03-08")),
        };
        assert_eq!(conflict_of(DependencyKind::FF, 3, a, ff_ok), None);
        assert_eq!(
            conflict_of(DependencyKind::FF, 3, a, ff_bad).unwrap(),
            Conflict {
                earliest: day("2026-03-09"),
                actual: day("2026-03-08")
            }
        );
        // SF：比前置开始 + lag 与后继结束
        let sf_ok = TaskDates {
            start: None,
            end: Some(day("2026-03-02")),
        };
        let sf_bad = TaskDates {
            start: None,
            end: Some(day("2026-03-01")),
        };
        assert_eq!(conflict_of(DependencyKind::SF, 0, a, sf_ok), None);
        assert!(conflict_of(DependencyKind::SF, 0, a, sf_bad).is_some());
        // 缺日期不比较：前置缺锚点 / 后继缺锚点
        let no_end = TaskDates {
            start: Some(day("2026-03-02")),
            end: None,
        };
        assert_eq!(conflict_of(DependencyKind::FF, 0, no_end, ff_bad), None);
        assert_eq!(conflict_of(DependencyKind::FF, 0, a, ss_ok), None);
    }

    #[test]
    fn v2_2_negative_lag_means_overlap_and_weekends_count() {
        // 负缓冲 = 允许重叠 2 天：A 3/6 结束，FS -2 → 后继最早 3/4
        let a = TaskDates {
            start: Some(day("2026-03-02")),
            end: Some(day("2026-03-06")),
        };
        let overlap_ok = TaskDates {
            start: Some(day("2026-03-04")),
            end: None,
        };
        let overlap_bad = TaskDates {
            start: Some(day("2026-03-03")),
            end: None,
        };
        assert_eq!(conflict_of(DependencyKind::FS, -2, a, overlap_ok), None);
        assert_eq!(
            conflict_of(DependencyKind::FS, -2, a, overlap_bad)
                .unwrap()
                .earliest,
            day("2026-03-04")
        );
        // 周末照常计入：周五 3/6 结束、FS 3 天 → 最早周一是 3/9 而不是跳过周末
        assert_eq!(
            earliest_allowed(DependencyKind::FS, a, 3),
            Some(day("2026-03-09"))
        );
        assert_eq!(weekday_no(day("2026-03-06")), 5);
        assert_eq!(weekday_no(day("2026-03-09")), 1);
    }

    fn weekday_no(d: NaiveDate) -> u32 {
        d.weekday().num_days_from_monday() + 1
    }

    #[test]
    fn v2_2_date_time_anchors_follow_view_time_zone_including_dst() {
        // 上海：UTC 16:30 已经是次日 00:30
        let sh = chrono_tz::Asia::Shanghai;
        assert_eq!(
            anchor_date("2026-03-06T16:30:00Z", false, sh),
            Some(day("2026-03-07"))
        );
        assert_eq!(anchor_date("2026-03-06", true, sh), Some(day("2026-03-06")));
        // 纽约 2026-03-08 春令时开始（02:00 → 03:00）：当天 07:00Z 是 EST(-5) 02:00→ 调成 03:00 EDT，仍是 3/8
        let ny = chrono_tz::America::New_York;
        assert_eq!(
            anchor_date("2026-03-08T07:00:00Z", false, ny),
            Some(day("2026-03-08"))
        );
        // 调表前一天 07:00Z 还是 02:00 EST，也是当天；前一天 04:59Z = 前一晚 23:59
        assert_eq!(
            anchor_date("2026-03-08T04:59:00Z", false, ny),
            Some(day("2026-03-07"))
        );
        // 用同一个时刻按上海算是 3/8：整日结束边界随视图时区走
        assert_eq!(
            anchor_date("2026-03-08T04:59:00Z", false, sh),
            Some(day("2026-03-08"))
        );
        // 坏值 → None
        assert_eq!(anchor_date("not-a-date", true, sh), None);
        assert_eq!(anchor_date("2026-13-40", true, sh), None);
    }

    #[test]
    fn kind_parses_and_defaults() {
        assert_eq!(DependencyKind::default(), DependencyKind::FS);
        assert_eq!(DependencyKind::parse("SS"), Some(DependencyKind::SS));
        assert_eq!(DependencyKind::parse("XX"), None);
        assert_eq!(
            serde_json::to_string(&DependencyKind::SF).unwrap(),
            "\"SF\""
        );
    }
}
