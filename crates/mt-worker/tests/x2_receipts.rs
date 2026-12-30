//! X2 表单回执（实施方案 05 · X2 步骤 2；合同 docs/API-M2.md §2.6、API-M4 §6）：真库 + 本地假 SMTP。
//!
//! SMTP 没启用 → 永久失败「SMTP 未启用」；连不上 → 放回队列退避（可重试）；本地假服务 → sent，
//! 收件人是记录里填的邮箱、正文是固定文案且不含访客填写的内容；表单取消回执后不再发；
//! 同一张表单一小时 30 封封顶；过保留期的终态行被清理。需要 TEST_DATABASE_URL，没设则跳过。

use std::{sync::Arc, time::Duration};

use chrono::Utc;
use mt_core::{
    meta::{CreateBase, CreateTable, CreateView, PatchView, ViewKind},
    query::Maybe,
    settings::{NotificationSettings, SmtpSecurity, SmtpSettings},
};
use mt_db::{
    DEFAULT_ACTOR, Pools, bases,
    bootstrap::DEFAULT_WORKSPACE_ID,
    capture::WriteCtx,
    form_receipts::{self, NewReceipt},
    records, tables, views,
};
use mt_worker::form_receipts::{RECEIPT_BODY, deliver_once};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};
use uuid::Uuid;

async fn rig() -> Option<(Arc<Pools>, Uuid)> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    assert!(
        url.rsplit('/').next().unwrap_or("").ends_with("_test"),
        "测试库名得以 _test 结尾"
    );
    let cfg = mt_db::DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    mt_db::migrate::run(&pools.ddl).await.expect("migrate");
    let actor = mt_db::ensure_default_workspace(&pools.meta).await.unwrap();
    // 认领是全库的：别的测试二进制留下的排队回执会混进这里的计数，先清场
    sqlx::query("DELETE FROM mt_meta.form_receipt")
        .execute(&pools.meta)
        .await
        .unwrap();
    Some((pools, actor.user_id))
}

/// 一张带邮箱字段的表 + 一张配好回执字段的表单视图。返回 (视图 id, 邮箱字段 id, 表 id, Base id)。
async fn form(pools: &Pools, user: Uuid, name: &str) -> (Uuid, Uuid, Uuid, Uuid) {
    let tag = &Uuid::now_v7().simple().to_string()[26..];
    let base = bases::create(
        &pools.meta,
        DEFAULT_WORKSPACE_ID,
        user,
        CreateBase {
            name: format!("X2 {name} {tag}"),
            icon: None,
            color: None,
        },
    )
    .await
    .unwrap();
    let input: CreateTable = serde_json::from_value(serde_json::json!({
        "name": "报名",
        "primaryFieldName": "标题",
        "fields": [{ "name": "邮箱", "type": "singleLineText", "options": { "format": "email" } }]
    }))
    .unwrap();
    let table = tables::create(&pools.meta, &pools.ddl, base.id, user, input)
        .await
        .unwrap();
    let email = table
        .schema()
        .fields
        .iter()
        .find(|f| f.name == "邮箱")
        .unwrap()
        .id;
    let view = views::create_view(
        &pools.meta,
        table.id,
        user,
        CreateView {
            kind: ViewKind::Form,
            name: "报名表单".into(),
            config: None,
        },
    )
    .await
    .unwrap();
    set_receipt(pools, view.id, Some(email)).await;
    (view.id, email, table.id, base.id)
}

/// 改表单配置：回执字段设成给的（None = 不发回执）。
async fn set_receipt(pools: &Pools, view_id: Uuid, field: Option<Uuid>) {
    let view = views::get_view(&pools.meta, view_id).await.unwrap();
    let mut form = view.config.form.clone().expect("表单视图");
    form.receipt_email_field_id = field;
    let config = serde_json::json!({ "form": form });
    tables::patch_view(
        &pools.meta,
        view_id,
        PatchView {
            name: Maybe::Skip,
            config: Some(config.as_object().cloned().unwrap()),
            config_version: None,
        },
    )
    .await
    .unwrap();
}

/// 访客提交一行（标题 + 邮箱）并入队回执，返回记录 id。
async fn submit(pools: &Pools, f: &(Uuid, Uuid, Uuid, Uuid), title: &str, mail: &str) -> Uuid {
    let (view_id, email, table_id, base_id) = *f;
    let schema = tables::load_schema(&pools.meta, table_id).await.unwrap();
    let title_field = schema
        .fields
        .iter()
        .find(|fd| fd.name == "标题")
        .unwrap()
        .id;
    let rec = records::insert(
        &pools.data,
        &schema,
        WriteCtx::from(DEFAULT_ACTOR),
        serde_json::json!({ title_field.to_string(): title, email.to_string(): mail }),
    )
    .await
    .unwrap();
    let queued = form_receipts::enqueue(
        &pools.meta,
        &NewReceipt {
            record_id: rec.id,
            table_id,
            field_id: email,
            view_id,
            base_id,
        },
    )
    .await
    .unwrap();
    assert!(queued, "第一次入队应成功");
    rec.id
}

/// (status, attempts, error)
async fn row(pools: &Pools, record_id: Uuid) -> (String, i32, Option<String>) {
    sqlx::query_as::<_, (String, i32, Option<String>)>(
        "SELECT status, attempts, error FROM mt_meta.form_receipt WHERE record_id = $1",
    )
    .bind(record_id)
    .fetch_one(&pools.meta)
    .await
    .unwrap()
}

fn smtp(enabled: bool, port: u16) -> NotificationSettings {
    NotificationSettings {
        smtp: SmtpSettings {
            enabled,
            host: "127.0.0.1".into(),
            port: port as i64,
            security: SmtpSecurity::Plain,
            username: String::new(),
            password: String::new(),
            from: "mtable@example.test".into(),
            timeout_secs: 3,
        },
        ..Default::default()
    }
}

/// 本地假 SMTP：把整段会话原文（收到的一切）发给通道。
async fn fake_smtp() -> (u16, mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let (r, mut w) = sock.into_split();
                let mut r = BufReader::new(r);
                w.write_all(b"220 test ready\r\n").await.unwrap();
                let mut seen = String::new();
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    seen.push_str(&line);
                    if line.starts_with("DATA") {
                        w.write_all(b"354 send data\r\n").await.unwrap();
                        let mut body_line = String::new();
                        loop {
                            body_line.clear();
                            if r.read_line(&mut body_line).await.unwrap_or(0) == 0 {
                                break;
                            }
                            seen.push_str(&body_line);
                            if body_line == ".\r\n" {
                                break;
                            }
                        }
                        w.write_all(b"250 queued\r\n").await.unwrap();
                    } else if line.starts_with("QUIT") {
                        w.write_all(b"221 bye\r\n").await.unwrap();
                        break;
                    } else {
                        w.write_all(b"250 ok\r\n").await.unwrap();
                    }
                }
                let _ = tx.send(seen);
            });
        }
    });
    (port, rx)
}

/// 一个现在没人监听的端口。
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn x2_receipt_lifecycle() {
    let Some((pools, user)) = rig().await else {
        return;
    };
    let f = form(&pools, user, "回执").await;

    // SMTP 没启用：永久失败，不重试
    let r1 = submit(&pools, &f, "甲", "one@example.test").await;
    assert_eq!(deliver_once(&pools, &smtp(false, 25), 10).await.unwrap(), 1);
    assert_eq!(
        row(&pools, r1).await,
        ("failed".into(), 1, Some("SMTP 未启用".into()))
    );

    // 连不上：放回队列，退避后再试
    let r2 = submit(&pools, &f, "乙", "two@example.test").await;
    assert_eq!(
        deliver_once(&pools, &smtp(true, closed_port()), 10)
            .await
            .unwrap(),
        1
    );
    let (status, attempts, error) = row(&pools, r2).await;
    assert_eq!((status.as_str(), attempts), ("queued", 1));
    assert!(
        error.as_deref().unwrap().contains("SMTP 连接失败"),
        "{error:?}"
    );
    // 没到点：认领不到
    assert_eq!(
        deliver_once(&pools, &smtp(true, closed_port()), 10)
            .await
            .unwrap(),
        0
    );
    // 一直连不上：每次退避到点后再认领，第 5 次失败后终态 failed，之后不再认领
    for attempt in 2..=5 {
        sqlx::query("UPDATE mt_meta.form_receipt SET next_attempt_at = now() WHERE record_id = $1")
            .bind(r2)
            .execute(&pools.meta)
            .await
            .unwrap();
        assert_eq!(
            deliver_once(&pools, &smtp(true, closed_port()), 10)
                .await
                .unwrap(),
            1,
            "第 {attempt} 次重试"
        );
    }
    let (status, attempts, error) = row(&pools, r2).await;
    assert_eq!((status.as_str(), attempts), ("failed", 5));
    assert!(
        error.as_deref().unwrap().contains("SMTP 连接失败"),
        "{error:?}"
    );
    sqlx::query("UPDATE mt_meta.form_receipt SET next_attempt_at = now() WHERE record_id = $1")
        .bind(r2)
        .execute(&pools.meta)
        .await
        .unwrap();
    assert_eq!(
        deliver_once(&pools, &smtp(true, closed_port()), 10)
            .await
            .unwrap(),
        0,
        "终态 failed 不再认领"
    );

    // 本地假服务：发出去，收件人是记录里的邮箱，正文是固定文案、不含访客填的标题
    let (port, mut rx) = fake_smtp().await;
    let r3 = submit(&pools, &f, "访客填的标题", "guest@example.test").await;
    assert_eq!(
        deliver_once(&pools, &smtp(true, port), 10).await.unwrap(),
        1
    );
    let session = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("假 SMTP 应收到会话")
        .expect("通道没关");
    // 线上是 CRLF；按文本比正文
    let wire = session.replace("\r\n", "\n");
    assert!(wire.contains("RCPT TO:<guest@example.test>"), "{wire}");
    assert!(wire.contains(RECEIPT_BODY), "{wire}");
    assert!(wire.contains("To: <guest@example.test>"), "{wire}");
    assert!(
        !wire.contains("访客填的标题"),
        "回执不能带访客填写的内容：{wire}"
    );
    assert_eq!(row(&pools, r3).await.0, "sent");

    // 记录里没邮箱 / 格式不对（字段格式事后被改掉才会出现）：永久失败
    let r4 = submit(&pools, &f, "丙", "").await;
    let r5 = submit(&pools, &f, "丁", "four@example.test").await;
    let key = tables::load_schema(&pools.meta, f.2)
        .await
        .unwrap()
        .get(f.1)
        .unwrap()
        .key
        .clone();
    sqlx::query("UPDATE mt_data.record SET data = data || jsonb_build_object($2::text, 'not-an-email'::text) WHERE id = $1")
        .bind(r5)
        .bind(key)
        .execute(&pools.data)
        .await
        .unwrap();
    assert_eq!(
        deliver_once(&pools, &smtp(true, port), 10).await.unwrap(),
        2
    );
    assert_eq!(
        row(&pools, r4).await.2.as_deref(),
        Some("记录里没有邮箱地址")
    );
    assert_eq!(row(&pools, r5).await.2.as_deref(), Some("邮箱地址格式无效"));

    // 表单取消回执：排队中的不再发
    let r6 = submit(&pools, &f, "戊", "five@example.test").await;
    set_receipt(&pools, f.0, None).await;
    assert_eq!(
        deliver_once(&pools, &smtp(true, port), 10).await.unwrap(),
        1
    );
    assert_eq!(row(&pools, r6).await.2.as_deref(), Some("表单已取消回执"));
    set_receipt(&pools, f.0, Some(f.1)).await;

    // 限频：同一张表单一小时 30 封；上面已经用了 6 封，再用另一张表单数满
    let g = form(&pools, user, "限频").await;
    let schema_g = tables::load_schema(&pools.meta, g.2).await.unwrap();
    let mut ok = 0;
    for _ in 0..31 {
        let rec = records::insert(
            &pools.data,
            &schema_g,
            WriteCtx::from(DEFAULT_ACTOR),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        if form_receipts::enqueue(
            &pools.meta,
            &NewReceipt {
                record_id: rec.id,
                table_id: g.2,
                field_id: g.1,
                view_id: g.0,
                base_id: g.3,
            },
        )
        .await
        .unwrap()
        {
            ok += 1;
        }
    }
    assert_eq!(ok, form_receipts::MAX_RECEIPTS_PER_HOUR as usize);

    // 清理：过保留期的终态行删掉，排队中的留着
    let before = Utc::now() - chrono::TimeDelta::days(2);
    sqlx::query("UPDATE mt_meta.form_receipt SET created_at = $1 WHERE view_id = ANY($2)")
        .bind(before)
        .bind(vec![f.0, g.0])
        .execute(&pools.meta)
        .await
        .unwrap();
    let pruned = form_receipts::prune(&pools.meta, Utc::now() - chrono::TimeDelta::days(1))
        .await
        .unwrap();
    assert_eq!(
        pruned, 6,
        "只清终态的：5 失败 + 1 发出；排队中的那 30 条不算"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.form_receipt WHERE view_id = $1 AND status = 'queued'",
    )
    .bind(g.0)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert_eq!(left, 30, "排队中的不受影响");
}
