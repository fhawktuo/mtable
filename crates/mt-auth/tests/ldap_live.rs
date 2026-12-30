//! 真目录联调（合同 API-M6 §2.7 的 M6-B5）：需要一台 OpenLDAP，用 MT_TEST_LDAP_URL 指过去，
//! 没设就整条跳过（CI 里不跑）。
//!
//! 本机起法见 docs/API-M6.md §2.8：
//!   docker run -d --name mtable-ldap -p 3890:389 osixia/openldap:1.5.0 ...
//!   MT_TEST_LDAP_URL=ldap://127.0.0.1:3890 cargo test -p mt-auth --test ldap_live

use std::time::Duration;

use mt_auth::directory::{Directory, LdapConfig, LdapDirectory};

fn config() -> Option<LdapConfig> {
    let url = std::env::var("MT_TEST_LDAP_URL").ok()?;
    Some(LdapConfig {
        url,
        base_dn: std::env::var("MT_TEST_LDAP_BASE_DN")
            .unwrap_or_else(|_| "ou=people,dc=mtable,dc=test".to_string()),
        timeout: Duration::from_secs(5),
        ..LdapConfig::default()
    })
}

#[tokio::test]
async fn real_directory_authenticates_and_rejects() {
    let Some(cfg) = config() else {
        eprintln!("跳过：没设 MT_TEST_LDAP_URL");
        return;
    };
    let dir = LdapDirectory::new(cfg);

    // 正确密码：拿到 DN、邮箱、显示名
    let user = dir
        .authenticate("zhangsan", "zhangsan-pw")
        .await
        .expect("目录不该报错")
        .expect("应该认出张三");
    assert_eq!(user.email, "zhangsan@mtable.test");
    assert_eq!(user.name, "张三");
    assert!(user.dn.starts_with("uid=zhangsan,"), "{}", user.dn);

    // 也能用邮箱当登录名（默认过滤器两个都收）
    let by_mail = dir
        .authenticate("zhangsan@mtable.test", "zhangsan-pw")
        .await
        .expect("目录不该报错");
    assert_eq!(
        by_mail.map(|u| u.email),
        Some("zhangsan@mtable.test".to_string())
    );

    // 错密码 / 不存在的人 / 空密码：都是「凭据不对」，不是错误
    assert!(
        dir.authenticate("zhangsan", "bad-pw")
            .await
            .unwrap()
            .is_none()
    );
    assert!(dir.authenticate("nobody", "x").await.unwrap().is_none());
    assert!(dir.authenticate("zhangsan", "").await.unwrap().is_none());

    // 过滤器注入：登录名里塞 )(uid=* 也只会「认不出来」，不会变成通配
    assert!(dir.authenticate("x)(uid=*", "x").await.unwrap().is_none());
}

#[tokio::test]
async fn unreachable_directory_is_an_error_not_a_rejection() {
    let mut cfg = LdapConfig {
        url: "ldap://127.0.0.1:1".to_string(),
        base_dn: "dc=nowhere".to_string(),
        timeout: Duration::from_secs(2),
        ..LdapConfig::default()
    };
    cfg.timeout = Duration::from_secs(2);
    let dir = LdapDirectory::new(cfg);
    let err = dir.authenticate("zhangsan", "pw").await.unwrap_err();
    assert_eq!(err.code, mt_core::error::ErrorCode::LdapUnavailable);
}
