//! 导入（合同 docs/API-M5.md §1）：上传 → 分析 → 定映射提交 → 同步或异步写入。
//!
//! 上传时整个文件读进内存分析（上限 50 MB），源文件存 imports/{任务 id}/source，提交时再读一遍。
//! 写记录走和写接口一样的路：normalize_write 校验 + insert_tx 落库，变更历史、事件流、自动化照常。
//! 每 1000 行一个事务；合计不超过 1 万行在请求里同步跑完，更多的排队交给 worker。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use chrono_tz::Tz;
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::{FieldInput, FieldOptions, FieldType, LinkFilter};
use mt_core::history::ActorKind;
use mt_core::import::*;
use mt_core::import_plan::{Cells, PlanConfig};
use mt_core::live::Entity;
use mt_core::meta::CreateTable;
use mt_core::query::Maybe;
use mt_core::record::{TableSchema, normalize_write};
use mt_core::scope::Scope;
use mt_core::time;
use mt_storage::Storage;
use serde_json::{Value, json};
use sqlx::Acquire;
use uuid::Uuid;

use crate::error::{db_error, not_found};
use crate::jobs::{self, Job, JobKind, JobStatus, NewJob, Outcome};
use crate::{Actor, DEFAULT_WORKSPACE_ID, Pools};

mod import_links;
pub(crate) mod link_names;
pub use import_links::PlannedLink;

/// 源文件在存储里的键。
pub fn storage_key(id: Uuid) -> String {
    format!("imports/{id}/source")
}

fn not_ready(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ImportNotReady, message)
}

/// 上传要带的。
pub struct Upload<'a> {
    pub file_name: &'a str,
    pub delimiter: Option<&'a str>,
    pub bytes: &'a [u8],
    pub base_id: Uuid,
    pub requested_by: Uuid,
}

/// POST /imports：存文件、分析各个 sheet、建一条 analyzed 的任务行。
/// 同一个 Base 同时只能有一个没完成的导入。
pub async fn upload(
    pools: &Pools,
    storage: &dyn Storage,
    up: Upload<'_>,
    limits: &ImportLimits,
) -> Result<Job, AppError> {
    if up.bytes.len() as i64 > limits.max_bytes {
        return Err(too_large_bytes(limits.max_bytes));
    }
    crate::bases::get(&pools.meta, up.base_id).await?;
    let id = mt_core::new_id();
    let key = storage_key(id);

    let bytes = Bytes::copy_from_slice(up.bytes);
    let opened = open_file(bytes.clone(), up.file_name, limits.max_rows, up.delimiter).await?;
    let mut sheets = Vec::new();
    for (index, name) in opened.names() {
        let mut a = analyze_sheet(opened.rows(index)?, index)?;
        a.name = name;
        sheets.push(a);
    }
    if sheets.iter().all(|s| s.columns.is_empty()) {
        return Err(mt_core::field::invalid("file", "文件里没有表头"));
    }
    let request = json!({ "source": opened.info(), "sheets": sheets, "fileName": up.file_name, "syncRows": limits.sync_rows });

    let mut tx = pools.meta.begin().await.map_err(db_error)?;
    jobs::lock_scope_tx(&mut tx, "import", up.base_id).await?;
    // 挡住名额的旧任务：还是「待确认」且是自己上一次留下的（向导被关掉、页面崩了、标签页关了），
    // 它一行都没写，直接作废腾出名额；别人留下的、或者已经开跑的，仍然报 409
    let mut stale = None;
    if let Some(busy) =
        jobs::first_in_progress_tx(&mut tx, JobKind::Import, up.base_id, None).await?
    {
        let mine = jobs::get_of_owner(&mut tx, busy.id, up.requested_by).await?;
        if busy.status == JobStatus::Analyzed && mine {
            if jobs::discard_analyzed_tx(&mut tx, busy.id).await?.is_none() {
                return Err(not_ready("任务状态已经改变，请稍后再试"));
            }
            stale = Some(busy.id);
        } else {
            return Err(AppError::new(
                ErrorCode::JobInProgress,
                "这个数据空间已有一个导入还没完成，先处理它再传新的",
            )
            .with_details(json!({ "jobId": busy.id, "status": busy.status.as_str() })));
        }
    }
    jobs::insert_tx(
        &mut tx,
        &NewJob {
            id,
            kind: JobKind::Import,
            base_id: Some(up.base_id),
            table_id: None,
            view_id: None,
            status: JobStatus::Analyzed,
            file_name: up.file_name.to_string(),
            storage_key: Some(key.clone()),
            size: Some(up.bytes.len() as i64),
            request,
            expires_at: Some(
                Utc::now() + Duration::from_secs((limits.temp_hours * 3600).max(0) as u64),
            ),
            requested_by: up.requested_by,
        },
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    // 作废掉的旧任务的文件删掉（删不掉只是留个垃圾，worker 到点也会清）
    if let Some(old) = stale
        && let Err(e) = delete_file(pools, storage, old).await
    {
        tracing::warn!(job = %old, error = %e, "作废旧导入时没删掉临时文件");
    }
    // 行建好了再放文件；放不下就把行删掉，别留一个没文件的任务
    if let Err(e) = storage.put(&key, bytes).await {
        let _ = jobs::delete(&pools.meta, id).await;
        return Err(e);
    }
    let job = jobs::get_job(&pools.meta, id).await?;
    jobs::notify(&pools.meta, &job).await;
    Ok(job)
}

/// 提交之后的状态：同步的在这里就做完了，异步的排着队。
pub struct Committed {
    pub job: Job,
    pub sync: bool,
}

/// 提交时的权限范围和导入配置。
pub struct CommitContext<'a> {
    pub scopes: Option<BTreeMap<Uuid, Scope>>,
    pub limits: &'a ImportLimits,
    pub default_tz: Tz,
}

/// POST /imports/{id}/commit：校验映射、建新表 / 新字段、把计划存进任务行；
/// 行数不多就当场写完。
pub async fn commit(
    pools: &Pools,
    storage: &dyn Storage,
    id: Uuid,
    user: Uuid,
    req: CommitRequest,
    context: CommitContext<'_>,
) -> Result<Committed, AppError> {
    let CommitContext {
        scopes,
        limits,
        default_tz,
    } = context;
    let row = jobs::get(&pools.meta, id).await?;
    if JobKind::parse(&row.kind) != Some(JobKind::Import) || row.requested_by != user {
        return Err(not_found("导入任务"));
    }
    if JobStatus::parse(&row.status) != Some(JobStatus::Analyzed) || source_expired(&row) {
        return Err(not_ready("任务已经提交过或临时文件已过期，请重新上传"));
    }
    let tz = time::parse_tz(req.time_zone.as_deref(), default_tz)?;
    let sheets: Vec<SheetAnalysis> = serde_json::from_value(row.request["sheets"].clone())
        .map_err(|_| AppError::internal("任务行里的分析结果读不出来"))?;

    // 第一步：只校验，不写库（映射不成立一个表都不建）
    let base_id = row.base()?;
    let base_tables = crate::tables::list_by_base(&pools.meta, base_id).await?;
    let mut used_sheets = BTreeSet::new();
    let mut new_names: Vec<String> = Vec::new();
    let mut checked: Vec<CheckedTarget> = Vec::new();
    // 同一张表上前面几个 sheet 已经要新建的字段（名字 → 类型）。多个 sheet 导进同一张表时，
    // 同名同类型的列合并成一个字段；不合并就得报「同一表内字段不能重名」。
    let mut claimed: BTreeMap<Uuid, BTreeMap<String, FieldType>> = BTreeMap::new();
    for (ti, t) in req.targets.iter().enumerate() {
        if t.sheet >= sheets.len() {
            return Err(mt_core::field::invalid(
                &format!("targets[{ti}].sheet"),
                format!("没有第 {} 个 sheet", t.sheet + 1),
            ));
        }
        if !used_sheets.insert(t.sheet) {
            return Err(mt_core::field::invalid(
                &format!("targets[{ti}].sheet"),
                "同一个 sheet 不能导两次",
            ));
        }
        let analysis = &sheets[t.sheet];
        if let (Some(table_id), Some(scopes)) = (t.table_id, scopes.as_ref()) {
            let scope = scopes
                .get(&table_id)
                .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有这张表的导入权限"))?;
            let mut mapped = serde_json::Map::new();
            for m in &t.mapping {
                if let Some(MappingTo::Field(f)) = &m.to {
                    mapped.insert(f.field_id.to_string(), Value::Null);
                }
            }
            scope.check_import()?;
            scope.check_write(&Value::Object(mapped))?;
        }
        let existing = match t.table_id {
            Some(tid) => {
                let table = crate::tables::get(&pools.meta, tid).await?;
                if table.base_id != base_id {
                    return Err(mt_core::field::invalid(
                        &format!("targets[{ti}].tableId"),
                        "这张表不在同一个数据空间",
                    ));
                }
                Some(table)
            }
            None => {
                let Some(name) = t.new_table.as_ref().map(|n| n.name.trim()) else {
                    return Err(mt_core::field::invalid(
                        &format!("targets[{ti}]"),
                        "要么给 tableId（追加到已有表），要么给 newTable.name（新建表）",
                    ));
                };
                if name.is_empty() {
                    return Err(mt_core::field::invalid(
                        &format!("targets[{ti}].newTable.name"),
                        "新表要有名字",
                    ));
                }
                if base_tables.iter().any(|b| b.name == name) || new_names.iter().any(|n| n == name)
                {
                    return Err(mt_core::field::invalid(
                        &format!("targets[{ti}].newTable.name"),
                        format!("已经有叫「{name}」的表"),
                    ));
                }
                new_names.push(name.to_string());
                None
            }
        };
        // 新表各自独立，不存在跨 sheet 合并；只有「多个 sheet 导进同一张已有表」才共用字段
        let mut scratch = BTreeMap::new();
        let claimed = match existing.as_ref() {
            Some(table) => claimed.entry(table.id).or_default(),
            None => &mut scratch,
        };
        checked.push(check_target(t, analysis, existing.as_ref(), claimed)?);
    }
    let total_rows: i64 = req
        .targets
        .iter()
        .map(|t| sheets[t.sheet].rows as i64)
        .sum();
    let sync = total_rows <= limits.sync_rows;
    if !sync && req.on_error == OnError::Abort {
        return Err(import_invalid(
            "abort_requires_sync",
            0,
            format!(
                "同步导入上限为 {} 行。请改选跳过错误行，或拆分文件后再导入",
                limits.sync_rows
            ),
        ));
    }
    let table_order = linked_table_order(pools, &req.targets).await?;

    // 创建表或字段前先锁定上传。避免并发请求都完成建表，直到写入计划才发现已经提交。
    // 结构操作使用 meta 池，这里从独立的 data 池借连接，避免持有 meta 连接再等待同一池。
    let mut submission = pools.data.begin().await.map_err(db_error)?;
    reserve_source_tx(&mut submission, id, base_id, user).await?;

    // 第二步：建表 / 建字段，定下每列对到哪个字段
    let mut targets = Vec::new();
    for (ct, t) in checked.iter().zip(&req.targets) {
        let analysis = &sheets[t.sheet];
        let (table_id, name, created, created_fields) = match ct.existing_table_id {
            Some(tid) => {
                // 追加到已有表：先建新字段
                for spec in &ct.new_fields {
                    let f = crate::tables::add_field(&pools.meta, tid, user, spec.clone()).await?;
                    crate::live::meta_changed(
                        &pools.meta,
                        Entity::Field,
                        "create",
                        f.id,
                        Some(user),
                        ActorKind::User,
                    )
                    .await;
                }
                let table = crate::tables::get(&pools.meta, tid).await?;
                let n = ct.new_fields.len() as i64;
                (tid, table.name, false, n)
            }
            None => {
                let table = create_table(pools, base_id, user, ct).await?;
                crate::live::meta_changed(
                    &pools.meta,
                    Entity::Table,
                    "create",
                    table.id,
                    Some(user),
                    ActorKind::User,
                )
                .await;
                // 新表：主字段也算建出来的
                let n = ct.new_fields.len() as i64;
                (table.id, table.name, true, n)
            }
        };
        let schema = crate::tables::load_schema(&pools.meta, table_id).await?;
        let mut columns = Vec::new();
        for (ci, col) in ct.columns.iter().enumerate() {
            let field_id = match col {
                Planned::Existing(fid) => *fid,
                Planned::New => {
                    let spec = &ct.new_fields
                        [ct.new_index[ci].ok_or_else(|| AppError::internal("新字段的下标丢了"))?];
                    let f = schema
                        .fields
                        .iter()
                        .find(|f| f.name == spec.name().trim())
                        .ok_or_else(|| AppError::internal("新建的字段找不到了"))?;
                    f.id
                }
                // 合并到前面 sheet 建好的同名字段：按名字在 schema 里找（schema 是刚建的，一定在）
                Planned::Merged { name } => {
                    schema
                        .fields
                        .iter()
                        .find(|f| f.name == *name)
                        .ok_or_else(|| AppError::internal("要合并的字段找不到了"))?
                        .id
                }
                Planned::Skip => continue,
            };
            let m = &t.mapping[ci];
            columns.push(PlanColumn {
                column: m.column,
                column_name: analysis.columns[m.column].name.clone(),
                field_id,
            });
        }
        targets.push(PlanTarget {
            sheet: t.sheet,
            table_id,
            name,
            created,
            columns,
            created_fields,
        });
    }

    targets.sort_by_key(|t| {
        table_order
            .iter()
            .position(|id| *id == t.table_id)
            .unwrap_or(usize::MAX)
    });
    let plan = ImportPlan {
        targets,
        on_error: req.on_error,
        new_choices: req.new_choices,
        new_linked_records: req.new_linked_records,
        time_zone: tz.name().to_string(),
        total_rows,
        scopes,
    };
    let patch = json!({
        "plan": plan,
        "timeZone": tz.name(),
        "onError": req.on_error,
        "newChoices": req.new_choices,
        "newLinkedRecords": req.new_linked_records,
        // 同步的在这里当场跑；异步的 worker 认领后也是 running，靠这个标记区分
        "sync": sync,
        "syncRows": limits.sync_rows,
    });
    let status = if sync {
        JobStatus::Running
    } else {
        JobStatus::Queued
    };
    let updated = sqlx::query(
        "UPDATE mt_meta.job SET request = request || $2::jsonb, status = $3, \
         started_at = CASE WHEN $4 THEN clock_timestamp() ELSE started_at END \
         WHERE id = $1 AND status = 'analyzed' AND file_deleted_at IS NULL AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(id)
    .bind(patch)
    .bind(status.as_str())
    .bind(sync)
    .execute(&mut *submission)
    .await
    .map_err(db_error)?;
    if updated.rows_affected() == 0 {
        return Err(not_ready("任务刚刚被别人提交或已过期"));
    }
    submission.commit().await.map_err(db_error)?;
    let job = jobs::get_job(&pools.meta, id).await?;
    jobs::notify(&pools.meta, &job).await;

    if sync {
        run(pools, storage, id, default_tz, false).await?;
    }
    let job = jobs::get_job(&pools.meta, id).await?;
    Ok(Committed { job, sync })
}

/// 同一文件导入多张已有表时，先写被引用的表，再写引用它的表。
async fn linked_table_order(pools: &Pools, targets: &[Target]) -> Result<Vec<Uuid>, AppError> {
    let tables: BTreeSet<_> = targets.iter().filter_map(|t| t.table_id).collect();
    let mut dependencies: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
    for target in targets {
        let Some(table_id) = target.table_id else {
            continue;
        };
        let schema = crate::tables::load_schema(&pools.meta, table_id).await?;
        let deps = dependencies.entry(table_id).or_default();
        for col in &target.mapping {
            let Some(MappingTo::Field(field)) = &col.to else {
                continue;
            };
            if let Some((linked, _, _)) = schema.get(field.field_id).and_then(|f| f.link_options())
                && linked != table_id
                && tables.contains(&linked)
            {
                deps.insert(linked);
            }
        }
    }
    let mut pending: BTreeSet<_> = tables;
    let mut done = BTreeSet::new();
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        // 无依赖的表按文件中出现的顺序处理。
        let Some(next) = targets.iter().filter_map(|t| t.table_id).find(|id| {
            pending.contains(id)
                && dependencies
                    .get(id)
                    .is_none_or(|deps| deps.is_subset(&done))
        }) else {
            let sheet = targets
                .iter()
                .find(|t| t.table_id.is_some_and(|id| pending.contains(&id)))
                .map_or(0, |t| t.sheet);
            return Err(import_invalid(
                "link_cycle",
                sheet,
                "导入的表之间存在循环关联，请分次导入",
            ));
        };
        ordered.push(next);
        pending.remove(&next);
        done.insert(next);
    }
    Ok(ordered)
}

/// 一列对到：已有字段（id）/ 这次新建的字段 / 合并到前面 sheet 的新建字段 / 不导。
enum Planned {
    Existing(Uuid),
    New,
    /// 同一张表里，前面的 sheet 已经要新建同名（且同类型无关）字段：合并过去，按名字在 schema 里找。
    /// 多个 sheet 导进同一张表时，「相同字段」就该是一个字段，而不是报「字段不能重名」。
    Merged {
        name: String,
    },
    Skip,
}

struct CheckedTarget {
    existing_table_id: Option<Uuid>,
    /// 新表的名字（existing_table_id 为 None 时有）
    new_name: Option<String>,
    /// 按 mapping 顺序，每列的归属
    columns: Vec<Planned>,
    /// 要新建的字段（顺序建）；新表时第 0 个是主字段
    new_fields: Vec<FieldInput>,
    /// columns[i] == New 时是对应 new_fields 的下标，其余 None
    new_index: Vec<Option<usize>>,
}

trait Named {
    fn name(&self) -> &str;
}

impl Named for FieldInput {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
}

/// 一个目标的映射检查：列存在、字段存在且能导入、不重复、主字段规则。建表前的纯校验。
///
/// `claimed` 是**同一张表上前面几个 sheet 已经要新建的字段**（名字 → 类型）。多个 sheet 导进同一张表
/// 意味着数据同类：同名列不是「重名错误」而是同一个字段，这一列合并过去（`Planned::Merged`），
/// 类型按第一个建它的 sheet 为准，后面的值按那个类型解析。
fn check_target(
    t: &Target,
    analysis: &SheetAnalysis,
    existing: Option<&mt_core::meta::Table>,
    claimed: &mut BTreeMap<String, FieldType>,
) -> Result<CheckedTarget, AppError> {
    let sheet = t.sheet;
    let mut used: BTreeSet<Uuid> = BTreeSet::new();
    let mut columns = Vec::new();
    let mut new_fields: Vec<FieldInput> = Vec::new();
    let mut new_index: Vec<Option<usize>> = Vec::new();
    // 表里已有的字段名：撞上它是真错（该对到那个字段，而不是再建一个同名的）
    let mut names: BTreeSet<String> = BTreeSet::new();
    if let Some(table) = existing {
        names.extend(table.fields.iter().map(|f| f.name.clone()));
    }
    // 这个目标自己新建的字段名（同一目标里两列同名是真错）
    let mut local: BTreeSet<String> = BTreeSet::new();
    let mut primaries: Vec<usize> = Vec::new();
    for m in &t.mapping {
        if m.column >= analysis.columns.len() {
            return Err(mt_core::field::invalid(
                "mapping[].column",
                format!("没有第 {} 列", m.column + 1),
            ));
        }
        match &m.to {
            None => {
                columns.push(Planned::Skip);
                new_index.push(None);
            }
            Some(MappingTo::Field(r)) => {
                let table = existing.ok_or_else(|| {
                    import_invalid("field_unknown", sheet, "新表没有已有字段可对")
                })?;
                let f = table
                    .fields
                    .iter()
                    .find(|f| f.id == r.field_id)
                    .ok_or_else(|| {
                        import_invalid("field_unknown", sheet, "要导入的已有字段不存在")
                    })?;
                if !is_mappable(f.ty) {
                    return Err(import_invalid(
                        "field_readonly",
                        sheet,
                        format!("字段「{}」是只读的，不能导入", f.name),
                    ));
                }
                if !used.insert(f.id) {
                    return Err(import_invalid(
                        "field_twice",
                        sheet,
                        format!("字段「{}」对了两列", f.name),
                    ));
                }
                columns.push(Planned::Existing(f.id));
                new_index.push(None);
            }
            Some(MappingTo::New(n)) => {
                let spec = &n.new_field;
                if !is_importable(spec.ty) {
                    return Err(import_invalid(
                        "field_readonly",
                        sheet,
                        format!("{} 类型的字段不能导入", spec.ty.as_str()),
                    ));
                }
                let name = spec.name.trim().to_string();
                if name.is_empty() {
                    return Err(mt_core::field::invalid("newField.name", "新字段要有名字"));
                }
                // 表里已经有这个字段：该对到它，不该再建一个同名的
                if names.contains(&name) {
                    return Err(import_invalid(
                        "field_twice",
                        sheet,
                        format!("字段「{name}」重复"),
                    ));
                }
                // 同一个目标里两列同名：真错
                if local.contains(&name) {
                    return Err(import_invalid(
                        "field_twice",
                        sheet,
                        format!("字段「{name}」重复"),
                    ));
                }
                if spec.is_primary {
                    if existing.is_some() {
                        return Err(import_invalid(
                            "unexpected_primary",
                            sheet,
                            format!("追加到已有表时不能把「{name}」设成主字段"),
                        ));
                    }
                    if spec.ty != FieldType::SingleLineText {
                        return Err(import_invalid(
                            "primary_not_text",
                            sheet,
                            format!("主字段「{name}」只能是单行文本"),
                        ));
                    }
                }
                // 同一张表上前面的 sheet 已经建了同名字段：同名就是同一个字段，这一列合并过去。
                // 多个 sheet 导进同一张表意味着数据同类，同名列一律复用，不再另建一列。
                if claimed.contains_key(&name) {
                    columns.push(Planned::Merged { name });
                    new_index.push(None);
                    continue;
                }
                local.insert(name.clone());
                claimed.insert(name.clone(), spec.ty);
                if spec.is_primary {
                    primaries.push(new_fields.len());
                }
                new_index.push(Some(new_fields.len()));
                new_fields.push(FieldInput {
                    name: Some(name),
                    ty: Some(spec.ty),
                    options: spec.options.clone(),
                    is_required: Some(spec.is_required),
                    is_unique: None,
                    default_value: Maybe::Skip,
                    description: Maybe::Skip,
                });
                columns.push(Planned::New);
            }
        }
    }
    if let Some(table) = existing {
        for field in table.fields.iter().filter(|f| used.contains(&f.id)) {
            if let FieldOptions::Link {
                filter: Some(raw), ..
            } = &field.options
            {
                let rule: LinkFilter = serde_json::from_value(raw.clone())
                    .map_err(|_| import_invalid("link", sheet, "关联筛选配置无效"))?;
                if !used.contains(&rule.source_field_id) {
                    return Err(import_invalid(
                        "link_parent",
                        sheet,
                        format!("导入「{}」时也要映射它的上级关联字段", field.name),
                    ));
                }
            }
        }
    }
    if existing.is_none() {
        if primaries.is_empty() {
            return Err(import_invalid(
                "no_primary",
                sheet,
                "新表要有一列设成主字段（isPrimary）",
            ));
        }
        if primaries.len() > 1 {
            return Err(import_invalid(
                "two_primary",
                sheet,
                "新表只能有一列是主字段",
            ));
        }
        // 主字段排在最前（建表时第一个建）
        let p = primaries[0];
        if p != 0 {
            new_fields.swap(0, p);
            for (ci, c) in columns.iter().enumerate() {
                if matches!(c, Planned::New) {
                    let i = new_index[ci].unwrap_or(0);
                    new_index[ci] = Some(if i == p {
                        0
                    } else if i == 0 {
                        p
                    } else {
                        i
                    });
                }
            }
        }
    }
    Ok(CheckedTarget {
        existing_table_id: existing.map(|t| t.id),
        new_name: existing
            .is_none()
            .then(|| t.new_table.as_ref().map(|n| n.name.trim().to_string()))
            .flatten(),
        columns,
        new_fields,
        new_index,
    })
}

/// 建新表：主字段 + 其余新字段按 mapping 顺序。
async fn create_table(
    pools: &Pools,
    base_id: Uuid,
    user: Uuid,
    ct: &CheckedTarget,
) -> Result<mt_core::meta::Table, AppError> {
    let mut fields = ct.new_fields.clone();
    let primary = fields.remove(0);
    let table = crate::tables::create(
        &pools.meta,
        &pools.ddl,
        base_id,
        user,
        CreateTable {
            name: ct
                .new_name
                .clone()
                .unwrap_or_else(|| primary.name().to_string()),
            description: None,
            primary_field_name: Some(primary.name().to_string()),
            primary_field_type: FieldType::SingleLineText,
            fields,
        },
    )
    .await?;
    Ok(table)
}

pub fn source_expired(row: &jobs::Row) -> bool {
    row.file_deleted_at.is_some() || row.expires_at.is_some_and(|expiry| expiry <= Utc::now())
}

/// 整本 XLSX 解压和文本解码不占用异步调度线程，单核实例也能及时续约。
async fn open_file(
    bytes: Bytes,
    name: &str,
    max_rows: i64,
    delimiter: Option<&str>,
) -> Result<Opened, AppError> {
    let name = name.to_owned();
    let delimiter = delimiter.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        open_with_delimiter(&bytes, &name, max_rows, delimiter.as_deref())
    })
    .await
    .map_err(|e| AppError::internal(format!("文件解析任务异常：{e}")))?
}

/// 计划预览、自动化和正式写入都沿用分析时确认的分隔符。
pub async fn open_source(row: &jobs::Row, bytes: Bytes, max_rows: i64) -> Result<Opened, AppError> {
    open_file(
        bytes,
        &row.file_name,
        max_rows,
        row.request["source"]["delimiter"].as_str(),
    )
    .await
}

/// 跑一个导入任务（同步在请求里调，异步由 worker 调）。
/// 失败：删临时文件、任务标 failed；notify_done 时给请求人发通知。
pub async fn run(
    pools: &Pools,
    storage: &dyn Storage,
    id: Uuid,
    default_tz: Tz,
    notify_done: bool,
) -> Result<Job, AppError> {
    let row = jobs::get(&pools.meta, id).await?;
    if row.status == JobStatus::Cancelled.as_str() {
        return finish_cancelled(pools, storage, id, &ImportResult::default(), 0).await;
    }
    if row.status != JobStatus::Running.as_str() {
        return Ok(row.into());
    }
    match jobs::with_heartbeat(&pools.meta, id, run_inner(pools, storage, &row, default_tz)).await {
        Ok(job) => {
            if notify_done && job.status == JobStatus::Done {
                notify_finished(pools, &row, &job).await;
            }
            Ok(job)
        }
        Err(e) => {
            let error = e.message.clone();
            let failed = jobs::try_finish(
                &pools.meta,
                id,
                &Outcome::Failed {
                    error: error.clone(),
                },
            )
            .await?;
            if !failed && jobs::status(&pools.meta, id).await? == Some(JobStatus::Cancelled) {
                return finish_cancelled(pools, storage, id, &ImportResult::default(), 0).await;
            }
            if failed {
                clean_source(pools, storage, id).await;
                if notify_done {
                    notify_failed(pools, &row, &error).await;
                }
            }
            Err(e)
        }
    }
}

async fn clean_source(pools: &Pools, storage: &dyn Storage, id: Uuid) {
    if let Err(e) = delete_file(pools, storage, id).await {
        tracing::warn!(job = %id, error = %e, "导入临时文件删除失败，保留给到期清理");
    }
}

fn result_json(result: &ImportResult) -> Value {
    let mut value = json!(result);
    value["rows"] = json!(result.inserted());
    value
}

async fn finish_cancelled(
    pools: &Pools,
    storage: &dyn Storage,
    id: Uuid,
    result: &ImportResult,
    processed: i64,
) -> Result<Job, AppError> {
    let current = jobs::get_job(&pools.meta, id).await?;
    if current.status != JobStatus::Cancelled {
        return Ok(current);
    }
    clean_source(pools, storage, id).await;
    jobs::finish(
        &pools.meta,
        id,
        &Outcome::Discarded {
            processed,
            result: result_json(result),
            error: format!(
                "导入已取消，已处理 {processed} 行，写入 {} 行",
                result.inserted()
            ),
        },
    )
    .await?;
    jobs::get_job(&pools.meta, id).await
}

struct PendingChunk<'a> {
    index: usize,
    target: &'a PlanTarget,
    links: &'a import_links::LinkImports,
    rows: Vec<PendingRow>,
}

struct PendingRow {
    line: usize,
    patch: Value,
    /// 每个映射列的原始文本（报错时带上）
    raws: Vec<String>,
    /// 转换就失败的：(列名, 原因, 原文)
    err: Option<(String, String, String)>,
}

async fn run_inner(
    pools: &Pools,
    storage: &dyn Storage,
    row: &jobs::Row,
    default_tz: Tz,
) -> Result<Job, AppError> {
    let plan: ImportPlan = serde_json::from_value(row.request["plan"].clone())
        .map_err(|_| AppError::internal("任务行里没有导入计划"))?;
    if let Some(scopes) = &plan.scopes {
        for (id, sc) in scopes {
            sc.check_import()?;
            crate::permissions::verify(&pools.meta, *id, row.requested_by, sc).await?;
        }
    }
    let key = row
        .storage_key
        .clone()
        .ok_or_else(|| not_ready("临时文件已过期，请重新上传"))?;
    let Some(bytes) = storage.get(&key).await? else {
        return Err(not_ready("临时文件已过期，请重新上传"));
    };
    let opened = open_source(row, bytes, i64::MAX).await?;
    let tz = time::parse_tz(Some(&plan.time_zone), default_tz)?;
    let ctx = ConvertCtx {
        time_zone: tz,
        excel_dates: opened.info().format == SourceFormat::Xlsx,
        new_choices: plan.new_choices,
    };
    let actor = Actor {
        workspace_id: DEFAULT_WORKSPACE_ID,
        user_id: row.requested_by,
        kind: ActorKind::User,
    };
    let sync = row.request["sync"] == Value::Bool(true);
    let abort = plan.on_error == OnError::Abort && sync;
    let mut result = ImportResult::default();
    let mut processed: i64 = 0;
    // 提交时已按表及依赖顺序排好，在数据事务前仅解析关联，字段值按写入时的结构转换。
    for group in plan.targets.chunk_by(|a, b| a.table_id == b.table_id) {
        let table_id = group[0].table_id;
        let scope = plan.scopes.as_ref().and_then(|m| m.get(&table_id));
        let schema = crate::tables::load_schema(&pools.meta, table_id).await?;
        let mut tables = group
            .iter()
            .map(|target| TableResult {
                table_id,
                name: target.name.clone(),
                created_fields: target.created_fields,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let mut links = Vec::new();
        for target in group {
            links.push(
                import_links::load(
                    pools,
                    &schema,
                    target.columns.iter().map(|c| c.field_id).collect(),
                    plan.scopes.as_ref(),
                )
                .await?,
            );
        }
        let mut pending = Vec::new();
        for (index, target) in group.iter().enumerate() {
            let mut rows = opened.rows(target.sheet)?.skip(1).peekable();
            loop {
                let mut chunk = Vec::new();
                for r in rows.by_ref().take(IMPORT_CHUNK_ROWS as usize) {
                    let r = r?;
                    let mut patch = serde_json::Map::new();
                    let mut raws = Vec::with_capacity(target.columns.len());
                    for col in &target.columns {
                        let raw = r.cells.get(col.column).and_then(|c| c.as_deref());
                        raws.push(raw.unwrap_or_default().to_string());
                        if links[index].contains_key(&col.field_id)
                            && let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty())
                        {
                            patch.insert(col.field_id.to_string(), Value::String(raw.to_string()));
                        }
                    }
                    chunk.push(PendingRow {
                        line: r.line,
                        patch: Value::Object(patch),
                        raws,
                        err: None,
                    });
                }
                if chunk.is_empty() && (pending.is_empty() || index + 1 < group.len()) {
                    break;
                }
                if !plan.new_linked_records {
                    // 在开启数据事务前批量查询关联，避免从只含一条连接的池中嵌套借连接。
                    import_links::resolve_chunk(pools, target, &links[index], &mut chunk, tz)
                        .await?;
                }
                pending.push(PendingChunk {
                    index,
                    target,
                    links: &links[index],
                    rows: chunk,
                });
                // abort 按表提交，skip 每块提交。两个路径都走同一处取消检查、写入和进度上报。
                if abort && rows.peek().is_some() {
                    continue;
                }
                if abort && index + 1 < group.len() {
                    break;
                }
                if jobs::status(&pools.meta, row.id).await? != Some(JobStatus::Running) {
                    result.tables.extend(tables);
                    return finish_cancelled(pools, storage, row.id, &result, processed).await;
                }
                let end = flush(
                    pools,
                    &actor,
                    scope,
                    abort,
                    &ctx,
                    plan.new_linked_records,
                    &mut pending,
                    &mut tables,
                    &mut result,
                    &mut processed,
                )
                .await?;
                if end == FlushEnd::Aborted {
                    result.aborted = true;
                    break;
                }
                if !sync {
                    jobs::set_progress(
                        &pools.meta,
                        row.id,
                        row.base_id,
                        JobKind::Import,
                        mt_core::export::JobProgress {
                            processed,
                            total: Some(plan.total_rows),
                        },
                    )
                    .await?;
                }
                if jobs::status(&pools.meta, row.id).await? != Some(JobStatus::Running) {
                    result.tables.extend(tables);
                    return finish_cancelled(pools, storage, row.id, &result, processed).await;
                }
                if rows.peek().is_none() {
                    break;
                }
            }
        }
        result.tables.extend(tables);
        if result.aborted {
            break;
        }
    }
    // 取消也可能发生在最后一块的检查和终态更新之间，必须以数据库实际更新为准。
    let done = jobs::try_finish(
        &pools.meta,
        row.id,
        &Outcome::Done {
            result: result_json(&result),
            size: row.size.unwrap_or(0),
        },
    )
    .await?;
    if !done {
        return finish_cancelled(pools, storage, row.id, &result, processed).await;
    }
    jobs::get_job(&pools.meta, row.id).await
}

#[derive(PartialEq, Eq)]
enum FlushEnd {
    Continue,
    Aborted,
}

/// 只锁当前批次可能追加选项的字段，按 ID 排序让并发批次按同一顺序取锁。
async fn lock_options(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    schema: &mut TableSchema,
    pending: &[PendingChunk<'_>],
) -> Result<(), AppError> {
    let mapped: BTreeSet<_> = pending
        .iter()
        .flat_map(|chunk| chunk.target.columns.iter().map(|c| c.field_id))
        .collect();
    let fields: BTreeMap<_, _> = schema
        .fields
        .iter_mut()
        .filter(|f| f.ty.is_select() && mapped.contains(&f.id))
        .map(|f| (f.id, f))
        .collect();
    if fields.is_empty() {
        return Ok(());
    }
    let rows: Vec<(Uuid, sqlx::types::Json<FieldOptions>)> = sqlx::query_as(
        "SELECT id, options FROM mt_meta.field WHERE id = ANY($1) AND deleted_at IS NULL
         ORDER BY id FOR UPDATE",
    )
    .bind(fields.keys().copied().collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    if rows.len() != fields.len() {
        return Err(not_found("导入字段"));
    }
    for ((_, field), (_, options)) in fields.into_iter().zip(rows) {
        field.options = options.0;
    }
    Ok(())
}

/// 写一块：一个事务里逐行校验、落库，最后把新建的选项写回字段定义。
#[allow(clippy::too_many_arguments)]
async fn flush(
    pools: &Pools,
    actor: &Actor,
    scope: Option<&Scope>,
    abort: bool,
    conversion: &ConvertCtx,
    new_linked_records: bool,
    pending: &mut Vec<PendingChunk<'_>>,
    tables: &mut [TableResult],
    result: &mut ImportResult,
    processed: &mut i64,
) -> Result<FlushEnd, AppError> {
    let table_id = pending[0].target.table_id;
    let tz = conversion.time_zone;
    let ctx = crate::capture::WriteCtx::from(*actor).with_bulk_id(mt_core::new_id());
    let ctx = if let Some(sc) = scope {
        crate::permissions::verify(&pools.meta, table_id, actor.user_id, sc).await?;
        ctx.scoped(sc, tz)
    } else {
        ctx
    };
    let mut tx = pools.data.begin().await.map_err(db_error)?;
    crate::capture::set_write_context(&mut tx, &ctx).await?;
    let linked_schemas = if new_linked_records {
        import_links::lock_group(&mut tx, table_id, pending.iter().map(|c| c.links)).await?
    } else {
        BTreeMap::new()
    };
    let schema = &mut crate::tables::lock_write_schema(&mut tx, table_id).await?;
    // 并行操作可能已添加同名选项。锁住映射列后再按最新名称转换，
    // 让已有记录和本批记录共用同一个 ID，不能把起初的选项快照整列写回。
    if conversion.new_choices {
        lock_options(&mut tx, schema, pending).await?;
    }
    let mut dirty = BTreeSet::new();
    let mark = *processed;
    for PendingChunk {
        index,
        target,
        links,
        rows,
    } in pending.drain(..)
    {
        let tr = &mut tables[index];
        let columns: Vec<_> = target
            .columns
            .iter()
            .map(|col| schema.fields.iter().position(|f| f.id == col.field_id))
            .collect();
        for mut pr in rows {
            for ((col, idx), raw) in target.columns.iter().zip(&columns).zip(&pr.raws) {
                if pr.err.is_some() {
                    break;
                }
                let Some(idx) = *idx else {
                    pr.err = Some((col.column_name.clone(), "字段已经删除".into(), raw.clone()));
                    break;
                };
                let field = &mut schema.fields[idx];
                if field.ty.is_link() {
                    continue;
                }
                match convert(field, Some(raw), conversion) {
                    Ok(c) => {
                        if let Some(value) = c.value {
                            pr.patch[field.id.to_string()] = value;
                        }
                        if !c.new_choices.is_empty() {
                            tr.created_choices += c.new_choices.len() as i64;
                            apply_new_choices(field, c.new_choices);
                            dirty.insert(idx);
                        }
                    }
                    Err(reason) => {
                        pr.err = Some((col.column_name.clone(), reason, raw.clone()));
                        break;
                    }
                }
            }
            *processed += 1;
            let fail = |column: String, reason: String, raw: String| RowError {
                sheet: target.sheet,
                row: pr.line,
                column,
                reason,
                raw,
            };
            if let Some((column, reason, raw)) = pr.err {
                tr.skipped += 1;
                result.push_error(fail(column, reason, raw));
                if abort {
                    tx.rollback().await.ok();
                    rewind(tables, processed, mark);
                    return Ok(FlushEnd::Aborted);
                }
                continue;
            }
            // 每行使用保存点，失败时连同新增的关联记录和反向关联一起回滚。
            let mut row_tx = tx.begin().await.map_err(db_error)?;
            let written: Result<i64, (String, String, String)> = async {
                let created = if new_linked_records {
                    import_links::resolve_creating(
                        &mut row_tx,
                        links,
                        &linked_schemas,
                        &mut pr.patch,
                        BTreeMap::new(),
                        None,
                        &ctx,
                        tz,
                    )
                    .await
                    .map_err(|(id, reason)| {
                        let column = target.columns.iter().find(|c| c.field_id == id);
                        let raw = column
                            .and_then(|c| {
                                target.columns.iter().position(|x| x.field_id == c.field_id)
                            })
                            .and_then(|i| pr.raws.get(i))
                            .cloned()
                            .unwrap_or_default();
                        (
                            column.map(|c| c.column_name.clone()).unwrap_or_default(),
                            reason,
                            raw,
                        )
                    })?
                } else {
                    0
                };
                let keyed = normalize_write(schema, &pr.patch, None).map_err(|e| {
                    let (c, raw) = locate(target, schema, &e, &pr.raws);
                    (c, e.message, raw)
                })?;
                crate::records::insert_tx(&mut row_tx, schema, &ctx, keyed)
                    .await
                    .map_err(|e| {
                        let (c, raw) = locate(target, schema, &e, &pr.raws);
                        (c, e.message, raw)
                    })?;
                Ok(created)
            }
            .await;
            match written {
                Ok(created) => {
                    row_tx.commit().await.map_err(db_error)?;
                    tr.inserted += 1;
                    tr.created_linked_records += created;
                }
                Err((c, reason, raw)) => {
                    row_tx.rollback().await.map_err(db_error)?;
                    tr.skipped += 1;
                    result.push_error(fail(c, reason, raw));
                    if abort {
                        tx.rollback().await.ok();
                        rewind(tables, processed, mark);
                        return Ok(FlushEnd::Aborted);
                    }
                }
            }
        }
    }
    for &idx in &dirty {
        let f = &schema.fields[idx];
        sqlx::query(
            "UPDATE mt_meta.field SET options = $2::jsonb, updated_at = now() WHERE id = $1",
        )
        .bind(f.id)
        .bind(sqlx::types::Json(&f.options))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    // 导入块里碰过前置字段的表：提交前对最终边集检环，成环整块回滚（错误点名环上的记录）。
    crate::links::check_dirty_tx(&mut tx, crate::records::access_of(&ctx)).await?;
    tx.commit().await.map_err(db_error)?;
    for idx in dirty {
        crate::live::meta_changed(
            &pools.meta,
            Entity::Field,
            "update",
            schema.fields[idx].id,
            Some(actor.user_id),
            ActorKind::User,
        )
        .await;
    }
    Ok(FlushEnd::Continue)
}

/// 同表所有 sheet 随事务一起回滚，表和字段是确认映射时另行创建的。
fn rewind(tables: &mut [TableResult], processed: &mut i64, mark: i64) {
    for tr in tables {
        tr.rolled_back = tr.inserted;
        tr.inserted = 0;
        tr.skipped = 0;
        tr.created_choices = 0;
        tr.created_linked_records = 0;
    }
    *processed = mark;
}

/// 校验错误指向哪个字段：details.field 形如 data.<字段 id>；找到它对应的列和原始文本。
fn locate(
    target: &PlanTarget,
    schema: &TableSchema,
    e: &AppError,
    raws: &[String],
) -> (String, String) {
    let fid = e
        .details
        .as_ref()
        .and_then(|d| d.get("field"))
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("data."))
        .and_then(|s| Uuid::parse_str(s).ok());
    if let Some((ci, col)) = target.columns.iter().enumerate().find(|(_, c)| {
        Some(c.field_id) == fid
            || fid.is_some_and(|id| {
                schema
                    .get(c.field_id)
                    .and_then(|f| f.link_options())
                    .and_then(|(_, _, reverse)| reverse)
                    == Some(id)
            })
    }) {
        return (
            col.column_name.clone(),
            raws.get(ci).cloned().unwrap_or_default(),
        );
    }
    (
        target
            .columns
            .first()
            .map(|c| c.column_name.clone())
            .unwrap_or_default(),
        raws.first().cloned().unwrap_or_default(),
    )
}

async fn notify_finished(pools: &Pools, row: &jobs::Row, job: &Job) {
    let body = job
        .detail
        .get("result")
        .and_then(|r| serde_json::from_value::<ImportResult>(r.clone()).ok())
        .map(|r| r.summary());
    let n = crate::notifications::NewNotification {
        user_id: row.requested_by,
        base_id: row.base_id.unwrap_or_default(),
        automation_id: None,
        run_id: None,
        title: format!("导入完成：{}", row.file_name),
        body,
        table_id: None,
        record_id: None,
        kind: mt_core::notification::NotificationKind::ImportFinished,
        actor_id: None,
        comment_id: None,
    };
    if let Err(e) = crate::notifications::insert_many(&pools.meta, &[n]).await {
        tracing::warn!(error = %e, "导入完成的通知没发出去");
    }
}

async fn notify_failed(pools: &Pools, row: &jobs::Row, error: &str) {
    let n = crate::notifications::NewNotification {
        user_id: row.requested_by,
        base_id: row.base_id.unwrap_or_default(),
        automation_id: None,
        run_id: None,
        title: format!("导入失败：{}", row.file_name),
        body: Some(error.to_string()),
        table_id: None,
        record_id: None,
        kind: mt_core::notification::NotificationKind::ImportFinished,
        actor_id: None,
        comment_id: None,
    };
    if let Err(e) = crate::notifications::insert_many(&pools.meta, &[n]).await {
        tracing::warn!(error = %e, "导入失败的通知没发出去");
    }
}

async fn reserve_source_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    base: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    let available: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.job WHERE id=$1 AND base_id=$2 AND requested_by=$3
         AND kind='import' AND status='analyzed' AND file_deleted_at IS NULL
         AND (expires_at IS NULL OR expires_at > now()) FOR UPDATE SKIP LOCKED",
    )
    .bind(id)
    .bind(base)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    available
        .map(|_| ())
        .ok_or_else(|| not_ready("上传已被提交、取消或过期，请重新上传"))
}

/// 文件触发器和处理方案在保存快照的事务内消费上传。写入失败可重试，成功后才清理源文件。
pub(crate) async fn consume_source_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    base: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    reserve_source_tx(tx, id, base, user).await?;
    jobs::discard_analyzed_tx(tx, id)
        .await?
        .ok_or_else(|| not_ready("上传文件已过期"))?;
    Ok(())
}

/// DELETE /imports/{id} 对还没提交的任务：删文件、删行。
pub async fn discard(pools: &Pools, storage: &dyn Storage, id: Uuid) -> Result<(), AppError> {
    let mut tx = pools.meta.begin().await.map_err(db_error)?;
    if jobs::discard_analyzed_tx(&mut tx, id).await?.is_none() {
        return Ok(());
    }
    tx.commit().await.map_err(db_error)?;
    cleanup_discarded(pools, storage, id).await
}

pub async fn cleanup_discarded(
    pools: &Pools,
    storage: &dyn Storage,
    id: Uuid,
) -> Result<(), AppError> {
    if jobs::get(&pools.meta, id).await?.status != "discarded" {
        return Err(not_ready("上传还未消费"));
    }
    delete_file(pools, storage, id).await?;
    jobs::delete(&pools.meta, id).await?;
    Ok(())
}

/// DELETE /imports/{id} 对已经结束的任务：删临时文件，行留着。
pub async fn delete_file(pools: &Pools, storage: &dyn Storage, id: Uuid) -> Result<(), AppError> {
    let row = jobs::get(&pools.meta, id).await?;
    if let Some(k) = &row.storage_key {
        storage.delete(k).await?;
    }
    jobs::set_file_deleted(&pools.meta, id).await?;
    Ok(())
}

/// 只跟随本行会写入的关联及其上级。未更新的上级取匹配记录的现值，不能按文件名称新增。
pub(crate) struct PlanLinks<'a> {
    schema: &'a TableSchema,
    options: BTreeMap<Uuid, &'a FieldOptions>,
    parents: BTreeMap<Uuid, Vec<Uuid>>,
}

enum PlanDb<'a> {
    Preview(&'a sqlx::PgPool),
    Write(&'a mut sqlx::PgConnection),
}

impl<'a> PlanLinks<'a> {
    pub(crate) fn new(
        schema: &'a TableSchema,
        patch: &Value,
        before: Option<&Value>,
    ) -> Result<Self, AppError> {
        let mut options = BTreeMap::new();
        let mut parents = BTreeMap::new();
        for key in patch.as_object().into_iter().flat_map(|m| m.keys()) {
            let mut field = schema.get_str(key);
            while let Some(f) = field {
                let FieldOptions::Link { filter, .. } = &f.options else {
                    break;
                };
                if options.insert(f.id, &f.options).is_some() {
                    break;
                }
                if patch.get(f.id.to_string()).is_none()
                    && let Some(row) = before
                {
                    parents.insert(f.id, import_links::ids(row.get(f.id.to_string())));
                }
                let Some(filter) = filter else { break };
                let rule: LinkFilter = serde_json::from_value(filter.clone())
                    .map_err(|_| AppError::internal("关联筛选配置无效"))?;
                field = schema.get(rule.source_field_id);
            }
        }
        Ok(Self {
            schema,
            options,
            parents,
        })
    }

    // 只核对拟新增记录实际要回填的路径。多个名称或下级共用一个上级时只查一次。
    async fn signature(
        &self,
        db: PlanDb<'_>,
        links: &import_links::LinkImports,
        locked: &BTreeMap<Uuid, TableSchema>,
        planned: &[PlannedLink],
        data: &Value,
        tz: Tz,
    ) -> Result<Option<String>, AppError> {
        use sha2::{Digest, Sha256};

        if self.options.is_empty() {
            return Ok(None);
        }
        let mut targets = BTreeMap::new();
        let mut inherited = BTreeMap::new();
        for id in planned.iter().map(|p| p.field_id).collect::<BTreeSet<_>>() {
            let link = links.get(&id).ok_or_else(|| not_found("关联字段"))?;
            let target = locked.get(&link.target.table_id).unwrap_or(&link.target);
            let path = import_links::creation_path(id, links, target)
                .map_err(|e| AppError::new(ErrorCode::ValidationFailed, e))?;
            for (_, field) in &path {
                targets.insert(field.id, &field.options);
            }
            for pair in path.windows(2) {
                if let Some(ids) = self.parents.get(&pair[0].0) {
                    inherited.insert(pair[0].0, (ids, pair[1].0));
                }
            }
        }
        if !inherited.is_empty() {
            let mut pooled;
            let conn = match db {
                PlanDb::Write(conn) => conn,
                PlanDb::Preview(pool) => {
                    pooled = pool.acquire().await.map_err(db_error)?;
                    &mut *pooled
                }
            };
            for (id, (ids, parent)) in inherited {
                let parents = self
                    .parents
                    .get(&parent)
                    .cloned()
                    .unwrap_or_else(|| import_links::ids(data.get(parent.to_string())));
                import_links::check_inherited(conn, &links[&id], ids, &parents, tz).await?;
            }
        }
        // 摘要不含字段名和顺序，也不把整份配置存进每一行。
        let bytes = json!([self.options, self.parents, targets]).to_string();
        Ok(Some(crate::audit::hex(&Sha256::digest(bytes.as_bytes()))))
    }

    /// 在写入事务中重新按名称和上级匹配，仅允许新增预览列出的缺失记录。
    pub(crate) async fn apply(
        self,
        pools: &Pools,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        input: PlanLinkApply<'_>,
        data: &mut Value,
        ctx: &crate::capture::WriteCtx,
        tz: Tz,
    ) -> Result<(), AppError> {
        let schema = self.schema;
        let mut raw = json!({});
        for mapping in &input.plan.mappings {
            let id = mapping.field_id;
            if data.get(id.to_string()).is_some() && schema.get(id).is_some_and(|f| f.ty.is_link())
            {
                let name = input
                    .cells
                    .get(&mapping.source)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::new(ErrorCode::WriteConflict, "缺少关联名称，请重新核对")
                    })?;
                raw[id.to_string()] = json!(name);
            }
        }
        let fields = self.options.keys().copied().collect();
        let links = import_links::load(pools, schema, fields, Some(input.scopes)).await?;
        let linked_schemas = if input.plan.create_linked_records && !input.planned.is_empty() {
            import_links::lock_group(tx, schema.table_id, [&links]).await?
        } else {
            BTreeMap::new()
        };
        let signature = self
            .signature(
                PlanDb::Write(tx),
                &links,
                &linked_schemas,
                input.planned,
                data,
                tz,
            )
            .await?;
        if input.signature != signature.as_deref() {
            return Err(AppError::new(
                ErrorCode::WriteConflict,
                "关联配置或上级关联已变化，请重新核对",
            ));
        }
        import_links::resolve_creating(
            tx,
            &links,
            &linked_schemas,
            &mut raw,
            self.parents,
            Some((data, input.planned)),
            ctx,
            tz,
        )
        .await
        .map_err(|(_, reason)| AppError::new(ErrorCode::ValidationFailed, reason))?;
        if let Value::Object(values) = raw {
            for (key, value) in values {
                data[key] = value;
            }
        }
        Ok(())
    }
}

/// 匹配键不含关联字段。已匹配的更新行只按名称解析实际要写入的关联。
pub async fn preview_plan_links(
    pools: &Pools,
    schema: &TableSchema,
    plan: &PlanConfig,
    patch: &mut Value,
    before: Option<&Value>,
    scopes: &BTreeMap<Uuid, Scope>,
    tz: Tz,
) -> Result<(Vec<PlannedLink>, Option<String>), AppError> {
    if before.is_some()
        && let Some(data) = patch.as_object_mut()
    {
        data.retain(|key, _| {
            !schema
                .get_str(key)
                .is_some_and(|f| f.ty.is_link() && !plan.update_fields.contains(&f.id))
        });
    }
    let context = PlanLinks::new(schema, patch, before)?;
    if context.options.is_empty() {
        return Ok((Vec::new(), None));
    }
    let fields = context.options.keys().copied().collect();
    let links = import_links::load(pools, schema, fields, Some(scopes)).await?;
    let planned = import_links::preview(
        pools,
        &links,
        patch,
        context.parents.clone(),
        plan.create_linked_records,
        tz,
    )
    .await?;
    let signature = context
        .signature(
            PlanDb::Preview(&pools.data),
            &links,
            &BTreeMap::new(),
            &planned,
            patch,
            tz,
        )
        .await?;
    Ok((planned, signature))
}

pub struct PlanLinkApply<'a> {
    pub plan: &'a PlanConfig,
    pub cells: &'a Cells,
    pub planned: &'a [PlannedLink],
    pub scopes: &'a BTreeMap<Uuid, Scope>,
    pub signature: Option<&'a str>,
}
