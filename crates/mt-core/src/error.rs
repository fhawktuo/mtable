//! 错误码注册表 —— 全站唯一的错误码表（业务说明书 §8 的机器可读版，**以此文件为准**）。
//!
//! 规则：
//! - **只增不改**：码一旦发布，不改字符串、不改 HTTP 语义、不删除；新码追加在列表末尾。
//! - 「不存在」与「不可读」永远同一个码（`RESOURCE_NOT_FOUND`），否则码本身就是侧信道。
//! - 前端按字符串码分支，不按数字。

use std::fmt;

use serde_json::{Value, json};

macro_rules! error_codes {
    (
        $(
            $(#[$meta:meta])*
            $name:ident => $code:literal, $http:literal;
        )*
    ) => {
        /// 全站错误码。`#[non_exhaustive]`：新增码不算破坏性变更。
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[non_exhaustive]
        pub enum ErrorCode {
            $(
                $(#[$meta])*
                $name,
            )*
        }

        impl ErrorCode {
            /// 注册表全量，顺序即发布顺序（测试用：唯一性 + 命名规范）。
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$name),*];

            /// 稳定的字符串码：进 HTTP 响应体、日志与文档。
            pub const fn code(self) -> &'static str {
                match self {
                    $(ErrorCode::$name => $code,)*
                }
            }

            /// 对外 HTTP 状态码。
            pub const fn http_status(self) -> u16 {
                match self {
                    $(ErrorCode::$name => $http,)*
                }
            }

            /// 由字符串码反查（日志、测试、前端契约校验用）。
            pub fn from_code(s: &str) -> Option<ErrorCode> {
                match s {
                    $($code => Some(ErrorCode::$name),)*
                    _ => None,
                }
            }
        }

        impl fmt::Display for ErrorCode {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.code())
            }
        }
    };
}

error_codes! {
    // ── 基础设施 ──
    /// 未归类的服务端错误。消息里不得含内部细节。
    InternalError => "INTERNAL_ERROR", 500;
    /// 启动配置不合法（缺环境变量、连不上池预算等）。服务拒绝启动。
    ConfigInvalid => "CONFIG_INVALID", 500;
    /// 数据库不可达或查询失败。
    DatabaseUnavailable => "DATABASE_UNAVAILABLE", 503;
    /// 启动迁移失败。服务拒绝启动。
    MigrationFailed => "MIGRATION_FAILED", 500;
    /// 请求体 / 参数不合法（JSON 解析失败、UUID 格式错等通用兜底）。
    ValidationFailed => "VALIDATION_FAILED", 400;
    /// 路径没有对应接口。
    RouteNotFound => "ROUTE_NOT_FOUND", 404;
    /// 路径存在但方法不支持。
    MethodNotAllowed => "METHOD_NOT_ALLOWED", 405;
    /// 请求体超限。
    PayloadTooLarge => "PAYLOAD_TOO_LARGE", 413;

    // ── 认证与会话 ──
    AuthenticationRequired => "AUTHENTICATION_REQUIRED", 401;
    SessionExpired => "SESSION_EXPIRED", 401;
    OriginRejected => "ORIGIN_REJECTED", 403;
    AdminRequired => "ADMIN_REQUIRED", 403;
    /// 角色不足（非管理员的通用拒绝），或已登录但不是空间成员。
    Forbidden => "FORBIDDEN", 403;
    /// 试图移除最后一个所有者。
    LastOwner => "LAST_OWNER", 409;
    TokenPrivilegeRefused => "TOKEN_PRIVILEGE_REFUSED", 403;
    TokenExpiryRequired => "TOKEN_EXPIRY_REQUIRED", 400;

    // ── 资源与写入 ──
    /// 实体不存在**或不可读**（两因不拆，防枚举）。
    ResourceNotFound => "RESOURCE_NOT_FOUND", 404;
    RequiredNullValues => "REQUIRED_NULL_VALUES", 422;
    DuplicateValue => "DUPLICATE_VALUE", 409;
    /// 记录 `version` 乐观锁冲突。
    WriteConflict => "WRITE_CONFLICT", 409;
    /// `If-Match` 与资源版本不符。
    VersionConflict => "VERSION_CONFLICT", 412;
    TableReferenced => "TABLE_REFERENCED", 409;
    DisplayFieldInUse => "DISPLAY_FIELD_IN_USE", 409;
    LinkOrphanValues => "LINK_ORPHAN_VALUES", 409;
    LinkTargetNotFound => "LINK_TARGET_NOT_FOUND", 422;

    // ── 查询 ──
    FilterFieldUnknown => "FILTER_FIELD_UNKNOWN", 400;
    SortFieldUnknown => "SORT_FIELD_UNKNOWN", 400;
    FilterDisplayUnavailable => "FILTER_DISPLAY_UNAVAILABLE", 400;
    CursorInvalid => "CURSOR_INVALID", 400;
    CursorStale => "CURSOR_STALE", 400;
    QueryTooExpensive => "QUERY_TOO_EXPENSIVE", 400;
    RateLimitExceeded => "RATE_LIMIT_EXCEEDED", 429;
    ConcurrencyLimitExceeded => "CONCURRENCY_LIMIT_EXCEEDED", 429;

    // ── 分享与表单 ──
    ViewShareClosed => "VIEW_SHARE_CLOSED", 403;
    ViewShareRestricted => "VIEW_SHARE_RESTRICTED", 403;
    FormClosed => "FORM_CLOSED", 403;
    FormRestricted => "FORM_RESTRICTED", 403;

    // ── 自动化与公式 ──
    AutomationDepthExceeded => "AUTOMATION_DEPTH_EXCEEDED", 422;
    AutomationActionDisabled => "AUTOMATION_ACTION_DISABLED", 409;
    WebhookTargetRejected => "WEBHOOK_TARGET_REJECTED", 422;
    ResumeBeyondHorizon => "RESUME_BEYOND_HORIZON", 409;
    /// 自动化还没发布：不能启用，也不能手动跑（合同 API-M3 §4）。
    AutomationNotPublished => "AUTOMATION_NOT_PUBLISHED", 409;
    /// 按钮绑定的自动化没发布、已停用或已删除。
    AutomationNotActive => "AUTOMATION_NOT_ACTIVE", 409;
    /// 按钮字段没有绑定自动化。
    ButtonUnbound => "BUTTON_UNBOUND", 409;
    /// 启动时 PG < 16。服务拒绝启动。
    PostgresVersionTooOld => "POSTGRES_VERSION_TOO_OLD", 503;
    FormulaParseError => "FORMULA_PARSE_ERROR", 422;
    FormulaCycle => "FORMULA_CYCLE", 422;
    FormulaRefUnknown => "FORMULA_REF_UNKNOWN", 422;
    // 接口传输
    UnsupportedMediaType => "UNSUPPORTED_MEDIA_TYPE", 415;
    /// M2：删除一张表的最后一个视图。
    LastView => "LAST_VIEW", 409;
    /// V4：视图已锁定。改配置 / 改名 / 删除 / 移动 / 改分享都要先由管理员解锁。
    ViewLocked => "VIEW_LOCKED", 409;

    // ── M4 账号与邀请（合同 docs/API-M4.md §0.4）──
    /// 邮箱或密码不对（两种情况同一个码）。
    InvalidCredentials => "INVALID_CREDENTIALS", 401;
    /// 首次设置已完成，/auth/setup 关闭。
    SetupClosed => "SETUP_CLOSED", 409;
    /// 接受邀请时要建的邮箱已有账号。
    AccountExists => "ACCOUNT_EXISTS", 409;
    /// 邀请链接不存在、已过期、已撤销或已使用（四种不区分）。
    InviteUnavailable => "INVITE_UNAVAILABLE", 404;

    // ── M5 导入导出、附件、回收站（合同 docs/API-M5.md §0.4）──
    /// 导入文件超过大小或行数上限。
    ImportTooLarge => "IMPORT_TOO_LARGE", 413;
    /// 对还没分析完、已丢弃、已过期的导入提交。
    ImportNotReady => "IMPORT_NOT_READY", 409;
    /// 导入的映射本身不成立（没指定主字段、同一字段对了两列、对到了只读字段……）。
    ImportInvalid => "IMPORT_INVALID", 422;
    /// 同步导出超过 1 万行；details 带实际行数与上限。
    ExportTooLarge => "EXPORT_TOO_LARGE", 413;
    /// 导出还没做完就要下载文件。
    ExportNotReady => "EXPORT_NOT_READY", 409;
    /// 附件超过单文件上限。
    FileTooLarge => "FILE_TOO_LARGE", 413;
    /// 附件的后缀在黑名单里（可执行 / 脚本 / 网页）。
    FileTypeBlocked => "FILE_TYPE_BLOCKED", 415;
    /// 一个单元格超过 20 个附件。
    AttachmentLimitExceeded => "ATTACHMENT_LIMIT_EXCEEDED", 422;
    /// 同一目标已有进行中的导入 / 导出。
    JobInProgress => "JOB_IN_PROGRESS", 409;
    /// 要恢复的东西，它的上级还在回收站里（先恢复上级）。
    RestoreConflict => "RESTORE_CONFLICT", 409;
    /// 文件存储不可用：目录不在、磁盘满、没有权限。可重试。
    StorageUnavailable => "STORAGE_UNAVAILABLE", 503;

    // ── M6 智能体（MCP）与目录登录（合同 docs/API-M6.md §0.4）──
    /// MCP key 不存在、过期、已撤销，或它绑的 Base 进了回收站（四种不区分）。
    McpKeyInvalid => "MCP_KEY_INVALID", 401;
    /// 工具参数里的表 / 记录 / 视图不属于这个 key 绑定的 Base。
    McpBaseMismatch => "MCP_BASE_MISMATCH", 404;
    /// 这个 Base 的未撤销 key 已达上限。
    McpKeyLimit => "MCP_KEY_LIMIT", 409;
    /// 目录连不上、超时、协议错。可重试。
    LdapUnavailable => "LDAP_UNAVAILABLE", 503;
    /// 这个账号的密码由目录管，不能在 mtable 里改。
    LdapManaged => "LDAP_MANAGED", 409;

    // ── M7 关联与汇总（合同 docs/API-M7.md §0.4）──
    /// 建 link 字段：目标表跨 Base / 双向自表关联 / 目标表在回收站。
    LinkTargetInvalid => "LINK_TARGET_INVALID", 400;
    /// lookup / rollup 引用链超过 3 跳。
    RollupDepthExceeded => "ROLLUP_DEPTH_EXCEEDED", 400;
    /// 聚合函数与被汇总字段类型不匹配（如 sum 文本字段）。
    RollupAggTypeMismatch => "ROLLUP_AGG_TYPE_MISMATCH", 400;
    /// 对失效字段写值（link 的目标表已删）。
    FieldInvalidated => "FIELD_INVALIDATED", 400;
    /// 对派生字段（rollup / lookup / conditionalRollup）写值。
    ReadonlyField => "READONLY_FIELD", 400;
    /// 甘特依赖成环（自环或间接环）；details.field 指出前置字段（合同 API-M7 §1.7）。
    DependencyCycle => "DEPENDENCY_CYCLE", 400;

    // ── 仪表盘筛选 ──
    FilterBindingInvalid => "FILTER_BINDING_INVALID", 400;
    FilterParentUnsupported => "FILTER_PARENT_UNSUPPORTED", 400;

    // ── 审计（合同 API-M10 §1.6）──
    /// 审计归档目标（Object Lock 桶）写不进去：这一批日志先不删，等目标恢复。worker 侧的错误，不走接口。
    AuditSinkUnavailable => "AUDIT_SINK_UNAVAILABLE", 503;

    // ── 入站 Webhook（合同 docs/API-M12.md §1）──
    /// 入站请求缺凭据、凭据不对、签名过期或与原文不符（几种不区分）。
    HookCredentialInvalid => "HOOK_CREDENTIAL_INVALID", 401;
    /// 端点已停用，或所属自动化已停用 / 取消发布 / 删除：不再接收。
    HookClosed => "HOOK_CLOSED", 403;
    /// 同一事件号、不同内容：发送端改了内容却复用了事件号。
    HookEventConflict => "HOOK_EVENT_CONFLICT", 409;

    // ── C1 撤销（合同 docs/API-M1.md §2.6）──
    /// 事务不存在、不是本人的、已被 24 小时清理删掉（三种不区分：别人的事务 id 不外泄）。
    UndoNotFound => "UNDO_NOT_FOUND", 404;
    /// 事务超过 24 小时撤销时限。
    UndoExpired => "UNDO_EXPIRED", 410;
    /// 撤销会破坏当前数据：行已被别人改过、字段已删 / 改类型、旧值现在重复、链接目标或附件已不在。
    /// 整批拒绝，什么都不回填；details.reason 说明是哪一种。
    UndoConflict => "UNDO_CONFLICT", 409;

    // ── A3 视图级权限 ──
    /// 收紧视图可见角色前，必须确认一并撤销现有公开链接。
    ViewSharesActive => "VIEW_SHARES_ACTIVE", 409;
}

/// 应用错误。对外只暴露 `code` + `message` + `details`；`source` 只进日志，永不出 HTTP 响应。
#[derive(Debug)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    pub details: Option<Value>,
    /// 调用方是否可以原样重试。
    pub retryable: bool,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
            retryable: false,
            source: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn with_source(mut self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// 标记为可重试（网关 / 前端据此决定是否自动重发）。
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, message)
    }

    /// 响应体里的 `error` 对象。
    pub fn to_body(&self) -> Value {
        json!({
            "code": self.code.code(),
            "message": self.message,
            "details": self.details,
        })
    }

    /// 日志用：把 source 链展平成 "a: b: c"。
    pub fn source_chain(&self) -> String {
        let mut out = String::new();
        let mut cur: Option<&(dyn std::error::Error + 'static)> = self
            .source
            .as_deref()
            .map(|e| e as &(dyn std::error::Error + 'static));
        while let Some(e) = cur {
            if !out.is_empty() {
                out.push_str(": ");
            }
            out.push_str(&e.to_string());
            cur = e.source();
        }
        out
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn codes_are_unique_upper_snake_and_roundtrip() {
        let mut seen = HashSet::new();
        for c in ErrorCode::ALL {
            let s = c.code();
            assert!(
                s.chars()
                    .all(|ch| ch.is_ascii_uppercase() || ch == '_' || ch.is_ascii_digit()),
                "不是 UPPER_SNAKE: {s}"
            );
            assert!(seen.insert(s), "重复的码: {s}");
            assert_eq!(ErrorCode::from_code(s), Some(*c));
            assert!(
                (400..=599).contains(&c.http_status()),
                "{s} 的 HTTP 状态码不在 4xx/5xx"
            );
            assert_eq!(c.to_string(), s);
        }
    }

    #[test]
    fn unknown_code_is_none() {
        assert!(ErrorCode::from_code("NOPE").is_none());
    }

    #[test]
    fn source_chain_flattens() {
        #[derive(Debug)]
        struct Leaf;
        impl fmt::Display for Leaf {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("leaf")
            }
        }
        impl std::error::Error for Leaf {}

        #[derive(Debug)]
        struct Mid(Leaf);
        impl fmt::Display for Mid {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("mid")
            }
        }
        impl std::error::Error for Mid {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let e = AppError::new(ErrorCode::DatabaseUnavailable, "down").with_source(Mid(Leaf));
        assert_eq!(e.source_chain(), "mid: leaf");
        assert_eq!(e.to_body()["code"], "DATABASE_UNAVAILABLE");
    }
}
