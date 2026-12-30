//! 外发队列认领与访问权限复核；SMTP / 机器人协议由 mt-notify 适配。
use std::time::Duration;

use mt_core::settings::NotificationSettings;
use mt_db::{
    Pools,
    auth::AccountStatus,
    notification_deliveries::{self, ClaimedDelivery},
};

pub async fn deliver_once(
    pools: &Pools,
    client: &reqwest::Client,
    settings: &NotificationSettings,
    batch: usize,
) -> Result<usize, mt_core::error::AppError> {
    let claimed = notification_deliveries::claim_due(&pools.meta, batch as i64, settings).await?;
    let count = claimed.len();
    let mut tasks = tokio::task::JoinSet::new();
    for delivery in claimed {
        let pools = pools.clone();
        let client = client.clone();
        let settings = settings.clone();
        tasks.spawn(async move {
            let id = delivery.id;
            let attempts = delivery.attempts;
            let (result, retryable) = send(&pools, &client, &settings, delivery).await;
            let status = result.as_ref().map(|_| ()).map_err(|e| e.as_str());
            if let Err(e) =
                notification_deliveries::finish(&pools.meta, id, attempts, status, retryable).await
            {
                tracing::error!(delivery=%id, error=%e, "通知投递状态写回失败");
            }
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Err(e) = joined {
            tracing::error!(error=%e, "通知投递任务异常退出");
        }
    }
    Ok(count)
}

async fn send(
    pools: &Pools,
    client: &reqwest::Client,
    settings: &NotificationSettings,
    delivery: ClaimedDelivery,
) -> (Result<(), String>, bool) {
    match delivery.channel.as_str() {
        "email" => {
            let Some(user_id) = delivery.recipient_id else {
                return (Err("收件人无效".into()), false);
            };
            let workspace = match mt_db::bases::workspace_of(&pools.meta, delivery.base_id).await {
                Ok(Some(workspace)) => workspace,
                _ => return (Err("数据空间已删除".into()), false),
            };
            let role = match mt_db::auth::member_role(&pools.meta, workspace, user_id).await {
                Ok(Some(role)) => role,
                _ => return (Err("收件人已不在数据空间".into()), false),
            };
            if mt_db::permissions::require_full(&pools.meta, role, Some(delivery.base_id))
                .await
                .is_err()
            {
                return (Err("收件人当前的数据权限不足，未发送邮件".into()), false);
            }
            let user = match mt_db::auth::user_by_id(&pools.meta, user_id).await {
                Ok(Some(user)) if user.status == AccountStatus::Active => user,
                _ => return (Err("收件人已停用或不存在".into()), false),
            };
            let Some(address) = user.email else {
                return (Err("收件人没有邮箱地址".into()), false);
            };
            let result = tokio::time::timeout(
                Duration::from_secs(settings.smtp.timeout_secs.clamp(1, 60) as u64),
                mt_notify::send_email(
                    &settings.smtp,
                    &address,
                    &delivery.title,
                    delivery.body.as_deref().unwrap_or(""),
                ),
            )
            .await
            .map_err(|_| "SMTP 连接超时".to_string())
            .and_then(|v| v);
            let retryable = result
                .as_ref()
                .err()
                .is_some_and(|error| is_retryable(error));
            (result, retryable)
        }
        "dingtalk" => {
            let content = format!(
                "{}\n{}",
                delivery.title,
                delivery.body.as_deref().unwrap_or("")
            );
            let result = mt_notify::send_dingtalk(
                client,
                &settings.dingtalk.webhook,
                &settings.dingtalk.secret,
                &content,
            )
            .await;
            let retryable = result
                .as_ref()
                .err()
                .is_some_and(|error| is_retryable(error));
            (result, retryable)
        }
        "wecom" => {
            let content = format!(
                "{}\n{}",
                delivery.title,
                delivery.body.as_deref().unwrap_or("")
            );
            let result = mt_notify::send_wecom(client, &settings.wecom.webhook, &content).await;
            let retryable = result
                .as_ref()
                .err()
                .is_some_and(|error| is_retryable(error));
            (result, retryable)
        }
        _ => (Err("不支持的通知渠道".into()), false),
    }
}

/// SMTP / 机器人返回的错误文案里哪些算临时故障（值得退避重试）。
pub(crate) fn is_retryable(error: &str) -> bool {
    if error.contains("拒收（HTTP 5") || error.contains("SMTP 拒收（4") {
        return true;
    }
    if error.contains("拒收")
        || error.contains("无效")
        || error.contains("没有邮箱")
        || error.contains("必须一起填写")
    {
        return false;
    }
    true
}
