use mt_core::{AppError, settings::NotificationSettings};
use mt_db::{Pools, auth, reports};

use mt_notify::report_origin;

/// 返回是否认领到任务。已记录的单份失败不会拖慢其他订阅者。
pub async fn tick(pools: &Pools, settings: &NotificationSettings) -> Result<bool, AppError> {
    let Some(i) = reports::claim(&pools.meta).await? else {
        return Ok(false);
    };
    let Ok((base, content)) = reports::render(pools, &i).await else {
        reports::finish(&pools.meta, &i, "生成失败或权限已变更", None, None).await?;
        return Ok(true);
    };
    let rendered = if i.has_pdf {
        Ok(None)
    } else {
        crate::daily_pdf::render(&i.day.to_string(), &content).await
    };
    complete(pools, settings, &i, base, &content, rendered).await?;
    Ok(true)
}

/// 只有明确要求随邮件附寄 PDF 时，渲染失败才阻止邮件。快照正文仍保留，可查看及重试。
async fn complete(
    pools: &Pools,
    settings: &NotificationSettings,
    i: &reports::Issue,
    base: uuid::Uuid,
    content: &serde_json::Value,
    rendered: Result<Option<Vec<u8>>, String>,
) -> Result<(), AppError> {
    let required = i.email && i.attach_pdf && !i.has_pdf;
    let pdf = match rendered {
        Ok(None) if required => {
            return reports::finish(
                &pools.meta,
                i,
                "缺少 PDF 渲染器，附件邮件未发送，请检查 MT_REPORT_CHROME",
                Some(content),
                None,
            )
            .await;
        }
        Ok(pdf) => pdf,
        Err(error) => {
            tracing::warn!(dashboard_id = %i.dashboard_id, %error, required, "日报 PDF 生成失败");
            if required {
                return reports::finish(
                    &pools.meta,
                    i,
                    "PDF 附件生成失败，邮件未发送，请检查浏览器和日报静态资源",
                    Some(content),
                    None,
                )
                .await;
            }
            None
        }
    };
    let mut status = "done";
    if i.email {
        status = "邮件发送失败";
        if settings.smtp.enabled
            && let Some(user) = auth::user_by_id(&pools.meta, i.user_id).await?
            && user.status == auth::AccountStatus::Active
            && let Some(email) = user.email
            && let Some(origin) = report_origin()
        {
            let body = format!(
                "{} 的汇总快照已生成，登录后可查看，保留七天。\n{origin}/bases/{base}/dashboards/{}?report={}",
                i.day, i.dashboard_id, i.day
            );
            let cached = if i.attach_pdf && i.has_pdf {
                Some(reports::pdf(&pools.meta, i.dashboard_id, i.user_id, i.day).await?)
            } else {
                None
            };
            let deliver = async {
                if i.attach_pdf {
                    let bytes = pdf
                        .as_deref()
                        .or(cached.as_deref())
                        .ok_or("日报 PDF 不可用")?;
                    mt_notify::send_pdf(&settings.smtp, &email, "仪表盘日报", &body, bytes).await
                } else {
                    mt_notify::send_email(&settings.smtp, &email, "仪表盘日报", &body).await
                }
            };
            if matches!(
                tokio::time::timeout(std::time::Duration::from_secs(60), deliver).await,
                Ok(Ok(()))
            ) {
                status = "done";
            }
        }
    }
    reports::finish(&pools.meta, i, status, Some(content), pdf.as_deref()).await
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL, a report web build and Chromium"]
async fn daily_worker_delivers_frozen_pdf_via_smtp() {
    smtp_fixture(true).await;
}

#[tokio::test]
#[ignore = "requires an isolated TEST_DATABASE_URL and MT_REPORT_ORIGIN"]
async fn daily_worker_delivers_link_without_a_pdf() {
    smtp_fixture(false).await;
}

#[cfg(test)]
async fn smtp_fixture(attach_pdf: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use mt_core::settings::{SmtpSecurity, SmtpSettings};
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let _guard = super::maintenance_tests::REPORT_QUEUE.lock().await;
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    assert!(url.ends_with("_test"));
    let origin = report_origin().expect("test HTTPS origin");
    let pools = Pools::connect(&mt_db::DbConfig::new(url, 2, 2, 1, 1).unwrap())
        .await
        .unwrap();
    mt_db::migrate::run(&pools.ddl).await.unwrap();
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    let email = format!("report-{}@example.test", mt_core::new_id());
    let user_id = mt_db::testing::add_user_for_tests(
        &pools.meta,
        mt_db::testing::TestUser {
            email: &email,
            name: "日报收件人",
            password: None,
            role: Some("admin"),
        },
    )
    .await
    .unwrap();
    let base = mt_db::bases::create(
        &pools.meta,
        actor.workspace_id,
        actor.user_id,
        serde_json::from_value(json!({"name":format!("Daily SMTP {}",mt_core::new_id())})).unwrap(),
    )
    .await
    .unwrap();
    let dash = mt_db::dashboards::create(
        &pools.meta,
        base.id,
        actor.user_id,
        serde_json::from_value(json!({"name":"SMTP Fixture"})).unwrap(),
    )
    .await
    .unwrap();
    let widget = mt_db::dashboards::create_widget(
        &pools.meta,
        dash.id,
        serde_json::from_value(
            json!({"type":"text","title":"Mail body","source":{"text":"Frozen"}}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    reports::save(
        &pools.meta,
        dash.id,
        user_id,
        chrono_tz::UTC,
        chrono::NaiveTime::MIN,
        vec![widget.id],
        (true, attach_pdf),
    )
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let receive = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut io = BufReader::new(stream);
        io.get_mut().write_all(b"220 fixture\r\n").await.unwrap();
        let mut mail = String::new();
        let mut rcpt = false;
        loop {
            let mut line = String::new();
            assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
            let reply = match line.trim_end() {
                "DATA" => {
                    assert!(rcpt);
                    io.get_mut().write_all(b"354 send data\r\n").await.unwrap();
                    loop {
                        let mut data = String::new();
                        assert_ne!(io.read_line(&mut data).await.unwrap(), 0);
                        if data == ".\r\n" {
                            break;
                        }
                        mail.push_str(&data);
                    }
                    "250 queued\r\n"
                }
                "QUIT" => {
                    io.get_mut().write_all(b"221 bye\r\n").await.unwrap();
                    return mail;
                }
                command => {
                    if let Some(address) = command.strip_prefix("RCPT TO:") {
                        assert_eq!(address.trim(), format!("<{email}>"));
                        rcpt = true;
                    }
                    "250 ok\r\n"
                }
            };
            io.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let settings = NotificationSettings {
        smtp: SmtpSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: port.into(),
            from: "sender@example.test".into(),
            security: SmtpSecurity::Plain,
            timeout_secs: 5,
            ..Default::default()
        },
        ..Default::default()
    };
    if attach_pdf {
        tick(&pools, &settings).await.unwrap();
    } else {
        let issue = reports::claim(&pools.meta).await.unwrap().unwrap();
        let (base, content) = reports::render(&pools, &issue).await.unwrap();
        complete(
            &pools,
            &settings,
            &issue,
            base,
            &content,
            Err("模拟渲染失败".into()),
        )
        .await
        .unwrap();
    }
    let mail = tokio::time::timeout(std::time::Duration::from_secs(10), receive)
        .await
        .unwrap()
        .unwrap();
    let day = chrono::Utc::now().date_naive();
    if !attach_pdf {
        assert!(mail.contains(&format!(
            "{origin}/bases/{}/dashboards/{}?report={day}",
            base.id, dash.id
        )));
        assert!(!mail.contains("Content-Type: application/pdf"));
        let (_, history) = reports::history(&pools.meta, dash.id, user_id)
            .await
            .unwrap();
        assert_eq!(history[0]["status"], "done");
        assert_eq!(history[0]["hasPdf"], false);
        assert!(history[0]["content"].is_object());
        return;
    }
    let pdf = reports::pdf(&pools.meta, dash.id, user_id, day)
        .await
        .unwrap();
    assert!(pdf.starts_with(b"%PDF-") && pdf.len() > 1000);
    let mut parts = mail.split("--mtable-report").skip(1);
    let decode = |part: &str| {
        let (_, content) = part.split_once("\r\n\r\n").unwrap();
        STANDARD
            .decode(content.lines().collect::<String>())
            .unwrap()
    };
    let body = String::from_utf8(decode(parts.next().unwrap())).unwrap();
    assert!(body.contains(&format!(
        "{origin}/bases/{}/dashboards/{}?report={day}",
        base.id, dash.id
    )));
    let attachment = parts.next().unwrap();
    assert!(attachment.contains("Content-Type: application/pdf"));
    assert_eq!(decode(attachment), pdf);
    assert!(reports::claim(&pools.meta).await.unwrap().is_none());
}

#[tokio::test]
async fn missing_or_failed_pdf_keeps_snapshot_and_only_blocks_required_attachments() {
    let Some((pools, actor, base)) = super::maintenance_tests::setup().await else {
        return;
    };
    let dash = mt_db::dashboards::create(
        &pools.meta,
        base,
        actor.user_id,
        serde_json::from_value(serde_json::json!({"name":"快照保留"})).unwrap(),
    )
    .await
    .unwrap();
    let mut issue = reports::Issue {
        dashboard_id: dash.id,
        user_id: actor.user_id,
        day: chrono::Utc::now().date_naive(),
        zone: "UTC".into(),
        widget_ids: vec![],
        email: false,
        attach_pdf: false,
        attempts: 1,
        content: None,
        has_pdf: false,
    };
    sqlx::query("INSERT INTO mt_meta.daily_report(dashboard_id,user_id,zone,send_time,widget_ids,enabled,email)
        VALUES($1,$2,'UTC','00:00','{}',false,false)")
        .bind(dash.id).bind(actor.user_id).execute(&pools.meta).await.unwrap();
    sqlx::query(
        "INSERT INTO mt_meta.daily_issue(dashboard_id,user_id,day,lease_until)
        VALUES($1,$2,$3,now()+interval '10 minutes')",
    )
    .bind(dash.id)
    .bind(actor.user_id)
    .bind(issue.day)
    .execute(&pools.meta)
    .await
    .unwrap();
    let content = serde_json::json!({"snapshot":{"title":"测试"}});
    for (attach, rendered, expected) in [
        (false, Ok(None), "done"),
        (true, Ok(None), "缺少 PDF 渲染器"),
        (false, Err("模拟失效".into()), "done"),
        (true, Err("模拟失效".into()), "PDF 附件生成失败"),
    ] {
        issue.email = attach;
        issue.attach_pdf = attach;
        complete(
            &pools,
            &NotificationSettings::default(),
            &issue,
            base,
            &content,
            rendered,
        )
        .await
        .unwrap();
        let (_, history) = reports::history(&pools.meta, dash.id, actor.user_id)
            .await
            .unwrap();
        assert_eq!(history[0]["content"], content);
        assert_eq!(history[0]["hasPdf"], false);
        assert!(
            history[0]["status"].as_str().unwrap().starts_with(expected),
            "{history:?}"
        );
    }
}
