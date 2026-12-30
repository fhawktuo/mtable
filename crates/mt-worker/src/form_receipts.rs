//! X2 公开表单的访客回执（实施方案 05 · X2 步骤 2；合同 docs/API-M2.md §2.6、API-M4 §6）。
//!
//! 认领到点的回执 → 回头读记录里填写者留下的邮箱 → 固定文案发出去。
//! 邮件里只有表单标题和固定确认语，不带任何访客填写的内容；队列里也不存邮箱地址，
//! 所以记录 / 字段 / 表单删了就只能永久失败（不是错误，是回执已经没有意义）。
//! SMTP 没启用、地址格式不对 → 永久失败；连不上、临时拒收 → 与外发队列同一套退避重试。
use std::time::Duration;

use mt_core::settings::NotificationSettings;
use mt_db::{
    Pools,
    form_receipts::{self, ClaimedReceipt},
};

/// 固定确认文案：不含任何访客提交的内容（合同 X2 步骤 2）。
pub const RECEIPT_BODY: &str =
    "我们已收到您提交的内容，如有需要会尽快与您联系。\n\n此邮件由系统自动发送，请勿回复。";

pub fn receipt_subject(form_title: &str) -> String {
    format!("表单「{form_title}」提交成功")
}

/// 认领一批到点的回执并发出去；返回认领了几封。
pub async fn deliver_once(
    pools: &Pools,
    settings: &NotificationSettings,
    batch: usize,
) -> Result<usize, mt_core::error::AppError> {
    let claimed = form_receipts::claim_due(&pools.meta, batch as i64).await?;
    let count = claimed.len();
    let mut tasks = tokio::task::JoinSet::new();
    for receipt in claimed {
        let pools = pools.clone();
        let settings = settings.clone();
        tasks.spawn(async move {
            let (id, attempts) = (receipt.id, receipt.attempts);
            let (result, retryable) = send(&pools, &settings, receipt).await;
            let status = result.as_ref().map(|_| ()).map_err(|e| e.as_str());
            if let Err(e) =
                form_receipts::finish(&pools.meta, id, attempts, status, retryable).await
            {
                tracing::error!(receipt=%id, error=%e, "表单回执状态写回失败");
            }
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Err(e) = joined {
            tracing::error!(error=%e, "表单回执任务异常退出");
        }
    }
    Ok(count)
}

/// 发一封。返回 (结果, 失败是否可重试)。
async fn send(
    pools: &Pools,
    settings: &NotificationSettings,
    receipt: ClaimedReceipt,
) -> (Result<(), String>, bool) {
    // 表单还在、还配着这个回执字段吗：删了或解除回执 → 不再发
    let view = match mt_db::views::get_view(&pools.meta, receipt.view_id).await {
        Ok(v) => v,
        Err(_) => return (Err("表单已删除".into()), false),
    };
    let Some(form) = view.config.form else {
        return (Err("表单配置缺失".into()), false);
    };
    if form.receipt_email_field_id != Some(receipt.field_id) {
        return (Err("表单已取消回执".into()), false);
    }
    let schema = match mt_db::tables::load_schema(&pools.meta, receipt.table_id).await {
        Ok(s) => s,
        Err(_) => return (Err("表已删除".into()), false),
    };
    // 回执不认行级权限（收件人是访客，不是成员）：按全量范围读
    let record = match mt_db::records::get_in(
        &pools.data,
        &schema,
        receipt.record_id,
        &mt_core::scope::Scope::all(),
        chrono_tz::UTC,
    )
    .await
    {
        Ok(r) => r,
        Err(_) => return (Err("记录已删除".into()), false),
    };
    let Some(address) = record
        .data
        .get(receipt.field_id.to_string())
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (Err("记录里没有邮箱地址".into()), false);
    };
    if !mt_notify::valid_address(address) {
        return (Err("邮箱地址格式无效".into()), false);
    }
    if !settings.smtp.enabled {
        return (Err("SMTP 未启用".into()), false);
    }
    let result = tokio::time::timeout(
        Duration::from_secs(settings.smtp.timeout_secs.clamp(1, 60) as u64),
        mt_notify::send_email(
            &settings.smtp,
            address,
            &receipt_subject(&form.title),
            RECEIPT_BODY,
        ),
    )
    .await
    .map_err(|_| "SMTP 连接超时".to_string())
    .and_then(|v| v);
    let retryable = result
        .as_ref()
        .err()
        .is_some_and(|error| super::notification_delivery::is_retryable(error));
    (result, retryable)
}
