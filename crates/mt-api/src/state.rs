//! 请求共享状态与进程级配置。
//!
//! 时区、上限、存储后端、目录登录这些「进程一份」的参数都收在 [SettingsHandle] 里（合同 API-M9 §3）：
//! 页面上改了 → 库里一行 → pg_notify → 每个实例的 LISTEN 循环 [crate::settings::reload] 换一份新的。
//! 这里只留只读访问器：每次调用拿当前那份，拿着做完一次请求，中途不会变。
//! 还留在环境变量里的只有 MT_WEB_DIR（启动时读一次）和数据库 / 端口这些「怎么连」的。

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use chrono_tz::Tz;
use mt_auth::directory::{Directory, LdapConfig, LdapDirectory};
use mt_core::error::{AppError, ErrorCode};
use mt_core::export::ExportLimits;
use mt_core::import::ImportLimits;
use mt_core::settings::{LdapSettings, Settings, SettingsHandle};
use mt_core::trash::TrashLimits;
use mt_core::{role::Role, scope::Policy, settings::StorageSettings};
use mt_db::{Actor, Pools};
use mt_storage::{LocalDir, Storage, StorageHandle};

use crate::identity::{
    Identity, LoginThrottle, McpThrottle, Via, new_hook_throttle, new_login_throttle,
    new_share_open_throttle, new_share_throttle,
};
use crate::live::Hub;

pub type WebHandler = fn(&axum::http::Method, &str) -> axum::response::Response;

/// 请求共享状态。只放「整个进程一份」的东西；每请求的数据（身份）走提取器。
#[derive(Clone)]
pub struct AppState {
    pub pools: Arc<Pools>,
    pub started_at: Instant,
    /// 前端静态文件目录（MT_WEB_DIR）。目录里有 index.html 才算启用：
    /// 启用后非 /api 的未知路径回退到它（前端用 History 路由），否则一律 JSON 404。
    pub web_dir: Option<PathBuf>,
    /// 单文件发行版在启动时提供静态文件处理函数，API 请求不会进入这里。
    pub embedded_web: Option<WebHandler>,
    /// 登录失败的限流（进程内，合同 API-M4 §1.3）。
    pub login_throttle: Arc<LoginThrottle>,
    /// 公开链接密码错误的限流（合同 API-M11 §2.2）：同一 IP 对同一条链接错够次数先拒，不再校验密码。
    pub share_throttle: Arc<LoginThrottle>,
    /// `open` 带了不存在的 token：同一 IP 15 分钟内 30 次就先拒，不再白烧 argon2（合同 API-M11 §2.2）。
    pub share_open_throttle: Arc<LoginThrottle>,
    /// 入站 Webhook 的频率限制（合同 API-M12 §3）：同一来源对同一端点每分钟 120 次，超了 429。
    pub hook_throttle: Arc<LoginThrottle>,
    /// 仅测试用：设了就跳过凭据校验，每个请求都直接以这个身份处理（不查库）。
    pub fixed_identity: Option<Identity>,
    /// 权限策略（合同 API-M4 §3）：按人、Base / 表算出可见可写的范围。没配 = 全部可见可写。
    pub policy: Option<Policy>,
    /// 实时信号的广播中心（合同 API-M4 §4）；LISTEN 任务由 mt-server 启动时 spawn（live::run）。
    pub live: Arc<Hub>,
    /// 系统设置（合同 API-M9）：时区、上限、保留期、存储后端、LDAP……都从这里读。
    pub settings: Arc<SettingsHandle>,
    /// 文件存储（合同 API-M5 §0.5）：导入的源文件、导出的结果文件、附件都在这儿，库里只存元数据。
    /// 后端可以在页面上切换，所以是个句柄：每次用 [AppState::storage] 取当前实例。
    pub storage: Arc<StorageHandle>,
    /// 仅测试：设了就不再按设置重建存储（临时目录）。
    pub storage_fixed: bool,
    /// 目录登录（合同 API-M6 §2）：`None` = 没启用，登录只认本地密码。按 LDAP 设置热切换。
    pub directory: Arc<ArcSwap<Option<Arc<dyn Directory>>>>,
    /// 启用目录登录时给前端看的几样东西（登录页灰字、首次建号给什么角色）。
    pub ldap: Arc<ArcSwap<Option<LdapPublic>>>,
    /// 仅测试：设了就不再按设置重建目录（StaticDirectory）。
    pub directory_fixed: bool,
    /// MCP key 的限流（合同 API-M6 §1.7）：上限从设置 mcp.ratePerMin 读，每次调用时看。
    pub mcp_throttle: Arc<McpThrottle>,
    /// 启动级信息（合同 API-M9 §2.1 的 runtime）：版本、监听地址、连接池……页面「运行信息」页签只读展示。
    pub runtime: Arc<RuntimeInfo>,
    /// 审计链的校验结果（合同 API-M10 §1）：worker 定期增量校验后整体替换，页面「审计」页签读它。
    pub audit: mt_core::audit::AuditHandle,
}

/// 启动时定下来、页面只读展示的那几样（合同 API-M9 §2.1）。都来自环境变量，改了要重启。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub version: String,
    pub git: String,
    /// 监听地址
    pub bind: String,
    /// 这个库允许几个实例同时跑（MT_INSTANCES）
    pub instances: u32,
    pub pool_max: PoolMax,
    /// 前端目录；None = 不托管前端
    pub web_dir: Option<String>,
    /// text / json
    pub log_format: String,
    pub access_log: bool,
    /// 根密钥 MT_MODEL_SECRET_KEY 设了没：没设就存不了密钥类设置
    pub model_key_set: bool,
    /// 只报告启动依赖，不暴露环境变量中的地址和密钥。
    pub report_pdf_issue: Option<String>,
    pub report_origin_set: bool,
    pub push_configured: bool,
}

/// 连接池上限（MT_POOL_*_MAX）。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolMax {
    pub meta: u32,
    pub data: u32,
    pub ddl: u32,
}

/// 配好的一套目录：客户端 + 给前端看的几样东西。
pub type DirectorySetup = (Arc<dyn Directory>, LdapPublic);

/// 目录登录对外可见的那点信息（合同 API-M6 §2.3 的 `ldap` 对象）。
#[derive(Debug, Clone)]
pub struct LdapPublic {
    /// 第一次登录建号时给的角色（`owner` 不允许，合同 D11）
    pub default_role: Role,
    /// 登录页那一行灰字
    pub hint: String,
}

impl AppState {
    /// 默认设置、不托管前端、凭据照常校验、本地目录存储。
    pub fn new(pools: Arc<Pools>) -> Self {
        let settings = Arc::new(SettingsHandle::default());
        Self {
            pools,
            started_at: Instant::now(),
            web_dir: None,
            embedded_web: None,
            login_throttle: new_login_throttle(),
            share_throttle: new_share_throttle(),
            share_open_throttle: new_share_open_throttle(),
            hook_throttle: new_hook_throttle(),
            fixed_identity: None,
            policy: None,
            live: Arc::new(Hub::new()),
            storage: Arc::new(StorageHandle::new(Arc::new(LocalDir::new(
                Settings::default().storage.local_dir,
            )))),
            storage_fixed: false,
            directory: Arc::new(ArcSwap::from_pointee(None)),
            ldap: Arc::new(ArcSwap::from_pointee(None)),
            directory_fixed: false,
            mcp_throttle: new_mcp_throttle(Arc::clone(&settings)),
            runtime: Arc::default(),
            audit: mt_core::audit::new_handle(),
            settings,
        }
    }

    /// 【仅测试】不查库、直接以固定身份处理全部请求（owner 角色）。
    pub fn with_actor(pools: Arc<Pools>, actor: Actor) -> Self {
        Self::new(pools).actor(actor)
    }

    /// 【仅测试】同 [AppState::with_actor]。
    pub fn actor(self, actor: Actor) -> Self {
        self.fixed_identity(Identity {
            user_id: actor.user_id,
            name: "owner".to_string(),
            email: None,
            role: Some(Role::Owner),
            via: Via::Session { id: actor.user_id },
        })
    }

    pub fn fixed_identity(mut self, ident: Identity) -> Self {
        self.fixed_identity = Some(ident);
        self
    }

    pub fn policy(mut self, policy: Policy) -> Self {
        self.policy = Some(policy);
        self
    }

    /// 设前端目录；目录里没有 index.html 就不启用。
    pub fn with_web_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.web_dir = dir.filter(|d| d.join("index.html").is_file());
        self
    }

    // ── 读：每次拿当前那份设置 ──

    /// 当前那份设置（Arc；拿着做完一次请求，中途不会变）。
    pub fn settings(&self) -> Arc<Settings> {
        self.settings.get()
    }

    /// 请求没带 timeZone 时用的时区。
    pub fn default_tz(&self) -> Tz {
        self.settings.get().tz()
    }

    /// 是否允许 Webhook 推到内网 / 本机地址（合同 API-M3 §3.6）。
    pub fn webhook_allow_private(&self) -> bool {
        self.settings.get().automation.webhook_allow_private
    }

    /// 跨站防护里额外放行的来源（scheme://host[:port]）。
    pub fn allowed_origins(&self) -> Arc<Vec<String>> {
        // 很少有请求查它，而且只在非 GET 时查：整份设置克隆一个 Arc 就行
        Arc::new(self.settings.get().general.allowed_origins.clone())
    }

    /// X2：公开表单允许跳转到的 HTTPS 域名（裸域名）；空 = 只允许站内路径。
    pub fn form_redirect_hosts(&self) -> Vec<String> {
        self.settings.get().general.form_redirect_hosts.clone()
    }

    /// 导出的上限（合同 API-M5 §0.3）。
    pub fn export_limits(&self) -> ExportLimits {
        self.settings.get().export_limits()
    }

    /// 导入的上限（合同 API-M5 §0.3）。
    pub fn import_limits(&self) -> ImportLimits {
        self.settings.get().import_limits()
    }

    /// 单个附件的上限（字节）。
    pub fn max_upload_bytes(&self) -> i64 {
        self.settings.get().general.max_upload_bytes
    }

    /// 回收站保留天数（列表里算「还剩几天」；到期清理由 worker 做）。
    pub fn trash_limits(&self) -> TrashLimits {
        self.settings.get().trash_limits()
    }

    /// 当前的文件存储实例。
    pub fn storage(&self) -> Arc<dyn Storage> {
        self.storage.current()
    }

    /// 目录登录客户端；没启用 = None。
    pub fn directory(&self) -> Option<Arc<dyn Directory>> {
        (*self.directory.load_full()).clone()
    }

    /// 给前端看的目录登录信息；没启用 = None。
    pub fn ldap(&self) -> Option<LdapPublic> {
        (*self.ldap.load_full()).clone()
    }

    // ── 写：builder（测试与启动时用；运行时改设置走 crate::settings） ──

    pub fn with_default_tz(self, tz: Tz) -> Self {
        self.settings
            .update(|s| s.general.default_tz = tz.name().to_string());
        self
    }

    /// 允许 Webhook 推到内网 / 本机地址。
    pub fn with_webhook_allow_private(self, allow: bool) -> Self {
        self.settings
            .update(|s| s.automation.webhook_allow_private = allow);
        self
    }

    /// 换一个文件存储（测试指到临时目录）；设了之后重载设置不再动它。
    pub fn with_storage(mut self, storage: Arc<dyn Storage>) -> Self {
        self.storage.swap(storage);
        self.storage_fixed = true;
        self
    }

    /// 导出的上限。
    pub fn with_export_limits(self, limits: ExportLimits) -> Self {
        self.settings.update(|s| {
            s.import_export.export_sync_rows = limits.sync_rows;
            s.import_export.export_max_rows = limits.max_rows;
            s.import_export.export_per_view = limits.max_per_view;
            s.import_export.export_file_days = limits.file_days;
        });
        self
    }

    /// 导入的上限。
    pub fn with_import_limits(self, limits: ImportLimits) -> Self {
        self.settings.update(|s| {
            s.import_export.import_max_mb = limits.max_bytes / 1_048_576;
            s.import_export.import_max_rows = limits.max_rows;
            s.import_export.import_sync_rows = limits.sync_rows;
            s.import_export.import_temp_hours = limits.temp_hours;
        });
        self
    }

    pub fn with_trash_limits(self, limits: TrashLimits) -> Self {
        self.settings
            .update(|s| s.retention.trash_days = limits.retention_days);
        self
    }

    pub fn with_max_upload_bytes(self, bytes: i64) -> Self {
        self.settings.update(|s| s.general.max_upload_bytes = bytes);
        self
    }

    /// 换一个 MCP 限流（测试里把上限调小）。
    pub fn mcp_throttle(mut self, throttle: Arc<McpThrottle>) -> Self {
        self.mcp_throttle = throttle;
        self
    }

    /// 换一个公开链接密码限流（测试里把上限调小）。
    pub fn share_throttle(mut self, throttle: Arc<LoginThrottle>) -> Self {
        self.share_throttle = throttle;
        self
    }

    /// 换一个 `open` 猜 token 的限流（测试里把上限调小）。
    pub fn share_open_throttle(mut self, throttle: Arc<LoginThrottle>) -> Self {
        self.share_open_throttle = throttle;
        self
    }

    /// 换一个入站 Webhook 的限流（测试里把上限调小）。
    pub fn hook_throttle(mut self, throttle: Arc<LoginThrottle>) -> Self {
        self.hook_throttle = throttle;
        self
    }

    /// 填启动级信息（mt-server 启动时调一次）。
    pub fn with_runtime(mut self, runtime: RuntimeInfo) -> Self {
        self.runtime = Arc::new(runtime);
        self
    }

    /// 【仅测试】模型调用策略（允许内网地址、是否落 llm_call）。
    pub fn with_model_policy(self, policy: mt_core::settings::ModelPolicy) -> Self {
        self.settings.update(|s| {
            s.models.allow_private = policy.allow_private;
            s.models.llm_call_record = policy.record;
        });
        self
    }

    /// 接上一个目录（合同 API-M6 §2）；测试里塞 `StaticDirectory`。设了之后重载设置不再动它。
    pub fn with_directory(mut self, directory: Arc<dyn Directory>, public: LdapPublic) -> Self {
        self.directory.store(Arc::new(Some(directory)));
        self.ldap.store(Arc::new(Some(public)));
        self.directory_fixed = true;
        self
    }

    /// 追加一个放行的来源（跨站防护，合同 API-M4 §0.5）。
    pub fn with_allowed_origin(self, origin: String) -> Self {
        self.settings
            .update(|s| s.general.allowed_origins.push(origin));
        self
    }
}

/// 按 LDAP 设置建目录客户端（合同 API-M6 §2.1）：url 空 = 不启用。
/// url 认不出、角色不认识 → CONFIG_INVALID（设置保存前已经校验过，这里是兜底）。
pub fn directory_from_settings(l: &LdapSettings) -> Result<Option<DirectorySetup>, AppError> {
    let url = l.url.trim();
    if url.is_empty() {
        return Ok(None);
    }
    let ok_url = ["ldap://", "ldaps://"]
        .iter()
        .any(|p| url.starts_with(p) && url.len() > p.len());
    if !ok_url {
        return Err(config_invalid(
            "ldap.url",
            url,
            "要写成 ldap://host:389 或 ldaps://host:636",
        ));
    }
    if l.base_dn.trim().is_empty() {
        return Err(config_invalid(
            "ldap.baseDn",
            "",
            "启用 LDAP 时必须填搜索起点，如 ou=people,dc=example,dc=org",
        ));
    }
    // owner 只能来自 /auth/setup（合同 D11）：目录里谁都能改自己的组，不能给 owner
    let default_role = match Role::parse(l.default_role.trim()) {
        Some(Role::Owner) | None => Role::Editor,
        Some(role) => role,
    };
    if l.no_tls_verify {
        tracing::warn!("ldap.noTlsVerify 已打开：不校验目录服务器证书，只给内网自签证书调试用");
    }
    let cfg = LdapConfig {
        url: url.to_string(),
        start_tls: l.start_tls,
        no_tls_verify: l.no_tls_verify,
        bind_dn: l.bind_dn.trim().to_string(),
        bind_password: l.bind_password.clone(),
        base_dn: l.base_dn.trim().to_string(),
        user_filter: l.user_filter.trim().to_string(),
        attr_mail: l.attr_mail.trim().to_string(),
        attr_name: l.attr_name.trim().to_string(),
        email_domain: l.email_domain.trim().to_string(),
        timeout: Duration::from_secs(l.timeout_secs.max(1) as u64),
    };
    if !cfg.user_filter.contains("{login}") {
        tracing::warn!(
            filter = %cfg.user_filter,
            "ldap.userFilter 里没有 login 占位符：每次都用同一个过滤器搜，登录名不参与筛选"
        );
    }
    let public = LdapPublic {
        default_role,
        hint: l.login_hint.trim().to_string(),
    };
    tracing::info!(
        url = %cfg.url,
        base_dn = %cfg.base_dn,
        default_role = default_role.as_str(),
        "directory login enabled"
    );
    Ok(Some((Arc::new(LdapDirectory::new(cfg)), public)))
}

/// 按存储设置建实例（合同 API-M9 §4.2）。
pub fn storage_from_settings(s: &StorageSettings) -> Result<Arc<dyn Storage>, AppError> {
    mt_storage::from_settings(s)
}

fn new_mcp_throttle(settings: Arc<SettingsHandle>) -> Arc<McpThrottle> {
    Arc::new(McpThrottle::new(Duration::from_secs(60), settings))
}

fn config_invalid(path: &str, value: &str, reason: &str) -> AppError {
    AppError::new(
        ErrorCode::ConfigInvalid,
        format!("系统设置 {path} {reason}"),
    )
    .with_details(serde_json::json!({ "path": path, "value": value }))
}

/// MT_WEB_DIR；没设 → 工作目录下的 web/dist；设成空串 = 不托管前端。
pub fn web_dir_from_env() -> Result<Option<PathBuf>, AppError> {
    match std::env::var("MT_WEB_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        None if std::env::var_os("MT_WEB_DIR").is_some() => Ok(None),
        None => Ok(Some(PathBuf::from("web/dist"))),
        Some(dir) => Ok(Some(PathBuf::from(dir.trim()))),
    }
}
