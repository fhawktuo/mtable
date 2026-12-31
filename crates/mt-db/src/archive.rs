//! 有界、带签名的数据空间迁移包。只接受本实例或显式配对实例签发的文件。
//! 导出与恢复共用列白名单。SQL 标识符全部来自下方常量，不来自上传内容。
use crate::{
    audit,
    bootstrap::Actor,
    capture,
    error::{db_error, not_found},
    tables,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use mt_core::{
    AppError,
    error::ErrorCode,
    field::{clean_name, invalid},
    new_id,
};
use mt_storage::Storage;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::LazyLock,
};
use uuid::Uuid;

const MAX: usize = 16 * 1024 * 1024;
const MAX_ASSETS: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArchivedFile {
    id: Uuid,
    table_id: Uuid,
    record_id: Uuid,
    name: String,
    mime_type: String,
    content: String,
}
const TABLE: &str =
    "table_id IN (SELECT id FROM mt_meta.table_def WHERE base_id=$1 AND deleted_at IS NULL)";
const DASH: &str =
    "dashboard_id IN (SELECT id FROM mt_meta.dashboard WHERE base_id=$1 AND deleted_at IS NULL)";
const PARTS: &[(&str, &str, &str)] = &[
    (
        "mt_meta.table_def",
        "id,base_id,name,description,primary_field_id,position,auto_number_seq",
        "base_id=$1",
    ),
    (
        "mt_meta.field",
        "id,table_id,key,name,type,options,is_primary,is_required,is_unique,default_value,description,position",
        TABLE,
    ),
    (
        "mt_meta.view_def",
        "id,table_id,type,name,position,config,visible_roles",
        TABLE,
    ),
    (
        "mt_meta.dashboard",
        "id,base_id,name,position",
        "base_id=$1",
    ),
    (
        "mt_meta.dashboard_widget",
        "id,dashboard_id,type,title,source,layout,position",
        DASH,
    ),
    (
        "mt_meta.dashboard_filter",
        "id,dashboard_id,label,kind,bindings,value,applies_to,parent_id,required,position,options",
        DASH,
    ),
    (
        "mt_meta.automation",
        "id,base_id,table_id,name,description,trigger,steps,graph,draft_table_id,draft_trigger,draft_steps,draft_graph",
        "base_id=$1",
    ),
    ("mt_data.record", "id,table_id,position,data", TABLE),
    (
        "mt_meta.table_policy",
        "table_id,role,revision,rules",
        TABLE,
    ),
    (
        "mt_data.dependency_edge",
        "field_id,from_record_id,to_record_id,kind,lag_days",
        "field_id IN (SELECT f.id FROM mt_meta.field f JOIN mt_meta.table_def t ON t.id=f.table_id WHERE t.base_id=$1 AND t.deleted_at IS NULL AND f.deleted_at IS NULL)",
    ),
];

async fn mac(pool: &PgPool, doc: &str) -> Result<Hmac<Sha256>, AppError> {
    let key = match std::env::var("MT_ARCHIVE_KEY") {
        Ok(k) if k.len() >= 32 => k,
        Ok(_) => return Err(invalid("archive", "MT_ARCHIVE_KEY 至少 32 字节")),
        Err(_) => {
            sqlx::query(
                "INSERT INTO mt_meta.archive_secret(secret) VALUES($1) ON CONFLICT DO NOTHING",
            )
            .bind(mt_auth::random_token()?)
            .execute(pool)
            .await
            .map_err(db_error)?;
            sqlx::query_scalar("SELECT secret FROM mt_meta.archive_secret WHERE singleton")
                .fetch_one(pool)
                .await
                .map_err(db_error)?
        }
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map_err(|_| invalid("archive", "迁移密钥无效"))?;
    let bytes = doc.as_bytes();
    if bytes.len() > MAX {
        return Err(invalid("archive", "迁移包超过 16 MiB 上限"));
    }
    mac.update(bytes);
    Ok(mac)
}

fn strip_external(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(strip_external),
        Value::Object(m) => {
            for (k, v) in m {
                match k.as_str() {
                    "headers"
                    | "password"
                    | "secret"
                    | "token"
                    | "redirectUrl"
                    | "logoAssetId"
                    | "bannerAssetId"
                    | "receiptEmailFieldId" => *v = Value::Null,
                    "notifyMemberIds" | "recipientIds" => *v = json!([]),
                    "connectionId" => *v = json!(Uuid::nil()),
                    "url" if v.is_string() => *v = json!("https://example.invalid/rebind"),
                    _ => strip_external(v),
                }
            }
        }
        _ => {}
    }
}
pub async fn export(pool: &PgPool, id: Uuid, actor: Actor) -> Result<Value, AppError> {
    export_with_storage(pool, id, actor, None).await
}

pub async fn export_with_storage(
    pool: &PgPool,
    id: Uuid,
    actor: Actor,
    storage: Option<&dyn Storage>,
) -> Result<Value, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let name = sqlx::query_scalar::<_, String>(
        "SELECT name FROM mt_meta.base WHERE id=$1 AND workspace_id=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(actor.workspace_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("数据空间"))?;
    let mut doc = json!({"version":1,"id":new_id(),"baseId":id,"name":name,"exclusions":["回收站、历史、表单品牌图、未引用的上传和运行记录","凭据和公开链接","自动化外发地址和模型绑定需复核，导入后停用"]});
    let mut allowed = HashMap::new();
    let mut source_members = BTreeSet::new();
    let mut file_sources = BTreeMap::new();
    let mut size = 0;
    for &(table, columns, scope) in PARTS {
        let live = if matches!(table, "mt_meta.table_policy" | "mt_data.dependency_edge") {
            ""
        } else {
            " AND deleted_at IS NULL"
        };
        let sql = format!(
            "SELECT to_jsonb(x) FROM (SELECT {columns} FROM {table} WHERE {scope}{live}) x"
        );
        let mut stream = sqlx::query_scalar::<_, Value>(&sql)
            .bind(id)
            .fetch(&mut *tx);
        let mut rows = vec![];
        use futures::TryStreamExt;
        while let Some(mut row) = stream.try_next().await.map_err(db_error)? {
            match table {
                "mt_meta.field" => {
                    let kind = row["type"].as_str().unwrap_or_default().to_owned();
                    if matches!(kind.as_str(), "attachment" | "collaborator") {
                        row["default_value"] = Value::Null;
                    }
                    if kind != "attachment" || storage.is_some() {
                        allowed.insert(
                            (
                                row["table_id"].to_string(),
                                row["key"].as_str().unwrap_or_default().to_owned(),
                            ),
                            kind,
                        );
                    }
                }
                "mt_data.record" => {
                    let tid = row["table_id"].to_string();
                    let row_id = row["id"].clone();
                    if let Some(data) = row["data"].as_object_mut() {
                        data.retain(|key, _| allowed.contains_key(&(tid.clone(), key.clone())));
                        for (key, value) in data {
                            match allowed[&(tid.clone(), key.clone())].as_str() {
                                "collaborator" => {
                                    let ids: Vec<Uuid> = serde_json::from_value(value.clone())
                                        .map_err(|_| invalid("archive", "成员单元格包含无效值"))?;
                                    source_members.extend(ids);
                                }
                                "attachment" => {
                                    let files: Vec<mt_core::file::FileRef> =
                                        serde_json::from_value(value.clone()).map_err(|_| {
                                            invalid("archive", "附件单元格包含无效值")
                                        })?;
                                    let record: Uuid = serde_json::from_value(row_id.clone())
                                        .map_err(|_| malformed())?;
                                    let table = Uuid::parse_str(tid.trim_matches('"'))
                                        .map_err(|_| malformed())?;
                                    for file in files {
                                        if file_sources.insert(file.id, (table, record)).is_some() {
                                            return Err(invalid("archive", "同一个附件被多次引用"));
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "mt_meta.view_def" => {
                    if let Some(form) = row["config"].get_mut("form") {
                        strip_external(form);
                    }
                }
                "mt_meta.automation" => strip_external(&mut row),
                _ => {}
            }
            size += row.to_string().len();
            if size > MAX || rows.len() >= 50000 {
                return Err(invalid("archive", "迁移包超过 16 MiB 或单类 50000 行上限"));
            }
            rows.push(row);
        }
        doc[table] = Value::Array(rows);
    }
    if let Some(storage) = storage {
        let mut files = Vec::new();
        let mut total = 0usize;
        for (file_id, (table_id, record_id)) in file_sources {
            let (name, mime_type, size, key, hash): (String, String, i64, String, Vec<u8>) = sqlx::query_as(
                "SELECT name,mime_type,size,storage_key,sha256 FROM mt_meta.file WHERE id=$1 AND base_id=$2
                 AND table_id=$3 AND attached_record_id=$4 AND deleted_at IS NULL",
            ).bind(file_id).bind(id).bind(table_id).bind(record_id).fetch_optional(&mut *tx).await.map_err(db_error)?
                .ok_or_else(|| invalid("archive", "记录引用的附件已不可用"))?;
            let size = usize::try_from(size).map_err(|_| malformed())?;
            total = total.saturating_add(size);
            if total > MAX_ASSETS {
                return Err(invalid("archive", "记录附件总量超过 8 MiB"));
            }
            let mut reader = storage
                .open(&key)
                .await?
                .ok_or_else(|| invalid("archive", "记录引用的附件内容缺失"))?;
            use tokio::io::AsyncReadExt;
            let mut content = Vec::with_capacity(size);
            (&mut reader)
                .take(size as u64 + 1)
                .read_to_end(&mut content)
                .await
                .map_err(mt_storage::storage_error)?;
            if content.len() != size || sha256(&content) != hash {
                return Err(invalid("archive", "记录引用的附件内容校验失败"));
            }
            files.push(ArchivedFile {
                id: file_id,
                table_id,
                record_id,
                name,
                mime_type,
                content: STANDARD.encode(content),
            });
        }
        doc["files"] = json!(files);
    }
    if source_members.len() > 1000 {
        return Err(invalid("archive", "迁移包最多包含 1000 位成员"));
    }
    let members: BTreeMap<Uuid, String> = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,name FROM mt_meta.app_user WHERE id=ANY($1)",
    )
    .bind(source_members.iter().copied().collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    doc["sourceMembers"] = json!(
        source_members
            .iter()
            .map(|id| json!({
                "id":id,"name":members.get(id)
            }))
            .collect::<Vec<_>>()
    );
    // 流式行计数不含 JSON 结构、成员与附件的 Base64 字节，签名前按最终清单复核。
    let doc = serialize_manifest(doc)?;
    audit::log(
        &mut tx,
        audit::entry("archive.export", "base")
            .of(Some(id))
            .base(Some(id))
            .by(actor.user_id),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    let tag = audit::hex(&mac(pool, &doc).await?.finalize().into_bytes());
    Ok(json!({"manifest":doc,"tag":tag}))
}

fn serialize_manifest(doc: Value) -> Result<String, AppError> {
    let manifest = doc.to_string();
    if manifest.len() > MAX {
        return Err(invalid(
            "archive",
            "迁移包清单（含附件和成员）超过 16 MiB 上限",
        ));
    }
    Ok(manifest)
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    let mut digest = mt_core::file::Digest::default();
    digest.update(bytes);
    digest.finish()
}

type Mapping = HashMap<String, String>;
/// 按元数据的字段语义改引用。普通文本即使恰好等于旧 ID，也必须逐字保留。
struct References<'a> {
    ids: &'a Mapping,
    links: BTreeSet<String>,
}

impl References<'_> {
    fn ids_in(&self, v: &mut Value) {
        match v {
            Value::String(s) => {
                if let Ok(id) = Uuid::parse_str(s)
                    && let Some(new) = self.ids.get(&id.to_string())
                {
                    s.clone_from(new);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| self.ids_in(v)),
            _ => {}
        }
    }

    /// 公式字符串字面量可以包含 {uuid}。匹配时跨过带转义的完整引号串，
    /// 仅对解析为字段标记的部分替换。模板同理只改双花括号内部。
    fn expression(&self, s: &mut String, template: bool) {
        static FORMULA: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#""(?:\\.|[^"\\])*"|\{([0-9A-Fa-f-]{32,36})\}"#).unwrap());
        static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{[^{}]*\}\}").unwrap());
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}\b").unwrap()
        });
        if !s.contains('{') {
            return;
        }
        *s = if template {
            TEMPLATE
                .replace_all(s, |c: &regex::Captures| {
                    TOKEN
                        .replace_all(&c[0], |id: &regex::Captures| {
                            self.ids
                                .get(&id[0])
                                .cloned()
                                .unwrap_or_else(|| id[0].to_owned())
                        })
                        .into_owned()
                })
                .into_owned()
        } else {
            FORMULA
                .replace_all(s, |c: &regex::Captures| {
                    c.get(1)
                        .and_then(|id| Uuid::parse_str(id.as_str()).ok())
                        .and_then(|id| self.ids.get(&id.to_string()))
                        .map_or_else(|| c[0].to_owned(), |id| format!("{{{id}}}"))
                })
                .into_owned()
        }
    }

    fn remap(&self, v: &mut Value, key: &str, automation: bool) {
        match v {
            Value::Object(m) => {
                // RowMatch 有来源表时引用字段，否则 sourceKeys 和 source 都是文件列名。
                // 只处理这两种步骤；导入方案 mappings[].source 始终是普通文本。
                if automation
                    && matches!(
                        m.get("type").and_then(Value::as_str),
                        Some("join_data" | "deduplicate")
                    )
                    && let Some(config) = m.get_mut("config")
                    && config["tableId"].is_string()
                {
                    if let Some(keys) = config.get_mut("sourceKeys") {
                        self.ids_in(keys);
                    }
                    if let Some(mappings) = config.get_mut("mappings").and_then(Value::as_array_mut)
                    {
                        for mapping in mappings {
                            if let Some(source) = mapping.get_mut("source") {
                                self.ids_in(source);
                            }
                        }
                    }
                }
                let linked = m
                    .get("fieldId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.links.contains(id));
                let id_keys = matches!(
                    key,
                    "bindings"
                        | "columnWidth"
                        | "summaries"
                        | "fields"
                        | "hiddenFields"
                        | "readOnlyFields"
                        | "widths"
                );
                for (k, mut child) in std::mem::take(m) {
                    let reference = matches!(
                        k.as_str(),
                        "id" | "table_id"
                            | "base_id"
                            | "primary_field_id"
                            | "dashboard_id"
                            | "parent_id"
                            | "draft_table_id"
                            | "field_id"
                            | "from_record_id"
                            | "to_record_id"
                            | "tableId"
                            | "recordId"
                            | "viewId"
                            | "fieldId"
                            | "baseId"
                            | "fieldOrder"
                            | "hiddenFieldIds"
                            | "readOnlyFieldIds"
                            | "watchFieldIds"
                            | "automationId"
                            | "inputFields"
                            | "matchGroups"
                            | "updateFields"
                            | "hidden"
                            | "readOnly"
                            | "widgetIds"
                            | "groupBy"
                            | "seriesBy"
                            | "rowFieldId"
                            | "colFieldId"
                            | "fieldIds"
                            | "groupFieldId"
                            | "scatterGroupFieldId"
                            | "cardFieldIds"
                            | "coverFieldId"
                            | "stackFieldId"
                            | "startFieldId"
                            | "endFieldId"
                            | "displayFieldId"
                            | "titleFieldIds"
                            | "predecessorFieldId"
                            | "receiptEmailFieldId"
                            | "targetFieldId"
                            | "sourceFieldId"
                            | "linkFieldId"
                            | "reverseFieldId"
                            | "targetTableId"
                            | "sourceTableId"
                            | "targetViewId"
                            | "recordIds"
                            | "viewIds"
                    ) || key == "bindings"
                        || ((k == "value" || k == "value2") && linked)
                        || (key == "fields" && self.links.contains(&k));
                    if reference {
                        self.ids_in(&mut child);
                    }
                    self.remap(&mut child, &k, automation);
                    let name = if id_keys {
                        self.ids.get(&k).cloned().unwrap_or(k)
                    } else {
                        k
                    };
                    m.insert(name, child);
                }
            }
            Value::Array(a) => a
                .iter_mut()
                .for_each(|item| self.remap(item, key, automation)),
            Value::String(s) if matches!(key, "expression" | "expr") => self.expression(s, false),
            Value::String(s) if automation && !matches!(key, "name" | "description" | "key") => {
                self.expression(s, true)
            }
            _ => {}
        }
    }
}
fn malformed() -> AppError {
    invalid("archive", "迁移包无效、签名不匹配或版本不支持")
}
/// 首次试运行说明哪些成员是某行必填单元格的唯一人选。多成员单元格允许跳过一部分，
/// 但显式跳过全部人选时，试运行与提交都要在写入任何对象前给出受影响的行数。
fn check_member_map(
    doc: &Value,
    members: &BTreeMap<Uuid, Option<Uuid>>,
    result: &mut Value,
    preview: bool,
) -> Result<(), AppError> {
    let mut required: HashMap<&str, Vec<&str>> = HashMap::new();
    for f in doc["mt_meta.field"].as_array().ok_or_else(malformed)? {
        if f["is_required"] == true && f["type"] == "collaborator" {
            required
                .entry(f["table_id"].as_str().ok_or_else(malformed)?)
                .or_default()
                .push(f["key"].as_str().ok_or_else(malformed)?);
        }
    }
    if required.is_empty() {
        return Ok(());
    }
    let mut needed: HashMap<Uuid, usize> = HashMap::new();
    let mut missing = 0;
    for row in doc["mt_data.record"].as_array().ok_or_else(malformed)? {
        let Some(keys) = required.get(row["table_id"].as_str().ok_or_else(malformed)?) else {
            continue;
        };
        let mut unique = BTreeSet::new();
        let mut empty = false;
        for &key in keys {
            let ids = row["data"][key]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| serde_json::from_value::<Uuid>(v.clone()).map_err(|_| malformed()))
                .collect::<Result<Vec<_>, _>>()?;
            if let [id] = ids.as_slice() {
                unique.insert(*id);
            }
            empty |= ids.iter().all(|id| members.get(id) == Some(&None));
        }
        for id in unique {
            *needed.entry(id).or_default() += 1;
        }
        missing += usize::from(empty);
    }
    if missing > 0 {
        return Err(AppError::new(
            ErrorCode::RequiredNullValues,
            format!("成员映射后有 {missing} 条记录的必填成员为空，请保留至少一位目标成员"),
        )
        .with_details(json!({"field":"memberMap","count":missing})));
    }
    if !preview {
        return Ok(());
    }
    for member in result["sourceMembers"]
        .as_array_mut()
        .ok_or_else(malformed)?
    {
        let id = serde_json::from_value::<Uuid>(member["id"].clone()).map_err(|_| malformed())?;
        if let Some(count) = needed.get(&id) {
            member["requiredRows"] = json!(count);
        }
    }
    Ok(())
}

pub async fn restore(
    pool: &PgPool,
    actor: Actor,
    archive: Value,
    name: &str,
    commit: bool,
) -> Result<Value, AppError> {
    restore_with_assets(pool, actor, archive, name, commit, &BTreeMap::new(), None).await
}

pub async fn restore_with_assets(
    pool: &PgPool,
    actor: Actor,
    archive: Value,
    name: &str,
    commit: bool,
    members: &BTreeMap<Uuid, Option<Uuid>>,
    storage: Option<&dyn Storage>,
) -> Result<Value, AppError> {
    let name = clean_name(name, "name")?;
    let tag = archive["tag"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(malformed)?;
    let raw = archive["manifest"].as_str().ok_or_else(malformed)?;
    mac(pool, raw)
        .await?
        .verify_slice(&audit::unhex(tag))
        .map_err(|_| malformed())?;
    let mut doc: Value = serde_json::from_str(raw).map_err(|_| malformed())?;
    if doc["version"] != 1 {
        return Err(malformed());
    }
    let package = serde_json::from_value::<Uuid>(doc["id"].clone()).map_err(|_| malformed())?;
    let base = new_id();
    let mut ids = Mapping::from([(
        doc["baseId"].as_str().ok_or_else(malformed)?.to_owned(),
        base.to_string(),
    )]);
    let mut counts = json!({});
    for &(table, _, _) in PARTS {
        let rows = doc[table].as_array().ok_or_else(malformed)?;
        counts[table] = json!(rows.len());
        for row in rows {
            if let Some(id) = row["id"].as_str() {
                ids.insert(id.to_owned(), new_id().to_string());
            }
        }
    }
    let empty = Vec::new();
    let source_members = doc["sourceMembers"].as_array().unwrap_or(&empty);
    let source_ids = source_members
        .iter()
        .map(|member| serde_json::from_value::<Uuid>(member["id"].clone()).map_err(|_| malformed()))
        .collect::<Result<BTreeSet<_>, _>>()?;
    if source_ids.len() != source_members.len()
        || source_ids.len() > 1000
        || !members.keys().all(|k| source_ids.contains(k))
    {
        return Err(invalid("memberMap", "成员映射超出迁移包范围"));
    }
    let mut result = json!({"counts":counts,"exclusions":doc["exclusions"],"name":name,"sourceMembers":source_members});
    let archive_files = doc
        .get_mut("files")
        .map(Value::take)
        .map(serde_json::from_value::<Vec<ArchivedFile>>)
        .transpose()
        .map_err(|_| malformed())?
        .unwrap_or_default();
    result["files"] = json!(archive_files.len());
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(package.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if let Some((existing, live)) = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT a.base_id, b.id IS NOT NULL AND b.deleted_at IS NULL
         FROM mt_meta.archive_restore a LEFT JOIN mt_meta.base b ON b.id=a.base_id AND b.workspace_id=$3
         WHERE a.package_id=$1 AND a.name=$2",
    )
    .bind(package)
    .bind(&name)
    .bind(actor.workspace_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    {
        if !live {
            return Err(AppError::new(ErrorCode::RestoreConflict,
                "之前导入的空间已删除，请从回收站恢复或更换新空间名称"));
        }
        result["baseId"] = json!(existing);
        return Ok(result);
    }
    if commit && source_ids.len() != members.len() {
        return Err(invalid(
            "memberMap",
            "请为每位来源成员选择目标成员或明确跳过",
        ));
    }
    check_member_map(&doc, members, &mut result, !commit)?;
    let mut total = 0usize;
    let mut staged = HashMap::new();
    for file in archive_files {
        let content = STANDARD.decode(file.content).map_err(|_| malformed())?;
        total = total.saturating_add(content.len());
        if total > MAX_ASSETS || storage.is_none() {
            return Err(invalid("archive", "附件总量超限或存储未配置"));
        }
        let name = mt_core::file::clean_file_name(&file.name);
        if mt_core::file::is_blocked_extension(&name) {
            return Err(invalid("archive", "附件文件名不受支持"));
        }
        let mime_type = mt_core::file::resolve_mime(Some(&file.mime_type), &content);
        let dimensions = mt_core::file::sniff(&content).and_then(|(_, dimensions)| dimensions);
        let reference = mt_core::file::FileRef {
            id: new_id(),
            name,
            size: content.len() as i64,
            mime_type,
            width: dimensions
                .map(|(width, _)| width)
                .filter(|v| i32::try_from(*v).is_ok()),
            height: dimensions
                .map(|(_, height)| height)
                .filter(|v| i32::try_from(*v).is_ok()),
            uploaded_by: actor.user_id,
            uploaded_at: chrono::Utc::now(),
        };
        if staged
            .insert(file.id, (file.table_id, file.record_id, reference, content))
            .is_some()
        {
            return Err(malformed());
        }
    }
    let mut attached = Vec::new();
    let targets: BTreeSet<_> = members.values().flatten().copied().collect();
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.workspace_member m JOIN mt_meta.app_user u ON u.id=m.user_id
         WHERE m.workspace_id=$1 AND m.user_id=ANY($2) AND u.status='active' AND u.deleted_at IS NULL",
    ).bind(actor.workspace_id).bind(targets.iter().copied().collect::<Vec<_>>())
        .fetch_one(&mut *tx).await.map_err(db_error)?;
    if active as usize != targets.len() {
        return Err(invalid("memberMap", "目标成员必须是本空间内仍有效的账号"));
    }
    crate::error::duplicate(
        "name",
        "数据空间已存在",
        sqlx::query(
            "INSERT INTO mt_meta.base(id,workspace_id,name,created_by) VALUES ($1,$2,$3,$4)",
        )
        .bind(base)
        .bind(actor.workspace_id)
        .bind(&name)
        .bind(actor.user_id)
        .execute(&mut *tx)
        .await,
    )?;
    capture::set_write_context(
        &mut tx,
        &capture::WriteCtx::from(actor).with_bulk_id(package),
    )
    .await?;
    let kinds = doc["mt_meta.field"]
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .filter(|f| {
            matches!(
                f["type"].as_str(),
                Some("link" | "collaborator" | "attachment")
            )
        })
        .map(|f| {
            (
                (
                    f["table_id"].to_string(),
                    f["key"].as_str().unwrap_or_default().to_string(),
                ),
                f["type"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect::<HashMap<_, _>>();
    let refs = References {
        ids: &ids,
        links: doc["mt_meta.field"]
            .as_array()
            .ok_or_else(malformed)?
            .iter()
            .filter(|f| f["type"] == "link")
            .filter_map(|f| f["id"].as_str().map(str::to_owned))
            .collect(),
    };
    for &(table, columns, _) in PARTS {
        let rows = doc[table].as_array_mut().ok_or_else(malformed)?;
        for row in rows.iter_mut() {
            if table == "mt_data.record" {
                let tid = row["table_id"].to_string();
                let old_table: Uuid =
                    serde_json::from_value(row["table_id"].clone()).map_err(|_| malformed())?;
                let old_record: Uuid =
                    serde_json::from_value(row["id"].clone()).map_err(|_| malformed())?;
                let mut data = row["data"].take();
                for (key, value) in data.as_object_mut().ok_or_else(malformed)? {
                    match kinds.get(&(tid.clone(), key.clone())).map(String::as_str) {
                        Some("link") => {
                            if let Some(a) = value.as_array_mut() {
                                a.retain(|id| id.as_str().is_some_and(|s| ids.contains_key(s)));
                            }
                            refs.ids_in(value);
                        }
                        Some("collaborator") => {
                            let original: Vec<Uuid> =
                                serde_json::from_value(value.clone()).map_err(|_| malformed())?;
                            let mut seen = BTreeSet::new();
                            let mapped = original
                                .iter()
                                // 首次试运行还未选择映射，临时保留来源 ID 以验证字段形状。
                                // 提交前已要求映射完整，显式跳过的成员始终被移除。
                                .filter_map(|id| {
                                    members
                                        .get(id)
                                        .copied()
                                        .unwrap_or_else(|| (!commit).then_some(*id))
                                })
                                .filter(|id| seen.insert(*id))
                                .collect::<Vec<_>>();
                            *value = json!(mapped);
                        }
                        Some("attachment") => {
                            let refs: Vec<mt_core::file::FileRef> =
                                serde_json::from_value(value.clone()).map_err(|_| malformed())?;
                            let mut replacement = Vec::new();
                            for entry in refs {
                                let (table, record, reference, content) =
                                    staged.remove(&entry.id).ok_or_else(malformed)?;
                                if table != old_table || record != old_record {
                                    return Err(malformed());
                                }
                                replacement.push(reference.clone());
                                let table = Uuid::parse_str(
                                    ids.get(&table.to_string()).ok_or_else(malformed)?,
                                )
                                .map_err(|_| malformed())?;
                                let record = Uuid::parse_str(
                                    ids.get(&record.to_string()).ok_or_else(malformed)?,
                                )
                                .map_err(|_| malformed())?;
                                attached.push((table, record, reference, content));
                            }
                            *value = json!(replacement);
                        }
                        _ => {}
                    }
                }
                data.as_object_mut()
                    .ok_or_else(malformed)?
                    .retain(|key, value| {
                        !matches!(
                            kinds.get(&(tid.clone(), key.clone())).map(String::as_str),
                            Some("collaborator" | "attachment")
                        ) || value.as_array().is_some_and(|values| !values.is_empty())
                    });
                refs.remap(row, "", false);
                row["data"] = data;
            } else {
                if table == "mt_meta.field" {
                    for target in [
                        &row["options"]["tableId"],
                        &row["options"]["source"]["tableId"],
                    ] {
                        if target.as_str().is_some_and(|id| !ids.contains_key(id)) {
                            return Err(invalid(
                                "archive",
                                "关联或条件聚合的来源表不在包内，请先修复失效字段",
                            ));
                        }
                    }
                }
                refs.remap(row, "", table == "mt_meta.automation");
            }
        }
        let by = match table {
            "mt_meta.table_policy" => Some("updated_by"),
            "mt_meta.dashboard_filter" | "mt_meta.dashboard_widget" => None,
            _ => Some("created_by"),
        };
        let (extra, bind) = by.map_or((String::new(), ""), |key| (format!(",{key}"), ",$2"));
        let sql = format!(
            "INSERT INTO {table}({columns}{extra}) SELECT {columns}{bind} FROM jsonb_populate_recordset(NULL::{table},$1) AS x"
        );
        for chunk in rows.chunks(if table == "mt_meta.dashboard_filter" {
            50000
        } else {
            500
        }) {
            let mut query = sqlx::query(&sql).bind(json!(chunk));
            if by.is_some() {
                query = query.bind(actor.user_id);
            }
            query.execute(&mut *tx).await.map_err(db_error)?;
        }
    }
    if !staged.is_empty() {
        return Err(malformed());
    }
    for (table, record, file, content) in &attached {
        sqlx::query("INSERT INTO mt_meta.file(id,base_id,table_id,name,size,mime_type,width,height,sha256,storage_key,attached_record_id,created_by,created_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
            .bind(file.id).bind(base).bind(table).bind(&file.name).bind(file.size).bind(&file.mime_type)
            .bind(file.width.map(|v| v as i32)).bind(file.height.map(|v| v as i32)).bind(sha256(content))
            .bind(crate::files::storage_key(file.id)).bind(record).bind(actor.user_id).bind(file.uploaded_at)
            .execute(&mut *tx).await.map_err(db_error)?;
    }
    for table in doc["mt_meta.table_def"].as_array().ok_or_else(malformed)? {
        let id = serde_json::from_value(table["id"].clone()).map_err(|_| malformed())?;
        let schema = tables::load_schema_tx(&mut tx, id).await?;
        for f in schema.fields.iter().filter(|f| f.is_required) {
            tables::check_required_field(&mut tx, f).await?;
        }
        for f in schema.fields.iter().filter(|f| f.is_unique) {
            tables::create_unique_field_index(&mut tx, f).await?;
        }
    }
    if !commit {
        tx.rollback().await.map_err(db_error)?;
        return Ok(result);
    }
    sqlx::query("INSERT INTO mt_meta.archive_restore VALUES($1,$2,$3)")
        .bind(package)
        .bind(&name)
        .bind(base)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    audit::log(
        &mut tx,
        audit::entry("archive.restore", "base")
            .of(Some(base))
            .base(Some(base))
            .by(actor.user_id)
            .after(counts),
    )
    .await?;
    if let Some(storage) = storage {
        let mut stored = Vec::new();
        for (_, _, file, content) in attached {
            let key = crate::files::storage_key(file.id);
            stored.push(key.clone());
            if let Err(error) = storage.put(&key, content.into()).await {
                for key in stored {
                    if let Err(cleanup) = storage.delete(&key).await {
                        tracing::warn!(%key, %cleanup, "迁移附件清理失败");
                    }
                }
                return Err(error);
            }
        }
        // A lost commit response can leave valid rows. Only remove the objects if
        // PostgreSQL confirms that this attempt did not create the target space.
        if let Err(error) = tx.commit().await {
            if matches!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM mt_meta.base WHERE id=$1)"
                )
                .bind(base)
                .fetch_one(pool)
                .await,
                Ok(false)
            ) {
                for key in stored {
                    if let Err(cleanup) = storage.delete(&key).await {
                        tracing::warn!(%key, %cleanup, "迁移附件清理失败");
                    }
                }
            }
            return Err(db_error(error));
        }
    } else {
        tx.commit().await.map_err(db_error)?;
    }
    result["baseId"] = json!(base);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_preserves_literals_and_follows_policy_links_and_automation_references() {
        let old = new_id().to_string();
        let new = new_id().to_string();
        let link = new_id().to_string();
        let ids = Mapping::from([(old.clone(), new.clone())]);
        let refs = References {
            ids: &ids,
            links: BTreeSet::from([link.clone()]),
        };
        let mut doc = json!({
            "readOnlyFieldIds":[old],"watchFieldIds":[old],"inputFields":[old],
            "plan":{"matchGroups":[[old]],"updateFields":[old], "mappings":[{"source":old,"fieldId":old}]},
            "title":old,"filter":{"fieldId":link,"value":[old]},
            "fields":{old.clone():format!("{} / {{{{{}}}}}",old,old)},
            "automationId":old,
        });
        refs.remap(&mut doc, "", true);
        assert_eq!(
            doc,
            json!({
                "readOnlyFieldIds":[new],"watchFieldIds":[new],"inputFields":[new],
                "plan":{"matchGroups":[[new]],"updateFields":[new],"mappings":[{"source":old,"fieldId":new}]},
                "title":old,"filter":{"fieldId":link,"value":[new]},
                "fields":{new.clone():format!("{} / {{{{{}}}}}",old,new)},
                "automationId":new,
            })
        );
    }

    #[test]
    fn manifest_budget_includes_members_and_encoded_files() {
        let mut doc =
            json!({"sourceMembers":[{"name":"张\"三"}],"files":[{"content":"YQ=="}],"rows":""});
        let overhead = doc.to_string().len();
        doc["rows"] = Value::String("x".repeat(MAX - overhead));
        assert_eq!(serialize_manifest(doc.clone()).unwrap().len(), MAX);
        doc["files"][0]["content"] = json!("YWJjZA==");
        assert!(
            serialize_manifest(doc)
                .unwrap_err()
                .message
                .contains("16 MiB")
        );
    }
}
