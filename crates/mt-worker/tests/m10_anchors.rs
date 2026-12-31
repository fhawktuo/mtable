//! 锚点循环（方案 docs/审计日志与防篡改方案.md "5、"6）：链头变了写锚点、钉钉见证带签名、逾期只告警一次。
//!
//! 用真库（TEST_DATABASE_URL，和别的测试二进制共用一个库，所以断言都用相对值：锚点只增不删，跨次运行也还在）。
//! 钉钉用本地假服务：收到请求就把 query 和 body 吐给测试看。

use std::sync::Arc;

use base64::Engine as _;
use chrono::{TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use mt_core::{audit::new_handle, settings::DingTalkSettings, settings::Settings};
use mt_db::{Pools, audit};
use mt_worker::anchors::{anchor_round_at, is_overdue};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use uuid::Uuid;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    Some((pools, actor.user_id))
}

async fn insert_rev(pool: &mt_db::PgPool, user: Uuid) {
    sqlx::query("INSERT INTO mt_meta.record_revision (id, table_id, record_id, op, version, actor_id, actor_kind, occurred_at) VALUES ($1, $2, $2, 'update', 1, $3, 'user', now())")
        .bind(Uuid::now_v7())
        .bind(Uuid::now_v7())
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

struct Captured {
    target: String,
    body: String,
}

/// 假的钉钉：来一个请求回一个 {errcode:0}，并把请求行和 body 发到通道里。
async fn fake_dingtalk() -> (String, mpsc::UnboundedReceiver<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + len {
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                }
                let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = String::from_utf8_lossy(&buf[header_end..header_end + len]).to_string();
                let _ = tx.send(Captured { target, body });
                let resp = "{\"errcode\":0,\"errmsg\":\"ok\"}";
                let _ = sock
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp.len(),
                            resp
                        )
                        .as_bytes(),
                    )
                    .await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (
        format!("http://127.0.0.1:{port}/robot/send?access_token=t"),
        rx,
    )
}

#[tokio::test]
async fn integrity_failure_sends_an_audit_message_only_when_enabled() {
    let (url, mut received) = fake_dingtalk().await;
    let mut cfg = Settings::default();
    let mut status = mt_core::audit::AuditStatus::empty();
    status.anchor_verification = Some(mt_core::audit::AnchorVerification {
        ok: false,
        broken: vec![3],
        head_mismatches: vec!["mcp_call".into()],
    });
    mt_worker::anchors::notify_integrity_failure(&cfg, &status, None)
        .await
        .unwrap();
    assert!(received.try_recv().is_err());
    cfg.audit.sinks.dingtalk = dingtalk(&url);
    mt_worker::anchors::notify_integrity_failure(&cfg, &status, None)
        .await
        .unwrap();
    let msg = received.recv().await.unwrap();
    assert!(msg.body.contains("审计校验发现异常"), "{}", msg.body);
    assert!(msg.body.contains("1 个锚点"), "{}", msg.body);
}

fn dingtalk(webhook: &str) -> DingTalkSettings {
    DingTalkSettings {
        enabled: true,
        webhook: webhook.to_string(),
        secret: "SECtest".into(),
    }
}

/// query 里的一个参数（已 URL 解码）。
fn query_param(target: &str, name: &str) -> Option<String> {
    target.split('?').nth(1)?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == name).then(|| {
            v.replace("%2B", "+")
                .replace("%2F", "/")
                .replace("%3D", "=")
        })
    })
}

#[tokio::test]
async fn writes_anchor_when_heads_changed_and_due() {
    let _serial = SERIAL.lock().await;
    let Some((pools, user)) = rig().await else {
        return;
    };
    let handle = new_handle();
    insert_rev(&pools.meta, user).await;
    let before = audit::latest_anchor(&pools.meta)
        .await
        .unwrap()
        .map(|a| a.seq)
        .unwrap_or(0);
    let mut cfg = Settings::default();
    cfg.audit.anchor_minutes = 1;
    let later = Utc::now() + TimeDelta::hours(2);

    let r = anchor_round_at(&pools, &cfg, &handle, None, false, later)
        .await
        .unwrap();
    let seq = r.inserted.expect("链头变了且已过节拍，要写锚点");
    assert!(seq > before, "锚点 seq 只增");
    assert!(!r.health.pending, "写完就不欠了");
    assert_eq!(r.health.latest_seq, seq);
    assert!(!r.health.overdue);
    assert!(r.health.error.is_none(), "{:?}", r.health.error);

    // 链头没变：不写
    let again = anchor_round_at(&pools, &cfg, &handle, None, false, later)
        .await
        .unwrap();
    assert!(again.inserted.is_none());

    // 句柄里有状况
    assert_eq!(handle.load().anchor.latest_seq, seq);
    assert!(handle.load().anchor.sinks.is_empty(), "没启用目标");

    // 锚点哈希能用行里的字段重算（迁移 0029；0031 后带上归档清单）
    let (ok,): (bool,) = sqlx::query_as(
        "SELECT encode(mt_meta.audit_anchor_hash(prev_hash, heads, archives, created_at), 'hex') = encode(hash, 'hex') FROM mt_meta.audit_anchor WHERE seq = $1",
    )
    .bind(seq)
    .fetch_one(&pools.meta)
    .await
    .unwrap();
    assert!(ok);
}

#[tokio::test]
async fn overdue_alerts_once_through_dingtalk() {
    let _serial = SERIAL.lock().await;
    let Some((pools, user)) = rig().await else {
        return;
    };
    let (webhook, mut rx) = fake_dingtalk().await;
    let handle = new_handle();
    let mut cfg = Settings::default();
    cfg.audit.anchor_minutes = 1_000_000; // 永远不到节拍 → 一直欠着
    cfg.audit.alert_minutes = 1;
    cfg.audit.witness_minutes = 0;
    cfg.audit.sinks.dingtalk = dingtalk(&webhook);
    // 空库里第一轮会直接写锚点（从没打过 = 该打）：那不是本用例要看的，先补一个
    if audit::latest_anchor(&pools.meta).await.unwrap().is_none() {
        insert_rev(&pools.meta, user).await;
        let mut bootstrap = cfg.clone();
        bootstrap.audit.anchor_minutes = 1;
        let initial = anchor_round_at(
            &pools,
            &bootstrap,
            &handle,
            None,
            false,
            Utc::now() + TimeDelta::hours(2),
        )
        .await
        .unwrap();
        assert!(initial.inserted.is_some());
        while rx.try_recv().is_ok() {}
    }
    insert_rev(&pools.meta, user).await;
    let soon = Utc::now() + TimeDelta::minutes(2);

    let r = anchor_round_at(&pools, &cfg, &handle, None, false, soon)
        .await
        .unwrap();
    assert!(r.inserted.is_none());
    assert!(r.health.pending);
    assert!(r.health.overdue, "链头变了 2 分钟没锚点，上限 1 分钟");
    assert!(r.alerted, "第一次逾期要告警");
    assert_eq!(r.health.sinks, vec!["dingtalk".to_string()]);
    let got = rx.recv().await.expect("要有一条告警");
    assert!(got.body.contains("审计告警"), "{}", got.body);

    // 还逾期但上一轮就逾期了：不再轰群
    let r2 = anchor_round_at(&pools, &cfg, &handle, None, r.health.overdue, soon)
        .await
        .unwrap();
    assert!(r2.health.overdue);
    assert!(!r2.alerted);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn witness_carries_a_valid_signature_and_goes_out_per_interval() {
    let _serial = SERIAL.lock().await;
    let Some((pools, _user)) = rig().await else {
        return;
    };
    let (webhook, mut rx) = fake_dingtalk().await;
    let handle = new_handle();
    let mut cfg = Settings::default();
    cfg.audit.anchor_minutes = 1_000_000;
    cfg.audit.witness_minutes = 1;
    cfg.audit.alert_minutes = 1_000_000; // 别让逾期告警混进通道
    cfg.audit.sinks.dingtalk = dingtalk(&webhook);
    let latest = audit::latest_anchor(&pools.meta).await.unwrap();

    // 钟拨快两小时：不管上一次见证是什么时候发的，这轮都该发
    let r = anchor_round_at(
        &pools,
        &cfg,
        &handle,
        None,
        false,
        Utc::now() + TimeDelta::hours(2),
    )
    .await
    .unwrap();
    if let Some(latest) = &latest {
        assert!(
            r.published_dingtalk,
            "从没发过见证，要先发一次：{:?}",
            r.health.error
        );
        let got = rx.recv().await.expect("要有一条见证");
        assert!(got.body.contains("审计见证"), "{}", got.body);
        assert!(
            got.body.contains(&format!("#{}", latest.seq)),
            "{}",
            got.body
        );
        let ts = query_param(&got.target, "timestamp").expect("带 timestamp");
        let sign = query_param(&got.target, "sign").expect("带 sign");
        let mut mac = Hmac::<Sha256>::new_from_slice(b"SECtest").unwrap();
        mac.update(format!("{ts}\nSECtest").as_bytes());
        let expected =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(
            sign, expected,
            "签名 = base64(HMAC-SHA256(secret, timestamp + 换行 + secret))"
        );
        assert_eq!(
            audit::last_published(&pools.meta, "dingtalk")
                .await
                .unwrap()
                .map(|a| a.seq),
            Some(latest.seq),
            "发过的锚点要有标记"
        );
    }

    // 刚发过（标记是库里的 now()），这轮的钟只拨 50 秒，间隔 1 分钟：不发
    let r2 = anchor_round_at(
        &pools,
        &cfg,
        &handle,
        None,
        r.health.overdue,
        Utc::now() + TimeDelta::seconds(50),
    )
    .await
    .unwrap();
    assert!(!r2.published_dingtalk);
    assert!(rx.try_recv().is_err());
}

#[test]
fn overdue_is_about_the_latest_anchor_age() {
    let now = Utc::now();
    assert!(is_overdue(None, now, 30), "从没打过锚点又欠着 = 逾期");
    let anchor = audit::Anchor {
        seq: 1,
        heads: serde_json::json!({}),
        prev_hash: "00".into(),
        hash: "ab".into(),
        created_at: now - TimeDelta::minutes(10),
        archives: serde_json::json!([]),
        published: serde_json::json!([]),
    };
    assert!(!is_overdue(Some(&anchor), now, 30));
    assert!(is_overdue(Some(&anchor), now, 9));
}
