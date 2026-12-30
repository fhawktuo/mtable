//! 对着真的 S3 兼容服务（CI 里是 MinIO，见 ci.yml；本地用 `docker compose --profile minio up`）跑一遍存储合同：
//! 探针、按流写走 multipart、没收尾的上传要被作废。没给 MT_TEST_S3_* 四个变量就跳过（本地开发不用装 MinIO）。
//! 桶不存在时自己用 SigV4 签一个 PUT /{bucket} 建出来：object_store 没有 create_bucket，MinIO 也不会自动建桶，
//! 这样 CI 里就不用再跑 mc。

use std::sync::Arc;

use bytes::Bytes;
use mt_core::settings::{S3Settings, StorageBackend, StorageSettings};
use ring::digest::{SHA256, digest};
use ring::hmac::{HMAC_SHA256, Key, sign};
use tokio::io::AsyncWriteExt;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    sign(&Key::new(HMAC_SHA256, key), data).as_ref().to_vec()
}

/// 桶不在就建一个（PUT /{bucket}，SigV4）。200 = 建好，409 = 已经是自己的。
async fn ensure_bucket(s: &S3Settings) {
    let endpoint = s.endpoint.trim_end_matches('/');
    let url = reqwest_0_13::Url::parse(endpoint).expect("MT_TEST_S3_ENDPOINT 得是合法 URL");
    let host = url.host_str().unwrap_or_default().to_string();
    let host = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    };
    let now = chrono::Utc::now();
    let date = now.format("%Y%m%d").to_string();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let scope = format!("{date}/{}/s3/aws4_request", s.region);
    let payload_hash = hex(digest(&SHA256, b"").as_ref());
    let canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical = format!(
        "PUT\n/{}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}",
        s.bucket
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(digest(&SHA256, canonical.as_bytes()).as_ref())
    );
    let k_date = hmac(
        format!("AWS4{}", s.secret_access_key).as_bytes(),
        date.as_bytes(),
    );
    let k_region = hmac(&k_date, s.region.as_bytes());
    let k_service = hmac(&k_region, b"s3");
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = hex(&hmac(&k_signing, string_to_sign.as_bytes()));
    let res = reqwest_0_13::Client::new()
        .put(format!("{endpoint}/{}", s.bucket))
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header(
            "authorization",
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
                s.access_key_id
            ),
        )
        .send()
        .await
        .expect("建桶请求发不出去");
    if !res.status().is_success() && res.status().as_u16() != 409 {
        panic!(
            "建桶 {} 失败：{} {}",
            s.bucket,
            res.status(),
            res.text().await.unwrap_or_default()
        );
    }
}

fn settings() -> Option<StorageSettings> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let endpoint = env("MT_TEST_S3_ENDPOINT")?;
    let bucket = env("MT_TEST_S3_BUCKET")?;
    let access_key_id = env("MT_TEST_S3_ACCESS_KEY_ID")?;
    let secret_access_key = env("MT_TEST_S3_SECRET_ACCESS_KEY")?;
    Some(StorageSettings {
        backend: StorageBackend::S3,
        local_dir: String::new(),
        s3: S3Settings {
            endpoint,
            bucket,
            access_key_id,
            secret_access_key,
            allow_http: true,
            path_style: true,
            prefix: format!("test-{}/", uuid::Uuid::now_v7()),
            part_mb: 5,
            ..Default::default()
        },
    })
}

#[tokio::test]
async fn contract_against_real_s3() {
    let Some(s) = settings() else {
        eprintln!("skip: 没设 MT_TEST_S3_ENDPOINT / BUCKET / ACCESS_KEY_ID / SECRET_ACCESS_KEY");
        return;
    };
    let storage = mt_storage::from_settings(&s).unwrap();
    ensure_bucket(&s.s3).await;
    mt_storage::probe(storage.as_ref()).await.unwrap();

    let part = 5 * 1024 * 1024;
    let payload: Vec<u8> = (0..part * 2 + 1024).map(|i| (i % 251) as u8).collect();
    let mut w = storage.create("files/aa/bb/big").await.unwrap();
    for chunk in payload.chunks(128 * 1024) {
        w.write_all(chunk).await.unwrap();
    }
    // 传到一半对象还不该出现
    assert_eq!(storage.size("files/aa/bb/big").await.unwrap(), None);
    w.shutdown().await.unwrap();
    drop(w);
    assert_eq!(
        storage.size("files/aa/bb/big").await.unwrap(),
        Some(payload.len() as u64)
    );
    let mut r = storage.open("files/aa/bb/big").await.unwrap().unwrap();
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut r, &mut buf)
        .await
        .unwrap();
    assert_eq!(&buf[..], &payload[..]);
    storage.delete("files/aa/bb/big").await.unwrap();
    assert_eq!(storage.size("files/aa/bb/big").await.unwrap(), None);

    // 没收尾的上传：丢掉后要 AbortMultipart，对象不出现
    let mut w = storage.create("files/aa/bb/gone").await.unwrap();
    w.write_all(&vec![7u8; part + 1]).await.unwrap();
    drop(w);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(storage.size("files/aa/bb/gone").await.unwrap(), None);

    // 当 trait 对象 + 描述
    let d: Arc<dyn mt_storage::Storage> = storage;
    assert!(d.describe().starts_with("s3:"));
    d.put("files/aa/bb/x", Bytes::from_static(b"hi"))
        .await
        .unwrap();
    assert_eq!(d.get("files/aa/bb/x").await.unwrap().unwrap(), &b"hi"[..]);
    d.delete("files/aa/bb/x").await.unwrap();
}
