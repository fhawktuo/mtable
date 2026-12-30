//! 对着真的 S3 兼容服务（CI 里是 MinIO，见 ci.yml）跑一遍锚点桶的合同：开 Object Lock 的桶、锚点写进去读回来一样、
//! 桶里被动过（改、删、多出来）check_external 都要指出来。没给 MT_TEST_S3_* 四个变量就跳过。
//! 桶自己建：PUT /{bucket} 带 x-amz-bucket-object-lock-enabled，再 PUT ?object-lock 设 compliance 保留期——object_store 没有这两个接口。

use mt_core::audit::AnchorInfo;
use mt_core::settings::ObjectLockSettings;
use mt_storage::AnchorStore;
use mt_storage::ArchiveObject;
use mt_storage::PutOutcome;
use mt_storage::check_external;
use ring::digest::{SHA256, digest};
use ring::hmac::{HMAC_SHA256, Key, sign};
use serde_json::json;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    sign(&Key::new(HMAC_SHA256, key), data).as_ref().to_vec()
}

struct Signed {
    method: &'static str,
    /// 以 / 开头、不含 bucket
    path: String,
    query: String,
    extra: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

/// 一次 SigV4 签名请求（path-style），返回 (状态码, 响应体)
async fn send(s: &ObjectLockSettings, r: Signed) -> (u16, String) {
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
    let region = s.region_or_default().to_string();
    let scope = format!("{date}/{region}/s3/aws4_request");
    let payload_hash = hex(digest(&SHA256, &r.body).as_ref());
    let mut headers: Vec<(String, String)> = vec![
        ("host".into(), host.clone()),
        ("x-amz-content-sha256".into(), payload_hash.clone()),
        ("x-amz-date".into(), amz_date.clone()),
    ];
    for (k, v) in &r.extra {
        headers.push((k.to_string(), v.clone()));
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers = headers
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect::<String>();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let path = format!("/{}{}", s.bucket, r.path);
    let canonical = format!(
        "{}\n{path}\n{}\n{canonical_headers}\n{signed_headers}\n{payload_hash}",
        r.method, r.query,
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(digest(&SHA256, canonical.as_bytes()).as_ref())
    );
    let k_date = hmac(
        format!("AWS4{}", s.secret_access_key).as_bytes(),
        date.as_bytes(),
    );
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, b"s3");
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = hex(&hmac(&k_signing, string_to_sign.as_bytes()));
    let mut req = reqwest_0_13::Client::new()
        .request(
            reqwest_0_13::Method::from_bytes(r.method.as_bytes()).unwrap(),
            format!("{endpoint}/{}{}{}", s.bucket, r.path, if r.query.is_empty() { String::new() } else { format!("?{}", r.query) }),
        )
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header(
            "authorization",
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
                s.access_key_id
            ),
        )
        .body(r.body);
    for (k, v) in &r.extra {
        req = req.header(*k, v);
    }
    let res = req.send().await.expect("请求发不出去");
    let status = res.status().as_u16();
    (status, res.text().await.unwrap_or_default())
}

fn settings() -> Option<ObjectLockSettings> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    Some(ObjectLockSettings {
        enabled: true,
        endpoint: env("MT_TEST_S3_ENDPOINT")?,
        bucket: format!("{}-audit", env("MT_TEST_S3_BUCKET")?),
        access_key_id: env("MT_TEST_S3_ACCESS_KEY_ID")?,
        secret_access_key: env("MT_TEST_S3_SECRET_ACCESS_KEY")?,
        path_style: true,
        allow_http: true,
        prefix: format!("test-{}/", uuid::Uuid::now_v7()),
        ..Default::default()
    })
}

/// 建一个开了 Object Lock 的桶，默认保留期 compliance 1 天（最短）
async fn ensure_lock_bucket(s: &ObjectLockSettings) {
    let (code, body) = send(
        s,
        Signed {
            method: "PUT",
            path: String::new(),
            query: String::new(),
            extra: vec![("x-amz-bucket-object-lock-enabled", "true".into())],
            body: Vec::new(),
        },
    )
    .await;
    assert!(
        code == 200 || code == 409,
        "建桶 {} 失败：{code} {body}",
        s.bucket
    );
    let xml = r#"<ObjectLockConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><ObjectLockEnabled>Enabled</ObjectLockEnabled><Rule><DefaultRetention><Mode>COMPLIANCE</Mode><Days>1</Days></DefaultRetention></Rule></ObjectLockConfiguration>"#;
    let (code, body) = send(
        s,
        Signed {
            method: "PUT",
            path: String::new(),
            query: "object-lock=".into(),
            extra: Vec::new(),
            body: xml.as_bytes().to_vec(),
        },
    )
    .await;
    assert!(code == 200, "设 Object Lock 保留期失败：{code} {body}");
}

fn info(seq: i64) -> AnchorInfo {
    AnchorInfo {
        seq,
        algo: 1,
        heads: json!({ "record_revision": { "seq": seq * 10, "head": "ab".repeat(32) } }),
        prev_hash: "00".repeat(32),
        hash: format!("{seq:02x}").repeat(32),
        created_at: chrono::Utc::now(),
        archives: json!([]),
    }
}

#[tokio::test]
async fn contract_against_real_s3_with_object_lock() {
    let Some(s) = settings() else {
        eprintln!("skip: 没设 MT_TEST_S3_ENDPOINT / BUCKET / ACCESS_KEY_ID / SECRET_ACCESS_KEY");
        return;
    };
    // 先建 store：顺手装 rustls 的 crypto provider，下面的签名请求要用
    let store = AnchorStore::from_settings(&s).unwrap();
    ensure_lock_bucket(&s).await;
    let a1 = info(1);
    let PutOutcome::Written(key) = store.put(&a1).await.unwrap() else {
        panic!("第一次写必须是 Written");
    };
    assert!(key.ends_with("/anchors/000000000001.json"), "{key}");
    assert_eq!(store.get(1).await.unwrap(), Some(a1.clone()));
    assert!(store.exists(1).await.unwrap());
    assert!(!store.exists(2).await.unwrap());

    // 同序号只能写一次：内容一样 → AlreadyThere；内容不一样 → 拒绝（桶里被人塞了东西，或者上次写的就是别的）
    assert_eq!(store.put(&a1).await.unwrap(), PutOutcome::AlreadyThere);
    let mut evil1 = a1.clone();
    evil1.hash = "ff".repeat(32);
    let e = store.put(&evil1).await.unwrap_err();
    assert!(e.to_string().contains("内容不同"), "{e}");

    // 桶里有、库里没有（探测）：extra；库里有、桶里没有：missing
    let a2 = info(2);
    store.put(&a2).await.unwrap();
    let c = check_external(&store, std::slice::from_ref(&a1), 1).await;
    assert_eq!(c.extra, vec![2], "{c:?}");
    assert!(!c.ok);
    let c = check_external(&store, &[a1.clone(), info(3)], 0).await;
    assert_eq!(c.missing, vec![3], "{c:?}");
    assert!(!c.ok);
    let c = check_external(&store, &[a1.clone(), a2.clone()], 1).await;
    assert!(c.ok, "{c:?}");
    assert_eq!(c.compared, 2);

    // 删锚点：MinIO 开了版本，DELETE 打的是删除标记——对象看不见了，check_external 要报 missing；
    // 原版本还在保留期里删不掉（WORM），但靠接口读不回来，所以只能发现、不能恢复
    let (code, body) = send(
        &s,
        Signed {
            method: "DELETE",
            path: format!("/{key}"),
            query: String::new(),
            extra: Vec::new(),
            body: Vec::new(),
        },
    )
    .await;
    eprintln!("DELETE 锚点 #1 → {code} {body}");
    if code == 204 || code == 200 {
        let c = check_external(&store, std::slice::from_ref(&a1), 0).await;
        assert_eq!(c.missing, vec![1], "删掉了就得报 missing：{c:?}");
    } else {
        let c = check_external(&store, std::slice::from_ref(&a1), 0).await;
        assert!(c.ok, "删不掉就还是一致：{c:?}");
    }
    // 删除标记之后再写同序号：没有「当前版本」了，If-None-Match 放行 → Written（新版本；旧版本仍在保留期里删不掉）
    assert!(matches!(
        store.put(&a1).await.unwrap(),
        PutOutcome::Written(_)
    ));
    let c = check_external(&store, &[a1], 0).await;
    assert!(c.ok, "{c:?}");
}

#[tokio::test]
async fn archive_objects_are_ndjson_and_read_back() {
    let Some(s) = settings() else {
        eprintln!("跳过：没设 MT_TEST_S3_*");
        return;
    };
    let store = AnchorStore::from_settings(&s).expect("先建 store（装 rustls provider）");
    ensure_lock_bucket(&s).await;
    let receipt = store
        .archive(&ArchiveObject {
            chain: "mcp_call".into(),
            day: chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            lines: vec![
                "{\"seq\":1,\"rowId\":\"x\"}".into(),
                "{\"seq\":2,\"rowId\":\"y\"}".into(),
            ],
        })
        .await
        .unwrap();
    assert!(
        receipt.key.contains("/archive/mcp_call/2026-12-20/"),
        "{}",
        receipt.key
    );
    assert!(receipt.key.ends_with(".ndjson"));
    let body = concat!(
        r#"{"seq":1,"rowId":"x"}"#,
        "\n",
        r#"{"seq":2,"rowId":"y"}"#,
        "\n"
    )
    .to_string();
    assert_eq!(receipt.bytes, body.len() as i64);
    assert_eq!(
        hex(&receipt.sha256),
        hex(digest(&SHA256, body.as_bytes()).as_ref()),
        "回执里的哈希就是正文哈希"
    );
    let back = store.read_object(&receipt.key).await.unwrap().unwrap();
    assert_eq!(String::from_utf8(back).unwrap(), body);
}
