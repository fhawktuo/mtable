//! 目录登录（合同 docs/API-M6.md §2）：目录只回答一件事——这组凭据是不是真的、这个人是谁。
//!
//! 两种实现：`LdapDirectory` 真的连 LDAP，`StaticDirectory` 是测试与 mock 用的固定名单。
//! 都不碰库：找到人之后建号 / 绑 DN 是 mt-db 的事。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry};
use mt_core::error::{AppError, ErrorCode};

/// 目录里认出来的一个人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirUser {
    pub dn: String,
    pub email: String,
    pub name: String,
}

/// 装箱的 Future（trait 要能当 `dyn Directory` 放进 AppState）。
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 目录客户端：只有认证一件事。
///
/// 返回 `Ok(None)` = 凭据不对 / 目录里没有这个人（调用方一律回 401，不区分是哪一种）；
/// 返回 `Err` = 目录本身不可用（调用方回 503，不能让人以为是密码错）。
pub trait Directory: Send + Sync {
    fn authenticate<'a>(
        &'a self,
        login: &'a str,
        password: &'a str,
    ) -> BoxFut<'a, Result<Option<DirUser>, AppError>>;
}

/// 固定名单（测试、mock）。
pub struct StaticDirectory {
    /// (登录名, 密码, 认出来的人)
    users: Vec<(String, String, DirUser)>,
}

impl StaticDirectory {
    pub fn new(users: Vec<(String, String, DirUser)>) -> Self {
        Self { users }
    }

    /// 名单里第一个人（测试里常用）。
    pub fn one(login: &str, password: &str, email: &str, name: &str) -> Self {
        Self::new(vec![(
            login.to_string(),
            password.to_string(),
            DirUser {
                dn: format!("uid={login},ou=people,dc=mock"),
                email: email.to_string(),
                name: name.to_string(),
            },
        )])
    }
}

impl Directory for StaticDirectory {
    fn authenticate<'a>(
        &'a self,
        login: &'a str,
        password: &'a str,
    ) -> BoxFut<'a, Result<Option<DirUser>, AppError>> {
        Box::pin(async move {
            if password.is_empty() {
                return Ok(None);
            }
            Ok(self
                .users
                .iter()
                .find(|(l, p, _)| l == login && p == password)
                .map(|(_, _, u)| u.clone()))
        })
    }
}

/// 真的 LDAP（simple bind）。
pub struct LdapDirectory {
    cfg: LdapConfig,
}

/// 目录连接与搜索的参数（合同 §2.1 的环境变量一一对应）。
#[derive(Debug, Clone)]
pub struct LdapConfig {
    pub url: String,
    pub start_tls: bool,
    pub no_tls_verify: bool,
    pub bind_dn: String,
    pub bind_password: String,
    pub base_dn: String,
    pub user_filter: String,
    pub attr_mail: String,
    pub attr_name: String,
    pub email_domain: String,
    pub timeout: Duration,
}

impl Default for LdapConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            start_tls: false,
            no_tls_verify: false,
            bind_dn: String::new(),
            bind_password: String::new(),
            base_dn: String::new(),
            user_filter: DEFAULT_USER_FILTER.to_string(),
            attr_mail: "mail".to_string(),
            attr_name: "displayName".to_string(),
            email_domain: String::new(),
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

/// 默认的用户过滤器：邮箱或 uid 等于登录名（合同 §2.1）。
pub const DEFAULT_USER_FILTER: &str = "(|(mail={login})(uid={login}))";
pub const DEFAULT_TIMEOUT_SECS: u64 = 5;

/// 环境变量名（错误信息里要指名道姓，前端 / 运维才知道改哪个）。
pub const ENV_URL: &str = "MT_LDAP_URL";
pub const ENV_BASE_DN: &str = "MT_LDAP_BASE_DN";

impl LdapDirectory {
    pub fn new(cfg: LdapConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &LdapConfig {
        &self.cfg
    }
}

fn directory_down(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::new(
        ErrorCode::LdapUnavailable,
        format!("目录连不上（{what}）：{e}"),
    )
    .retryable()
}

impl Directory for LdapDirectory {
    fn authenticate<'a>(
        &'a self,
        login: &'a str,
        password: &'a str,
    ) -> BoxFut<'a, Result<Option<DirUser>, AppError>> {
        Box::pin(async move {
            // 空密码必须自己挡：LDAP 的空密码 bind 是匿名绑定，会「成功」（合同 §2.6）。
            if password.is_empty() || login.trim().is_empty() {
                return Ok(None);
            }
            let timeout = self.cfg.timeout;
            match tokio::time::timeout(timeout, self.lookup_and_bind(login, password)).await {
                Ok(r) => r,
                Err(_) => Err(AppError::new(
                    ErrorCode::LdapUnavailable,
                    format!("目录没有在 {} 秒内应答", timeout.as_secs()),
                )
                .retryable()),
            }
        })
    }
}

impl LdapDirectory {
    /// 连接 → （可选）服务账号 bind → 搜人 → 用这个人的 DN + 密码再 bind。
    async fn lookup_and_bind(
        &self,
        login: &str,
        password: &str,
    ) -> Result<Option<DirUser>, AppError> {
        let cfg = &self.cfg;
        let settings = LdapConnSettings::new()
            .set_conn_timeout(cfg.timeout)
            .set_starttls(cfg.start_tls)
            .set_no_tls_verify(cfg.no_tls_verify);
        let (conn, mut ldap) = LdapConnAsync::with_settings(settings, &cfg.url)
            .await
            .map_err(|e| directory_down("建立连接", e))?;
        ldap3::drive!(conn);

        let result = self.search_and_bind(&mut ldap, login, password).await;
        let _ = ldap.unbind().await;
        result
    }

    async fn search_and_bind(
        &self,
        ldap: &mut ldap3::Ldap,
        login: &str,
        password: &str,
    ) -> Result<Option<DirUser>, AppError> {
        let cfg = &self.cfg;
        // 服务账号（没配就匿名）
        if !cfg.bind_dn.is_empty() {
            ldap.simple_bind(&cfg.bind_dn, &cfg.bind_password)
                .await
                .map_err(|e| directory_down("服务账号绑定", e))?
                .success()
                .map_err(|e| {
                    AppError::new(
                        ErrorCode::LdapUnavailable,
                        format!("目录拒绝了服务账号（{}）：{e}", cfg.bind_dn),
                    )
                })?;
        }

        let filter = cfg
            .user_filter
            .replace("{login}", &ldap3::ldap_escape(login));
        let attrs = vec![cfg.attr_mail.as_str(), cfg.attr_name.as_str(), "cn"];
        let (entries, _res) = ldap
            .search(&cfg.base_dn, Scope::Subtree, &filter, attrs)
            .await
            .map_err(|e| directory_down("搜索用户", e))?
            .success()
            .map_err(|e| directory_down("搜索用户", e))?;
        // 找不到、或者同名多条，都当「凭据不对」（合同 §2.2 第 4 条）
        if entries.len() != 1 {
            return Ok(None);
        }
        let entry = SearchEntry::construct(entries.into_iter().next().expect("刚判过长度"));

        // 用这个人的 DN + 他给的密码在同一个连接上再 bind 一次：这一步才证明凭据是对的
        // （LDAP 的 bind 是替换当前身份，不需要另开连接）
        match ldap.simple_bind(&entry.dn, password).await {
            Ok(r) if r.rc == 0 => {}
            Ok(_) => return Ok(None),
            Err(e) => return Err(directory_down("用户绑定", e)),
        }

        let mail = first_attr(&entry, &cfg.attr_mail).or_else(|| {
            if cfg.email_domain.is_empty() {
                None
            } else {
                Some(format!("{login}@{}", cfg.email_domain))
            }
        });
        let Some(email) = mail else {
            // 目录里没有邮箱、又没配 MT_LDAP_EMAIL_DOMAIN：这个人认出来了但没法建号
            return Ok(None);
        };
        let name = first_attr(&entry, &cfg.attr_name)
            .or_else(|| first_attr(&entry, "cn"))
            .unwrap_or_else(|| login.to_string());
        Ok(Some(DirUser {
            dn: entry.dn,
            email,
            name,
        }))
    }
}

fn first_attr(entry: &SearchEntry, name: &str) -> Option<String> {
    entry
        .attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.first())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn static_directory_matches_login_and_password() {
        let dir = StaticDirectory::one("zhangsan", "pw", "zhangsan@mtable.test", "张三");
        let ok = dir.authenticate("zhangsan", "pw").await.unwrap().unwrap();
        assert_eq!(ok.email, "zhangsan@mtable.test");
        assert_eq!(ok.name, "张三");
        assert!(dir.authenticate("zhangsan", "bad").await.unwrap().is_none());
        assert!(dir.authenticate("lisi", "pw").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn empty_password_never_authenticates() {
        // LDAP 的空密码 bind 是匿名绑定，会「成功」——必须自己挡（合同 §2.6）
        let dir = StaticDirectory::one("zhangsan", "", "zhangsan@mtable.test", "张三");
        assert!(dir.authenticate("zhangsan", "").await.unwrap().is_none());
        assert!(dir.authenticate("", "pw").await.unwrap().is_none());
    }

    #[test]
    fn escapes_filter_specials() {
        // 过滤器里 {login} 要转义，否则能注入自己的条件
        assert_eq!(ldap3::ldap_escape("a*b(c)"), "a\\2ab\\28c\\29");
        let filter = DEFAULT_USER_FILTER.replace("{login}", &ldap3::ldap_escape("x)(uid=*"));
        assert!(filter.contains("\\29"), "{filter}");
    }

    #[test]
    fn config_defaults() {
        let cfg = LdapConfig::default();
        assert_eq!(cfg.user_filter, "(|(mail={login})(uid={login}))");
        assert_eq!(cfg.attr_mail, "mail");
        assert_eq!(cfg.attr_name, "displayName");
        assert_eq!(cfg.timeout, Duration::from_secs(5));
    }
}
