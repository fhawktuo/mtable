//! SMTP 与群机器人协议适配器。这里不访问数据库，API 测试与 worker 投递共用。

pub mod push;
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use mt_core::settings::{NotificationSettings, SmtpSecurity};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

/// 日报订阅检查、运行状态和邮件链接共用同一份 HTTPS 站点根地址。
pub fn report_origin() -> Option<String> {
    parse_report_origin(&std::env::var("MT_REPORT_ORIGIN").ok()?)
}

fn parse_report_origin(raw: &str) -> Option<String> {
    // URL 解析器会自动补斜线、折叠相对路径并删除换行，先约束原始输入。
    let (_, authority) = raw.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.is_empty()
        || authority.contains(['/', '\\', '@', '?', '#'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = reqwest::Url::parse(raw).ok()?;
    (url.scheme() == "https" && url.has_host()).then(|| url.origin().ascii_serialization())
}

#[test]
fn report_origin_accepts_only_https_site_roots() {
    for (raw, expected) in [
        ("https://reports.example.com", "https://reports.example.com"),
        ("HTTPS://EXAMPLE.COM:443/", "https://example.com"),
        ("https://[::1]:8443/", "https://[::1]:8443"),
    ] {
        assert_eq!(parse_report_origin(raw).as_deref(), Some(expected));
    }
    for raw in [
        "",
        "http://example.com",
        "https://",
        "https:///example.com",
        "https://:443",
        "https://example.com:invalid",
        "https://name:password@example.com",
        "https://example.com/sub/",
        "https://example.com/sub/..",
        "https://example.com?x=1",
        "https://example.com/#fragment",
        "https://example.com\n",
    ] {
        assert_eq!(parse_report_origin(raw), None, "{raw:?}");
    }
}

pub async fn test_channel(
    settings: &NotificationSettings,
    channel: &str,
    to: Option<&str>,
    client: &Client,
) -> Result<(), String> {
    match channel {
        "email" => {
            let address = to.ok_or("测试邮件需要填写收件邮箱")?;
            tokio::time::timeout(
                Duration::from_secs(settings.smtp.timeout_secs.clamp(1, 60) as u64),
                send_email(
                    &settings.smtp,
                    address,
                    "mtable 通知渠道测试",
                    "连接测试成功。",
                ),
            )
            .await
            .map_err(|_| "SMTP 连接超时".to_string())?
        }
        "dingtalk" => {
            send_dingtalk(
                client,
                &settings.dingtalk.webhook,
                &settings.dingtalk.secret,
                "mtable 通知渠道连接测试成功。",
            )
            .await
        }
        "wecom" => {
            send_wecom(
                client,
                &settings.wecom.webhook,
                "mtable 通知渠道连接测试成功。",
            )
            .await
        }
        _ => Err("渠道只能是 email / dingtalk / wecom".into()),
    }
}

pub async fn send_email(
    settings: &mt_core::settings::SmtpSettings,
    to: &str,
    title: &str,
    body: &str,
) -> Result<(), String> {
    send_message(settings, to, title, body, None).await
}

pub async fn send_pdf(
    settings: &mt_core::settings::SmtpSettings,
    to: &str,
    title: &str,
    body: &str,
    pdf: &[u8],
) -> Result<(), String> {
    send_message(settings, to, title, body, Some(pdf)).await
}

async fn send_message(
    settings: &mt_core::settings::SmtpSettings,
    to: &str,
    title: &str,
    body: &str,
    pdf: Option<&[u8]>,
) -> Result<(), String> {
    if settings.username.is_empty() != settings.password.is_empty() {
        return Err("SMTP 用户名和密码必须一起填写".into());
    }
    if !valid_address(&settings.from) || !valid_address(to) {
        return Err("邮箱地址格式无效".into());
    }
    let mut stream: Box<dyn SmtpIo> = Box::new(
        TcpStream::connect((settings.host.as_str(), settings.port as u16))
            .await
            .map_err(|_| "SMTP 连接失败".to_string())?,
    );
    if settings.security == SmtpSecurity::Tls {
        stream = tls(stream, &settings.host).await?;
    }
    expect_reply(stream.as_mut(), &[220]).await?;
    expect_reply_after(stream.as_mut(), "EHLO mtable\r\n", &[250]).await?;
    if settings.security == SmtpSecurity::StartTls {
        expect_reply_after(stream.as_mut(), "STARTTLS\r\n", &[220]).await?;
        stream = tls(stream, &settings.host).await?;
        expect_reply_after(stream.as_mut(), "EHLO mtable\r\n", &[250]).await?;
    }
    if !settings.username.is_empty() {
        let token = base64::engine::general_purpose::STANDARD
            .encode(format!("\0{}\0{}", settings.username, settings.password));
        expect_reply_after(stream.as_mut(), &format!("AUTH PLAIN {token}\r\n"), &[235]).await?;
    }
    expect_reply_after(
        stream.as_mut(),
        &format!("MAIL FROM:<{}>\r\n", settings.from),
        &[250],
    )
    .await?;
    expect_reply_after(stream.as_mut(), &format!("RCPT TO:<{to}>\r\n"), &[250, 251]).await?;
    expect_reply_after(stream.as_mut(), "DATA\r\n", &[354]).await?;
    let clean_title = title.replace(['\r', '\n'], " ");
    let subject = if clean_title.is_ascii() {
        clean_title
    } else {
        format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(clean_title)
        )
    };
    let content = match pdf {
        Some(pdf) => pdf_message_body(body, pdf),
        None => {
            let body = body.replace("\r\n", "\n").replace('\r', "\n");
            let escaped = body
                .split('\n')
                .map(|line| {
                    if line.starts_with('.') {
                        format!(".{line}")
                    } else {
                        line.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\r\n");
            format!(
                "Content-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{escaped}"
            )
        }
    };
    let message = format!(
        "From: <{}>\r\nTo: <{to}>\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\n{content}\r\n.\r\n",
        settings.from
    );
    expect_reply_after(stream.as_mut(), &message, &[250]).await?;
    let _ = expect_reply_after(stream.as_mut(), "QUIT\r\n", &[221]).await;
    Ok(())
}

fn pdf_message_body(body: &str, pdf: &[u8]) -> String {
    fn mime_base64(bytes: &[u8]) -> String {
        bytes
            .chunks(57)
            .map(|chunk| base64::engine::general_purpose::STANDARD.encode(chunk))
            .collect::<Vec<_>>()
            .join("\r\n")
    }
    format!(
        concat!(
            "Content-Type: multipart/mixed; boundary=mtable-report\r\n\r\n",
            "--mtable-report\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            "--mtable-report\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=dashboard-report.pdf\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\n{}\r\n--mtable-report--"
        ),
        mime_base64(body.as_bytes()),
        mime_base64(pdf)
    )
}

pub async fn send_dingtalk(
    client: &Client,
    webhook: &str,
    secret: &str,
    content: &str,
) -> Result<(), String> {
    let timestamp = Utc::now().timestamp_millis();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| "钉钉加签密钥无效".to_string())?;
    mac.update(format!("{timestamp}\n{secret}").as_bytes());
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    let sep = if webhook.contains('?') { '&' } else { '?' };
    let url = format!(
        "{webhook}{sep}timestamp={timestamp}&sign={}",
        percent_encode(&signature)
    );
    let response = client
        .post(url)
        .json(&json!({"msgtype":"text","text":{"content":content}}))
        .send()
        .await
        .map_err(|_| "钉钉连接失败".to_string())?;
    let status = response.status();
    let body = response
        .json::<Value>()
        .await
        .map_err(|_| format!("钉钉返回格式无效（HTTP {status}）"))?;
    if status.is_success() && body.get("errcode").and_then(Value::as_i64) == Some(0) {
        Ok(())
    } else {
        Err(format!(
            "钉钉拒收（HTTP {status}）：{}",
            body.get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("未知原因")
        ))
    }
}

pub async fn send_wecom(client: &Client, webhook: &str, content: &str) -> Result<(), String> {
    let response = client
        .post(webhook)
        .json(&json!({"msgtype":"text","text":{"content":content}}))
        .send()
        .await
        .map_err(|e| {
            format!(
                "企业微信连接失败（{}）",
                e.status().map(|s| s.as_u16()).unwrap_or_default()
            )
        })?;
    let status = response.status();
    let body = response
        .json::<Value>()
        .await
        .map_err(|_| format!("企业微信返回格式无效（HTTP {status}）"))?;
    if status.is_success() && body.get("errcode").and_then(Value::as_i64) == Some(0) {
        Ok(())
    } else {
        Err(format!(
            "企业微信拒收（HTTP {status}）：{}",
            body.get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("未知原因")
        ))
    }
}

/// 单个邮箱地址（RFC 5322 的实用子集：一个 `@`，两边都不空，域名带点）。
pub fn valid_address(address: &str) -> bool {
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && address.matches('@').count() == 1
        && address.len() <= 254
        && address
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'\\' | b'"'))
}

fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

trait SmtpIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> SmtpIo for T {}

async fn tls(stream: Box<dyn SmtpIo>, host: &str) -> Result<Box<dyn SmtpIo>, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // 优先复用进程现有配置。SMTP 也可能在其他客户端初始化前独立运行。
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| {
            #[expect(deprecated, reason = "与工作区的 S3 和 LDAP 一致，使用 ring 后端")]
            let ring = rustls::crypto::ring::default_provider();
            ring.into()
        });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| "SMTP TLS 协议配置无效".to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| "SMTP 主机名无效".to_string())?;
    TlsConnector::from(std::sync::Arc::new(config))
        .connect(name, stream)
        .await
        .map(|s| Box::new(s) as Box<dyn SmtpIo>)
        .map_err(|_| "SMTP TLS 握手失败".into())
}

async fn expect_reply_after(
    stream: &mut dyn SmtpIo,
    command: &str,
    accepted: &[u16],
) -> Result<(), String> {
    stream
        .write_all(command.as_bytes())
        .await
        .map_err(|_| "SMTP 写入失败".to_string())?;
    stream
        .flush()
        .await
        .map_err(|_| "SMTP 写入失败".to_string())?;
    expect_reply(stream, accepted).await
}

async fn expect_reply(stream: &mut dyn SmtpIo, accepted: &[u16]) -> Result<(), String> {
    let mut bytes = 0usize;
    let code = loop {
        let mut line = Vec::new();
        loop {
            let byte = stream
                .read_u8()
                .await
                .map_err(|_| "SMTP 连接中断".to_string())?;
            line.push(byte);
            bytes += 1;
            if byte == b'\n' {
                break;
            }
            if bytes > 8192 {
                return Err("SMTP 响应过长".into());
            }
        }
        let text = String::from_utf8_lossy(&line);
        let code = text
            .get(..3)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| "SMTP 响应格式无效".to_string())?;
        if text.as_bytes().get(3) != Some(&b'-') {
            break code;
        }
    };
    if accepted.contains(&code) {
        Ok(())
    } else {
        Err(format!("SMTP 拒收（{code}）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn smtp_tls_rejects_plaintext_peer() {
        let (stream, mut peer) = tokio::io::duplex(4096);
        peer.write_all(b"220 SMTP ready\r\n").await.unwrap();
        peer.shutdown().await.unwrap();
        let result = tls(Box::new(stream), "smtp.example.org").await;
        assert!(matches!(result, Err(message) if message == "SMTP TLS 握手失败"));
    }

    #[tokio::test]
    async fn plain_smtp_sends_utf8_and_dot_stuffs_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(stream);
            io.get_mut().write_all(b"220 test ready\r\n").await.unwrap();
            let mut message = String::new();
            loop {
                let mut line = String::new();
                io.read_line(&mut line).await.unwrap();
                let command = line.trim_end();
                match command {
                    "DATA" => {
                        io.get_mut().write_all(b"354 send data\r\n").await.unwrap();
                        loop {
                            let mut data_line = String::new();
                            io.read_line(&mut data_line).await.unwrap();
                            if data_line == ".\r\n" {
                                break;
                            }
                            message.push_str(&data_line);
                        }
                        io.get_mut().write_all(b"250 queued\r\n").await.unwrap();
                    }
                    "QUIT" => {
                        io.get_mut().write_all(b"221 bye\r\n").await.unwrap();
                        break;
                    }
                    _ => io.get_mut().write_all(b"250 ok\r\n").await.unwrap(),
                }
            }
            message
        });
        let settings = mt_core::settings::SmtpSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: i64::from(port),
            security: SmtpSecurity::Plain,
            username: String::new(),
            password: String::new(),
            from: "sender@example.test".into(),
            timeout_secs: 2,
        };
        send_email(&settings, "to@example.test", "预算超支", "第一行\n.第二行")
            .await
            .unwrap();
        let message = server.await.unwrap();
        assert!(message.contains("Subject: =?UTF-8?B?"));
        assert!(message.contains("..第二行"));
    }

    #[test]
    fn email_addresses_cannot_inject_smtp_commands_or_headers() {
        for value in ["", "no-at-sign", "a@b\r\nQUIT", "a@@b", "a<b@c"] {
            assert!(!valid_address(value), "{value:?}");
        }
        assert!(valid_address("sender@example.test"));
    }

    #[test]
    fn report_pdf_is_encoded_as_a_separate_mime_part() {
        let body = pdf_message_body("日报\n.", b"%PDF-fixture");
        assert!(body.contains("multipart/mixed; boundary=mtable-report"));
        let attachment = body.split("filename=dashboard-report.pdf").nth(1).unwrap();
        let encoded = attachment
            .split("\r\n\r\n")
            .nth(1)
            .unwrap()
            .split("\r\n")
            .next()
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            b"%PDF-fixture"
        );
    }
}
