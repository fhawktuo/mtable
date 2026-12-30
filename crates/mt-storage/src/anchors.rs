//! 审计锚点的数据库之外副本（方案 docs/审计日志与防篡改方案.md "5）：一个开了 Object Lock 的 S3 兼容桶。
//!
//! 锚点对象键 `{prefix}/anchors/{seq:012d}.json`，内容是 [AnchorInfo] 的 JSON。写入就是普通 PutObject
//! （Object Lock 桶建的时候定了保留期，之后谁都删不掉，包括拿密钥的人）；读回用 GetObject / HeadObject。
//! 这里不认识数据库：[check_external] 拿库里最新的锚点和桶里的比，结果用 mt-core 的 [ExternalCheck]。

use std::sync::Arc;

use sha2::{Digest, Sha256};

use mt_core::{
    audit::{AnchorInfo, ExternalCheck},
    error::{AppError, ErrorCode},
    settings::ObjectLockSettings,
};
use object_store::{
    ObjectStore, ObjectStoreExt, PutMode, PutOptions, PutPayload,
    aws::{AmazonS3Builder, S3ConditionalPut},
    path::Path,
};

use crate::s3::{config_invalid, describe_target, install_crypto_provider};

/// 锚点桶。只做 put / get / head，不建桶、不删、不列（权限也只该给这些）。
pub struct AnchorStore {
    s3: Arc<object_store::aws::AmazonS3>,
    target: String,
    prefix: String,
}

impl std::fmt::Debug for AnchorStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnchorStore")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// put 的结果：这次写进去了，或者桶里早就有一样的了
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutOutcome {
    Written(String),
    AlreadyThere,
}

impl AnchorStore {
    /// 按设置建实例。格式不对 → CONFIG_INVALID（details.path 指到字段）；这里不探连通性。
    pub fn from_settings(s: &ObjectLockSettings) -> Result<Self, AppError> {
        let bucket = s.bucket.trim();
        if bucket.is_empty() {
            return Err(config_invalid(
                "audit.sinks.objectLock.bucket",
                "用主锚点就得填桶名",
            ));
        }
        let key_id = s.access_key_id.trim();
        if key_id.is_empty() {
            return Err(config_invalid(
                "audit.sinks.objectLock.accessKeyId",
                "用主锚点就得填 Access Key ID",
            ));
        }
        let secret = s.secret_access_key.trim();
        if secret.is_empty() {
            return Err(config_invalid(
                "audit.sinks.objectLock.secretAccessKey",
                "用主锚点就得填 Secret Access Key",
            ));
        }
        let endpoint = s.endpoint.trim().trim_end_matches('/');
        if endpoint.starts_with("http://") && !s.allow_http {
            return Err(config_invalid(
                "audit.sinks.objectLock.allowHttp",
                "http 端点得把 allowHttp 打开",
            ));
        }
        install_crypto_provider();
        let region = s.region_or_default();
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(bucket)
            .with_region(region)
            .with_access_key_id(key_id)
            .with_secret_access_key(secret)
            .with_allow_http(s.allow_http)
            .with_virtual_hosted_style_request(!s.path_style)
            // 锚点只写一次：PutMode::Create 带上 If-None-Match: *，桶里已有同序号对象就拒绝
            .with_conditional_put(S3ConditionalPut::ETagMatch);
        if !endpoint.is_empty() {
            builder = builder.with_endpoint(endpoint);
        }
        if s.skip_tls_verify {
            builder = builder.with_client_options(
                object_store::ClientOptions::new().with_allow_invalid_certificates(true),
            );
        }
        let s3 = builder.build().map_err(|e| {
            config_invalid(
                "audit.sinks.objectLock.endpoint",
                format!("S3 配置不对：{e}"),
            )
        })?;
        let prefix = s.prefix.trim().trim_matches('/').to_string();
        let target = describe_target(endpoint, bucket, region, &prefix);
        Ok(Self {
            s3: Arc::new(s3),
            target,
            prefix,
        })
    }

    /// 给日志 / 页面看的一句：s3://host/bucket/prefix，不含密钥。
    pub fn describe(&self) -> &str {
        &self.target
    }

    /// 锚点对象键：{prefix}/anchors/{seq:012d}.json，补零到 12 位，列出来就是时间顺序。
    pub fn object_key(&self, seq: i64) -> String {
        if self.prefix.is_empty() {
            format!("anchors/{seq:012}.json")
        } else {
            format!("{}/anchors/{seq:012}.json", self.prefix)
        }
    }

    /// 写一个锚点对象：桶里已经有同序号的就**不写**（If-None-Match: *）。
    pub async fn put(&self, info: &AnchorInfo) -> Result<PutOutcome, AppError> {
        let key = self.object_key(info.seq);
        let body = serde_json::to_vec(info)
            .map_err(|e| AppError::internal(format!("锚点序列化失败：{e}")))?;
        let options = PutOptions {
            mode: PutMode::Create,
            ..Default::default()
        };
        match self
            .s3
            .put_opts(
                &Path::from(key.as_str()),
                PutPayload::from_bytes(body.into()),
                options,
            )
            .await
        {
            Ok(_) => Ok(PutOutcome::Written(key)),
            Err(object_store::Error::AlreadyExists { .. }) => {
                // 上次写成功但没来得及标记：内容一样就当发布过；不一样 = 桶里被人塞了东西
                match self.get(info.seq).await? {
                    Some(there) if there == *info => Ok(PutOutcome::AlreadyThere),
                    Some(_) => Err(AppError::internal(format!(
                        "锚点 #{} 在 {} 里已经有同序号但内容不同的对象",
                        info.seq,
                        self.describe()
                    ))),
                    None => Err(AppError::internal(format!(
                        "锚点 #{} 在 {} 里被打了删除标记（对象看不见了）",
                        info.seq,
                        self.describe()
                    ))),
                }
            }
            Err(e) => Err(anchor_error(e)),
        }
    }

    /// 读回一个锚点；桶里没有 → None。
    pub async fn get(&self, seq: i64) -> Result<Option<AnchorInfo>, AppError> {
        let key = self.object_key(seq);
        match self.s3.get(&Path::from(key.as_str())).await {
            Ok(obj) => {
                let bytes = obj.bytes().await.map_err(anchor_error)?;
                let info: AnchorInfo = serde_json::from_slice(&bytes).map_err(|e| {
                    AppError::new(
                        ErrorCode::StorageUnavailable,
                        format!("锚点对象不是我们写的格式：{e}"),
                    )
                })?;
                Ok(Some(info))
            }
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(anchor_error(e)),
        }
    }

    /// 按键读一个对象的正文（归档对象核对用）；桶里没有 → None。
    pub async fn read_object(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        match self.s3.get(&Path::from(key)).await {
            Ok(obj) => Ok(Some(obj.bytes().await.map_err(anchor_error)?.to_vec())),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(anchor_error(e)),
        }
    }

    /// 桶里有没有这个 seq 的对象。
    pub async fn exists(&self, seq: i64) -> Result<bool, AppError> {
        let key = self.object_key(seq);
        match self.s3.head(&Path::from(key.as_str())).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(e) => Err(anchor_error(e)),
        }
    }

    /// 归档对象键：{prefix}/archive/{chain}/{yyyy-mm-dd}/{uuid}.ndjson（方案 §7）。
    pub fn archive_key(&self, chain: &str, day: chrono::NaiveDate, id: uuid::Uuid) -> String {
        let name = format!("{{prefix}}/archive/{chain}/{day}/{id}.ndjson");
        name.replace("{prefix}", &self.prefix)
    }

    /// 写一批归档：NDJSON，一行一条已到期的日志（规范化 JSON 原样），只写一次（If-None-Match: *）。
    /// 正文哈希（SHA-256）回给调用方记进 `audit_archive` 清单，之后可以对着桶里的对象重算。
    pub async fn archive(&self, obj: &ArchiveObject) -> Result<ArchiveReceipt, AppError> {
        let id = uuid::Uuid::now_v7();
        let key = self.archive_key(&obj.chain, obj.day, id);
        let mut body = Vec::new();
        for line in &obj.lines {
            body.extend_from_slice(line.as_bytes());
            body.push(b'\n');
        }
        let sha256 = Sha256::digest(&body).to_vec();
        let options = PutOptions {
            mode: PutMode::Create,
            ..Default::default()
        };
        self.s3
            .put_opts(
                &Path::from(key.as_str()),
                PutPayload::from_bytes(body.into()),
                options,
            )
            .await
            .map_err(anchor_error)?;
        Ok(ArchiveReceipt {
            key,
            sha256,
            bytes: obj.lines.iter().map(|l| l.len() as i64 + 1).sum(),
        })
    }
}

/// 一批归档（mt-db 的 `Archiver` 交给这里）：同一条链、同一天的几行，每行已经是规范化 JSON。
#[derive(Debug, Clone)]
pub struct ArchiveObject {
    pub chain: String,
    pub day: chrono::NaiveDate,
    pub lines: Vec<String>,
}

/// 归档回执：写到哪个键、正文 SHA-256、多少字节。
#[derive(Debug, Clone)]
pub struct ArchiveReceipt {
    pub key: String,
    pub sha256: Vec<u8>,
    pub bytes: i64,
}

/// 从数据库之外核对（合同 API-M10 "1.4）：库里最新的锚点在外面都找得到、内容一致；
/// 再往后探 `probe` 个 seq，外面有、库里没有 = 库里的锚点行被删了。核对本身出错也只写进结果。
pub async fn check_external(
    store: &AnchorStore,
    anchors: &[AnchorInfo],
    probe: i64,
) -> ExternalCheck {
    let mut check = ExternalCheck {
        ok: true,
        checked_at: chrono::Utc::now(),
        compared: anchors.len() as i64,
        mismatched: Vec::new(),
        missing: Vec::new(),
        extra: Vec::new(),
        error: None,
    };
    let Some(latest) = anchors.iter().map(|a| a.seq).max() else {
        check.ok = false;
        check.error = Some("库里还没有锚点".into());
        return check;
    };
    for a in anchors {
        match store.get(a.seq).await {
            Ok(None) => check.missing.push(a.seq),
            Ok(Some(found)) => {
                if !same_anchor(&found, a) {
                    check.mismatched.push(a.seq);
                }
            }
            Err(e) => return ExternalCheck::failed(format!("读锚点桶失败：{e}")),
        }
    }
    for seq in latest + 1..=latest + probe.max(0) {
        match store.exists(seq).await {
            Ok(true) => check.extra.push(seq),
            Ok(false) => {}
            Err(e) => return ExternalCheck::failed(format!("读锚点桶失败：{e}")),
        }
    }
    check.ok = check.mismatched.is_empty() && check.missing.is_empty() && check.extra.is_empty();
    check
}

fn anchor_error(e: object_store::Error) -> AppError {
    AppError::new(
        ErrorCode::StorageUnavailable,
        format!("锚点桶访问失败：{e}"),
    )
    .with_source(e)
}

/// 旧对象没有 `archives` 字段时读成 Null：和空清单等价。
fn norm_archives(v: &serde_json::Value) -> Vec<serde_json::Value> {
    match v {
        serde_json::Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn same_anchor(a: &AnchorInfo, b: &AnchorInfo) -> bool {
    a.seq == b.seq
        && a.algo == b.algo
        && a.heads == b.heads
        && a.prev_hash == b.prev_hash
        && a.hash == b.hash
        && a.created_at == b.created_at
        && norm_archives(&a.archives) == norm_archives(&b.archives)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_comparison_includes_metadata() {
        let anchor = AnchorInfo {
            seq: 1,
            algo: 1,
            heads: serde_json::json!({}),
            prev_hash: "00".into(),
            hash: "ab".into(),
            created_at: chrono::Utc::now(),
            archives: serde_json::json!([]),
        };
        let mut other = anchor.clone();
        other.created_at += chrono::Duration::seconds(1);
        assert!(!same_anchor(&anchor, &other));
        other = anchor.clone();
        other.algo += 1;
        assert!(!same_anchor(&anchor, &other));
        other = anchor.clone();
        other.archives = serde_json::Value::Null;
        assert!(same_anchor(&anchor, &other));
    }

    #[test]
    fn object_key_is_zero_padded_and_prefixed() {
        let mut s = ObjectLockSettings {
            bucket: "b".into(),
            access_key_id: "k".into(),
            secret_access_key: "s".into(),
            ..Default::default()
        };
        let plain = AnchorStore::from_settings(&s).unwrap();
        assert_eq!(plain.object_key(7), "anchors/000000000007.json");
        assert_eq!(plain.describe(), "s3://s3.us-east-1.amazonaws.com/b");
        s.prefix = "/mtable/audit/".into();
        let prefixed = AnchorStore::from_settings(&s).unwrap();
        assert_eq!(
            prefixed.object_key(7),
            "mtable/audit/anchors/000000000007.json"
        );
    }

    #[test]
    fn bad_settings_point_at_the_field() {
        let s = ObjectLockSettings::default();
        let e = AnchorStore::from_settings(&s).unwrap_err();
        assert_eq!(
            e.details.as_ref().unwrap()["path"],
            "audit.sinks.objectLock.bucket"
        );
        let mut s = s.clone();
        s.bucket = "b".into();
        s.access_key_id = "k".into();
        s.secret_access_key = "s".into();
        s.endpoint = "http://minio:9000".into();
        let e = AnchorStore::from_settings(&s).unwrap_err();
        assert_eq!(
            e.details.as_ref().unwrap()["path"],
            "audit.sinks.objectLock.allowHttp"
        );
    }
}
