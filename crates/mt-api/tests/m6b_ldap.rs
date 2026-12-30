//! M6-B：目录（LDAP）登录（合同 docs/API-M6.md §2）。
//!
//! 用 StaticDirectory 假目录跑真库：认证那一步换成固定名单，其余（建号、绑 DN、角色、
//! 停用、改密码 409、目录挂了 503）全部是真代码路径。

mod common;

use std::sync::Arc;

use axum::{Router, http::StatusCode};
use common::{Client, EMAIL, PASSWORD, Reply, TURN, code, test_db_url};
use mt_api::{
    router,
    state::{AppState, LdapPublic},
};
use mt_auth::directory::{BoxFut, DirUser, Directory, StaticDirectory};
use mt_core::error::{AppError, ErrorCode};
use mt_core::role::Role;
use mt_db::{DbConfig, Pools, ensure_default_workspace, migrate};
use serde_json::{Value, json};

/// 目录里那个人的登录名 / 密码 / 邮箱 / 显示名。
const L_LOGIN: &str = "zhangsan";
const L_PASSWORD: &str = "zhangsan-pw";
const L_EMAIL: &str = "zhangsan@mtable.test";
const L_NAME: &str = "张三";

/// 一个连不上的目录（模拟 LDAP 服务器挂了）：必须回 503，不能回 401。
struct DownDirectory;

impl Directory for DownDirectory {
    fn authenticate<'a>(
        &'a self,
        _login: &'a str,
        _password: &'a str,
    ) -> BoxFut<'a, Result<Option<DirUser>, AppError>> {
        Box::pin(async {
            Err(AppError::new(
                ErrorCode::LdapUnavailable,
                "目录连不上（建立连接）：connection refused",
            )
            .retryable())
        })
    }
}

/// 连测试库，返回（应用, 连接池）。dir 为 None = 没启用目录登录。
async fn rig(dir: Option<Arc<dyn Directory>>, default_role: Role) -> Option<(Router, Arc<Pools>)> {
    let url = test_db_url()?;
    let cfg = DbConfig::new(url, 3, 4, 2, 1).expect("valid cfg");
    let pools = Arc::new(Pools::connect(&cfg).await.expect("connect"));
    migrate::run(&pools.ddl).await.expect("migrate");
    ensure_default_workspace(&pools.meta).await.unwrap();
    mt_db::testing::reset_auth_for_tests(&pools.meta)
        .await
        .unwrap();
    let mut state = AppState::new(pools.clone());
    if let Some(dir) = dir {
        state = state.with_directory(
            dir,
            LdapPublic {
                default_role,
                hint: "用公司目录的账号登录".to_string(),
            },
        );
    }
    Some((router(state), pools))
}

/// 用账号密码登录（email 这一格也可能是目录登录名）。
async fn try_login(app: &Router, login: &str, password: &str) -> Reply {
    Client::anon(app.clone())
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({ "email": login, "password": password })),
            &[],
        )
        .await
}

/// 走首次设置把引导账号立起来（owner 的本地密码是 break-glass 那条路）。
async fn setup_owner(app: &Router) -> Client {
    let c = Client::anon(app.clone());
    let r = c
        .send(
            "POST",
            "/api/v1/auth/setup",
            Some(json!({ "email": EMAIL, "name": "老板", "password": PASSWORD })),
            &[],
        )
        .await;
    assert!(
        r.status.is_success(),
        "首次设置失败 {} {}",
        r.status,
        r.text
    );
    Client::anon(app.clone()).login_from(&r)
}

#[tokio::test]
async fn directory_login() {
    let _turn = TURN.lock().await;
    // 真 LDAP 的默认过滤器同时认 mail 与 uid，所以两个都能当登录名
    let dir = Arc::new(StaticDirectory::new(vec![
        (
            L_LOGIN.to_string(),
            L_PASSWORD.to_string(),
            DirUser {
                dn: "uid=zhangsan,ou=people,dc=mock".to_string(),
                email: L_EMAIL.to_string(),
                name: L_NAME.to_string(),
            },
        ),
        (
            L_EMAIL.to_string(),
            L_PASSWORD.to_string(),
            DirUser {
                dn: "uid=zhangsan,ou=people,dc=mock".to_string(),
                email: L_EMAIL.to_string(),
                name: L_NAME.to_string(),
            },
        ),
    ]));
    let Some((app, _pools)) = rig(Some(dir), Role::Editor).await else {
        return;
    };
    let owner = setup_owner(&app).await;

    // ── 1. status 带 ldap 对象；没启用时连这个键都没有 ──
    let (s, v) = Client::anon(app.clone())
        .call("GET", "/api/v1/auth/status", None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ldap"]["enabled"], json!(true));
    assert_eq!(v["ldap"]["defaultRole"], json!("editor"));
    assert_eq!(v["ldap"]["hint"], json!("用公司目录的账号登录"));
    assert_eq!(
        v["setupRequired"],
        json!(false),
        "目录登录不改首次设置的语义"
    );

    // ── 2. 目录账号第一次登录：建号、给默认角色、source = ldap ──
    let r = try_login(&app, L_LOGIN, L_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["user"]["email"], json!(L_EMAIL));
    assert_eq!(r.json["user"]["name"], json!(L_NAME));
    assert_eq!(r.json["user"]["source"], json!("ldap"));
    assert_eq!(r.json["workspace"]["role"], json!("editor"));
    let ldap_client = Client::anon(app.clone()).login_from(&r);

    // 邮箱当登录名也行（默认过滤器认 mail 与 uid）
    let r = try_login(&app, L_EMAIL, L_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);

    // ── 3. 密码不对 / 目录里没这个人：都是 401，不区分 ──
    let r = try_login(&app, L_LOGIN, "wrong-password").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
    let r = try_login(&app, "nobody", "whatever-pw").await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );

    // ── 4. 本地密码永远优先：owner 用本地密码进来，不碰目录 ──
    let r = try_login(&app, EMAIL, PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["user"]["source"], json!("local"));

    // ── 5. 目录账号改密码：409 LDAP_MANAGED ──
    let (s, e) = ldap_client
        .call(
            "PUT",
            "/api/v1/auth/me/password",
            Some(json!({ "currentPassword": L_PASSWORD, "newPassword": "brand-new-pw" })),
        )
        .await;
    assert_eq!((s, code(&e)), (StatusCode::CONFLICT, "LDAP_MANAGED"));
    // owner 有本地密码，照旧能改
    let (s, _) = owner
        .call(
            "PUT",
            "/api/v1/auth/me/password",
            Some(json!({ "currentPassword": PASSWORD, "newPassword": PASSWORD })),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "新旧一样会被校验挡下，说明走到了本地那条路"
    );

    // ── 6. 建号时把 DN 记下来（排查「这个人是目录里的谁」） ──
    let dn = sqlx_free_ldap_dn(&_pools, L_EMAIL).await;
    assert_eq!(dn.as_deref(), Some("uid=zhangsan,ou=people,dc=mock"));

    // ── 7. 账号停用：目录里能绑也不放行（停用是本地决定） ──
    mt_db::testing::set_user_status_for_tests(&_pools.meta, L_EMAIL, "disabled")
        .await
        .unwrap();
    let r = try_login(&app, L_LOGIN, L_PASSWORD).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "FORBIDDEN")
    );
    mt_db::testing::set_user_status_for_tests(&_pools.meta, L_EMAIL, "active")
        .await
        .unwrap();
    let r = try_login(&app, L_LOGIN, L_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

/// 直接查库里那个账号绑的 DN（mt-api 不依赖 sqlx，测试里也不加依赖：借 mt-db 的 testing 钩子）。
async fn sqlx_free_ldap_dn(pools: &Arc<Pools>, email: &str) -> Option<String> {
    mt_db::testing::ldap_dn_for_tests(&pools.meta, email)
        .await
        .ok()
        .flatten()
}

#[tokio::test]
async fn directory_down_is_503_not_401() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = rig(Some(Arc::new(DownDirectory)), Role::Editor).await else {
        return;
    };
    let _owner = setup_owner(&app).await;

    // 目录挂了：503，不能让人以为是密码错
    let r = try_login(&app, L_LOGIN, L_PASSWORD).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::SERVICE_UNAVAILABLE, "LDAP_UNAVAILABLE")
    );
    // 本地密码照旧能进（break-glass）
    let r = try_login(&app, EMAIL, PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

#[tokio::test]
async fn without_directory_status_has_no_ldap_key() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = rig(None, Role::Editor).await else {
        return;
    };
    let (s, v) = Client::anon(app.clone())
        .call("GET", "/api/v1/auth/status", None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v.get("ldap").is_none(),
        "没启用目录登录时不能带 ldap 这个键：{v}"
    );
    // 没启用时目录账号登不进来
    let r = try_login(&app, L_LOGIN, L_PASSWORD).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
    );
    let _ = Value::Null;
}
