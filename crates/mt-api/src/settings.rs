//! 系统设置的运行时（合同 docs/API-M9.md §1、§3）：装载、首次从环境变量导入、保存前加密、热切换。
//! 接口（GET / PUT /settings、POST /settings/storage/test）在同一文件的 §2。
//!
//! 一份设置 = 库里一行 JSON（mt_meta.app_setting，单行 id=1）。密钥字段在库里是密文（[SECRET_PATHS]），
//! 装载时解开、保存前加密，内存里的 [Settings] 永远是明文；接口回给前端时脱敏（§2）。

use std::{
    collections::BTreeMap,
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::role::Role;
use mt_core::{
    export::{Job, JobKind, JobStatus},
    settings::{Issue, SECRET_PATHS, Settings, StorageBackend, StorageSettings},
};
use mt_db::Pools;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body, Id, Params},
    identity::{Ident, Identity},
    state::{AppState, RuntimeInfo},
};

/// 从库读当前文档、解开密钥 → 设置；还没有行 = 默认值。
pub async fn load(pools: &Pools) -> Result<Settings, AppError> {
    match mt_db::settings::get(&pools.meta).await? {
        None => Ok(Settings::default()),
        Some(row) => from_stored(&row.doc),
    }
}

/// 库里的文档 → 设置：密钥字段解密（解不开 → CONFIG_INVALID：实例密钥换了）。
fn from_stored(doc: &Value) -> Result<Settings, AppError> {
    let mut doc = doc.clone();
    for path in SECRET_PATHS {
        if let Some(Value::String(sealed)) = at_mut(&mut doc, path)
            && !sealed.is_empty()
        {
            *sealed = mt_flow::models::open_text(sealed).map_err(|e| {
                AppError::new(
                    mt_core::ErrorCode::ConfigInvalid,
                    format!("系统设置 {path} 解不开：实例密钥 MT_MODEL_SECRET_KEY 可能换了"),
                )
                .with_source(e)
            })?;
        }
    }
    Settings::from_doc(&doc)
}

/// 设置 → 库里的文档：整理 + 密钥字段加密。
pub fn stored_doc(s: &Settings) -> Result<Value, AppError> {
    seal_secrets(s.clone().normalized().to_doc())
}

fn seal_secrets(mut doc: Value) -> Result<Value, AppError> {
    for path in SECRET_PATHS {
        if let Some(Value::String(secret)) = at_mut(&mut doc, path)
            && !secret.is_empty()
        {
            *secret = mt_flow::models::seal_text(secret)?;
        }
    }
    Ok(doc)
}

/// 首次启动（库里还没有行）：把环境变量导入的那份写进去（只插一次，之后页面改了不会被覆盖）。
/// 返回 (当前设置, 导入了几项)；已经有行 = (库里的, None)。
pub async fn bootstrap_or_load(pools: &Pools) -> Result<(Settings, Option<usize>), AppError> {
    if let Some(row) = mt_db::settings::get(&pools.meta).await? {
        return Ok((from_stored(&row.doc)?, None));
    }
    let (imported, warnings) = Settings::from_env();
    for w in &warnings {
        tracing::warn!("{w}");
    }
    let n = diff_leaves(&Settings::default().to_doc(), &imported.to_doc());
    let doc = stored_doc(&imported)?;
    mt_db::settings::bootstrap(&pools.meta, doc).await?;
    Ok((imported, Some(n)))
}

/// 两份文档里值不同的叶子数（给启动日志「已从环境变量导入 N 项」用）。
fn diff_leaves(a: &Value, b: &Value) -> usize {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => x
            .iter()
            .map(|(k, v)| diff_leaves(v, y.get(k).unwrap_or(&Value::Null)))
            .sum(),
        _ => usize::from(a != b),
    }
}

/// 把一份设置应用到本实例（合同 API-M9 §3.3）：按它重建文件存储与目录登录（测试里固定的除外），
/// 最后才换掉设置句柄——建不出来（CONFIG_INVALID）时什么都不动，返回错误。
pub fn apply(st: &AppState, settings: Settings) -> Result<(), AppError> {
    let settings = settings.normalized();
    let storage = if st.storage_fixed {
        None
    } else {
        Some(crate::state::storage_from_settings(&settings.storage)?)
    };
    let directory = if st.directory_fixed {
        None
    } else {
        crate::state::directory_from_settings(&settings.ldap)?
    };
    if let Some(storage) = storage {
        tracing::info!(storage = %storage.describe(), "文件存储后端就位");
        st.storage.swap(storage);
    }
    if !st.directory_fixed {
        let (dir, public) = match directory {
            Some((d, p)) => (Some(d), Some(p)),
            None => (None, None),
        };
        st.directory.store(Arc::new(dir));
        st.ldap.store(Arc::new(public));
    }
    st.settings.swap(settings);
    Ok(())
}

/// 本实例重新从库装载并应用：LISTEN 循环收到 settings.changed / 重连时调用。
pub async fn reload(st: &AppState) -> Result<(), AppError> {
    let settings = load(&st.pools).await?;
    apply(st, settings)
}

/// 按路径改文档里的一个值。
fn at_mut<'a>(doc: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut cur = doc;
    for seg in path.split('.') {
        cur = cur.get_mut(seg)?;
    }
    Some(cur)
}

// ── §2 接口：GET / PUT /settings、POST /settings/storage/test ──

/// `GET /settings`（admin+）回的东西（合同 API-M9 §2.1）。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsOut {
    /// 乐观锁用的版本：PUT 带 expectedVersion 必须等于它
    pub version: i64,
    /// 文档本身，密钥字段一律是空串（有没有设看 [SettingsOut::secrets]）
    pub doc: Value,
    /// 哪些密钥已经设了：路径 → true
    pub secrets: BTreeMap<String, bool>,
    /// 最近一次是谁改的
    pub updated_by: Option<Value>,
    pub updated_at: Option<DateTime<Utc>>,
    /// 启动级信息（只读）
    pub runtime: RuntimeInfo,
    /// 当前生效的文件存储（一句描述，不含密钥）；页面上切换后立刻变
    pub active_storage: String,
    /// 另一个后端（迁移的目标 / 清理的对象）按设置建得出实例的话，一句描述；建不出 = None + 原因
    pub other_backend: StorageBackend,
    pub other_storage: Option<String>,
    pub other_storage_error: Option<String>,
    /// 最近的修改记录
    pub recent: Vec<SettingLogOut>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingLogOut {
    pub version: i64,
    pub changed_paths: Vec<String>,
    pub updated_by: Option<Value>,
    pub created_at: DateTime<Utc>,
}

/// 库里那行（或还没有行时的默认）→ 接口输出：密钥脱敏、补版本 / 修改人 / 运行信息 / 修改记录。
pub async fn view(
    st: &AppState,
    row: Option<mt_db::settings::AppSetting>,
) -> Result<SettingsOut, AppError> {
    let (version, settings, updated_by, updated_at) = match row {
        Some(row) => (
            row.version,
            from_stored(&row.doc)?,
            row.updated_by,
            Some(row.updated_at),
        ),
        None => (0, Settings::default(), None, None),
    };
    let doc = settings.to_doc();
    let mut secrets = BTreeMap::new();
    for path in SECRET_PATHS {
        let set = at(&doc, path)
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
        secrets.insert(path.to_string(), set);
    }
    let mut doc = doc;
    for path in SECRET_PATHS {
        if let Some(v) = at_mut(&mut doc, path) {
            *v = Value::String(String::new());
        }
    }
    let who = match updated_by {
        None => None,
        Some(id) => mt_db::auth::user_by_id(&st.pools.meta, id)
            .await?
            .map(|u| json!({ "id": id, "name": u.name })),
    };
    let other = other_storage(&settings.storage);
    let recent = mt_db::settings::log(&st.pools.meta, 20)
        .await?
        .into_iter()
        .map(|l| SettingLogOut {
            version: l.version,
            changed_paths: l.changed_paths,
            updated_by: l.updated_by.map(|id| json!({ "id": id })),
            created_at: l.created_at,
        })
        .collect();
    Ok(SettingsOut {
        version,
        doc,
        secrets,
        updated_by: who,
        updated_at,
        runtime: (*st.runtime).clone(),
        active_storage: st.storage().describe(),
        other_backend: settings.storage.backend.other(),
        other_storage: other.0,
        other_storage_error: other.1,
        recent,
    })
}

/// 改设置、测试连接只有 owner 能做（admin 能看）。
/// 另一个后端能不能建出实例：能 = (描述, None)，不能 = (None, 原因)。给存储页签的迁移 / 切换 / 清理看。
fn other_storage(s: &StorageSettings) -> (Option<String>, Option<String>) {
    match mt_storage::from_settings(&s.with_backend(s.backend.other())) {
        Ok(storage) => (Some(storage.describe()), None),
        Err(e) => (None, Some(e.message)),
    }
}

/// 改设置、测试连接只有 owner 能做（admin 能看）。
pub(crate) fn owner_only(ident: &Identity) -> Result<(), AppError> {
    match ident.effective_role() {
        Some(Role::Owner) => Ok(()),
        _ => Err(AppError::new(ErrorCode::Forbidden, "需要所有者权限")),
    }
}

/// `expectedVersion`：0 也算（还没有行时版本就是 0），和记录那边「必须是正整数」不同。
fn expected_version(p: &HashMap<String, String>) -> Result<Option<i64>, AppError> {
    match p.get("expectedVersion") {
        None => Ok(None),
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .map(Some)
            .ok_or_else(|| invalid("expectedVersion", "必须是不小于 0 的整数")),
    }
}

fn unknown_params(p: &HashMap<String, String>) -> Result<(), AppError> {
    for key in p.keys() {
        if key != "expectedVersion" {
            return Err(invalid(key, "不认识的查询参数"));
        }
    }
    Ok(())
}

/// `GET /settings`：版本、脱敏文档、运行信息、修改记录（合同 API-M9 §2.1）。
pub async fn get(
    State(st): State<AppState>,
    Ident(_): Ident,
) -> Result<Json<SettingsOut>, ApiError> {
    let row = mt_db::settings::get(&st.pools.meta).await?;
    Ok(Json(view(&st, row).await?))
}

/// 两份文档里值不一样的叶子路径（按 schema 的键走；doc 里多出来的键也算，另行报错）。
fn changed_paths(
    schema: &Value,
    before: &Value,
    after: &Value,
    prefix: &str,
    out: &mut Vec<String>,
) {
    match schema {
        Value::Object(fields) => {
            for (k, sub) in fields {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                changed_paths(
                    sub,
                    before.get(k).unwrap_or(&Value::Null),
                    after.get(k).unwrap_or(&Value::Null),
                    &path,
                    out,
                );
            }
        }
        _ => {
            if before != after {
                out.push(prefix.to_string());
            }
        }
    }
}

/// doc 里有、schema 里没有的键 → 每个一条 issue（拼错键名不能悄悄丢掉）。
fn unknown_paths(schema: &Value, doc: &Value, prefix: &str, out: &mut Vec<Issue>) {
    if let (Value::Object(fields), Value::Object(got)) = (schema, doc) {
        for (k, v) in got {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match fields.get(k) {
                Some(sub) => unknown_paths(sub, v, &path, out),
                None => out.push(Issue {
                    path: path.clone(),
                    message: "不认识的配置项".into(),
                }),
            }
        }
    }
}

/// `PUT /settings?expectedVersion=`（owner，合同 API-M9 §2.2）：整体校验 → 版本比对 → 写库（密钥加密、记修改记录）
/// → 本实例立刻换上 → 通知其它实例。密钥字段留空 = 保留原来的值。
pub async fn put(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Params(p): Params,
    Body(doc): Body<Value>,
) -> Result<Json<SettingsOut>, ApiError> {
    owner_only(&ident)?;
    unknown_params(&p)?;
    let row = mt_db::settings::get(&st.pools.meta).await?;
    let version = row.as_ref().map_or(0, |r| r.version);
    let expected = expected_version(&p)?.unwrap_or(version);
    let current = match &row {
        Some(row) => from_stored(&row.doc)?,
        None => Settings::default(),
    };

    let mut issues = Vec::new();
    let schema = Settings::default().to_doc();
    let current_doc = current.to_doc();
    unknown_paths(&schema, &doc, "", &mut issues);
    // 密钥：空 = 保留旧值（在文档层面补上，再整体解析）
    let mut merged = doc;
    for path in SECRET_PATHS {
        let empty = at(&merged, path)
            .and_then(Value::as_str)
            .is_none_or(|v| v.is_empty());
        if empty && let Some(old) = at(&current_doc, path) {
            set_path(&mut merged, path, old.clone());
        }
    }
    // 形状不对（数字写成字符串之类）也按路径回：serde 自己的错没有路径，用 serde_path_to_error。
    // 能解析就接着跑校验，把所有问题一次报全。
    let next = match serde_path_to_error::deserialize::<_, Settings>(&merged) {
        Ok(s) => {
            let s = s.normalized();
            if let Err(found) = s.validate() {
                issues.extend(found);
            }
            s
        }
        Err(e) => {
            issues.push(Issue {
                path: e.path().to_string(),
                message: format!("格式不正确：{}", e.inner()),
            });
            Settings::default()
        }
    };
    if !issues.is_empty() {
        return Err(ApiError(
            AppError::new(ErrorCode::ValidationFailed, "设置有不合法的项")
                .with_details(json!({ "issues": issues })),
        ));
    }
    // 密钥比较必须在加密前进行。读到的版本也是无改动保存的版本检查点，
    // 无需改时间、记审计、重建对象或广播通知。真正写入仍在事务持锁后再次检查。
    if expected != version {
        return Err(ApiError(
            AppError::new(ErrorCode::VersionConflict, "设置已被别人修改，请刷新后重试")
                .with_details(json!({"current":version})),
        ));
    }
    if current == next {
        return Ok(Json(view(&st, row).await?));
    }
    let next_doc = next.to_doc();
    let mut changed = Vec::new();
    changed_paths(&schema, &current_doc, &next_doc, "", &mut changed);
    let stored = match seal_secrets(next_doc) {
        Ok(d) => d,
        Err(e) if e.code == ErrorCode::ConfigInvalid => {
            // 没设根密钥：有密钥要存就存不了，指到具体字段上
            let mut where_ = Vec::new();
            for path in SECRET_PATHS {
                if at(&merged, path)
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty())
                {
                    where_.push(path.to_string());
                }
            }
            let path = where_.first().cloned().unwrap_or_default();
            let message = format!(
                "{}：服务器没有设置 MT_MODEL_SECRET_KEY，存不了密钥类设置",
                e.message
            );
            return Err(ApiError(
                AppError::new(ErrorCode::ValidationFailed, message.clone())
                    .with_details(json!({ "issues": [{ "path": path, "message": message }] })),
            ));
        }
        Err(e) => return Err(ApiError(e)),
    };
    let row = mt_db::settings::put(
        &st.pools.meta,
        stored,
        Some(expected),
        Some(ident.user_id),
        &changed,
    )
    .await?;
    apply(&st, next)?;
    mt_db::settings::notify_changed(&st.pools.meta, row.version).await;
    // 操作日志里也记一条（app_setting_log 已有链；这里是给「一个页面看全」用的）。只记路径不记值：
    // 值在 app_setting_log 里，密钥那里也只有路径。
    mt_db::audit::log_on(
        &st.pools.meta,
        mt_db::audit::entry(mt_db::audit::action::UPDATE, mt_db::audit::target::SETTING)
            .named(changed.join(","))
            .after(serde_json::json!({ "changedPaths": changed })),
    )
    .await?;
    tracing::info!(version = row.version, changed = ?changed, "系统设置已更新");
    Ok(Json(view(&st, Some(row)).await?))
}

/// 按路径写一个值（路径上的对象不存在就建）。
fn set_path(doc: &mut Value, path: &str, value: Value) {
    let mut cur = doc;
    let segs: Vec<&str> = path.split('.').collect();
    for (i, seg) in segs.iter().enumerate() {
        if i + 1 == segs.len() {
            if let Value::Object(m) = cur {
                m.insert((*seg).to_string(), value);
            }
            return;
        }
        if !cur.get(*seg).is_some_and(Value::is_object)
            && let Value::Object(m) = cur
        {
            m.insert((*seg).to_string(), json!({}));
        }
        cur = cur.get_mut(*seg).unwrap();
    }
}

fn at<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    mt_core::settings::at(doc, path)
}

/// `POST /settings/storage/test`（owner，合同 API-M9 §2.3）：用还没保存的存储设置试一下能不能用：
/// 建实例 → 写读删一个探针对象。S3 密钥留空用当前设置里的。回 `{ ok, latencyMs, error }`。
pub async fn storage_test(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(mut body): Body<StorageSettings>,
) -> Result<Json<Value>, ApiError> {
    owner_only(&ident)?;
    let current = st.settings();
    if body.s3.secret_access_key.is_empty() {
        body.s3.secret_access_key = current.storage.s3.secret_access_key.clone();
    }
    if body.s3.session_token.is_empty() {
        body.s3.session_token = current.storage.s3.session_token.clone();
    }
    let t0 = std::time::Instant::now();
    let result = match mt_storage::from_settings(&body) {
        Ok(storage) => mt_storage::probe(storage.as_ref()).await.err(),
        Err(e) => Some(e),
    };
    let latency_ms = t0.elapsed().as_millis() as i64;
    Ok(Json(match result {
        None => json!({ "ok": true, "latencyMs": latency_ms }),
        Some(e) => {
            // 原因链带上（连不上 / 403 / 签名错……），页面上一眼看出是哪不对
            let chain = e.source_chain();
            let mut error = e.message;
            if !chain.is_empty() {
                error = format!("{error}：{chain}");
            }
            if error.len() > 500 {
                let cut = error
                    .char_indices()
                    .map(|(i, _)| i)
                    .take_while(|&i| i < 500)
                    .last()
                    .unwrap_or(0);
                error.truncate(cut);
                error.push('…');
            }
            json!({ "ok": false, "latencyMs": latency_ms, "error": error, "code": e.code.code() })
        }
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationTestBody {
    pub channel: String,
    #[serde(default)]
    pub to: Option<String>,
    pub config: mt_core::settings::NotificationSettings,
}

static NOTIFICATION_TESTS: OnceLock<Mutex<HashMap<Uuid, Instant>>> = OnceLock::new();

/// POST /settings/notifications/test：owner 显式发起，单账号 30 秒限一次。
pub async fn notification_test(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<NotificationTestBody>,
) -> Result<Json<Value>, ApiError> {
    owner_only(&ident)?;
    let limiter = NOTIFICATION_TESTS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut sent = limiter.lock().unwrap_or_else(|p| p.into_inner());
        if sent
            .get(&ident.user_id)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
        {
            return Err(ApiError(AppError::new(
                ErrorCode::RateLimitExceeded,
                "通知连接测试 30 秒内只能发起一次",
            )));
        }
        sent.insert(ident.user_id, Instant::now());
    }
    let current = st.settings().notifications.clone();
    let mut settings = body.config;
    if settings.smtp.password.is_empty() {
        settings.smtp.password = current.smtp.password;
    }
    if settings.dingtalk.webhook.is_empty() {
        settings.dingtalk.webhook = current.dingtalk.webhook;
    }
    if settings.dingtalk.secret.is_empty() {
        settings.dingtalk.secret = current.dingtalk.secret;
    }
    if settings.wecom.webhook.is_empty() {
        settings.wecom.webhook = current.wecom.webhook;
    }
    let enabled = match body.channel.as_str() {
        "email" => settings.smtp.enabled,
        "dingtalk" => settings.dingtalk.enabled,
        "wecom" => settings.wecom.enabled,
        _ => {
            return Err(ApiError(invalid(
                "channel",
                "渠道只能是 email / dingtalk / wecom",
            )));
        }
    };
    if !enabled {
        return Err(ApiError(invalid("channel", "该通知渠道尚未启用")));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| ApiError(AppError::internal(format!("HTTP 客户端构建失败：{e}"))))?;
    let started = Instant::now();
    match mt_notify::test_channel(&settings, &body.channel, body.to.as_deref(), &client).await {
        Ok(()) => Ok(Json(
            json!({"ok":true,"latencyMs":started.elapsed().as_millis()}),
        )),
        Err(error) => Ok(Json(
            json!({"ok":false,"latencyMs":started.elapsed().as_millis(),"error":error}),
        )),
    }
}

// ── §2.4 存储迁移 / 清理（系统任务，不挂 Base；owner 才能开） ──

/// POST /settings/storage/migrate 的 body。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrateBody {
    /// 从哪个后端搬；另一个是目标
    pub from: StorageBackend,
    pub expected_version: Option<i64>,
}

/// 从库中读取确认时的版本，避免另一实例修改后本地配置尚未重载。
async fn storage_snapshot(
    st: &AppState,
    expected: Option<i64>,
) -> Result<(StorageSettings, i64), AppError> {
    let (storage, version) = match mt_db::settings::get(&st.pools.meta).await? {
        Some(row) => (from_stored(&row.doc)?.storage, row.version),
        None => (Settings::default().storage, 0),
    };
    if expected.is_some_and(|v| v != version) {
        return Err(AppError::new(
            ErrorCode::VersionConflict,
            "存储设置已变化，请刷新后重新确认",
        ));
    }
    Ok((storage, version))
}

/// 按设置建某个后端的实例；建不出 → 400（页面上一眼看出是哪项没填）。
fn backend_instance(
    s: &StorageSettings,
    backend: StorageBackend,
    field: &str,
) -> Result<std::sync::Arc<dyn mt_storage::Storage>, AppError> {
    mt_storage::from_settings(&s.with_backend(backend)).map_err(|e| invalid(field, e.message))
}

/// POST /settings/storage/migrate（owner）：建一个迁移任务。源 = from，目标 = 另一个后端；
/// 两边的实例都按当前设置建，和当前生效的是哪个无关。worker 跑完写 result { migrated, skipped, failed, bytes }。
pub async fn storage_migrate(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<MigrateBody>,
) -> Result<Json<Job>, ApiError> {
    owner_only(&ident)?;
    let (storage, version) = storage_snapshot(&st, body.expected_version).await?;
    let from = body.from;
    let to = from.other();
    let source = backend_instance(&storage, from, "from")?;
    let target = backend_instance(&storage, to, "to")?;
    let job = mt_db::jobs::insert(
        &st.pools.meta,
        &mt_db::jobs::NewJob {
            id: mt_core::new_id(),
            kind: JobKind::StorageMigrate,
            base_id: None,
            table_id: None,
            view_id: None,
            status: JobStatus::Queued,
            file_name: format!("{} → {}", source.describe(), target.describe()),
            size: None,
            storage_key: None,
            request: json!({ "from": from.as_str(), "target": storage.job_target(), "settingsVersion": version }),
            expires_at: None,
            requested_by: ident.user_id,
        },
    )
    .await?;
    Ok(Json(job))
}

/// POST /settings/storage/cleanup 的 body。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupBody {
    /// 清哪个后端；必须不是当前生效的
    pub backend: StorageBackend,
    pub expected_version: Option<i64>,
}

/// POST /settings/storage/cleanup（owner）：建一个清理任务，删掉 backend 里的全部文件。
/// 它要是当前生效的后端 → 400（worker 那边也兜一道）。
pub async fn storage_cleanup(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(body): Body<CleanupBody>,
) -> Result<Json<Job>, ApiError> {
    owner_only(&ident)?;
    let (storage, version) = storage_snapshot(&st, body.expected_version).await?;
    if storage.backend == body.backend {
        return Err(ApiError(invalid(
            "backend",
            "当前生效的就是这个后端，先切换到另一个再清理",
        )));
    }
    let target = backend_instance(&storage, body.backend, "backend")?;
    let job = mt_db::jobs::insert(
        &st.pools.meta,
        &mt_db::jobs::NewJob {
            id: mt_core::new_id(),
            kind: JobKind::StorageCleanup,
            base_id: None,
            table_id: None,
            view_id: None,
            status: JobStatus::Queued,
            file_name: format!("清理 {}", target.describe()),
            size: None,
            storage_key: None,
            request: json!({ "backend": body.backend.as_str(), "target": storage.job_target(), "settingsVersion": version }),
            expires_at: None,
            requested_by: ident.user_id,
        },
    )
    .await?;
    Ok(Json(job))
}

/// GET /settings/storage/jobs（admin+）：最近的存储任务，新的在前。
pub async fn storage_jobs(
    State(st): State<AppState>,
    Ident(_): Ident,
) -> Result<Json<Value>, ApiError> {
    let items = mt_db::jobs::list_system(&st.pools.meta, 20).await?;
    Ok(Json(json!({ "items": items })))
}

/// POST /settings/storage/jobs/{id}/cancel（owner）：取消排队 / 进行中的；已经结束的 → 400。
pub async fn storage_job_cancel(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Job>, ApiError> {
    owner_only(&ident)?;
    let row = mt_db::jobs::get(&st.pools.meta, id).await?;
    if !row.base_id.is_none() || !JobKind::parse(&row.kind).is_some_and(JobKind::is_system) {
        return Err(ApiError(AppError::new(
            ErrorCode::ResourceNotFound,
            "存储任务不存在",
        )));
    }
    mt_db::jobs::cancel(&st.pools.meta, id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError(invalid("id", "任务已经结束了")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use mt_core::settings::{LdapSettings, S3Settings, StorageSettings};
    use mt_db::Pools;
    use mt_storage::LocalDir;
    use serde_json::json;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mtable-settings-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn state() -> AppState {
        AppState::new(std::sync::Arc::new(Pools::unreachable_for_tests()))
    }

    #[test]
    fn stored_doc_seals_secrets_and_from_stored_opens_them() {
        // 单元测试里只有这一处读这个变量
        unsafe {
            std::env::set_var(
                "MT_MODEL_SECRET_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            );
        }
        let mut s = Settings::default();
        s.ldap.bind_password = "ldap-pw".into();
        s.storage.s3.secret_access_key = "s3-pw".into();
        let doc = stored_doc(&s).unwrap();
        let sealed = doc["ldap"]["bindPassword"].as_str().unwrap();
        assert!(sealed.starts_with("enc1:") && !sealed.contains("ldap-pw"));
        assert!(
            doc["storage"]["s3"]["secretAccessKey"]
                .as_str()
                .unwrap()
                .starts_with("enc1:")
        );
        // 没填的密钥保持空串，不加密
        assert_eq!(doc["storage"]["s3"]["sessionToken"], "");
        // 非密钥字段原样
        assert_eq!(doc["general"]["defaultTz"], "Asia/Shanghai");
        let back = from_stored(&doc).unwrap();
        assert_eq!(back.ldap.bind_password, "ldap-pw");
        assert_eq!(back.storage.s3.secret_access_key, "s3-pw");
    }

    #[test]
    fn from_stored_rejects_tampered_secret() {
        unsafe {
            std::env::set_var(
                "MT_MODEL_SECRET_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            );
        }
        let mut s = Settings::default();
        s.ldap.bind_password = "x".into();
        let mut doc = stored_doc(&s).unwrap();
        doc["ldap"]["bindPassword"] = json!("enc1:AAAA");
        let err = from_stored(&doc).unwrap_err();
        assert_eq!(err.code, mt_core::ErrorCode::ConfigInvalid);
    }

    #[tokio::test]
    async fn apply_rebuilds_storage_and_directory_then_swaps_settings() {
        let st = state();
        let dir = temp_dir("apply");
        let mut s = Settings::default();
        s.storage.local_dir = dir.to_string_lossy().to_string();
        s.general.default_tz = "Asia/Tokyo".into();
        apply(&st, s).unwrap();
        assert_eq!(st.storage().describe(), format!("local:{}", dir.display()));
        assert!(st.directory().is_none());
        assert!(st.ldap().is_none());
        assert_eq!(st.default_tz(), chrono_tz::Asia::Tokyo);

        // 目录登录：填了 url 就有客户端、给前端看的两样也对上
        let mut s = (*st.settings()).clone();
        s.ldap = LdapSettings {
            url: "ldap://dc.example:389".into(),
            base_dn: "ou=people,dc=example,dc=org".into(),
            default_role: "viewer".into(),
            login_hint: "公司目录".into(),
            ..LdapSettings::default()
        };
        apply(&st, s).unwrap();
        assert!(st.directory().is_some());
        let public = st.ldap().unwrap();
        assert_eq!(public.default_role, mt_core::role::Role::Viewer);
        assert_eq!(public.hint, "公司目录");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn apply_keeps_everything_when_new_settings_cannot_build() {
        let st = state();
        let dir = temp_dir("keep");
        let mut s = Settings::default();
        s.storage.local_dir = dir.to_string_lossy().to_string();
        apply(&st, s).unwrap();
        // 本地目录为空 → CONFIG_INVALID：存储和设置都还是旧的
        let mut bad = (*st.settings()).clone();
        bad.storage.local_dir = "  ".into();
        bad.general.default_tz = "Asia/Tokyo".into();
        let err = apply(&st, bad).unwrap_err();
        assert_eq!(err.code, mt_core::ErrorCode::ConfigInvalid);
        assert_eq!(st.storage().describe(), format!("local:{}", dir.display()));
        assert_eq!(st.default_tz(), mt_core::settings::DEFAULT_TZ);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn apply_does_not_touch_fixed_storage_or_directory() {
        let fixed = temp_dir("fixed");
        let st = state().with_storage(std::sync::Arc::new(LocalDir::new(&fixed)));
        let other = temp_dir("other");
        let mut s = Settings::default();
        s.storage.local_dir = other.to_string_lossy().to_string();
        s.ldap = LdapSettings {
            url: "ldap://dc.example:389".into(),
            base_dn: "ou=people,dc=example,dc=org".into(),
            ..LdapSettings::default()
        };
        apply(&st, s).unwrap();
        assert_eq!(
            st.storage().describe(),
            format!("local:{}", fixed.display())
        );
        // 目录没固定：按设置重建
        assert!(st.directory().is_some());
        let _ = std::fs::remove_dir_all(&fixed);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn diff_leaves_counts_changed_values_only() {
        let a = json!({"x": 1, "y": {"z": "a", "w": null}, "keep": true});
        let b = json!({"x": 2, "y": {"z": "a", "w": 3}, "keep": true});
        assert_eq!(diff_leaves(&a, &b), 2);
        let _ = (StorageSettings::default(), S3Settings::default());
    }
}
