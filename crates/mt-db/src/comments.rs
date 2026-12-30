//! 评论、关注记录，以及由它们产生的系统通知（合同 docs/API-M4.md §5、§6）。全部用运行时查询（原因见 dashboards.rs）。
//!
//! - 评论挂在记录上，可以指向某个单元格（field_id）；根评论是一条「讨论」，下面一层回复。软删除。
//! - 关注的人在这条记录被别人改了 / 删了时收到通知：由变更缓冲的 drain 顺带算出（[notify_watchers_tx]），
//!   所以自动化、公开表单改的也算；10 分钟内同一人同一条记录合并成一条。
//! - @提及、公开表单的新提交由各自的接口同步写。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::history::{ActorKind, ActorRef, Cursor};
use mt_core::new_id;
use mt_core::notification::NotificationKind;
use mt_core::query::{Param, QueryCtx, SelectSql, compile_filter};
use mt_core::record::{Record, TableSchema};
use mt_core::role::Role;
use mt_core::scope::Scope;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{db_error, not_found};
use crate::notifications::{NewNotification, insert_many};

/// 可以回应的 12 个表情（合同 §5）
pub const EMOJIS: [&str; 12] = [
    "👍", "👎", "😄", "❤️", "🎉", "😮", "😢", "🤔", "✅", "👀", "🙏", "➕",
];
/// 正文最多多少字符
pub const MAX_BODY: usize = 10_000;
/// 记录标题截到多长
const TITLE_MAX: usize = 40;
/// 「被改了」的通知正文最多列几个字段
const CHANGE_LINES: usize = 3;

// ───────────── 形状 ─────────────

/// 一条评论（合同 §5 的 JSON）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: Uuid,
    pub table_id: Uuid,
    pub record_id: Uuid,
    /// 单元格评论才有
    pub field_id: Option<Uuid>,
    /// 根评论为 None
    pub parent_id: Option<Uuid>,
    /// 软删除后是空串
    pub body: String,
    /// 作者的**当前**名字
    pub author: ActorRef,
    pub mention_user_ids: Vec<Uuid>,
    /// 表情 → 给了的人（旧的在前）
    pub reactions: BTreeMap<String, Vec<Uuid>>,
    #[serde(with = "mt_core::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "mt_core::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
    /// 只有根评论有；删除后保持不变
    #[serde(serialize_with = "mt_core::time::ts_opt::serialize")]
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<Uuid>,
    pub reply_count: i64,
    pub deleted: bool,
}

/// 一条讨论：根评论 + 回复（旧的在前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub root: Comment,
    pub replies: Vec<Comment>,
}

/// 新建评论的请求体。
#[derive(Debug, Clone, Default)]
pub struct NewComment {
    pub record_id: Uuid,
    pub field_id: Option<Uuid>,
    pub parent_id: Option<Uuid>,
    pub body: String,
    pub mention_user_ids: Vec<Uuid>,
}

/// 新评论写完之后要通知谁（都不含作者本人）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notice {
    /// 被 @ 的人
    pub mentions: Vec<Uuid>,
    /// 讨论被回复：根评论的作者、被回复的那条的作者
    pub replies: Vec<Uuid>,
}

/// 表上还没解决的讨论的角标：哪条记录的哪个单元格有几条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub record_id: Uuid,
    pub field_id: Option<Uuid>,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStatus {
    pub watching: bool,
    pub watchers: Vec<Watcher>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Watcher {
    pub user_id: Uuid,
    pub name: String,
}

/// 变更缓冲里一条「值得告诉关注的人」的改动（history::drain_once 组装）。
#[derive(Debug, Clone)]
pub struct ChangeNotice {
    pub table_id: Uuid,
    pub record_id: Uuid,
    pub actor_id: Option<Uuid>,
    pub actor_kind: ActorKind,
    /// 记录标题（主字段截到 40 字）
    pub title: String,
    pub deleted: bool,
    /// 变化的字段：(字段名, 之前, 之后) 的文本
    pub changes: Vec<(String, String, String)>,
}

// ───────────── 文本 ─────────────

/// 值的短文本：通知里「金额：300 → 500」用的。空 → (空)，数组用顿号连，对象给紧凑 JSON。
pub fn plain_text(v: &Value) -> String {
    let s = match v {
        Value::Null => "(空)".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "是" } else { "否" }.to_string(),
        Value::Array(a) => a.iter().map(plain_text).collect::<Vec<_>>().join("、"),
        Value::Object(_) => v.to_string(),
    };
    truncate(&s, TITLE_MAX)
}

/// 按字符截断（不切坏汉字 / 表情）。
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// 记录标题：主字段的值截到 40 字，空则是「无标题记录」。
pub fn record_title(schema: &TableSchema, record: &Record) -> String {
    schema
        .primary()
        .and_then(|f| record.data.get(f.id.to_string()))
        .map(plain_text)
        .filter(|s| !s.is_empty() && s != "(空)")
        .unwrap_or_else(|| "无标题记录".to_string())
}

fn check_body(body: &str) -> Result<String, AppError> {
    let n = body.chars().count();
    if n == 0 || n > MAX_BODY {
        return Err(invalid("body", format!("正文要 1–{MAX_BODY} 字符")));
    }
    Ok(body.to_string())
}

// ───────────── 读 ─────────────

const COLS: &str = "c.id, c.table_id, c.record_id, c.field_id, c.parent_id, c.author_id, u.name AS author_name, \
     c.body, c.mention_user_ids, c.resolved_at, c.resolved_by, c.deleted_at, c.created_at, c.updated_at";
const FROM: &str = "mt_meta.record_comment c LEFT JOIN mt_meta.app_user u ON u.id = c.author_id";
// 记录和字段软删时保留评论，以便恢复。筛选根讨论和计算角标共用同一存活条件。
const LIVE_TARGET: &str = "JOIN mt_data.record r
    ON r.id = c.record_id AND r.table_id = c.table_id AND r.deleted_at IS NULL
    AND (c.field_id IS NULL OR EXISTS (
        SELECT 1 FROM mt_meta.field f
        WHERE f.id = c.field_id AND f.table_id = c.table_id AND f.deleted_at IS NULL
    ))";

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    table_id: Uuid,
    record_id: Uuid,
    field_id: Option<Uuid>,
    parent_id: Option<Uuid>,
    author_id: Uuid,
    author_name: Option<String>,
    body: String,
    mention_user_ids: Vec<Uuid>,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by: Option<Uuid>,
    deleted_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

struct Raw {
    row: Row,
    reactions: BTreeMap<String, Vec<Uuid>>,
    reply_count: i64,
}

impl From<Raw> for Comment {
    fn from(r: Raw) -> Self {
        let deleted = r.row.deleted_at.is_some();
        Comment {
            id: r.row.id,
            table_id: r.row.table_id,
            record_id: r.row.record_id,
            field_id: r.row.field_id,
            parent_id: r.row.parent_id,
            body: if deleted { String::new() } else { r.row.body },
            author: ActorRef {
                id: Some(r.row.author_id),
                kind: ActorKind::User,
                name: r.row.author_name,
            },
            mention_user_ids: r.row.mention_user_ids,
            reactions: r.reactions,
            created_at: r.row.created_at,
            updated_at: r.row.updated_at,
            resolved_at: r.row.resolved_at,
            resolved_by: r.row.resolved_by,
            reply_count: r.reply_count,
            deleted,
        }
    }
}

async fn load_reactions(
    exe: &PgPool,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, BTreeMap<String, Vec<Uuid>>>, AppError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT comment_id, emoji, user_id FROM mt_meta.comment_reaction \
         WHERE comment_id = ANY($1) ORDER BY created_at",
    )
    .bind(ids)
    .fetch_all(exe)
    .await
    .map_err(db_error)?;
    let mut map: HashMap<Uuid, BTreeMap<String, Vec<Uuid>>> = HashMap::new();
    for (id, emoji, user) in rows {
        map.entry(id)
            .or_default()
            .entry(emoji)
            .or_default()
            .push(user);
    }
    Ok(map)
}

/// 一批评论 → 对外的形状（带表情回应）。
async fn decorate(exe: &PgPool, rows: Vec<Row>) -> Result<Vec<Comment>, AppError> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let reactions = load_reactions(exe, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let id = row.id;
            Raw {
                row,
                reactions: reactions.get(&id).cloned().unwrap_or_default(),
                reply_count: 0,
            }
            .into()
        })
        .collect())
}

/// 把一批评论（含根与回复，任意顺序）按讨论组装；回复数在此算出。
fn assemble(comments: Vec<Comment>) -> Vec<Thread> {
    let mut by_id: HashMap<Uuid, Comment> = HashMap::new();
    let mut children: HashMap<Uuid, Vec<Comment>> = HashMap::new();
    for c in comments {
        match c.parent_id {
            Some(p) => children.entry(p).or_default().push(c),
            None if !c.deleted => {
                by_id.insert(c.id, c);
            }
            None => {}
        }
    }
    let mut roots: Vec<Comment> = by_id.into_values().collect();
    roots.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    roots
        .into_iter()
        .map(|mut root| {
            let mut replies = children.remove(&root.id).unwrap_or_default();
            replies.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
            root.reply_count = replies.len() as i64;
            Thread { root, replies }
        })
        .collect()
}

/// 这条记录的全部讨论，旧的在前。
pub async fn list_threads(meta: &PgPool, record_id: Uuid) -> Result<Vec<Thread>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM {FROM} {LIVE_TARGET} WHERE c.record_id = $1 ORDER BY c.created_at, c.id"
    );
    let rows: Vec<Row> = sqlx::query_as(&sql)
        .bind(record_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    Ok(assemble(decorate(meta, rows).await?))
}

/// 这张表的讨论，新的在前。`open_only` = 只看还没解决的。
pub async fn table_threads(
    meta: &PgPool,
    schema: &TableSchema,
    scope: &Scope,
    tz: chrono_tz::Tz,
    open_only: bool,
    limit: u64,
    cursor: Option<Cursor>,
) -> Result<(Vec<Thread>, Option<Cursor>), AppError> {
    if scope.no_rows {
        return Ok((Vec::new(), None));
    }
    // 先决定有哪些可见的根评论，再分页；不能让不可见的行或列消耗页内名额。
    let mut q = SelectSql::default();
    let table = q.bind(Param::Text(schema.table_id.to_string()));
    let mut sql = format!(
        "SELECT {COLS} FROM {FROM} {LIVE_TARGET} WHERE c.table_id = {table}::uuid \
         AND c.parent_id IS NULL AND c.deleted_at IS NULL"
    );
    if open_only {
        sql.push_str(" AND c.resolved_at IS NULL");
    }
    if let Some(cursor) = cursor {
        let at = q.bind(Param::Text(cursor.at.to_rfc3339()));
        let id = q.bind(Param::Text(cursor.id.to_string()));
        sql.push_str(&format!(
            " AND (c.created_at, c.id) < ({at}::timestamptz, {id}::uuid)"
        ));
    }
    if !scope.hidden.is_empty() {
        let hidden = q.bind(Param::TextArr(
            scope.hidden.iter().map(ToString::to_string).collect(),
        ));
        sql.push_str(&format!(
            " AND (c.field_id IS NULL OR c.field_id::text <> ALL({hidden}))"
        ));
    }
    if let Some(filter) = &scope.row_filter {
        let ctx = QueryCtx {
            now: mt_core::time::now_ms(),
            tz,
        };
        sql.push_str(" AND ");
        compile_filter(schema, filter, &ctx, &mut q, &mut sql)?;
    }
    sql.push_str(&format!(
        " ORDER BY c.created_at DESC, c.id DESC LIMIT ${}",
        q.params.len() + 1
    ));
    let mut query = sqlx::query_as::<_, Row>(&sql);
    for p in &q.params {
        query = crate::records::bind_scalar(query, p);
    }
    let rows = query
        .bind(limit as i64 + 1)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    let mut roots = decorate(meta, rows).await?;
    let next = if roots.len() as i64 > limit as i64 {
        roots.pop();
        roots.last().map(|c| Cursor {
            at: c.created_at,
            id: c.id,
        })
    } else {
        None
    };
    // 回复一次取齐
    let root_ids: Vec<Uuid> = roots.iter().map(|c| c.id).collect();
    let replies: Vec<Row> = if root_ids.is_empty() {
        Vec::new()
    } else {
        let sql = format!(
            "SELECT {COLS} FROM {FROM} WHERE c.parent_id = ANY($1) \
             ORDER BY c.created_at, c.id"
        );
        sqlx::query_as(&sql)
            .bind(&root_ids)
            .fetch_all(meta)
            .await
            .map_err(db_error)?
    };
    let mut all = roots;
    all.extend(decorate(meta, replies).await?);
    // 组装会按时间排：表上要新的在前
    let mut threads = assemble(all);
    threads.sort_by(|a, b| {
        b.root
            .created_at
            .cmp(&a.root.created_at)
            .then(b.root.id.cmp(&a.root.id))
    });
    Ok((threads, next))
}

/// 表上还没解决的讨论的角标。
pub async fn comment_marks(meta: &PgPool, table_id: Uuid) -> Result<Vec<Mark>, AppError> {
    sqlx::query_as(&format!(
        "SELECT c.record_id, c.field_id, count(*) FROM mt_meta.record_comment c {LIVE_TARGET}
         WHERE c.table_id = $1 AND c.parent_id IS NULL AND c.deleted_at IS NULL AND c.resolved_at IS NULL
         GROUP BY c.record_id, c.field_id"
    ))
    .bind(table_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)
}

/// 一条评论在哪张表、哪条记录（算权限范围用）。没有（或表已删）→ None。
pub async fn locate(meta: &PgPool, id: Uuid) -> Result<Option<(Uuid, Uuid)>, AppError> {
    sqlx::query_as(
        "SELECT c.table_id, c.record_id FROM mt_meta.record_comment c \
         JOIN mt_meta.table_def t ON t.id = c.table_id AND t.deleted_at IS NULL WHERE c.id = $1",
    )
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)
}

async fn get_raw(meta: &PgPool, id: Uuid) -> Result<Comment, AppError> {
    let sql = format!("SELECT {COLS} FROM {FROM} WHERE c.id = $1");
    let row: Row = sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("评论"))?;
    Ok(decorate(meta, vec![row]).await?.remove(0))
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<Comment, AppError> {
    get_raw(meta, id).await
}

// ───────────── 写 ─────────────

/// 新评论：校验字段 / 父评论 / 被提及的人，落库；顺便算出要通知谁。
pub async fn create(
    meta: &PgPool,
    schema: &TableSchema,
    author_id: Uuid,
    input: NewComment,
) -> Result<(Comment, Notice), AppError> {
    let body = check_body(&input.body)?;
    let mut field_id = input.field_id;
    let mut mentions: Vec<Uuid> = Vec::new();
    let mut reply_to: Vec<Uuid> = Vec::new();
    match input.parent_id {
        Some(pid) => {
            let parent = get_raw(meta, pid).await?;
            if parent.record_id != input.record_id {
                return Err(invalid("parentId", "只能回复同一条记录下的评论"));
            }
            if parent.parent_id.is_some() {
                return Err(invalid("parentId", "讨论只有一层：请回复第一条"));
            }
            if parent.deleted {
                return Err(invalid("parentId", "这条讨论已作废"));
            }
            // 回复跟着根评论的单元格；被回复的那条的作者要收通知（不含自己）
            field_id = parent.field_id;
            if let Some(author) = parent.author.id.filter(|a| *a != author_id) {
                reply_to.push(author);
            }
        }
        None => {
            if let Some(fid) = field_id
                && schema.get(fid).is_none()
            {
                return Err(invalid("fieldId", "字段不在这张表里"));
            }
        }
    }
    for uid in &input.mention_user_ids {
        if *uid == author_id || mentions.contains(uid) {
            continue;
        }
        if crate::auth::member_role(meta, crate::DEFAULT_WORKSPACE_ID, *uid)
            .await?
            .is_none()
        {
            return Err(invalid("mentionUserIds", "被提及的人要是本空间的成员"));
        }
        mentions.push(*uid);
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO mt_meta.record_comment \
         (id, table_id, record_id, field_id, parent_id, author_id, body, mention_user_ids) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(schema.table_id)
    .bind(input.record_id)
    .bind(field_id)
    .bind(input.parent_id)
    .bind(author_id)
    .bind(&body)
    .bind(&mentions)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok((
        get_raw(meta, id).await?,
        Notice {
            mentions,
            replies: reply_to,
        },
    ))
}

/// 改正文：只有作者本人。
pub async fn patch(
    meta: &PgPool,
    id: Uuid,
    user_id: Uuid,
    body: &str,
) -> Result<Comment, AppError> {
    let body = check_body(body)?;
    let done = sqlx::query(
        "UPDATE mt_meta.record_comment SET body = $3, updated_at = now() \
         WHERE id = $1 AND author_id = $2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(user_id)
    .bind(&body)
    .execute(meta)
    .await
    .map_err(db_error)?;
    match done.rows_affected() {
        0 => Err(forbidden_comment(meta, id).await),
        _ => get_raw(meta, id).await,
    }
}

/// 软删除：作者本人，或 admin 以上。删根评论 = 整个讨论作废（回复保留）。
pub async fn soft_delete(
    meta: &PgPool,
    id: Uuid,
    user_id: Uuid,
    role: Role,
) -> Result<Comment, AppError> {
    let c = get_raw(meta, id).await?;
    if c.author.id != Some(user_id) && role < Role::Admin {
        return Err(AppError::new(ErrorCode::Forbidden, "只能删自己的评论"));
    }
    if c.deleted {
        return Ok(c);
    }
    sqlx::query(
        "UPDATE mt_meta.record_comment SET deleted_at = now(), body = '', updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    get_raw(meta, id).await
}

/// 标记已解决 / 重新打开：只有根评论。
pub async fn set_resolved(
    meta: &PgPool,
    id: Uuid,
    user_id: Uuid,
    on: bool,
) -> Result<Comment, AppError> {
    let c = get_raw(meta, id).await?;
    if c.parent_id.is_some() {
        return Err(invalid("parentId", "只有讨论的第一条能标记解决"));
    }
    sqlx::query(
        "UPDATE mt_meta.record_comment SET resolved_at = CASE WHEN $3 THEN now() ELSE NULL END, \
         resolved_by = CASE WHEN $3 THEN $2 ELSE NULL END WHERE id = $1",
    )
    .bind(id)
    .bind(user_id)
    .bind(on)
    .execute(meta)
    .await
    .map_err(db_error)?;
    get_raw(meta, id).await
}

/// 给表情回应；自己已经给过的再点一次 = 取消。
pub async fn toggle_reaction(
    meta: &PgPool,
    id: Uuid,
    user_id: Uuid,
    emoji: &str,
) -> Result<Comment, AppError> {
    if !EMOJIS.contains(&emoji) {
        return Err(invalid("emoji", "这个表情不能回应"));
    }
    let c = get_raw(meta, id).await?;
    if c.deleted {
        return Err(AppError::new(ErrorCode::Forbidden, "这条评论已作废"));
    }
    let added = sqlx::query(
        "INSERT INTO mt_meta.comment_reaction (comment_id, user_id, emoji) VALUES ($1, $2, $3) \
         ON CONFLICT (comment_id, user_id, emoji) DO NOTHING",
    )
    .bind(id)
    .bind(user_id)
    .bind(emoji)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected()
        > 0;
    if !added {
        sqlx::query(
            "DELETE FROM mt_meta.comment_reaction WHERE comment_id = $1 AND user_id = $2 AND emoji = $3",
        )
        .bind(id)
        .bind(user_id)
        .bind(emoji)
        .execute(meta)
        .await
        .map_err(db_error)?;
    }
    get_raw(meta, id).await
}

async fn forbidden_comment(meta: &PgPool, id: Uuid) -> AppError {
    match locate(meta, id).await {
        Ok(Some(_)) => AppError::new(ErrorCode::Forbidden, "只能改自己的评论"),
        _ => not_found("评论"),
    }
}

// ───────────── 关注 ─────────────

// 旧版曾在成员退出后保留关注，加入时间之前的订阅不能在重新加入时复活。
// 名单与通知共用筛选条件，确保只包含记录所属空间的有效成员。
macro_rules! active_watchers {
    () => {
        " FROM mt_meta.record_watch w
          JOIN mt_meta.table_def t ON t.id=w.table_id
          JOIN mt_meta.base b ON b.id=t.base_id
          JOIN mt_meta.workspace_member m ON m.workspace_id=b.workspace_id AND m.user_id=w.user_id
          JOIN mt_meta.app_user u ON u.id=m.user_id
          WHERE w.record_id=$1 AND w.created_at >= m.created_at
            AND u.deleted_at IS NULL AND u.status='active' "
    };
}

pub async fn watch_status(
    meta: &PgPool,
    record_id: Uuid,
    user_id: Uuid,
) -> Result<WatchStatus, AppError> {
    let watchers: Vec<Watcher> = sqlx::query_as(concat!(
        "SELECT w.user_id, u.name",
        active_watchers!(),
        "ORDER BY u.name, w.user_id"
    ))
    .bind(record_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    let watching = watchers.iter().any(|w| w.user_id == user_id);
    Ok(WatchStatus { watching, watchers })
}

/// 关注（已关注不变）。
pub async fn watch(
    meta: &PgPool,
    record_id: Uuid,
    table_id: Uuid,
    user_id: Uuid,
) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    // 与 remove_member 的成员行锁互斥，避免移出完成后又写入迟到的关注。
    let joined_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT m.created_at FROM mt_meta.table_def t
         JOIN mt_meta.base b ON b.id=t.base_id
         JOIN mt_meta.workspace_member m ON m.workspace_id=b.workspace_id
         JOIN mt_meta.app_user u ON u.id=m.user_id
         WHERE t.id=$1 AND m.user_id=$2 AND u.deleted_at IS NULL AND u.status='active'
         FOR KEY SHARE OF m",
    )
    .bind(table_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "仅空间成员可关注记录"))?;
    sqlx::query(
        "INSERT INTO mt_meta.record_watch AS w (record_id, table_id, user_id, created_at)
         VALUES ($1, $2, $3, greatest(now(), $4))
         ON CONFLICT (record_id, user_id) DO UPDATE SET created_at = EXCLUDED.created_at
         WHERE w.created_at < $4",
    )
    .bind(record_id)
    .bind(table_id)
    .bind(user_id)
    .bind(joined_at)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

/// 取消关注。返回之前是不是关注着。
pub async fn unwatch(meta: &PgPool, record_id: Uuid, user_id: Uuid) -> Result<bool, AppError> {
    let done =
        sqlx::query("DELETE FROM mt_meta.record_watch WHERE record_id = $1 AND user_id = $2")
            .bind(record_id)
            .bind(user_id)
            .execute(meta)
            .await
            .map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}

// ───────────── 通知 ─────────────

/// 这张表在哪个 Base（事务里用）。
async fn base_of_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table_id: Uuid,
) -> Result<Uuid, AppError> {
    sqlx::query_scalar("SELECT base_id FROM mt_meta.table_def WHERE id = $1")
        .bind(table_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("表"))
}

async fn user_name_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
) -> Result<String, AppError> {
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM mt_meta.app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(name.unwrap_or_else(|| "某人".to_string()))
}

/// 谁（或什么）改的：通知标题用；用户还给 actor。
async fn actor_of(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor_id: Option<Uuid>,
    kind: ActorKind,
) -> Result<(String, Option<Uuid>), AppError> {
    Ok(match (kind, actor_id) {
        (ActorKind::User, Some(id)) => (user_name_tx(tx, id).await?, Some(id)),
        (ActorKind::Automation, _) => ("自动化".to_string(), None),
        (ActorKind::PublicForm, _) => ("表单".to_string(), None),
        (ActorKind::Mcp, _) => ("智能体".to_string(), None),
        (ActorKind::System, _) | (ActorKind::User, None) => ("系统".to_string(), None),
    })
}

/// 新评论 / 回复写完之后：被 @ 的人、被回复的人各发一条 mention 通知（不合并）。
/// `record_title` 是记录标题。返回发了几条。
pub async fn notify_mentions(
    meta: &PgPool,
    base_id: Uuid,
    comment: &Comment,
    notice: &Notice,
    record_title: &str,
) -> Result<usize, AppError> {
    let author = comment
        .author
        .name
        .clone()
        .unwrap_or_else(|| "某人".to_string());
    let snippet: String = comment.body.chars().take(140).collect();
    let mut rows: Vec<NewNotification> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for uid in &notice.mentions {
        if seen.insert(*uid) {
            rows.push(NewNotification {
                user_id: *uid,
                base_id,
                automation_id: None,
                run_id: None,
                title: format!("{author} 在「{record_title}」里提到了你"),
                body: Some(snippet.clone()),
                table_id: Some(comment.table_id),
                record_id: Some(comment.record_id),
                kind: NotificationKind::Mention,
                actor_id: comment.author.id,
                comment_id: Some(comment.id),
            });
        }
    }
    for uid in &notice.replies {
        if seen.insert(*uid) {
            rows.push(NewNotification {
                user_id: *uid,
                base_id,
                automation_id: None,
                run_id: None,
                title: format!("{author} 在「{record_title}」里回复了你"),
                body: Some(snippet.clone()),
                table_id: Some(comment.table_id),
                record_id: Some(comment.record_id),
                kind: NotificationKind::Mention,
                actor_id: comment.author.id,
                comment_id: Some(comment.id),
            });
        }
    }
    Ok(insert_many(meta, &rows).await?.len())
}

/// 变更缓冲 drain 到一批改动：关注的人（不含操作者本人）收 record_updated；
/// 10 分钟内同一人同一条记录的合并成一条并顶到最前、重新变成未读。删除的记录顺手清掉关注。
/// 在 drain 的事务里跑；返回要发实时信号的人（提交后调 notifications::notify_users）。
pub(crate) async fn notify_watchers_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    notices: &[ChangeNotice],
) -> Result<Vec<Uuid>, AppError> {
    let mut notified: Vec<Uuid> = Vec::new();
    for n in notices {
        let (who, actor_id) = actor_of(tx, n.actor_id, n.actor_kind).await?;
        let base_id = base_of_tx(tx, n.table_id).await?;
        let watchers: Vec<(Uuid,)> = sqlx::query_as(concat!(
            "SELECT w.user_id",
            active_watchers!(),
            "ORDER BY w.user_id"
        ))
        .bind(n.record_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
        let title = if n.deleted {
            format!("「{}」被 {who} 删了", n.title)
        } else {
            format!("「{}」被 {who} 改了", n.title)
        };
        let body = (!n.deleted && !n.changes.is_empty()).then(|| {
            n.changes
                .iter()
                .take(CHANGE_LINES)
                .map(|(name, before, after)| format!("{name}：{before} → {after}"))
                .collect::<Vec<_>>()
                .join("\n")
        });
        for (user_id,) in watchers {
            if actor_id == Some(user_id) {
                continue;
            }
            // 10 分钟内同一人同一条记录的合并：改最后那条的标题 / 正文，顶到最前、重新变成未读
            let merged = sqlx::query(
                "UPDATE mt_meta.notification SET title = $3, body = $4, record_id = $5, actor_id = $6, \
                 read_at = NULL, created_at = now() \
                 WHERE id = (SELECT id FROM mt_meta.notification \
                             WHERE user_id = $1 AND kind = 'record_updated' AND record_id = $2 \
                               AND created_at > now() - interval '10 minutes' ORDER BY created_at DESC LIMIT 1 \
                             FOR UPDATE)",
            )
            .bind(user_id)
            .bind(n.record_id)
            .bind(&title)
            .bind(&body)
            .bind(n.record_id)
            .bind(actor_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?
            .rows_affected()
                > 0;
            if !merged {
                crate::notifications::insert_many_tx(
                    tx,
                    &[NewNotification {
                        user_id,
                        base_id,
                        automation_id: None,
                        run_id: None,
                        title: title.clone(),
                        body: body.clone(),
                        table_id: Some(n.table_id),
                        record_id: Some(n.record_id),
                        kind: NotificationKind::RecordUpdated,
                        actor_id,
                        comment_id: None,
                    }],
                )
                .await?;
            }
            notified.push(user_id);
        }
        if n.deleted {
            sqlx::query("DELETE FROM mt_meta.record_watch WHERE record_id = $1")
                .bind(n.record_id)
                .execute(&mut **tx)
                .await
                .map_err(db_error)?;
        }
    }
    Ok(notified)
}

/// 公开表单收到新提交：告诉这个表单视图的创建者（没有就是 Base 的创建者），以及表单配置里
/// 点名通知的成员（X2 `notifyMemberIds`；创建者也在名单里时只发一条，名单里已不是成员的不发）。
/// 同一个人、同一张表 10 分钟内的 form_submitted 合并成一条（指向最新那条记录）。返回发了几条。
pub async fn notify_form_submitted(
    meta: &PgPool,
    view_id: Uuid,
    record_id: Uuid,
    extra_members: &[Uuid],
) -> Result<usize, AppError> {
    #[derive(sqlx::FromRow)]
    struct FormHost {
        view_by: Option<Uuid>,
        base_by: Option<Uuid>,
        base_id: Uuid,
        table_id: Uuid,
        view_name: String,
    }
    let host = sqlx::query_as::<_, FormHost>(
        "SELECT d.created_by AS view_by, b.created_by AS base_by, t.base_id, t.id AS table_id, d.name AS view_name \
         FROM mt_meta.view_def d \
         JOIN mt_meta.table_def t ON t.id = d.table_id AND t.deleted_at IS NULL \
         JOIN mt_meta.base b ON b.id = t.base_id AND b.deleted_at IS NULL \
         WHERE d.id = $1",
    )
    .bind(view_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    let Some(FormHost {
        view_by,
        base_by,
        base_id,
        table_id,
        view_name,
    }) = host
    else {
        return Ok(0);
    };
    let mut users: Vec<Uuid> = view_by.or(base_by).into_iter().collect();
    if !extra_members.is_empty() {
        let active: HashSet<Uuid> =
            crate::auth::list_members(meta, crate::bootstrap::DEFAULT_WORKSPACE_ID)
                .await?
                .into_iter()
                .map(|m| m.user_id)
                .collect();
        for m in extra_members {
            if active.contains(m) && !users.contains(m) {
                users.push(*m);
            }
        }
    }
    let title = format!("表单「{view_name}」收到新提交");
    let mut merged_users = Vec::new();
    let mut fresh = Vec::new();
    for user_id in users {
        let merged = sqlx::query(
            "UPDATE mt_meta.notification SET record_id = $3, read_at = NULL, created_at = now() \
             WHERE id = (SELECT id FROM mt_meta.notification \
                         WHERE user_id = $1 AND kind = 'form_submitted' AND table_id = $2 \
                           AND created_at > now() - interval '10 minutes' ORDER BY created_at DESC LIMIT 1)",
        )
        .bind(user_id)
        .bind(table_id)
        .bind(record_id)
        .execute(meta)
        .await
        .map_err(db_error)?
        .rows_affected()
            > 0;
        if merged {
            merged_users.push(user_id);
        } else {
            fresh.push(NewNotification {
                user_id,
                base_id,
                automation_id: None,
                run_id: None,
                title: title.clone(),
                body: None,
                table_id: Some(table_id),
                record_id: Some(record_id),
                kind: NotificationKind::FormSubmitted,
                actor_id: None,
                comment_id: None,
            });
        }
    }
    if !merged_users.is_empty() {
        crate::notifications::notify_users(meta, merged_users.clone()).await;
    }
    Ok(merged_users.len() + insert_many(meta, &fresh).await?.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_text_shapes() {
        assert_eq!(plain_text(&Value::Null), "(空)");
        assert_eq!(plain_text(&json!("聚餐")), "聚餐");
        assert_eq!(plain_text(&json!(300)), "300");
        assert_eq!(plain_text(&json!(12.5)), "12.5");
        assert_eq!(plain_text(&json!(true)), "是");
        assert_eq!(plain_text(&json!(["a", "b"])), "a、b");
        assert_eq!(
            plain_text(&json!("x".repeat(50))).chars().count(),
            TITLE_MAX + 1
        );
    }

    #[test]
    fn truncate_keeps_chars_whole() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("你好世界", 2), "你好…");
    }

    #[test]
    fn body_length_rules() {
        assert!(check_body("").is_err());
        assert!(check_body(&"a".repeat(MAX_BODY + 1)).is_err());
        assert_eq!(check_body(" hi ").unwrap(), " hi ");
    }

    #[test]
    fn assemble_groups_and_counts() {
        let now = Utc::now();
        let c = |id: u32, parent: Option<u32>| Comment {
            id: Uuid::from_u128(id as u128),
            table_id: Uuid::nil(),
            record_id: Uuid::nil(),
            field_id: None,
            parent_id: parent.map(|p| Uuid::from_u128(p as u128)),
            body: String::new(),
            author: ActorRef {
                id: None,
                kind: ActorKind::User,
                name: None,
            },
            mention_user_ids: vec![],
            reactions: BTreeMap::new(),
            created_at: now + chrono::Duration::milliseconds(id as i64),
            updated_at: now,
            resolved_at: None,
            resolved_by: None,
            reply_count: 0,
            deleted: false,
        };
        let t = assemble(vec![c(3, Some(1)), c(1, None), c(2, Some(1))]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].root.id, Uuid::from_u128(1));
        assert_eq!(t[0].root.reply_count, 2);
        assert_eq!(
            t[0].replies.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![Uuid::from_u128(2), Uuid::from_u128(3)]
        );
    }
}
