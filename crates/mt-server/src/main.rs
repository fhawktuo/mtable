//! mtable 服务入口。
//!
//! 启动顺序：配置 → 连库（版本 / 容量校验）→ 迁移（ddl 池）→ 实例行 → 绑定端口。
//! 任一步失败：把错误体打到 stderr，带退出码退出（配置错 2、依赖不可用 1）。

use std::{net::SocketAddr, sync::Arc, time::Duration};

use mt_api::{
    router,
    state::{self, AppState},
};
use mt_core::error::{AppError, ErrorCode};
use mt_db::{config::DbConfig, ensure_default_workspace, migrate, pools::Pools};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_HASH: &str = env!("MT_GIT_HASH");

#[cfg(feature = "embed-web")]
mod embedded;
mod logging;

/// 启动参数：监听地址与数据库怎么连。其余可改的都在系统设置里（页面上配）。
struct Boot {
    bind: SocketAddr,
    db: DbConfig,
}

impl Boot {
    fn from_env() -> Result<Self, AppError> {
        let bind = std::env::var("MT_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
        let bind: SocketAddr = bind.trim().parse().map_err(|_| {
            AppError::new(
                ErrorCode::ConfigInvalid,
                "MT_BIND 必须是 ip:port，如 0.0.0.0:8080",
            )
            .with_details(serde_json::json!({ "key": "MT_BIND", "value": bind }))
        })?;
        Ok(Self {
            bind,
            db: DbConfig::from_env()?,
        })
    }
}

#[tokio::main]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("mtable {APP_VERSION} ({GIT_HASH})");
            return;
        }
        Some("check-report") => {
            dotenvy::dotenv().ok();
            if let Some(issue) = mt_worker::report_pdf_issue().await {
                eprintln!("{issue}");
                std::process::exit(1);
            }
            println!("日报 PDF 试渲染成功");
            return;
        }
        // 给 Docker HEALTHCHECK 用：对自己发一个 GET /healthz，200 才退出 0。不引入 HTTP 客户端依赖。
        Some("healthcheck") => {
            std::process::exit(healthcheck().await);
        }
        _ => {}
    }

    // 开发便利：有 .env 就加载；生产用真实环境变量。
    dotenvy::dotenv().ok();
    logging::init();
    // panic 也走 tracing：带位置和消息（方案 §4.2 e）。tokio 任务里的 panic 会被 JoinSet 接住，
    // 原来的默认钩子只往 stderr 打一段多行文本，json 日志里是一条坏行。
    std::panic::set_hook(Box::new(|info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".into());
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        tracing::error!(panic_at = %location, panic = %payload, "panic");
    }));

    let boot = match Boot::from_env() {
        Ok(s) => s,
        Err(e) => exit_with(e, 2),
    };
    let pools = match Pools::connect(&boot.db).await {
        Ok(p) => p,
        Err(e) => exit_with(e, 1),
    };
    if let Err(e) = migrate::run(&pools.ddl).await {
        exit_with(e, 1);
    }
    if let Err(e) = migrate::ensure_instance(&pools.meta, APP_VERSION).await {
        exit_with(e, 1);
    }
    // 角色拆分（方案 D9）：迁移之后建角色、授权、收权，再把 meta / data 换成应用角色
    let mut pools = pools;
    if let Some((role, password)) = boot.db.role_split.clone() {
        if let Err(e) = mt_db::role_split::bootstrap(&pools.ddl, &role, &password).await {
            exit_with(e, 1);
        }
        if let Err(e) = pools.switch_to_app_role(&boot.db).await {
            exit_with(e, 1);
        }
        tracing::info!(role = %role, "已切到应用角色连库（ddl 池仍是 owner）");
    }
    // 启动时确保默认空间在：首次设置（POST /auth/setup）是给它里面的默认用户设邮箱和密码。
    if let Err(e) = ensure_default_workspace(&pools.meta).await {
        exit_with(e, 1);
    }
    let web_dir = match state::web_dir_from_env() {
        Ok(d) => d,
        Err(e) => exit_with(e, 2),
    };
    let pg_version = pools.server_version.clone();
    let pools = Arc::new(pools);
    let embedded = cfg!(feature = "embed-web") && std::env::var_os("MT_WEB_DIR").is_none();
    let runtime = state::RuntimeInfo {
        version: APP_VERSION.to_string(),
        git: GIT_HASH.to_string(),
        bind: boot.bind.to_string(),
        instances: boot.db.instances,
        pool_max: state::PoolMax {
            meta: boot.db.meta_max,
            data: boot.db.data_max,
            ddl: boot.db.ddl_max,
        },
        web_dir: if embedded {
            Some("embedded".to_owned())
        } else {
            web_dir.as_ref().map(|d| d.display().to_string())
        },
        log_format: std::env::var("MT_LOG_FORMAT")
            .ok()
            .filter(|v| v.trim().eq_ignore_ascii_case("json"))
            .map(|_| "json".to_string())
            .unwrap_or_else(|| "text".to_string()),
        access_log: !matches!(std::env::var("MT_ACCESS_LOG"), Ok(v) if v.trim() == "0"),
        report_pdf_issue: mt_worker::report_pdf_issue().await.map(str::to_owned),
        report_origin_set: mt_notify::report_origin().is_some(),
        push_configured: mt_notify::push::Sender::configured().is_some(),
        model_key_set: std::env::var("MT_MODEL_SECRET_KEY").is_ok_and(|v| !v.trim().is_empty()),
    };
    let mut app_state = AppState::new(pools.clone()).with_runtime(runtime);
    // 显式目录和空字符串保留原有语义。未配置时不读取工作目录下同名文件。
    if embedded {
        #[cfg(feature = "embed-web")]
        {
            app_state.embedded_web = Some(embedded::serve);
            tracing::info!("serving embedded web assets");
        }
    } else {
        app_state = app_state.with_web_dir(web_dir);
    }
    if let Some(dir) = &app_state.web_dir {
        tracing::info!(dir = %dir.display(), "serving web assets");
    }
    // 系统设置（合同 API-M9 §3）：库里那一行 → 本实例；升级后第一次启动把原来的环境变量导入一次
    let (settings, imported) = match mt_api::settings::bootstrap_or_load(&pools).await {
        Ok(v) => v,
        Err(e) => {
            let code = if e.code == ErrorCode::ConfigInvalid {
                2
            } else {
                1
            };
            exit_with(e, code)
        }
    };
    if let Err(e) = mt_api::settings::apply(&app_state, settings) {
        exit_with(e, 2);
    }
    if let Some(n) = imported {
        tracing::info!(
            items = n,
            "已从环境变量导入系统设置：之后在页面「系统设置」里改，环境变量不再生效"
        );
    }
    tracing::info!(storage = %app_state.storage().describe(), "file storage");
    if let Some(ldap) = app_state.ldap() {
        tracing::info!(
            default_role = ldap.default_role.as_str(),
            "ldap login enabled"
        );
    }

    let listener = match tokio::net::TcpListener::bind(boot.bind).await {
        Ok(l) => l,
        Err(e) => exit_with(
            AppError::new(
                ErrorCode::ConfigInvalid,
                format!("端口 {} 被占用或无法绑定", boot.bind),
            )
            .with_source(e),
            2,
        ),
    };
    tracing::info!(version = APP_VERSION, git = GIT_HASH, addr = %boot.bind, pg = %pg_version, "mtable listening");

    // 实时：一条 LISTEN 收库里的信号，攒批后广播给各条 SSE（合同 API-M4 §4.3）
    tokio::spawn(mt_api::live::run(
        pools.clone(),
        app_state.live.clone(),
        app_state.clone(),
    ));

    // 后台循环（变更历史、以后的自动化）和 HTTP 服务住在同一个进程里：一起启动，一起收尾。
    let (worker_stop, worker_go) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(mt_worker::run(
        Arc::clone(&app_state.pools),
        Arc::clone(&app_state.settings),
        Arc::clone(&app_state.storage),
        Arc::clone(&app_state.audit),
        worker_go,
    ));

    let app = router(app_state);
    // 带上连接对端地址：会话里记 IP、登录限流按 IP 数（合同 API-M4 §1.3）
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal());
    if let Err(e) = server.await {
        tracing::error!(error = %e, "server stopped with error");
        std::process::exit(1);
    }
    // 服务停了，让 worker 把手上那一轮做完再退出（缓冲没清空也没关系，下次启动接着算）
    let _ = worker_stop.send(true);
    if let Err(e) = worker.await {
        tracing::warn!(error = %e, "worker 退出异常");
    }
    tracing::info!("bye");
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
    }
    tracing::info!("shutting down (waiting up to 10s for in-flight requests)");
    // 给在途请求 10s；axum 的 with_graceful_shutdown 会等到连接空闲。
    tokio::time::sleep(Duration::from_millis(50)).await;
}

/// 裸 TCP 发一个 HTTP/1.1 GET /healthz：避免为健康检查引入 HTTP 客户端依赖。
async fn healthcheck() -> i32 {
    let bind = std::env::var("MT_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
    let addr: SocketAddr = bind
        .trim()
        .parse()
        .unwrap_or_else(|_| ([0, 0, 0, 0], 8080).into());
    let host = if addr.ip().is_unspecified() {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        addr.ip()
    };
    let target = SocketAddr::new(host, addr.port());
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect(target).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        Ok::<_, std::io::Error>(buf)
    };
    match tokio::time::timeout(Duration::from_secs(2), attempt).await {
        Ok(Ok(buf)) if buf.starts_with(b"HTTP/1.1 200") => 0,
        _ => {
            eprintln!("healthcheck failed: {target}");
            1
        }
    }
}

fn exit_with(e: AppError, code: i32) -> ! {
    eprintln!(
        "{}",
        serde_json::json!({ "error": e.to_body(), "hint": e.source_chain() })
    );
    std::process::exit(code)
}
