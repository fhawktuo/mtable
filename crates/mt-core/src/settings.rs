//! 系统设置（合同 docs/API-M9.md §1）：一份 JSON 文档，存 `mt_meta.app_setting`，页面上改、运行时生效。
//!
//! 这里的类型是文档的权威形状：JSON 键 camelCase；默认值 = 改造前各环境变量的默认值（字段文档里标了原变量名）。
//! 升级后首次启动 [Settings::from_env] 把那些环境变量导入一次，之后只认库。
//! 密钥字段（[SECRET_PATHS]）在库里是密文、接口返回时脱敏；这里只管形状与校验，不管加解密。

use std::sync::Arc;

use arc_swap::ArcSwap;
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    error::AppError,
    export::{
        DEFAULT_FILE_DAYS, DEFAULT_MAX_PER_VIEW, DEFAULT_MAX_ROWS as DEFAULT_EXPORT_MAX_ROWS,
        DEFAULT_SYNC_ROWS as DEFAULT_EXPORT_SYNC_ROWS, ExportLimits,
    },
    import::{
        DEFAULT_MAX_BYTES, DEFAULT_MAX_ROWS as DEFAULT_IMPORT_MAX_ROWS,
        DEFAULT_SYNC_ROWS as DEFAULT_IMPORT_SYNC_ROWS, DEFAULT_TEMP_HOURS, ImportLimits,
    },
    role::Role,
    trash::{DEFAULT_PRUNE_BATCH, DEFAULT_RETENTION_DAYS, TrashLimits},
};

/// 请求没带 timeZone 时的默认时区（原 MT_DEFAULT_TIME_ZONE）。
pub const DEFAULT_TZ: Tz = Tz::Asia__Shanghai;
/// 单个附件的默认上限（原 MT_MAX_UPLOAD_BYTES）。
pub const DEFAULT_MAX_UPLOAD_BYTES: i64 = 200 * 1024 * 1024;
/// 页面上允许设的最大值：单文件 4 GiB、导入 4096 MB。路由层给流式上传的上限按它留。
pub const MAX_UPLOAD_BYTES: i64 = 4 * 1024 * 1024 * 1024;
pub const MAX_IMPORT_MB: i64 = 4096;
/// S3 分片大小范围（S3 规定每片至少 5 MiB、至多 5 GiB）。
pub const MIN_PART_MB: i64 = 5;
pub const MAX_PART_MB: i64 = 5 * 1024;

/// 文档里的密钥字段（camelCase 路径）。PUT 时留空 = 保留原值；GET 永远脱敏。
pub const SECRET_PATHS: [&str; 9] = [
    "storage.s3.secretAccessKey",
    "storage.s3.sessionToken",
    "ldap.bindPassword",
    "audit.sinks.objectLock.secretAccessKey",
    "audit.sinks.dingtalk.secret",
    "notifications.smtp.password",
    "notifications.dingtalk.secret",
    "notifications.dingtalk.webhook",
    "notifications.wecom.webhook",
];

/// 整份设置。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub general: GeneralSettings,
    pub storage: StorageSettings,
    pub ldap: LdapSettings,
    pub import_export: ImportExportSettings,
    pub automation: AutomationSettings,
    pub notifications: NotificationSettings,
    pub models: ModelSettings,
    pub mcp: McpSettings,
    pub retention: RetentionSettings,
    pub audit: AuditSettings,
}

/// 常规：时区、跨站来源、单文件上限。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GeneralSettings {
    /// IANA 时区名（MT_DEFAULT_TIME_ZONE）。
    pub default_tz: String,
    /// 额外放行的跨站来源，每项 scheme://host[:port]（MT_ALLOWED_ORIGINS）。
    pub allowed_origins: Vec<String>,
    /// 公开表单提交成功后允许跳转到的 HTTPS 域名（X2，MT_FORM_REDIRECT_HOSTS）；
    /// 空 = 只允许站内路径。
    pub form_redirect_hosts: Vec<String>,
    /// 单个附件的字节数（MT_MAX_UPLOAD_BYTES）。
    pub max_upload_bytes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageBackend {
    #[default]
    Local,
    S3,
}

impl StorageBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::S3 => "s3",
        }
    }

    /// 另一个后端（迁移的方向：from → other）。
    pub fn other(self) -> Self {
        match self {
            Self::Local => Self::S3,
            Self::S3 => Self::Local,
        }
    }
}

/// 文件存储：本地目录或 S3 兼容对象存储（合同 API-M5 §3.4、API-M9 §4）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StorageSettings {
    pub backend: StorageBackend,
    /// 本地盘根目录（MT_STORAGE_DIR）；容器里要给绝对路径。切到 S3 后仍用于迁移存量文件。
    pub local_dir: String,
    pub s3: S3Settings,
}

impl StorageSettings {
    /// 排队时冻结后端、目录和桶的位置。任务行里不存储凭据。
    pub fn job_target(&self) -> serde_json::Value {
        serde_json::json!({
            "backend": self.backend, "localDir": self.local_dir,
            "endpoint": self.s3.endpoint, "region": self.s3.region,
            "bucket": self.s3.bucket, "prefix": self.s3.prefix,
            "pathStyle": self.s3.path_style
        })
    }

    /// 同样的参数、换成指定后端（迁移 / 清理时按它建实例，和当前生效的是哪个无关）。
    pub fn with_backend(&self, backend: StorageBackend) -> Self {
        Self {
            backend,
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct S3Settings {
    /// 端点；空 = AWS 官方（MinIO / OSS / RGW 等要填）。
    pub endpoint: String,
    pub bucket: String,
    /// AWS 必须对；MinIO 随便填。默认 us-east-1。
    pub region: String,
    pub access_key_id: String,
    /// 密钥字段：库里密文、接口脱敏。
    pub secret_access_key: String,
    /// 密钥字段：STS 临时凭据用，可空。
    pub session_token: String,
    /// true = path-style（MinIO / RGW / COS），false = virtual-hosted（AWS）。
    pub path_style: bool,
    /// 允许 http:// 明文端点（内网 MinIO）。
    pub allow_http: bool,
    /// 跳过证书校验（自签证书调试用）。
    pub skip_tls_verify: bool,
    /// 对象键前缀，一个桶多个系统共用时用；空 = 不加。
    pub prefix: String,
    /// 分片上传的片大小（MiB）。
    pub part_mb: i64,
}

/// 目录（LDAP）登录（合同 API-M6 §2）；`url` 空 = 不启用。各字段原 MT_LDAP_*。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LdapSettings {
    pub url: String,
    pub base_dn: String,
    pub bind_dn: String,
    /// 密钥字段。
    pub bind_password: String,
    pub user_filter: String,
    pub attr_mail: String,
    pub attr_name: String,
    /// 目录里没有邮箱属性时补的后缀。
    pub email_domain: String,
    /// viewer / commenter / editor / admin（owner 只能由首次设置产生）。
    pub default_role: String,
    /// 登录页那行灰字；空 = 前端默认文案。
    pub login_hint: String,
    pub start_tls: bool,
    pub no_tls_verify: bool,
    pub timeout_secs: i64,
}

/// 导入 / 导出的上限（合同 API-M5 §0.3）。原 MT_IMPORT_* / MT_EXPORT_*。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportExportSettings {
    /// 导入文件上限，MB（MT_IMPORT_MAX_MB）。
    pub import_max_mb: i64,
    pub import_max_rows: i64,
    /// 不超过这么多行同步写，超过转异步（MT_IMPORT_SYNC_ROWS）。
    pub import_sync_rows: i64,
    /// 导入源文件留几小时（MT_IMPORT_TEMP_HOURS）。
    pub import_temp_hours: i64,
    pub export_sync_rows: i64,
    pub export_max_rows: i64,
    /// 同一视图同时几个进行中的导出（MT_EXPORT_PER_VIEW）。
    pub export_per_view: i64,
    /// 导出结果文件留几天（MT_EXPORT_FILE_DAYS）。
    pub export_file_days: i64,
}

/// 自动化：Webhook 内网开关与三个批量。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutomationSettings {
    /// 允许 Webhook 推到内网 / 本机（MT_WEBHOOK_ALLOW_PRIVATE；合同 API-M3 §3.6）。
    pub webhook_allow_private: bool,
    /// 一轮最多算多少行变更缓冲（MT_DRAIN_BATCH）。
    pub drain_batch: i64,
    /// 一轮最多并发发几条 Webhook（MT_DELIVER_BATCH）。
    pub deliver_batch: i64,
    /// 一轮最多同时跑几条自动化（MT_RUN_BATCH）。
    pub run_batch: i64,
}

/// 自动化外发渠道。Webhook 地址和凭据只在管理员设置中维护。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationSettings {
    pub smtp: SmtpSettings,
    pub dingtalk: RobotSettings,
    pub wecom: WeComSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SmtpSettings {
    pub enabled: bool,
    pub host: String,
    pub port: i64,
    pub security: SmtpSecurity,
    pub username: String,
    pub password: String,
    pub from: String,
    pub timeout_secs: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmtpSecurity {
    Plain,
    #[default]
    StartTls,
    Tls,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct RobotSettings {
    pub enabled: bool,
    pub webhook: String,
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct WeComSettings {
    pub enabled: bool,
    pub webhook: String,
}

/// 模型与 MCP。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelSettings {
    /// 允许模型地址指向内网 / 本机（MT_MODEL_ALLOW_PRIVATE）。
    pub allow_private: bool,
    /// 每次模型调用落一行 llm_call（MT_LLM_CALL_RECORD）。
    pub llm_call_record: bool,
    /// 一次导入方案运行最多多少行（MT_IMPORT_PLAN_MAX_ROWS）。
    pub plan_max_rows: i64,
    /// 一次导入方案运行最多调多少次模型（MT_IMPORT_PLAN_MAX_LLM_CALLS）。
    pub plan_max_llm_calls: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpSettings {
    /// 每个 MCP key 每分钟最多调多少次（MT_MCP_RATE_PER_MIN；合同 API-M6 §1.7）。
    pub rate_per_min: i64,
}

/// 保留与清理：各后台数据的保留期。最后两项 0 = 永不清理。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RetentionSettings {
    /// 变更历史（MT_HISTORY_RETENTION_DAYS）。
    pub history_days: i64,
    /// 事件流（MT_EVENT_RETENTION_DAYS）。
    pub event_days: i64,
    /// Webhook 投递日志（MT_DELIVERY_RETENTION_DAYS）。
    pub delivery_days: i64,
    /// 自动化运行日志（MT_RUN_RETENTION_DAYS）。
    pub run_days: i64,
    /// 站内通知（MT_NOTIFICATION_RETENTION_DAYS）。
    pub notification_days: i64,
    /// 导入 / 导出任务行（MT_JOB_RETENTION_DAYS）。
    pub job_days: i64,
    /// 上传后多久没挂上单元格算没人要（MT_FILE_ORPHAN_HOURS，小时）。
    pub file_orphan_hours: i64,
    /// 没人要的附件软删后多久物理删（MT_FILE_RETENTION_DAYS）。
    pub file_days: i64,
    /// 回收站（MT_TRASH_RETENTION_DAYS）。
    pub trash_days: i64,
    /// LLM 调用记录（MT_LLM_CALL_RETENTION_DAYS）；它是训练数据，0 = 永不清理。
    pub llm_call_days: i64,
    /// MCP 调用审计（MT_MCP_CALL_RETENTION_DAYS）；0 = 永不清理。
    pub mcp_call_days: i64,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            default_tz: DEFAULT_TZ.name().to_string(),
            allowed_origins: Vec::new(),
            form_redirect_hosts: Vec::new(),
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
        }
    }
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            backend: StorageBackend::Local,
            local_dir: "data/storage".into(),
            s3: S3Settings::default(),
        }
    }
}

impl Default for S3Settings {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            session_token: String::new(),
            path_style: true,
            allow_http: false,
            skip_tls_verify: false,
            prefix: String::new(),
            part_mb: 8,
        }
    }
}

impl Default for LdapSettings {
    fn default() -> Self {
        Self {
            url: String::new(),
            base_dn: String::new(),
            bind_dn: String::new(),
            bind_password: String::new(),
            user_filter: "(|(mail={login})(uid={login}))".into(),
            attr_mail: "mail".into(),
            attr_name: "displayName".into(),
            email_domain: String::new(),
            default_role: Role::Editor.as_str().into(),
            login_hint: String::new(),
            start_tls: false,
            no_tls_verify: false,
            timeout_secs: 5,
        }
    }
}

impl Default for ImportExportSettings {
    fn default() -> Self {
        Self {
            import_max_mb: DEFAULT_MAX_BYTES / 1024 / 1024,
            import_max_rows: DEFAULT_IMPORT_MAX_ROWS,
            import_sync_rows: DEFAULT_IMPORT_SYNC_ROWS,
            import_temp_hours: DEFAULT_TEMP_HOURS,
            export_sync_rows: DEFAULT_EXPORT_SYNC_ROWS,
            export_max_rows: DEFAULT_EXPORT_MAX_ROWS,
            export_per_view: DEFAULT_MAX_PER_VIEW,
            export_file_days: DEFAULT_FILE_DAYS,
        }
    }
}

impl Default for AutomationSettings {
    fn default() -> Self {
        Self {
            webhook_allow_private: false,
            drain_batch: 200,
            deliver_batch: 20,
            run_batch: 20,
        }
    }
}

impl Default for SmtpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            security: SmtpSecurity::StartTls,
            username: String::new(),
            password: String::new(),
            from: String::new(),
            timeout_secs: 10,
        }
    }
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            allow_private: false,
            llm_call_record: true,
            plan_max_rows: 20_000,
            plan_max_llm_calls: 2_000,
        }
    }
}

impl Default for McpSettings {
    fn default() -> Self {
        Self { rate_per_min: 120 }
    }
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            history_days: 730,
            event_days: 7,
            delivery_days: 30,
            run_days: 30,
            notification_days: 90,
            job_days: 365,
            file_orphan_hours: 24,
            file_days: 30,
            trash_days: DEFAULT_RETENTION_DAYS,
            llm_call_days: 730,
            mcp_call_days: 90,
        }
    }
}

/// 审计锚点（方案 docs/审计日志与防篡改方案.md §5、§6）：链头打包成锚点写到数据库之外，
/// 有了它，「改了库里的链再重算」也藏不住。三个时长单位都是分钟。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AuditSettings {
    /// 链头有变化时，隔多久打一个锚点（worker 按此节拍检查，没变就不写）。
    pub anchor_minutes: i64,
    /// 副锚点（钉钉审计群）隔多久把最新锚点发一遍；0 = 不发。
    pub witness_minutes: i64,
    /// 链头变了却超过这么久没有新锚点 = 逾期（页面红条 + 钉钉群告警）。
    pub alert_minutes: i64,
    pub sinks: AuditSinks,
}

/// 锚点往哪儿写（合同 API-M10 §1.5）：主锚点 Object Lock、副锚点钉钉，各自可开关。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AuditSinks {
    pub object_lock: ObjectLockSettings,
    pub dingtalk: DingTalkSettings,
}

impl Default for AuditSettings {
    fn default() -> Self {
        Self {
            anchor_minutes: 5,
            witness_minutes: 60,
            alert_minutes: 30,
            sinks: AuditSinks::default(),
        }
    }
}

/// 主锚点：S3 兼容对象存储里一个开了 Object Lock（compliance）的独立桶，密钥只能 Put / Get
/// （方案 §5.3）。写入不需要特殊头，删不掉靠桶的保留期，不靠我们。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ObjectLockSettings {
    pub enabled: bool,
    /// 端点；空 = AWS 官方。
    pub endpoint: String,
    pub bucket: String,
    /// AWS 必须对；MinIO 随便填。空 = us-east-1。
    pub region: String,
    pub access_key_id: String,
    /// 密钥字段：库里密文、接口脱敏。
    pub secret_access_key: String,
    /// true = path-style（MinIO / RGW / COS），false = virtual-hosted（AWS）。审计桶多是自建，默认开。
    pub path_style: bool,
    /// 允许 http:// 明文端点（内网 MinIO）。
    pub allow_http: bool,
    /// 跳过证书校验（自签证书调试用）。
    pub skip_tls_verify: bool,
    /// 对象键前缀；空 = 桶根。锚点对象键是 {prefix}/anchors/{seq:012d}.json。
    pub prefix: String,
}

impl Default for ObjectLockSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            path_style: true,
            allow_http: false,
            skip_tls_verify: false,
            prefix: String::new(),
        }
    }
}

impl ObjectLockSettings {
    pub fn region_or_default(&self) -> &str {
        if self.region.trim().is_empty() {
            "us-east-1"
        } else {
            self.region.trim()
        }
    }
}

/// 副锚点：钉钉群自定义机器人（安全设置选「加签」），定期把最新锚点的哈希发到群里，
/// 让数据库之外的人手里也有一份（方案 §6）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DingTalkSettings {
    pub enabled: bool,
    /// https://oapi.dingtalk.com/robot/send?access_token=…
    pub webhook: String,
    /// 密钥字段：机器人「加签」的密钥（SEC 开头）。
    pub secret: String,
}

/// 校验没过的一项：`path` 是文档里的 camelCase 路径，页面据此定位到字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub path: String,
    pub message: String,
}

impl Settings {
    /// 全部校验一遍；有问题返回每一项（页面一次全标出来）。
    pub fn validate(&self) -> Result<(), Vec<Issue>> {
        let mut issues = Vec::new();
        let g = &self.general;
        check(
            &mut issues,
            "general.defaultTz",
            g.default_tz.parse::<Tz>().is_ok(),
            "不是合法的 IANA 时区名，如 Asia/Shanghai",
        );
        for (i, o) in g.allowed_origins.iter().enumerate() {
            check(
                &mut issues,
                &format!("general.allowedOrigins.{i}"),
                origin_ok(o),
                "要写成 https://host[:port]，不带路径和末尾斜杠",
            );
        }
        for (i, h) in g.form_redirect_hosts.iter().enumerate() {
            check(
                &mut issues,
                &format!("general.formRedirectHosts.{i}"),
                host_ok(h),
                "要写成域名，如 partner.example.com，不带 https://、路径和端口",
            );
        }
        bounded(
            &mut issues,
            "general.maxUploadBytes",
            g.max_upload_bytes,
            1,
            MAX_UPLOAD_BYTES,
            "字节",
        );

        let s = &self.storage;
        check(
            &mut issues,
            "storage.localDir",
            !s.local_dir.trim().is_empty(),
            "不能为空",
        );
        let c = &s.s3;
        if s.backend == StorageBackend::S3 {
            check(
                &mut issues,
                "storage.s3.bucket",
                !c.bucket.trim().is_empty(),
                "使用 S3 时必须填桶名",
            );
            check(
                &mut issues,
                "storage.s3.region",
                !c.region.trim().is_empty(),
                "使用 S3 时必须填区域",
            );
            check(
                &mut issues,
                "storage.s3.accessKeyId",
                !c.access_key_id.trim().is_empty(),
                "使用 S3 时必须填访问密钥 ID",
            );
            check(
                &mut issues,
                "storage.s3.secretAccessKey",
                !c.secret_access_key.is_empty(),
                "使用 S3 时必须填访问密钥",
            );
        }
        if !c.endpoint.trim().is_empty() {
            let url = url::Url::parse(c.endpoint.trim()).ok();
            let ok = url.as_ref().is_some_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some_and(|h| !h.is_empty())
                    && (u.path().is_empty() || u.path() == "/")
                    && u.query().is_none()
                    && u.fragment().is_none()
            });
            check(
                &mut issues,
                "storage.s3.endpoint",
                ok,
                "要写成 https://host[:port]，不带路径",
            );
            check(
                &mut issues,
                "storage.s3.allowHttp",
                !url.as_ref().is_some_and(|u| u.scheme() == "http") || c.allow_http,
                "端点是 http:// 时必须打开「允许明文 HTTP」",
            );
        }
        check(
            &mut issues,
            "storage.s3.prefix",
            prefix_ok(&c.prefix),
            "只能用小写字母、数字、/ - .，不能有空段",
        );
        bounded(
            &mut issues,
            "storage.s3.partMb",
            c.part_mb,
            MIN_PART_MB,
            MAX_PART_MB,
            "MiB",
        );

        let a = &self.audit;
        positive(&mut issues, "audit.anchorMinutes", a.anchor_minutes, "分钟");
        check(
            &mut issues,
            "audit.witnessMinutes",
            a.witness_minutes >= 0,
            "必须是不小于 0 的整数（分钟，0 = 不发）",
        );
        positive(&mut issues, "audit.alertMinutes", a.alert_minutes, "分钟");
        let o = &a.sinks.object_lock;
        if o.enabled {
            check(
                &mut issues,
                "audit.sinks.objectLock.bucket",
                !o.bucket.trim().is_empty(),
                "启用主锚点时必须填桶名（开了 Object Lock 的独立桶）",
            );
            check(
                &mut issues,
                "audit.sinks.objectLock.accessKeyId",
                !o.access_key_id.trim().is_empty(),
                "启用主锚点时必须填访问密钥 ID",
            );
            check(
                &mut issues,
                "audit.sinks.objectLock.secretAccessKey",
                !o.secret_access_key.is_empty(),
                "启用主锚点时必须填访问密钥",
            );
        }
        if !o.endpoint.trim().is_empty() {
            check(
                &mut issues,
                "audit.sinks.objectLock.endpoint",
                endpoint_ok(&o.endpoint),
                "要写成 https://host[:port]，不带路径",
            );
            check(
                &mut issues,
                "audit.sinks.objectLock.allowHttp",
                !o.endpoint.trim().starts_with("http://") || o.allow_http,
                "端点是 http:// 时必须打开「允许明文 HTTP」",
            );
        }
        check(
            &mut issues,
            "audit.sinks.objectLock.prefix",
            prefix_ok(&o.prefix),
            "只能用小写字母、数字、/ - .，不能有空段",
        );
        let d = &a.sinks.dingtalk;
        if d.enabled {
            check(
                &mut issues,
                "audit.sinks.dingtalk.webhook",
                d.webhook
                    .trim()
                    .starts_with("https://oapi.dingtalk.com/robot/send"),
                "要填钉钉机器人的 Webhook（https://oapi.dingtalk.com/robot/send?access_token=…）",
            );
            check(
                &mut issues,
                "audit.sinks.dingtalk.secret",
                !d.secret.is_empty(),
                "启用副锚点时必须填机器人的加签密钥（安全设置 → 加签）",
            );
        }

        let n = &self.notifications;
        if n.smtp.enabled {
            check(
                &mut issues,
                "notifications.smtp.host",
                !n.smtp.host.trim().is_empty(),
                "启用邮件时必须填写 SMTP 主机",
            );
            bounded(
                &mut issues,
                "notifications.smtp.port",
                n.smtp.port,
                1,
                65535,
                "端口",
            );
            check(
                &mut issues,
                "notifications.smtp.from",
                email_address_ok(&n.smtp.from),
                "发件人要填写有效邮箱地址",
            );
            bounded(
                &mut issues,
                "notifications.smtp.timeoutSecs",
                n.smtp.timeout_secs,
                1,
                60,
                "秒",
            );
        }
        if n.dingtalk.enabled {
            check(
                &mut issues,
                "notifications.dingtalk.webhook",
                n.dingtalk.webhook.trim().starts_with("https://"),
                "群机器人 Webhook 必须使用 HTTPS",
            );
        }
        if n.wecom.enabled {
            check(
                &mut issues,
                "notifications.wecom.webhook",
                n.wecom.webhook.trim().starts_with("https://"),
                "群机器人 Webhook 必须使用 HTTPS",
            );
        }
        if n.dingtalk.enabled {
            check(
                &mut issues,
                "notifications.dingtalk.secret",
                !n.dingtalk.secret.is_empty(),
                "启用钉钉时必须填写加签密钥",
            );
        }

        let l = &self.ldap;
        if !l.url.trim().is_empty() {
            check(
                &mut issues,
                "ldap.url",
                ["ldap://", "ldaps://"]
                    .iter()
                    .any(|p| l.url.trim().starts_with(p) && l.url.trim().len() > p.len()),
                "要写成 ldap://host:389 或 ldaps://host:636",
            );
            check(
                &mut issues,
                "ldap.baseDn",
                !l.base_dn.trim().is_empty(),
                "启用目录登录时必须填搜索起点",
            );
            check(
                &mut issues,
                "ldap.userFilter",
                !l.user_filter.trim().is_empty(),
                "不能为空",
            );
            check(
                &mut issues,
                "ldap.attrMail",
                !l.attr_mail.trim().is_empty(),
                "不能为空",
            );
            check(
                &mut issues,
                "ldap.attrName",
                !l.attr_name.trim().is_empty(),
                "不能为空",
            );
            check(
                &mut issues,
                "ldap.defaultRole",
                matches!(Role::parse(l.default_role.trim()), Some(r) if r != Role::Owner),
                "只能是 viewer / commenter / editor / admin（owner 只能由首次设置产生）",
            );
            positive(&mut issues, "ldap.timeoutSecs", l.timeout_secs, "秒");
        }

        let ie = &self.import_export;
        bounded(
            &mut issues,
            "importExport.importMaxMb",
            ie.import_max_mb,
            1,
            MAX_IMPORT_MB,
            "MB",
        );
        positive(
            &mut issues,
            "importExport.importMaxRows",
            ie.import_max_rows,
            "行",
        );
        positive(
            &mut issues,
            "importExport.importSyncRows",
            ie.import_sync_rows,
            "行",
        );
        positive(
            &mut issues,
            "importExport.importTempHours",
            ie.import_temp_hours,
            "小时",
        );
        positive(
            &mut issues,
            "importExport.exportSyncRows",
            ie.export_sync_rows,
            "行",
        );
        positive(
            &mut issues,
            "importExport.exportMaxRows",
            ie.export_max_rows,
            "行",
        );
        positive(
            &mut issues,
            "importExport.exportPerView",
            ie.export_per_view,
            "个",
        );
        positive(
            &mut issues,
            "importExport.exportFileDays",
            ie.export_file_days,
            "天",
        );

        let a = &self.automation;
        positive(&mut issues, "automation.drainBatch", a.drain_batch, "行");
        positive(
            &mut issues,
            "automation.deliverBatch",
            a.deliver_batch,
            "条",
        );
        positive(&mut issues, "automation.runBatch", a.run_batch, "条");

        positive(
            &mut issues,
            "models.planMaxRows",
            self.models.plan_max_rows,
            "行",
        );
        positive(
            &mut issues,
            "models.planMaxLlmCalls",
            self.models.plan_max_llm_calls,
            "次",
        );
        positive(&mut issues, "mcp.ratePerMin", self.mcp.rate_per_min, "次");

        let r = &self.retention;
        for (path, v) in [
            ("retention.historyDays", r.history_days),
            ("retention.eventDays", r.event_days),
            ("retention.deliveryDays", r.delivery_days),
            ("retention.runDays", r.run_days),
            ("retention.notificationDays", r.notification_days),
            ("retention.jobDays", r.job_days),
            ("retention.fileDays", r.file_days),
            ("retention.trashDays", r.trash_days),
        ] {
            positive(&mut issues, path, v, "天");
        }
        positive(
            &mut issues,
            "retention.fileOrphanHours",
            r.file_orphan_hours,
            "小时",
        );
        for (path, v) in [
            ("retention.llmCallDays", r.llm_call_days),
            ("retention.mcpCallDays", r.mcp_call_days),
        ] {
            check(
                &mut issues,
                path,
                v >= 0,
                "必须是不小于 0 的整数（天，0 = 永不清理）",
            );
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    /// 服务端时区。校验过一定合法；没校验（比如刚从库读到坏数据）退到默认。
    pub fn tz(&self) -> Tz {
        self.general.default_tz.trim().parse().unwrap_or(DEFAULT_TZ)
    }

    pub fn import_limits(&self) -> ImportLimits {
        let ie = &self.import_export;
        ImportLimits {
            max_bytes: ie.import_max_mb * 1024 * 1024,
            max_rows: ie.import_max_rows,
            sync_rows: ie.import_sync_rows,
            temp_hours: ie.import_temp_hours,
        }
    }

    pub fn export_limits(&self) -> ExportLimits {
        let ie = &self.import_export;
        ExportLimits {
            sync_rows: ie.export_sync_rows,
            max_rows: ie.export_max_rows,
            max_per_view: ie.export_per_view,
            file_days: ie.export_file_days,
        }
    }

    pub fn trash_limits(&self) -> TrashLimits {
        // prune_batch 不进页面：没有对应的环境变量，一直用常量
        TrashLimits {
            retention_days: self.retention.trash_days,
            prune_batch: DEFAULT_PRUNE_BATCH,
        }
    }

    /// 传给 mt-flow 的模型调用策略（MT_MODEL_ALLOW_PRIVATE / MT_LLM_CALL_RECORD）。
    pub fn model_policy(&self) -> ModelPolicy {
        ModelPolicy {
            allow_private: self.models.allow_private,
            record: self.models.llm_call_record,
        }
    }

    /// 存库前整理：去首尾空白、来源小写、邮箱域名去掉 @、S3 前缀去掉首尾斜杠。
    pub fn normalized(mut self) -> Self {
        let g = &mut self.general;
        g.default_tz = g.default_tz.trim().to_string();
        g.allowed_origins = g
            .allowed_origins
            .iter()
            .map(|o| o.trim().to_ascii_lowercase())
            .filter(|o| !o.is_empty())
            .collect();
        let mut seen_hosts = std::collections::HashSet::new();
        g.form_redirect_hosts = g
            .form_redirect_hosts
            .iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty() && seen_hosts.insert(h.to_string()))
            .collect();
        let l = &mut self.ldap;
        for s in [
            &mut l.url,
            &mut l.base_dn,
            &mut l.bind_dn,
            &mut l.user_filter,
            &mut l.attr_mail,
            &mut l.attr_name,
            &mut l.default_role,
            &mut l.login_hint,
        ] {
            *s = s.trim().to_string();
        }
        l.email_domain = l
            .email_domain
            .trim_end()
            .trim_start_matches(|c: char| c == '@' || c.is_whitespace())
            .to_string();
        let s = &mut self.storage;
        s.local_dir = s.local_dir.trim().to_string();
        let c = &mut s.s3;
        for s in [
            &mut c.endpoint,
            &mut c.bucket,
            &mut c.region,
            &mut c.access_key_id,
        ] {
            *s = s.trim().to_string();
        }
        let prefix_edge = |c: char| c == '/' || c.is_whitespace();
        c.prefix = c.prefix.trim_matches(prefix_edge).to_string();
        let o = &mut self.audit.sinks.object_lock;
        for s in [&mut o.endpoint, &mut o.bucket, &mut o.access_key_id] {
            *s = s.trim().to_string();
        }
        o.region = o.region.trim().to_string();
        o.prefix = o.prefix.trim_matches(prefix_edge).to_string();
        self.audit.sinks.dingtalk.webhook = self.audit.sinks.dingtalk.webhook.trim().to_string();
        self.notifications.smtp.host = self.notifications.smtp.host.trim().to_string();
        self.notifications.smtp.username = self.notifications.smtp.username.trim().to_string();
        self.notifications.smtp.from = self.notifications.smtp.from.trim().to_string();
        self.notifications.dingtalk.webhook =
            self.notifications.dingtalk.webhook.trim().to_string();
        self.notifications.wecom.webhook = self.notifications.wecom.webhook.trim().to_string();
        self
    }

    pub fn to_doc(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }

    pub fn from_doc(doc: &Value) -> Result<Self, AppError> {
        serde_json::from_value(doc.clone())
            .map_err(|e| AppError::internal(format!("设置文档解析失败：{e}")).with_source(e))
    }

    /// 升级后首次启动用：把原来的 45 个环境变量读成一份设置（之后不再读）。
    /// 某一项不合法 → 用默认值并在返回的提示里说明，升级不该被一个旧变量挡住。
    pub fn from_env() -> (Settings, Vec<String>) {
        let mut env = Env::default();
        let g = GeneralSettings {
            default_tz: env
                .text("MT_DEFAULT_TIME_ZONE")
                .unwrap_or_else(|| DEFAULT_TZ.name().to_string()),
            allowed_origins: env.list("MT_ALLOWED_ORIGINS", origin_ok),
            form_redirect_hosts: env.list("MT_FORM_REDIRECT_HOSTS", host_ok),
            max_upload_bytes: env.int("MT_MAX_UPLOAD_BYTES", DEFAULT_MAX_UPLOAD_BYTES, 1, "字节"),
        };
        let storage = StorageSettings {
            local_dir: env
                .text("MT_STORAGE_DIR")
                .unwrap_or_else(|| "data/storage".into()),
            ..StorageSettings::default()
        };
        let ldap = LdapSettings {
            url: env.text("MT_LDAP_URL").unwrap_or_default(),
            base_dn: env.text("MT_LDAP_BASE_DN").unwrap_or_default(),
            bind_dn: env.text("MT_LDAP_BIND_DN").unwrap_or_default(),
            bind_password: std::env::var("MT_LDAP_BIND_PASSWORD").unwrap_or_default(),
            user_filter: env
                .text("MT_LDAP_USER_FILTER")
                .unwrap_or_else(|| LdapSettings::default().user_filter),
            attr_mail: env
                .text("MT_LDAP_ATTR_MAIL")
                .unwrap_or_else(|| "mail".into()),
            attr_name: env
                .text("MT_LDAP_ATTR_NAME")
                .unwrap_or_else(|| "displayName".into()),
            email_domain: env.text("MT_LDAP_EMAIL_DOMAIN").unwrap_or_default(),
            default_role: env
                .text("MT_LDAP_DEFAULT_ROLE")
                .unwrap_or_else(|| Role::Editor.as_str().into()),
            login_hint: env.text("MT_LDAP_LOGIN_HINT").unwrap_or_default(),
            start_tls: env.flag("MT_LDAP_STARTTLS"),
            no_tls_verify: env.flag("MT_LDAP_NO_TLS_VERIFY"),
            timeout_secs: env.int("MT_LDAP_TIMEOUT_SECS", 5, 1, "秒"),
        };
        let mut settings = Settings {
            general: g,
            storage,
            ldap,
            import_export: ImportExportSettings {
                import_max_mb: env.int(
                    "MT_IMPORT_MAX_MB",
                    DEFAULT_MAX_BYTES / 1024 / 1024,
                    1,
                    "MB",
                ),
                import_max_rows: env.int("MT_IMPORT_MAX_ROWS", DEFAULT_IMPORT_MAX_ROWS, 1, "行"),
                import_sync_rows: env.int("MT_IMPORT_SYNC_ROWS", DEFAULT_IMPORT_SYNC_ROWS, 1, "行"),
                import_temp_hours: env.int("MT_IMPORT_TEMP_HOURS", DEFAULT_TEMP_HOURS, 1, "小时"),
                export_sync_rows: env.int("MT_EXPORT_SYNC_ROWS", DEFAULT_EXPORT_SYNC_ROWS, 1, "行"),
                export_max_rows: env.int("MT_EXPORT_MAX_ROWS", DEFAULT_EXPORT_MAX_ROWS, 1, "行"),
                export_per_view: env.int("MT_EXPORT_PER_VIEW", DEFAULT_MAX_PER_VIEW, 1, "个"),
                export_file_days: env.int("MT_EXPORT_FILE_DAYS", DEFAULT_FILE_DAYS, 1, "天"),
            },
            automation: AutomationSettings {
                webhook_allow_private: env.flag("MT_WEBHOOK_ALLOW_PRIVATE"),
                drain_batch: env.int("MT_DRAIN_BATCH", 200, 1, "行"),
                deliver_batch: env.int("MT_DELIVER_BATCH", 20, 1, "条"),
                run_batch: env.int("MT_RUN_BATCH", 20, 1, "条"),
            },
            notifications: NotificationSettings::default(),
            models: ModelSettings {
                allow_private: env.flag("MT_MODEL_ALLOW_PRIVATE"),
                llm_call_record: !env.text("MT_LLM_CALL_RECORD").is_some_and(|v| v == "0"),
                plan_max_rows: env.int("MT_IMPORT_PLAN_MAX_ROWS", 20_000, 1, "行"),
                plan_max_llm_calls: env.int("MT_IMPORT_PLAN_MAX_LLM_CALLS", 2_000, 1, "次"),
            },
            mcp: McpSettings {
                rate_per_min: env.int("MT_MCP_RATE_PER_MIN", 120, 1, "次"),
            },
            retention: RetentionSettings {
                history_days: env.int("MT_HISTORY_RETENTION_DAYS", 730, 1, "天"),
                event_days: env.int("MT_EVENT_RETENTION_DAYS", 7, 1, "天"),
                delivery_days: env.int("MT_DELIVERY_RETENTION_DAYS", 30, 1, "天"),
                run_days: env.int("MT_RUN_RETENTION_DAYS", 30, 1, "天"),
                notification_days: env.int("MT_NOTIFICATION_RETENTION_DAYS", 90, 1, "天"),
                job_days: env.int("MT_JOB_RETENTION_DAYS", 365, 1, "天"),
                file_orphan_hours: env.int("MT_FILE_ORPHAN_HOURS", 24, 1, "小时"),
                file_days: env.int("MT_FILE_RETENTION_DAYS", 30, 1, "天"),
                trash_days: env.int("MT_TRASH_RETENTION_DAYS", DEFAULT_RETENTION_DAYS, 1, "天"),
                llm_call_days: env.int("MT_LLM_CALL_RETENTION_DAYS", 730, 0, "天"),
                mcp_call_days: env.int("MT_MCP_CALL_RETENTION_DAYS", 90, 0, "天"),
            },
            // 锚点目标里有密钥，只从页面配（库里的文档），不从环境变量读
            audit: AuditSettings::default(),
        }
        .normalized();
        // 目录登录整套要么全对要么不开：半套配置不能上
        if !settings.ldap.url.is_empty() {
            let issues: Vec<_> = settings
                .validate()
                .err()
                .into_iter()
                .flatten()
                .filter(|i| i.path.starts_with("ldap."))
                .collect();
            if !issues.is_empty() {
                for i in &issues {
                    env.warnings
                        .push(format!("目录登录未启用：{} {}", i.path, i.message));
                }
                settings.ldap = LdapSettings::default();
            }
        }
        (settings, env.warnings)
    }
}

/// 文档里某个 camelCase 路径上的值。
pub fn at<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = doc;
    for seg in path.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

/// 进程内的一份配置（合同 API-M9 §3）：读多写少，读不加锁；页面上改了就整份换掉。
/// 每个实例的 LISTEN 循环收到 settings.changed 后 [SettingsHandle::swap] 一份新的，
/// 之后所有请求拿到的都是新值——不用重启。
#[derive(Debug, Clone)]
pub struct SettingsHandle(Arc<ArcSwap<Settings>>);

impl Default for SettingsHandle {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}

impl SettingsHandle {
    pub fn new(settings: Settings) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(settings)))
    }

    /// 当前那份（Arc 克隆，便宜；拿着这份做完一次请求，中途不会变）。
    pub fn get(&self) -> Arc<Settings> {
        self.0.load_full()
    }

    /// 整份换掉，返回换进去的那份。
    pub fn swap(&self, settings: Settings) -> Arc<Settings> {
        let next = Arc::new(settings);
        self.0.store(Arc::clone(&next));
        next
    }

    /// 在当前那份上改几处再换进去（builder / 测试用）。
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> Arc<Settings> {
        let mut next = (*self.get()).clone();
        f(&mut next);
        self.swap(next)
    }
}

/// 模型调用的两项策略，由调用方从设置里取了传进来：mt-flow 不碰配置来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPolicy {
    /// 允许模型连到内网 / 本机地址（MT_MODEL_ALLOW_PRIVATE）
    pub allow_private: bool,
    /// 每次真正发出去的调用落一行 llm_call（MT_LLM_CALL_RECORD）
    pub record: bool,
}

impl Default for ModelPolicy {
    fn default() -> Self {
        Self {
            allow_private: false,
            record: true,
        }
    }
}

fn check(issues: &mut Vec<Issue>, path: &str, ok: bool, message: &str) {
    if !ok {
        issues.push(Issue {
            path: path.to_string(),
            message: message.to_string(),
        });
    }
}

fn positive(issues: &mut Vec<Issue>, path: &str, v: i64, unit: &str) {
    check(issues, path, v >= 1, &format!("必须是正整数（{unit}）"));
}

fn bounded(issues: &mut Vec<Issue>, path: &str, v: i64, min: i64, max: i64, unit: &str) {
    check(
        issues,
        path,
        (min..=max).contains(&v),
        &format!("必须在 {min} 到 {max} 之间（{unit}）"),
    );
}

fn origin_ok(o: &str) -> bool {
    o.contains("://") && !o.ends_with('/') && o.split("://").nth(1).is_some_and(|h| !h.is_empty())
}

/// 跳转允许名单只收裸域名：字母数字、点、连字符，至少一个点，不带协议、端口、路径、空白
///（大小写由 normalized 统一成小写）。
fn host_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && !h.starts_with('.')
        && !h.ends_with('.')
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn email_address_ok(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !local.contains('@')
        && !domain.contains('@')
        && value.len() <= 254
        && value
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'\\' | b'"'))
}

/// 对象键前缀：与 mt-storage 的键规则同（小写字母、数字、/ - .），不能有空段。
/// S3 端点：http(s)://host[:port]，不带路径、查询串、片段。
fn endpoint_ok(raw: &str) -> bool {
    url::Url::parse(raw.trim()).ok().is_some_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some_and(|h| !h.is_empty())
            && (u.path().is_empty() || u.path() == "/")
            && u.query().is_none()
            && u.fragment().is_none()
    })
}

fn prefix_ok(p: &str) -> bool {
    p.is_empty()
        || (!p.starts_with('/')
            && !p.ends_with('/')
            && p.split('/').all(|seg| {
                !seg.is_empty()
                    && seg != "."
                    && seg != ".."
                    && seg.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '/' | '-' | '.')
                    })
            }))
}

/// 读环境变量的小工具：空的当没设；不合法的记一条提示、用默认值。
#[derive(Default)]
struct Env {
    warnings: Vec<String>,
}

impl Env {
    fn text(&self, key: &str) -> Option<String> {
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn flag(&self, key: &str) -> bool {
        self.text(key)
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
    }

    fn int(&mut self, key: &str, default: i64, min: i64, unit: &str) -> i64 {
        match self.text(key) {
            None => default,
            Some(raw) => match raw.parse::<i64>().ok().filter(|v| *v >= min) {
                Some(v) => v,
                None => {
                    self.warnings.push(format!(
                        "{key}={raw} 不合法（{unit}），已用默认值 {default}"
                    ));
                    default
                }
            },
        }
    }

    fn list(&self, key: &str, ok: impl Fn(&str) -> bool) -> Vec<String> {
        self.text(key)
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .filter(|s| ok(s))
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_doc_and_validate_clean() {
        let s = Settings::default();
        let doc = s.to_doc();
        assert_eq!(Settings::from_doc(&doc).unwrap(), s);
        s.validate().unwrap();
    }

    #[test]
    fn missing_keys_take_defaults() {
        let s =
            Settings::from_doc(&json!({ "general": { "defaultTz": "Europe/Berlin" } })).unwrap();
        assert_eq!(s.general.default_tz, "Europe/Berlin");
        assert_eq!(s.storage.backend, StorageBackend::Local);
        assert_eq!(s.retention.history_days, 730);
    }

    #[test]
    fn validate_reports_camel_case_paths() {
        let mut s = Settings {
            general: GeneralSettings {
                default_tz: "Mars/Olympus".into(),
                allowed_origins: vec!["https://a.com/".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        s.storage.backend = StorageBackend::S3;
        s.storage.s3.endpoint = "http://minio:9000/prefix".into();
        s.storage.s3.part_mb = 1;
        s.ldap.url = "ldap://dc".into();
        s.ldap.default_role = "owner".into();
        s.retention.llm_call_days = -1;
        let paths: Vec<_> = s
            .validate()
            .unwrap_err()
            .into_iter()
            .map(|i| i.path)
            .collect();
        for want in [
            "general.defaultTz",
            "general.allowedOrigins.0",
            "storage.s3.bucket",
            "storage.s3.accessKeyId",
            "storage.s3.secretAccessKey",
            "storage.s3.endpoint",
            "storage.s3.allowHttp",
            "storage.s3.partMb",
            "ldap.baseDn",
            "ldap.defaultRole",
            "retention.llmCallDays",
        ] {
            assert!(paths.contains(&want.to_string()), "缺 {want}: {paths:?}");
        }
    }

    #[test]
    fn notification_settings_reject_unsafe_email_and_non_https_robot_urls() {
        let mut settings = Settings::default();
        settings.notifications.smtp.enabled = true;
        settings.notifications.smtp.host = "smtp.example.test".into();
        settings.notifications.smtp.from = "sender@example.test\r\nQUIT".into();
        settings.notifications.dingtalk.enabled = true;
        settings.notifications.dingtalk.webhook = "http://robot.example.test/hook".into();
        settings.notifications.dingtalk.secret = "secret".into();
        settings.notifications.wecom.enabled = true;
        settings.notifications.wecom.webhook = "https://robot.example.test/hook".into();
        let paths: Vec<_> = settings
            .validate()
            .unwrap_err()
            .into_iter()
            .map(|issue| issue.path)
            .collect();
        assert!(paths.contains(&"notifications.smtp.from".to_string()));
        assert!(paths.contains(&"notifications.dingtalk.webhook".to_string()));
        assert!(!paths.contains(&"notifications.wecom.webhook".to_string()));
    }

    #[test]
    fn zero_means_never_only_for_llm_and_mcp() {
        let mut s = Settings::default();
        s.retention.llm_call_days = 0;
        s.retention.mcp_call_days = 0;
        s.validate().unwrap();
        s.retention.job_days = 0;
        assert_eq!(s.validate().unwrap_err()[0].path, "retention.jobDays");
    }

    #[test]
    fn normalized_trims_and_canonicalizes() {
        let mut s = Settings::default();
        s.general.allowed_origins = vec![" HTTPS://A.com ".into(), " ".into()];
        s.general.form_redirect_hosts = vec![
            " Partner.Example.com ".into(),
            "partner.example.com".into(),
            " ".into(),
        ];
        s.ldap.email_domain = " @ @ Example.com ".into();
        s.ldap.bind_password = " keep spaces ".into();
        s.storage.s3.prefix = "/ mtable/prod /".into();
        s.audit.sinks.object_lock.prefix = " / / anchors / / ".into();
        let s = s.normalized();
        assert_eq!(s.general.allowed_origins, vec!["https://a.com"]);
        assert_eq!(s.general.form_redirect_hosts, vec!["partner.example.com"]);
        assert_eq!(s.ldap.email_domain, "Example.com");
        assert_eq!(s.ldap.bind_password, " keep spaces ");
        assert_eq!(s.storage.s3.prefix, "mtable/prod");
        assert_eq!(s.audit.sinks.object_lock.prefix, "anchors");
        assert_eq!(s.clone().normalized(), s);
    }

    /// X2-1：跳转允许名单只收裸域名；空名单 = 只允许站内路径。
    #[test]
    fn form_redirect_hosts_are_bare_domains() {
        for good in [
            "partner.example.com",
            "a-b.example.co",
            "example.com",
            "Partner.Example.com",
        ] {
            assert!(host_ok(good), "{good} 应放行");
        }
        for bad in [
            "https://partner.example.com",
            "partner.example.com/",
            "partner.example.com:8443",
            "localhost",
            "partner example.com",
            "",
        ] {
            assert!(!host_ok(bad), "{bad:?} 应拒绝");
        }
        let mut s = Settings::default();
        s.general.form_redirect_hosts = vec!["https://bad.example.com".into()];
        let issues = s.validate().unwrap_err();
        assert_eq!(issues[0].path, "general.formRedirectHosts.0");
    }

    #[test]
    fn secret_paths_point_at_strings_in_the_default_doc() {
        let doc = Settings::default().to_doc();
        for p in SECRET_PATHS {
            assert!(
                matches!(at(&doc, p), Some(Value::String(_))),
                "{} 不是文档里的字符串字段",
                p
            );
        }
    }

    #[test]
    fn limits_convert_to_the_existing_types() {
        let s = Settings::default();
        assert_eq!(s.import_limits(), ImportLimits::default());
        assert_eq!(
            s.export_limits(),
            ExportLimits {
                sync_rows: 10_000,
                max_rows: 1_000_000,
                max_per_view: 2,
                file_days: 7
            }
        );
        assert_eq!(s.trash_limits(), TrashLimits::default());
        assert_eq!(s.tz(), DEFAULT_TZ);
    }

    #[test]
    fn from_env_without_variables_gives_defaults_that_validate() {
        let (s, _warnings) = Settings::from_env();
        s.validate().unwrap();
    }
}

#[test]
fn audit_settings_validate_sinks_and_normalize() {
    let mut s = Settings::default();
    s.audit.anchor_minutes = 0;
    s.audit.alert_minutes = -1;
    s.audit.sinks.object_lock.enabled = true;
    s.audit.sinks.object_lock.endpoint = "http://minio:9000".into();
    s.audit.sinks.dingtalk.enabled = true;
    let paths: Vec<_> = s
        .validate()
        .unwrap_err()
        .into_iter()
        .map(|i| i.path)
        .collect();
    for want in [
        "audit.anchorMinutes",
        "audit.alertMinutes",
        "audit.sinks.objectLock.bucket",
        "audit.sinks.objectLock.accessKeyId",
        "audit.sinks.objectLock.secretAccessKey",
        "audit.sinks.objectLock.allowHttp",
        "audit.sinks.dingtalk.webhook",
        "audit.sinks.dingtalk.secret",
    ] {
        assert!(paths.contains(&want.to_string()), "缺 {want}: {paths:?}");
    }
    s.audit.anchor_minutes = 5;
    s.audit.alert_minutes = 30;
    s.audit.sinks.object_lock.bucket = " mtable-audit ".into();
    s.audit.sinks.object_lock.access_key_id = "k".into();
    s.audit.sinks.object_lock.secret_access_key = "s".into();
    s.audit.sinks.object_lock.allow_http = true;
    s.audit.sinks.object_lock.prefix = "/anchors/".into();
    s.audit.sinks.dingtalk.webhook = "https://oapi.dingtalk.com/robot/send?access_token=x".into();
    s.audit.sinks.dingtalk.secret = "s".into();
    let s = s.normalized();
    s.validate().unwrap();
    assert_eq!(s.audit.sinks.object_lock.bucket, "mtable-audit");
    assert_eq!(s.audit.sinks.object_lock.prefix, "anchors");
    // 关掉的 sink 不检查、也不影响整体
    let mut off = Settings::default();
    off.audit.sinks.object_lock.enabled = false;
    off.audit.sinks.dingtalk.enabled = false;
    off.audit.witness_minutes = 0;
    off.validate().unwrap();
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    #[test]
    fn handle_swaps_whole_copy_and_update_edits_a_copy() {
        let h = SettingsHandle::default();
        let before = h.get();
        assert_eq!(before.general.default_tz, "Asia/Shanghai");
        h.update(|s| s.general.default_tz = "Asia/Tokyo".into());
        // 之前拿到的 Arc 还是旧的一份（拿着它做完一次请求，中途不会变）
        assert_eq!(before.general.default_tz, "Asia/Shanghai");
        assert_eq!(h.get().general.default_tz, "Asia/Tokyo");
        let swapped = h.swap(Settings::default());
        assert_eq!(swapped.general.default_tz, "Asia/Shanghai");
        assert_eq!(h.get().model_policy(), ModelPolicy::default());
    }
}
