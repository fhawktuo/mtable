//! 站内通知（合同 docs/API-M3.md §6）：自动化的 send_notification 步骤写入，每个收件人一行。
//! 写入、收件箱的读取和清理在 mt-db / mt-worker；这里只放对外的形状。

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

/// 过期通知默认保留多少天（MT_NOTIFICATION_RETENTION_DAYS）
pub const DEFAULT_RETENTION_DAYS: i64 = 90;

/// 通知是哪来的（合同 API-M4 §6）。M3 只有 automation 一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    Automation,
    /// 评论里被提及、或讨论被回复
    Mention,
    /// 关注的记录被别人改了 / 删了
    RecordUpdated,
    /// 公开表单收到新提交
    FormSubmitted,
    /// 异步导入做完了（成或败）
    ImportFinished,
    /// 异步导出的文件好了
    ExportReady,
}

impl NotificationKind {
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "automation" => Self::Automation,
            "mention" => Self::Mention,
            "record_updated" => Self::RecordUpdated,
            "form_submitted" => Self::FormSubmitted,
            "import_finished" => Self::ImportFinished,
            "export_ready" => Self::ExportReady,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automation => "automation",
            Self::Mention => "mention",
            Self::RecordUpdated => "record_updated",
            Self::FormSubmitted => "form_submitted",
            Self::ImportFinished => "import_finished",
            Self::ExportReady => "export_ready",
        }
    }
}

/// 一条站内通知（列表的元素；标记已读也返回它）。
///
/// Base 名、自动化名是读的时候关联出来的，列表要显示「哪个 Base、哪条自动化发的」，已删除的为空；
/// 不是自动化发的通知，automation_id / run_id 是空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub id: Uuid,
    pub user_id: Uuid,
    pub base_id: Uuid,
    /// Base 已删 → None
    pub base_name: Option<String>,
    pub automation_id: Option<Uuid>,
    /// 自动化已删（或不是自动化发的）→ None
    pub automation_name: Option<String>,
    pub run_id: Option<Uuid>,
    pub title: String,
    pub body: Option<String>,
    /// 点进去看的那条记录；没有链接两个都是 None
    pub table_id: Option<Uuid>,
    pub record_id: Option<Uuid>,
    pub kind: NotificationKind,
    /// 是谁引起的（当前的名字）；自动化 / 匿名表单 → None
    pub actor: Option<crate::history::ActorRef>,
    /// mention 才有
    pub comment_id: Option<Uuid>,
    /// 已读的时间；没读过 = None（键恒在，值 null）
    #[serde(serialize_with = "crate::time::ts_opt::serialize")]
    pub read_at: Option<DateTime<Utc>>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 列表接口里一条通知的样子：键是 camelCase，可空的键恒在。
    #[test]
    fn shape_is_stable() {
        let n = Notification {
            id: Uuid::nil(),
            user_id: Uuid::nil(),
            base_id: Uuid::nil(),
            base_name: Some("家庭账本".into()),
            automation_id: None,
            automation_name: None,
            run_id: None,
            title: "本月餐饮已超支".into(),
            body: None,
            table_id: Some(Uuid::nil()),
            record_id: Some(Uuid::nil()),
            kind: NotificationKind::RecordUpdated,
            actor: Some(crate::history::ActorRef {
                id: Some(Uuid::nil()),
                kind: crate::history::ActorKind::User,
                name: Some("张三".into()),
            }),
            comment_id: None,
            read_at: None,
            created_at: crate::time::parse("2026-12-11T01:02:03.456Z").unwrap(),
        };
        let v = serde_json::to_value(&n).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 16, "{v}");
        assert_eq!(v["kind"], "record_updated");
        assert_eq!(v["actor"]["name"], "张三");
        assert!(obj.contains_key("baseName") && obj.contains_key("automationId"));
        assert_eq!(v["readAt"], serde_json::Value::Null);
        assert_eq!(v["createdAt"], "2026-12-11T01:02:03.456Z");
        assert_eq!(v["title"], "本月餐饮已超支");
    }
}
