//! 导入导出里不碰库、不碰文件的那一半（合同 docs/API-M5.md §1.4、§2）：
//! 单元格怎么变成表格里的一格（导出和导入共用一张换算表：导出去的再导回来，值不变）、
//! CSV / XLSX 的编码、任务对外的形状、几个上限。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    error::{AppError, ErrorCode},
    field::{DEFAULT_NUMBER_PRECISION, FieldDef, FieldOptions, FieldType, RollupAgg},
    history::ActorRef,
    meta::View,
    query::{FilterGroup, Maybe, SortItem},
    record::TableSchema,
    scope::Scope,
};

// ───────────── 任务 ─────────────

/// 两类后台任务：导入、导出。共用一张表、同一组状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    Import,
    Export,
    /// 把文件从一个存储后端拷到另一个（合同 API-M9 §2.4）；系统任务，不挂 Base。
    StorageMigrate,
    /// 删掉另一个（已不生效的）存储后端里的全部文件；系统任务，不挂 Base。
    StorageCleanup,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::Import => "import",
            JobKind::Export => "export",
            JobKind::StorageMigrate => "storage_migrate",
            JobKind::StorageCleanup => "storage_cleanup",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "import" => Some(JobKind::Import),
            "export" => Some(JobKind::Export),
            "storage_migrate" => Some(JobKind::StorageMigrate),
            "storage_cleanup" => Some(JobKind::StorageCleanup),
            _ => None,
        }
    }

    /// 系统任务：不挂 Base，只在系统设置的存储页签上看得到。
    pub fn is_system(self) -> bool {
        matches!(self, JobKind::StorageMigrate | JobKind::StorageCleanup)
    }
}

/// 任务的状态。analyzed 只有导入有（上传完、还没提交）；discarded = 导入被丢弃；
/// cancelled = 导出在排队 / 进行中被取消。done / failed 是终态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobStatus {
    Analyzed,
    Queued,
    Running,
    Done,
    Failed,
    Discarded,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Analyzed => "analyzed",
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Discarded => "discarded",
            JobStatus::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "analyzed" => JobStatus::Analyzed,
            "queued" => JobStatus::Queued,
            "running" => JobStatus::Running,
            "done" => JobStatus::Done,
            "failed" => JobStatus::Failed,
            "discarded" => JobStatus::Discarded,
            "cancelled" => JobStatus::Cancelled,
            _ => return None,
        })
    }

    /// 还没结束：占着「同一目标同时进行的任务」的名额。
    pub fn in_progress(self) -> bool {
        matches!(
            self,
            JobStatus::Analyzed | JobStatus::Queued | JobStatus::Running
        )
    }
}

/// 进度：已处理多少行；total 异步导入有（分析时数过），导出到第一页才知道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub processed: i64,
    pub total: Option<i64>,
}

/// 导入 / 导出任务对外的形状（合同 §1.1 ImportJob、§2.1 ExportJob）。
/// 公共字段都在这里；某一类独有的（导出的 format / fields，导入的 sheets / result）放 [Job::detail] 平铺在最外层。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: Uuid,
    pub job_type: JobKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_id: Option<Uuid>,
    /// 导出一定有；导入提交之后才有（导进了哪张表；多个目标的看 result）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<Uuid>,
    /// 导出 = 结果文件名；导入 = 上传的文件名。
    pub file_name: String,
    pub requested_by: ActorRef,
    pub status: JobStatus,
    pub rows: Option<i64>,
    pub progress: Option<JobProgress>,
    /// 文件字节数：导入 = 上传文件的大小；导出 = 结果文件的大小（done 之后才有）。
    pub size: Option<i64>,
    pub error: Option<String>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_opt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(with = "crate::time::ts_opt")]
    pub finished_at: Option<DateTime<Utc>>,
    /// 临时文件 / 结果文件到这个时间删（任务行自己按保留期另算）。
    #[serde(with = "crate::time::ts_opt")]
    pub expires_at: Option<DateTime<Utc>>,
    /// 结果 / 临时文件已经不在了（到期自动删，或用户点了「删文件」）；任务行留着当日志。没有就不输出。
    #[serde(with = "crate::time::ts_opt", skip_serializing_if = "Option::is_none")]
    pub file_deleted_at: Option<DateTime<Utc>>,
    /// 这一类任务独有的字段，必须是个对象。
    #[serde(flatten)]
    pub detail: Value,
}

impl Job {
    /// 这个任务属于哪个 Base；系统任务（存储迁移 / 清理）没有 → NotFound（拿系统任务的 id 去查 Base 下的接口就是 404）。
    pub fn base(&self) -> Result<Uuid, AppError> {
        self.base_id
            .ok_or_else(|| AppError::new(ErrorCode::ResourceNotFound, "任务不存在"))
    }
}

// ───────────── 导出的参数 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ExportFormat {
    #[default]
    Csv,
    Xlsx,
    /// 日历视图的 .ics（iCalendar，差距清单 X1）：只含已授权的标题与起止。
    Ics,
}

impl ExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Ics => "ics",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "csv" => Some(ExportFormat::Csv),
            "xlsx" => Some(ExportFormat::Xlsx),
            "ics" => Some(ExportFormat::Ics),
            _ => None,
        }
    }

    /// 文件扩展名（不带点）。
    pub fn ext(self) -> &'static str {
        self.as_str()
    }

    /// 响应头里的媒体类型。
    pub fn media_type(self) -> &'static str {
        match self {
            ExportFormat::Csv => "text/csv; charset=utf-8",
            ExportFormat::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            }
            ExportFormat::Ics => "text/calendar; charset=utf-8",
        }
    }
}

/// 导哪几列：视图里可见的，还是表的全部字段（都只含请求人看得见的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ExportFields {
    #[default]
    Visible,
    All,
}

impl ExportFields {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportFields::Visible => "visible",
            ExportFields::All => "all",
        }
    }
}

/// POST /views/{id}/export 的请求体（合同 §2.1）。
/// filter / sort 没传 = 用视图保存的；传了以请求为准；传 null / [] = 明确不用。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    #[serde(default)]
    pub format: ExportFormat,
    #[serde(default)]
    pub fields: ExportFields,
    #[serde(default)]
    pub filter: Maybe<FilterGroup>,
    #[serde(default)]
    pub sort: Maybe<Vec<SortItem>>,
    #[serde(default)]
    pub time_zone: Option<String>,
    /// 只有 format = ics 用：导出区间（YYYY-MM-DD，闭区间）；其他格式忽略。
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// JSON 里这个键是 `async`（Rust 的保留字，字段名换一个）。
    #[serde(rename = "async", default)]
    pub run_async: bool,
}

/// 任务里存下来的导出参数：请求里的「没传就用视图的」在建任务那一刻就定下来，
/// 连同请求人当时的可见范围——worker 没有权限策略，照着这份跑。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportSpec {
    pub format: ExportFormat,
    pub fields: ExportFields,
    pub filter: Option<FilterGroup>,
    pub sort: Vec<SortItem>,
    /// IANA 时区名：相对日期（今天 / 本月）按它算，文件名里的日期也按它。
    pub time_zone: String,
    /// 导哪几列（字段 id，按输出顺序）。
    pub columns: Vec<Uuid>,
    pub scope: Scope,
    /// 关联目标表在创建任务时的可见范围。旧任务没有此项时不读取目标名称。
    #[serde(default)]
    pub linked_scopes: BTreeMap<Uuid, Scope>,
    /// format = ics 时的区间与日历字段；表格导出与旧任务没有这一项。
    #[serde(default)]
    pub ics: Option<crate::ics::IcsSpec>,
}

/// 查找引用的目标表与字段，用于将选项值转换为名称。
pub fn lookup_target(schema: &TableSchema, field: &FieldDef) -> Option<(Uuid, Uuid)> {
    if let Some((link, target_field, RollupAgg::Values)) = field.rollup_options() {
        let (target_table, _, _) = schema.get(link)?.link_options()?;
        return Some((target_table, target_field));
    }
    if let Some((target_table, target_field, RollupAgg::Values, _)) =
        field.conditional_rollup_options()
    {
        return Some((target_table, target_field));
    }
    None
}

/// 导出的几个上限（合同 §0.3）。接口和 worker 共用一份，由 mt-server 从环境变量读出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportLimits {
    /// 同步导出最多多少行；超过回 413 EXPORT_TOO_LARGE，前端自动改异步。
    pub sync_rows: i64,
    /// 异步导出最多多少行；超过任务失败。
    pub max_rows: i64,
    /// 同一个视图同时最多几个进行中的导出。
    pub max_per_view: i64,
    /// 结果文件保留几天（任务行自己按 MT_JOB_RETENTION_DAYS 另算）。
    pub file_days: i64,
}

pub const DEFAULT_SYNC_ROWS: i64 = 10_000;
pub const DEFAULT_MAX_ROWS: i64 = 1_000_000;
pub const DEFAULT_MAX_PER_VIEW: i64 = 2;
pub const DEFAULT_FILE_DAYS: i64 = 7;

impl ExportLimits {
    /// MT_EXPORT_SYNC_ROWS / MT_EXPORT_MAX_ROWS / MT_EXPORT_PER_VIEW / MT_EXPORT_FILE_DAYS；
    /// 没设或为空用默认值。接口和 worker 共用这一份，由 mt-server 读出来交给两边。
    pub fn from_env() -> Result<Self, AppError> {
        Ok(Self {
            sync_rows: env_count("MT_EXPORT_SYNC_ROWS", DEFAULT_SYNC_ROWS)?,
            max_rows: env_count("MT_EXPORT_MAX_ROWS", DEFAULT_MAX_ROWS)?,
            max_per_view: env_count("MT_EXPORT_PER_VIEW", DEFAULT_MAX_PER_VIEW)?,
            file_days: env_count("MT_EXPORT_FILE_DAYS", DEFAULT_FILE_DAYS)?,
        })
    }
}

fn env_count(key: &str, default: i64) -> Result<i64, AppError> {
    let raw = match std::env::var(key) {
        Err(_) => return Ok(default),
        Ok(raw) => raw,
    };
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| {
            AppError::new(ErrorCode::ConfigInvalid, format!("{key} 必须是正整数"))
                .with_details(serde_json::json!({ "key": key, "value": raw }))
        })
}

/// 导哪几列（合同 §2.1），按输出顺序，只含还活着的字段：
/// - visible：视图 field_order 里可见的（去掉隐藏的、请求人看不见的），没排进 field_order 的字段按表的顺序排在最后；
/// - all：表的全部字段，去掉请求人看不见的。
pub fn export_columns(
    schema: &TableSchema,
    view: &View,
    fields: ExportFields,
    scope: &Scope,
) -> Vec<Uuid> {
    // 请求人看不见的永远不导出；视图藏起来的只在 visible 里不导出
    let visible_to_me = |id: &Uuid| schema.get(*id).is_some() && !scope.hidden.contains(id);
    let keep = |id: &Uuid| visible_to_me(id) && !view.config.hidden_field_ids.contains(id);
    let ordered: Vec<Uuid> = match fields {
        ExportFields::Visible => {
            let mut cols: Vec<Uuid> = view
                .config
                .field_order
                .iter()
                .filter(|id| keep(id))
                .copied()
                .collect();
            for f in &schema.fields {
                if !view.config.field_order.contains(&f.id) && keep(&f.id) {
                    cols.push(f.id);
                }
            }
            cols
        }
        ExportFields::All => schema
            .fields
            .iter()
            .filter(|f| visible_to_me(&f.id))
            .map(|f| f.id)
            .collect(),
    };
    ordered
}

impl Default for ExportLimits {
    fn default() -> Self {
        Self {
            sync_rows: DEFAULT_SYNC_ROWS,
            max_rows: DEFAULT_MAX_ROWS,
            max_per_view: DEFAULT_MAX_PER_VIEW,
            file_days: DEFAULT_FILE_DAYS,
        }
    }
}

/// 导出时一页取多少行（就是记录接口的每页上限）。
pub const EXPORT_PAGE_ROWS: u64 = 1_000;

// ───────────── 单元格 ─────────────

/// 要写进表格的一格：数字带原始字面量（CSV 用），其余一律文本。
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Text(String),
    /// 数字格。`value` 是数值（XLSX 写数值单元格）；`raw` 是原始 JSON 数字字面量
    /// （serde_json Number 的字符串即最短精确表示），CSV 用它输出——导出原值，
    /// 只在小数位不足 `precision` 时补零，绝不按显示精度舍入。
    Number {
        value: f64,
        precision: u8,
        raw: String,
    },
}

impl Cell {
    /// CSV 里写出来的文本：数字导出原值（原始字面量，仅补零到字段 precision，
    /// 不按显示精度舍入），其余原样。
    pub fn text(&self) -> String {
        match self {
            Cell::Text(s) => s.clone(),
            Cell::Number { raw, precision, .. } => number_text(raw, *precision as usize),
        }
    }
}

/// 数字字面量 → CSV 文本：先去掉科学计数法（只挪小数点、不改任何数字，极端值
/// 也不出 `1e17` 这种写法），再把小数位补足到 precision。绝不四舍五入 / 截断：
/// 0.125 precision=1 → 0.125，300 precision=2 → 300.00，300 precision=0 → 300。
fn number_text(raw: &str, precision: usize) -> String {
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", raw),
    };
    let (mantissa, exp) = match rest.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
        None => (rest, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int, frac)) => (int, frac),
        None => (mantissa, ""),
    };
    // 全部数字 + 小数点位置（= 整数部分位数 + 指数）；去掉末尾的 0 不改数值。
    let mut digits = String::new();
    for c in int_part.chars().chain(frac_part.chars()) {
        if c.is_ascii_digit() {
            digits.push(c);
        }
    }
    let point = int_part.chars().filter(char::is_ascii_digit).count() as i32 + exp;
    while digits.ends_with('0') {
        digits.pop();
    }
    if digits.is_empty() {
        digits.push('0');
    }
    // 按小数点位置拼回普通十进制写法（无科学计数法）。
    let mut out = String::with_capacity(digits.len() + precision + 8);
    let int_len = digits.len() as i32;
    if point <= 0 {
        // 1.25e-7 → 0.000000125
        out.push_str(sign);
        out.push_str("0.");
        for _ in 0..(-point) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let zeros = (point - int_len).max(0) as usize;
        let (int_digits, frac_digits) = if zeros > 0 {
            // 1e17 → 整数，小数点右移补零
            (digits.as_str(), "")
        } else {
            digits.split_at(point as usize)
        };
        let int_digits = int_digits.trim_start_matches('0');
        out.push_str(sign);
        if int_digits.is_empty() {
            out.push('0');
        } else {
            out.push_str(int_digits);
            for _ in 0..zeros {
                out.push('0');
            }
        }
        if !frac_digits.is_empty() {
            out.push('.');
            out.push_str(frac_digits);
        }
    }
    // 小数位不足 precision 时补零（precision=0 时不加小数点）。
    let frac_len = match out.rfind('.') {
        Some(i) => out.len() - i - 1,
        None => 0,
    };
    if frac_len < precision {
        if frac_len == 0 {
            out.push('.');
        }
        for _ in 0..(precision - frac_len) {
            out.push('0');
        }
    }
    out
}

/// 一个字段值变成表格里的一格（合同 §1.4）。
///
/// - 文本、日期、日期时间、自动编号、创建 / 更新时间：原样（日期时间就是 ISO 文本）。
/// - 数字：导出原值（原始 JSON 字面量，仅在小数位不足字段 precision 时补零，
///   不按显示精度舍入——0.125 precision=1 → 0.125、300 precision=2 → 300.00；
///   货币 / 百分比 / 进度 / 评分等显示格式不参与导出，仍是原值）。
///   复选框：true / false。单选：选项名；多选：选项名用「, 」连接。
/// - 按钮：空。空值：空。
pub fn cell(field: &FieldDef, value: &Value) -> Cell {
    if value.is_null() {
        return Cell::Text(String::new());
    }
    match field.ty {
        FieldType::Number => match value {
            Value::Number(n) => match n.as_f64() {
                Some(value) => Cell::Number {
                    value,
                    precision: precision_of(field),
                    raw: n.to_string(),
                },
                None => Cell::Text(plain(value)),
            },
            other => Cell::Text(plain(other)),
        },
        FieldType::SingleSelect => Cell::Text(match value {
            Value::String(id) => choice_name(field, id).unwrap_or_else(|| id.clone()),
            other => plain(other),
        }),
        FieldType::Collaborator => Cell::Text(
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        FieldType::MultiSelect => Cell::Text(match value {
            Value::Array(items) => {
                let names = items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|id| choice_name(field, id))
                    .collect::<Vec<_>>();
                let display = names.join(", ");
                // 无歧义时保留原来的可读格式。组合可能被读成整格标签时，保存确切的标签列表。
                if names
                    .iter()
                    .any(|n| n.contains([',', '，', '、', '|']) || n.starts_with('['))
                    || (names.len() > 1 && field.choices().iter().any(|c| c.name == display))
                {
                    let mut encoded = serde_json::to_string(&names).unwrap_or(display);
                    // 导入优先匹配已有整格标签，避开恰好叫这个 JSON 文本的选项。
                    while field.choices().iter().any(|c| c.name == encoded) {
                        encoded.insert(1, ' ');
                    }
                    encoded
                } else {
                    display
                }
            }
            other => plain(other),
        }),
        FieldType::Button => Cell::Text(String::new()),
        // 附件：文件名逗号分隔（合同 §1.4）。
        FieldType::Attachment => Cell::Text(crate::file::names(value).join(", ")),
        _ => Cell::Text(plain(value)),
    }
}

fn precision_of(field: &FieldDef) -> u8 {
    match &field.options {
        FieldOptions::Number { precision, .. } => (*precision).unwrap_or(DEFAULT_NUMBER_PRECISION),
        _ => DEFAULT_NUMBER_PRECISION,
    }
}

fn choice_name(field: &FieldDef, id: &str) -> Option<String> {
    match &field.options {
        FieldOptions::Select { choices } => {
            choices.iter().find(|c| c.id == id).map(|c| c.name.clone())
        }
        _ => None,
    }
}

/// 不查字段的纯文本：整数不带 .0，布尔 true / false，空 = 空串。
fn plain(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) => f.to_string(),
            (None, None) => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

// ───────────── CSV ─────────────

/// RFC 4180 的一个字段：含逗号 / 引号 / 换行就加引号，引号写成两个。
pub fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 一行（不含换行）：字段用逗号连接。
pub fn csv_line(cells: &[String]) -> String {
    let mut line = String::new();
    for (i, c) in cells.iter().enumerate() {
        if i > 0 {
            line.push(',');
        }
        line.push_str(&csv_field(c));
    }
    line
}

/// 导出的 CSV：UTF-8 带 BOM、CRLF 换行（Excel 双击打开不乱码）。
/// 攒在内存里，由调用方按页 [CsvWriter::take] 走写出去。
#[derive(Debug, Default)]
pub struct CsvWriter {
    buf: String,
}

impl CsvWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 第一行：先给 BOM，再写表头。
    pub fn header(&mut self, names: &[String]) {
        self.buf.push('\u{FEFF}');
        self.line(names);
    }

    pub fn line(&mut self, cells: &[String]) {
        self.buf.push_str(&csv_line(cells));
        self.buf.push_str("\r\n");
    }

    /// 取走攒下的字节。
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf).into_bytes()
    }
}

// ───────────── XLSX ─────────────

/// 导出的 XLSX：一个 sheet、第一行表头、数字是数值单元格、其它都是文本（合同 §1.4）。
/// 用 rust_xlsxwriter 的常量内存模式：边写边落临时文件，一百万行也不占内存。
pub struct XlsxWriter {
    workbook: rust_xlsxwriter::Workbook,
    row: u32,
}

impl XlsxWriter {
    pub fn new(sheet: &str, header: &[String]) -> Result<Self, AppError> {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let ws = workbook
            .add_worksheet_with_constant_memory()
            .map_err(xlsx_error)?;
        if !sheet.is_empty() {
            ws.set_name(sheet).map_err(xlsx_error)?;
        }
        let mut w = Self { workbook, row: 0 };
        let cells: Vec<Cell> = header.iter().map(|h| Cell::Text(h.clone())).collect();
        w.line(&cells)?;
        Ok(w)
    }

    /// 写一行（必须按行号递增——常量内存模式的要求）。
    pub fn line(&mut self, cells: &[Cell]) -> Result<(), AppError> {
        let row = self.row;
        self.row += 1;
        let ws = self.workbook.worksheet_from_index(0).map_err(xlsx_error)?;
        for (col, c) in cells.iter().enumerate() {
            let col = col as u16;
            match c {
                Cell::Text(s) => {
                    ws.write_string(row, col, s.as_str()).map_err(xlsx_error)?;
                }
                Cell::Number { value, .. } => {
                    ws.write_number(row, col, *value).map_err(xlsx_error)?;
                }
            }
        }
        Ok(())
    }

    /// 收尾：生成整个文件。
    pub fn finish(mut self) -> Result<Vec<u8>, AppError> {
        let mut out = Vec::new();
        self.workbook.save_to_writer(&mut out).map_err(xlsx_error)?;
        Ok(out)
    }
}

fn xlsx_error(e: rust_xlsxwriter::XlsxError) -> AppError {
    AppError::internal(format!("生成 XLSX 失败：{e}"))
}

/// 两种格式同一个写法：[SheetWriter::line] 一行行喂，CSV 每页 [SheetWriter::take] 走写出去，
/// 最后 [SheetWriter::finish] 收尾（XLSX 到这里才生成文件）。
pub enum SheetWriter {
    Csv(CsvWriter),
    Xlsx(Box<XlsxWriter>),
}

impl SheetWriter {
    pub fn new(format: ExportFormat, sheet: &str, header: &[String]) -> Result<Self, AppError> {
        Ok(match format {
            ExportFormat::Csv => {
                let mut w = CsvWriter::new();
                w.header(header);
                SheetWriter::Csv(w)
            }
            ExportFormat::Xlsx => SheetWriter::Xlsx(Box::new(XlsxWriter::new(sheet, header)?)),
            // 日历导出不走表格写入器（见 mt-db exports::run_ics）。
            ExportFormat::Ics => {
                return Err(AppError::new(
                    ErrorCode::ValidationFailed,
                    "ics 不按表格写入",
                ));
            }
        })
    }

    pub fn line(&mut self, cells: &[Cell]) -> Result<(), AppError> {
        match self {
            SheetWriter::Csv(w) => {
                let texts: Vec<String> = cells.iter().map(Cell::text).collect();
                w.line(&texts);
                Ok(())
            }
            SheetWriter::Xlsx(w) => w.line(cells),
        }
    }

    /// 取走攒下的字节：CSV 每页都有；XLSX 收尾前一直是空。
    pub fn take(&mut self) -> Vec<u8> {
        match self {
            SheetWriter::Csv(w) => w.take(),
            SheetWriter::Xlsx(_) => Vec::new(),
        }
    }

    pub fn finish(self) -> Result<Vec<u8>, AppError> {
        match self {
            SheetWriter::Csv(_) => Ok(Vec::new()),
            SheetWriter::Xlsx(w) => w.finish(),
        }
    }
}

// ───────────── 名字 ─────────────

/// Excel 的 sheet 名：最多 31 个字符，不能有方括号、冒号、星号、问号、正反斜杠；空了就叫 Sheet1。
pub fn sheet_name(table: &str) -> String {
    let cleaned: String = table
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
        .take(31)
        .collect();
    let cleaned = cleaned.trim_matches('\'').trim().to_string();
    if cleaned.is_empty() {
        "Sheet1".to_string()
    } else {
        cleaned
    }
}

/// 结果文件名：表名-视图名-YYYYMMDD.csv，日期按请求的时区。
/// 文件名里不能有路径分隔符之类的字符，统一换成下划线；名字太长截到 40 个字符。
pub fn export_file_name(
    table: &str,
    view: &str,
    on: DateTime<Utc>,
    tz: Tz,
    format: ExportFormat,
) -> String {
    let date = on.with_timezone(&tz).format("%Y%m%d").to_string();
    format!(
        "{}-{}-{}.{}",
        safe_stem(table),
        safe_stem(view),
        date,
        format.ext()
    )
}

fn safe_stem(raw: &str) -> String {
    const MAX: usize = 40;
    let s: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .take(MAX)
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "未命名".to_string()
    } else {
        s
    }
}

/// Content-Disposition：ASCII 的回退名，加上 RFC 5987 的 filename*=UTF-8''。
pub fn content_disposition(file_name: &str) -> String {
    disposition("attachment", file_name)
}

/// 同上，但可以指定 inline（图片、PDF 在浏览器里直接看）。
pub fn disposition(kind: &str, file_name: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "{kind}; filename=\"{}\"; filename*=UTF-8''{}",
        ascii,
        percent_encode(file_name)
    )
}

/// RFC 3986：只保留非保留字符（字母数字与 -._~），其余按 UTF-8 字节百分号编码（大写十六进制）。
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 人看的文件大小：「186 KB」「1.5 MB」。通知正文和任务列表用。
pub fn human_size(bytes: i64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes.max(0) as f64;
    if b < KB {
        format!("{} B", bytes.max(0))
    } else if b < MB {
        format!("{} KB", (b / KB).round())
    } else {
        let (n, unit) = if b < GB {
            (b / MB, "MB")
        } else {
            (b / GB, "GB")
        };
        let n = (n * 10.0).round() / 10.0;
        format!("{n} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{Choice, NewField, NumberFormat};
    use crate::history::ActorKind;

    fn field(ty: FieldType, options: Option<FieldOptions>) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(1),
            name: "f".into(),
            ty,
            options,
            is_required: false,
            default_value: None,
            description: None,
            position: 1,
        })
        .unwrap()
    }

    fn choices(ids: &[(&str, &str)]) -> FieldOptions {
        FieldOptions::Select {
            choices: ids
                .iter()
                .map(|(id, name)| Choice {
                    id: id.to_string(),
                    name: name.to_string(),
                    color: None,
                })
                .collect(),
        }
    }

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn cells_follow_the_shared_conversion_table() {
        let sel = field(
            FieldType::SingleSelect,
            Some(choices(&[("a1b2c3d4", "已支付")])),
        );
        let multi = field(
            FieldType::MultiSelect,
            Some(choices(&[("a1b2c3d4", "已支付"), ("e5f6g7h8", "已报销")])),
        );
        let num = field(
            FieldType::Number,
            Some(FieldOptions::Number {
                precision: Some(2),
                format: Some(NumberFormat::Number),
                symbol: None,
                max: None,
            }),
        );
        let int = field(FieldType::AutoNumber, None);
        let text = field(FieldType::LongText, None);
        let check = field(FieldType::Checkbox, None);
        let date = field(FieldType::Date, None);
        let button = field(
            FieldType::Button,
            Some(FieldOptions::Button {
                label: "跑".into(),
                color: "blue".into(),
                automation_id: None,
                confirm: None,
            }),
        );

        assert_eq!(
            cell(&text, &v("\"带,逗号 \\\"引号\\\"\\n换行\"")),
            Cell::Text("带,逗号 \"引号\"\n换行".into())
        );
        assert_eq!(cell(&text, &Value::Null), Cell::Text(String::new()));
        assert_eq!(
            cell(&num, &v("12.5")),
            Cell::Number {
                value: 12.5,
                precision: 2,
                raw: "12.5".into()
            }
        );
        assert_eq!(cell(&num, &v("12.5")).text(), "12.50");
        assert_eq!(cell(&num, &v("300")).text(), "300.00");
        assert_eq!(cell(&int, &v("7")).text(), "7");
        assert_eq!(cell(&check, &v("true")).text(), "true");
        assert_eq!(cell(&check, &v("false")).text(), "false");
        assert_eq!(cell(&sel, &v("\"a1b2c3d4\"")).text(), "已支付");
        // 选项被删掉了：原样写出 id，不丢数据
        assert_eq!(cell(&sel, &v("\"zzzzzzzz\"")).text(), "zzzzzzzz");
        assert_eq!(
            cell(&multi, &v("[\"a1b2c3d4\",\"e5f6g7h8\"]")).text(),
            "已支付, 已报销"
        );
        assert_eq!(cell(&date, &v("\"2026-01-02\"")).text(), "2026-01-02");
        assert_eq!(cell(&button, &v("\"x\"")).text(), "");
    }

    /// 数字导出原值：显示精度不参与舍入，只在小数位不足时补零（合同 §1.4）。
    #[test]
    fn number_cells_keep_the_original_value() {
        let num = |precision: u8, format: NumberFormat| {
            // symbol 只有 currency、max 只有 progress / rating 能带（field 的校验规则；评分上限 1–10）
            let (symbol, max) = match format {
                NumberFormat::Currency => (Some("¥".to_string()), None),
                NumberFormat::Progress => (None, Some(100.0)),
                NumberFormat::Rating => (None, Some(5.0)),
                _ => (None, None),
            };
            field(
                FieldType::Number,
                Some(FieldOptions::Number {
                    precision: Some(precision),
                    format: Some(format),
                    symbol,
                    max,
                }),
            )
        };
        // 存 0.125、显示精度 1：导出原值，不按显示精度舍入
        assert_eq!(
            cell(&num(1, NumberFormat::Number), &v("0.125")).text(),
            "0.125"
        );
        // 小数位不足 precision：补零（保住 300 precision=2 → 300.00 的契约示例）
        assert_eq!(
            cell(&num(2, NumberFormat::Number), &v("300")).text(),
            "300.00"
        );
        // precision=0：原样，整数值不带小数位
        assert_eq!(cell(&num(0, NumberFormat::Number), &v("0.5")).text(), "0.5");
        assert_eq!(cell(&num(0, NumberFormat::Number), &v("300")).text(), "300");
        // 负数补零；极端值不出科学计数法
        assert_eq!(
            cell(&num(2, NumberFormat::Number), &v("-12.5")).text(),
            "-12.50"
        );
        assert_eq!(
            cell(&num(2, NumberFormat::Number), &v("1e17")).text(),
            "100000000000000000.00"
        );
        assert_eq!(
            cell(&num(2, NumberFormat::Number), &v("1.25e-7")).text(),
            "0.000000125"
        );
        // 空值 = 空
        assert_eq!(
            cell(&num(2, NumberFormat::Number), &Value::Null),
            Cell::Text(String::new())
        );
        // 货币 / 百分比 / 进度 / 评分只是显示格式：导出文本仍是原值口径（原值 + 补零）
        for format in [
            NumberFormat::Number,
            NumberFormat::Currency,
            NumberFormat::Percent,
            NumberFormat::Progress,
            NumberFormat::Rating,
        ] {
            assert_eq!(cell(&num(1, format), &v("0.125")).text(), "0.125");
            assert_eq!(cell(&num(2, format), &v("300")).text(), "300.00");
        }
    }

    #[test]
    fn csv_is_bom_crlf_and_rfc4180() {
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
        assert_eq!(csv_field("多行\n文本"), "\"多行\n文本\"");
        assert_eq!(csv_field("普通"), "普通");
        let mut w = CsvWriter::new();
        w.header(&["标题".to_string(), "备注".to_string()]);
        w.line(&["修水管".to_string(), "含,逗号".to_string()]);
        let bytes = w.take();
        assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(
            text.trim_start_matches('\u{FEFF}'),
            "标题,备注\r\n修水管,\"含,逗号\"\r\n"
        );
        assert!(w.take().is_empty());
    }

    #[test]
    fn xlsx_is_a_zip_with_a_named_sheet() {
        let mut w = XlsxWriter::new(
            &sheet_name("流水/2026"),
            &["标题".to_string(), "金额".to_string()],
        )
        .unwrap();
        w.line(&[
            Cell::Text("修水管".into()),
            Cell::Number {
                value: 12.5,
                precision: 2,
                raw: "12.5".into(),
            },
        ])
        .unwrap();
        w.line(&[
            Cell::Text(String::new()),
            Cell::Number {
                value: 300.0,
                precision: 2,
                raw: "300".into(),
            },
        ])
        .unwrap();
        let bytes = w.finish().unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"), "不是 zip");
        assert!(bytes.len() > 1000);
    }

    #[test]
    fn sheet_and_file_names_are_safe() {
        assert_eq!(sheet_name("流水/2026[*]"), "流水2026");
        assert_eq!(sheet_name("   "), "Sheet1");
        assert_eq!(sheet_name("'引号'"), "引号");
        let long: String = "长".repeat(80);
        assert_eq!(sheet_name(&long).chars().count(), 31);
        let t = DateTime::parse_from_rfc3339("2026-01-02T03:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            export_file_name(
                "流水/明细",
                "表格",
                t,
                Tz::Asia__Shanghai,
                ExportFormat::Csv
            ),
            "流水_明细-表格-20260102.csv"
        );
        // 同一时刻在纽约还是前一天
        assert_eq!(
            export_file_name("a", "b", t, Tz::America__New_York, ExportFormat::Xlsx),
            "a-b-20260101.xlsx"
        );
        assert_eq!(safe_stem("???"), "___");
        assert_eq!(safe_stem(" / "), "_");
        assert_eq!(safe_stem(""), "未命名");
    }

    #[test]
    fn content_disposition_has_ascii_fallback_and_utf8_name() {
        let cd = content_disposition("流水-表格-20261211.csv");
        assert!(cd.starts_with("attachment; filename=\""), "{cd}");
        assert!(
            cd.ends_with("filename*=UTF-8''%E6%B5%81%E6%B0%B4-%E8%A1%A8%E6%A0%BC-20261211.csv"),
            "{cd}"
        );
        assert!(!cd.contains('\u{6D41}'));
        assert_eq!(percent_encode("a b~c-d_e.f"), "a%20b~c-d_e.f");
    }

    #[test]
    fn sizes_read_like_humans_expect() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(190_464), "186 KB");
        assert_eq!(human_size(1_572_864), "1.5 MB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3 GB");
    }

    #[test]
    fn request_and_job_shapes() {
        let r: ExportRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(r.format, ExportFormat::Csv);
        assert_eq!(r.fields, ExportFields::Visible);
        assert!(matches!(r.filter, Maybe::Skip));
        let r: ExportRequest = serde_json::from_str(
            "{\"async\":true,\"format\":\"xlsx\",\"filter\":null,\"sort\":[]}",
        )
        .unwrap();
        assert!(r.run_async);
        assert_eq!(r.format, ExportFormat::Xlsx);
        assert!(matches!(r.filter, Maybe::Set(None)));
        assert!(matches!(r.sort, Maybe::Set(Some(_))));
        assert!(serde_json::from_str::<ExportRequest>("{\"async\":true,\"bogus\":1}").is_err());
        // ics 的区间只在请求里显式给出；旧任务的 spec 没有 ics 这一项也能解析。
        let r: ExportRequest = serde_json::from_str(
            "{\"format\":\"ics\",\"from\":\"2026-12-01\",\"to\":\"2026-12-31\"}",
        )
        .unwrap();
        assert_eq!(r.format, ExportFormat::Ics);
        assert_eq!(r.from.as_deref(), Some("2026-12-01"));
        assert_eq!(r.to.as_deref(), Some("2026-12-31"));
        let spec: ExportSpec = serde_json::from_str(
            &serde_json::json!({
                "format": "csv", "fields": "visible", "filter": null, "sort": [],
                "timeZone": "UTC", "columns": [], "scope": Scope::all()
            })
            .to_string(),
        )
        .unwrap();
        assert!(spec.ics.is_none());

        let job = Job {
            id: Uuid::nil(),
            job_type: JobKind::Export,
            base_id: Some(Uuid::nil()),
            table_id: None,
            view_id: None,
            file_name: "a.csv".into(),
            requested_by: ActorRef {
                id: Some(Uuid::nil()),
                kind: ActorKind::User,
                name: Some("阿明".into()),
            },
            status: JobStatus::Queued,
            rows: None,
            progress: None,
            size: None,
            error: None,
            created_at: DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                .unwrap()
                .with_timezone(&Utc),
            started_at: None,
            finished_at: None,
            expires_at: None,
            file_deleted_at: None,
            detail: serde_json::json!({ "format": "csv", "fields": "visible" }),
        };
        let out = serde_json::to_value(&job).unwrap();
        assert_eq!(out["jobType"], "export");
        assert_eq!(out["status"], "queued");
        assert_eq!(out["format"], "csv");
        assert_eq!(out["requestedBy"]["name"], "阿明");
        assert_eq!(out["finishedAt"], serde_json::Value::Null);
        assert_eq!(out["createdAt"], "2026-01-02T03:04:05.000Z");
        assert!(out.get("startedAt").is_none());
        assert!(out.get("tableId").is_none());
        assert_eq!(JobStatus::parse("in_progress"), None);
        assert!(JobStatus::Running.in_progress() && !JobStatus::Done.in_progress());
    }
}
