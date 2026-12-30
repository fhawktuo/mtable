//! 实时信号与推给前端的事件（合同 API-M4 §4）。
//!
//! 两层：数据库里流转的 [Signal]（pg_notify 的负载，只带定位信息）和推给浏览器的 [LiveEvent]（SSE 的一帧）。
//! 服务端每个实例一条 LISTEN 收 [Signal]，攒一小会儿合并成 [LiveEvent] 再广播。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    export::JobProgress,
    history::{ActorKind, ActorRef},
};

/// pg_notify 的频道名。
pub const CHANNEL: &str = "mt_live";

/// records.changed 里最多列多少个记录 id（多了只给 truncated = true）。
pub const MAX_RECORD_IDS: usize = 100;

/// 数据库里流转的信号：捕获触发器（记录变更）和处理函数（元数据 / 评论 / 通知 / 在场）发出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Signal {
    /// 一条记录变了（捕获触发器发）。
    Records {
        table_id: Uuid,
        record_id: Uuid,
        op: String,
        actor_id: Option<Uuid>,
        actor_kind: ActorKind,
    },
    /// 元数据变了（处理函数写完库后发）。base_id / table_id 由发送方填好。
    Meta {
        entity: String,
        op: String,
        base_id: Uuid,
        table_id: Option<Uuid>,
        id: Uuid,
        actor_id: Option<Uuid>,
        actor_kind: ActorKind,
    },
    /// 某条记录的评论变了（新建 / 改 / 删 / 解决 / 重开 / 回应）。
    Comments {
        table_id: Uuid,
        record_id: Uuid,
        comment_id: Uuid,
        op: String,
    },
    /// 某人的收件箱变了（只推给这个人）。
    Notifications { user_id: Uuid },
    /// 资料变更后，各实例清掉显示名缓存。只在后端消费。
    ProfileChanged { user_id: Uuid },
    /// 在场：某条 SSE 连接报了「我在看 / 在编辑 / 走了」。
    Presence {
        client_id: Uuid,
        table_id: Uuid,
        record_id: Option<Uuid>,
        field_id: Option<Uuid>,
        user_id: Uuid,
        state: String,
    },
    /// 某条 SSE 连接断了：它报过的一切都算走了。
    Leave { client_id: Uuid, user_id: Uuid },
    /// 导入 / 导出任务的状态或进度变了（接口、worker 发）。页面按 base_id 挑自己 Base 的；
    /// 系统任务（存储迁移 / 清理）base_id 为空，只有系统设置的存储页签看。
    Jobs {
        base_id: Option<Uuid>,
        job_id: Uuid,
        job_type: String,
        status: String,
        progress: Option<JobProgress>,
    },
    /// 系统设置改了（合同 API-M9 §3，接口 PUT 后发，带新版本号）：各实例收到后重载自己的配置副本。
    Settings { version: i64 },
}

impl Signal {
    pub fn to_payload(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn parse(payload: &str) -> Option<Signal> {
        serde_json::from_str(payload).ok()
    }
}

/// 元数据的种类（meta.changed.entity）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entity {
    Base,
    Table,
    Field,
    View,
    Dashboard,
    Widget,
    Automation,
    Webhook,
}

impl Entity {
    pub const ALL: &'static [Entity] = &[
        Entity::Base,
        Entity::Table,
        Entity::Field,
        Entity::View,
        Entity::Dashboard,
        Entity::Widget,
        Entity::Automation,
        Entity::Webhook,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Entity::Base => "base",
            Entity::Table => "table",
            Entity::Field => "field",
            Entity::View => "view",
            Entity::Dashboard => "dashboard",
            Entity::Widget => "widget",
            Entity::Automation => "automation",
            Entity::Webhook => "webhook",
        }
    }
}

/// 推给浏览器的一帧（SSE 的 data）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LiveEvent {
    /// 首连和每次重连都先来一条：前端据此全量重取。
    #[serde(rename = "ready")]
    Ready,
    /// 一张表里有记录变了（150 毫秒内的合并成一条）。
    #[serde(rename = "records.changed")]
    #[serde(rename_all = "camelCase")]
    RecordsChanged {
        table_id: Uuid,
        record_ids: Vec<Uuid>,
        truncated: bool,
        ops: BTreeMap<String, u64>,
        actor: Option<ActorRef>,
        at: chrono::DateTime<chrono::Utc>,
    },
    #[serde(rename = "records.reordered")]
    #[serde(rename_all = "camelCase")]
    RecordsReordered {
        table_id: Uuid,
        actor: Option<ActorRef>,
    },
    #[serde(rename = "meta.changed")]
    #[serde(rename_all = "camelCase")]
    MetaChanged {
        base_id: Uuid,
        table_id: Option<Uuid>,
        entity: String,
        id: Uuid,
        op: String,
        actor: Option<ActorRef>,
    },
    #[serde(rename = "comments.changed")]
    #[serde(rename_all = "camelCase")]
    CommentsChanged {
        table_id: Uuid,
        record_id: Uuid,
        comment_id: Uuid,
        op: String,
    },
    #[serde(rename = "notifications.changed")]
    NotificationsChanged,
    #[serde(rename = "presence")]
    #[serde(rename_all = "camelCase")]
    Presence {
        table_id: Uuid,
        record_id: Option<Uuid>,
        field_id: Option<Uuid>,
        user_id: Uuid,
        user_name: Option<String>,
        state: String,
    },
    /// 导入 / 导出任务的状态或进度变了（合同 API-M5 §1.5）：在这个 Base 里的人都收得到；
    /// 系统任务（存储迁移 / 清理）没有 Base，base_id 为 null（API-M9 §2.4）。
    #[serde(rename = "jobs.changed")]
    #[serde(rename_all = "camelCase")]
    JobsChanged {
        base_id: Option<Uuid>,
        job_id: Uuid,
        job_type: String,
        status: String,
        progress: Option<JobProgress>,
    },
    /// 系统设置改了（合同 API-M9 §3）：页面据此提示并重取；服务端各实例收到信号后自行重载。
    #[serde(rename = "settings.changed")]
    SettingsChanged { version: i64 },
}

impl LiveEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            LiveEvent::Ready => "ready",
            LiveEvent::RecordsChanged { .. } => "records.changed",
            LiveEvent::RecordsReordered { .. } => "records.reordered",
            LiveEvent::MetaChanged { .. } => "meta.changed",
            LiveEvent::CommentsChanged { .. } => "comments.changed",
            LiveEvent::JobsChanged { .. } => "jobs.changed",
            LiveEvent::SettingsChanged { .. } => "settings.changed",
            LiveEvent::NotificationsChanged => "notifications.changed",
            LiveEvent::Presence { .. } => "presence",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_round_trips_as_snake_case_json() {
        let s = Signal::Records {
            table_id: Uuid::nil(),
            record_id: Uuid::max(),
            op: "insert".into(),
            actor_id: None,
            actor_kind: ActorKind::System,
        };
        let json = s.to_payload();
        let want = "\"kind\":\"records\"";
        assert!(json.contains(want), "{json}");
        assert!(json.contains("\"actor_kind\":\"system\""), "{json}");
        assert_eq!(Signal::parse(&json), Some(s));
        assert_eq!(Signal::parse("not json"), None);
    }

    #[test]
    fn live_event_is_camel_case_tagged() {
        let ev = LiveEvent::RecordsChanged {
            table_id: Uuid::nil(),
            record_ids: vec![],
            truncated: false,
            ops: BTreeMap::new(),
            actor: None,
            at: chrono::DateTime::UNIX_EPOCH,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(
            json.starts_with("{\"type\":\"records.changed\",\"tableId\":"),
            "{json}"
        );
        assert_eq!(ev.kind(), "records.changed");
        assert_eq!(LiveEvent::Ready.kind(), "ready");
    }

    #[test]
    fn entities_have_stable_names() {
        for e in Entity::ALL {
            assert!(!e.as_str().is_empty());
        }
        assert_eq!(Entity::Dashboard.as_str(), "dashboard");
    }

    #[test]
    fn profile_signal_round_trips() {
        let changed = Signal::ProfileChanged {
            user_id: Uuid::nil(),
        };
        assert_eq!(Signal::parse(&changed.to_payload()), Some(changed));
    }

    #[test]
    fn settings_signal_round_trips() {
        let s = Signal::Settings { version: 7 };
        assert_eq!(Signal::parse(&s.to_payload()), Some(s));
        let ev = LiveEvent::SettingsChanged { version: 7 };
        assert!(
            serde_json::to_string(&ev)
                .unwrap()
                .starts_with("{\"type\":\"settings.changed\",\"version\":7}")
        );
        assert_eq!(ev.kind(), "settings.changed");
    }
}
