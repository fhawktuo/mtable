//! 按订阅者本地日期认领。每人独立生成，邮件失败时复用同一份正文。
use crate::{Pools, error::db_error};
use mt_core::{AppError, ErrorCode, role::Role, scope::Scope};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub async fn access(pool: &PgPool, id: Uuid, user: Uuid) -> Result<(Uuid, Scope), AppError> {
    let dash = crate::dashboards::get(pool, id).await?;
    let denied = || AppError::new(ErrorCode::Forbidden, "当前权限不允许访问日报");
    let role = crate::auth::member_role(pool, crate::DEFAULT_WORKSPACE_ID, user)
        .await?
        .filter(|r| *r >= Role::Admin)
        .ok_or_else(denied)?;
    crate::bases::get(pool, dash.base_id).await?;
    let mut scope = Scope {
        user_id: Some(user),
        role: Some(role),
        ..Scope::all()
    };
    for p in crate::permissions::list(pool, dash.base_id, Some(role)).await? {
        let sc = crate::permissions::for_table(pool, user, role, p.table_id).await?;
        sc.check_export()?;
        if !sc.is_all() {
            return Err(denied());
        }
        scope.tables.insert(p.table_id, sc);
    }
    Ok((dash.base_id, scope))
}
#[derive(sqlx::FromRow)]
pub struct Issue {
    pub dashboard_id: Uuid,
    pub user_id: Uuid,
    pub day: chrono::NaiveDate,
    pub zone: String,
    pub widget_ids: Vec<Uuid>,
    pub email: bool,
    pub attach_pdf: bool,
    pub attempts: i32,
    pub content: Option<Value>,
    pub has_pdf: bool,
}
pub async fn claim(pool: &PgPool) -> Result<Option<Issue>, AppError> {
    sqlx::query("DELETE FROM mt_meta.daily_issue WHERE created_at < now()-interval '7 days'")
        .execute(pool)
        .await
        .map_err(db_error)?;
    sqlx::query_as("WITH due AS (
      SELECT s.*, (now() AT TIME ZONE zone)::date AS today FROM mt_meta.daily_report s
      JOIN mt_meta.dashboard d ON d.id=s.dashboard_id AND d.deleted_at IS NULL
      LEFT JOIN mt_meta.daily_issue i ON (s.dashboard_id,s.user_id,(now() AT TIME ZONE zone)::date)=(i.dashboard_id,i.user_id,i.day)
      WHERE enabled AND (now() AT TIME ZONE zone)::time >= send_time AND (i.day IS NULL OR (i.status <> 'done' AND i.attempts<3 AND i.lease_until<now()))
      ORDER BY s.dashboard_id,s.user_id LIMIT 1 FOR UPDATE OF s SKIP LOCKED
    ), claimed AS (
      INSERT INTO mt_meta.daily_issue AS i(dashboard_id,user_id,day,lease_until)
      SELECT dashboard_id,user_id,today,now()+interval '10 minutes' FROM due
      ON CONFLICT(dashboard_id,user_id,day) DO UPDATE SET attempts=i.attempts+1,lease_until=excluded.lease_until,status='pending'
      WHERE i.lease_until<now() AND i.attempts<3 AND i.status<>'done' RETURNING *
    ) SELECT c.dashboard_id,c.user_id,c.day,d.zone,d.widget_ids,d.email,d.attach_pdf,c.attempts,c.content,c.pdf IS NOT NULL AS has_pdf FROM claimed c JOIN due d USING(dashboard_id,user_id)")
      .fetch_optional(pool).await.map_err(db_error)
}
pub async fn render(pools: &Pools, issue: &Issue) -> Result<(Uuid, Value), AppError> {
    let (base, scope) = access(&pools.meta, issue.dashboard_id, issue.user_id).await?;
    if let Some(content) = &issue.content {
        return Ok((base, content.clone()));
    }
    let tz = issue
        .zone
        .parse()
        .map_err(|_| mt_core::field::invalid("zone", "无效时区"))?;
    let (dashboard, widgets, items) = crate::dashboards::snapshot_widgets(
        &pools.meta,
        &pools.data,
        issue.dashboard_id,
        &issue.widget_ids,
        tz,
        &scope,
    )
    .await?;
    // Freeze the same widget contract that the interactive board receives.
    let items = serde_json::to_value(items)
        .map_err(|e| AppError::internal("日报数据编码失败").with_source(e))?;
    let mut ids = BTreeSet::new();
    collect_ids(&items, &mut ids);
    let selected: BTreeSet<_> = widgets
        .iter()
        .filter_map(|widget| {
            widget.source["tableId"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
        })
        .collect();
    let mut tables = crate::tables::list_by_base(&pools.meta, base).await?;
    let mut linked = BTreeSet::new();
    let mut lookup_tables = selected.clone();
    for table in tables.iter().filter(|table| selected.contains(&table.id)) {
        for field in &table.fields {
            if let Some((target, _, _)) = field.link_options() {
                linked.insert(target);
                lookup_tables.insert(target);
            }
            if let Some((target, ..)) = field.conditional_rollup_options() {
                lookup_tables.insert(target);
            }
        }
    }
    tables.retain(|table| lookup_tables.contains(&table.id));
    let mut labels = BTreeMap::new();
    let ids: Vec<_> = ids.into_iter().collect();
    for table in &mut tables {
        if linked.contains(&table.id) && !ids.is_empty() {
            let found = crate::links::record_labels(
                &pools.data,
                &table.schema(),
                scope.table(table.id),
                &ids,
                tz,
            )
            .await?;
            labels.insert(table.id, found.into_iter().collect::<BTreeMap<_, _>>());
        }
        table.fields = scope.table(table.id).visible_schema(&table.schema()).fields;
        table.views.clear();
    }
    let members: Vec<_> = if ids.is_empty() {
        Vec::new()
    } else {
        crate::members::member_list(&pools.meta, crate::DEFAULT_WORKSPACE_ID)
            .await?
            .into_iter()
            .filter(|member| ids.binary_search(&member.user_id).is_ok())
            .map(|member| serde_json::json!({"id":member.user_id,"name":member.name}))
            .collect()
    };
    let content = serde_json::json!({
        "snapshot":{"title":dashboard.name,"timeZone":tz.name(),"widgets":widgets,"items":items,
                    "tables":tables,"labels":labels,"members":members}
    });
    if content.to_string().len() > 16 * 1024 * 1024 {
        return Err(mt_core::field::invalid(
            "widgetIds",
            "日报快照超过 16 MiB，请减少组件或明细行",
        ));
    }
    Ok((base, content))
}

fn collect_ids(value: &Value, out: &mut BTreeSet<Uuid>) {
    match value {
        Value::String(value) => {
            if let Ok(id) = Uuid::parse_str(value) {
                out.insert(id);
            }
        }
        Value::Array(values) => values.iter().for_each(|value| collect_ids(value, out)),
        Value::Object(values) => values.values().for_each(|value| collect_ids(value, out)),
        _ => {}
    }
}
pub async fn finish(
    pool: &PgPool,
    i: &Issue,
    status: &str,
    content: Option<&Value>,
    pdf: Option<&[u8]>,
) -> Result<(), AppError> {
    sqlx::query("UPDATE mt_meta.daily_issue SET status=$5,content=coalesce($6,content),pdf=coalesce($7,pdf) WHERE dashboard_id=$1 AND user_id=$2 AND day=$3 AND attempts=$4")
        .bind(i.dashboard_id).bind(i.user_id).bind(i.day).bind(i.attempts).bind(status).bind(content).bind(pdf).execute(pool).await.map_err(db_error)?;
    Ok(())
}
pub async fn pause(pool: &PgPool, id: Uuid, user: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.daily_report SET enabled=false WHERE dashboard_id=$1 AND user_id=$2",
    )
    .bind(id)
    .bind(user)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}
pub async fn save(
    pool: &PgPool,
    id: Uuid,
    user: Uuid,
    tz: chrono_tz::Tz,
    time: chrono::NaiveTime,
    ids: Vec<Uuid>,
    delivery: (bool, bool),
) -> Result<(), AppError> {
    let (email, attach_pdf) = delivery;
    sqlx::query("INSERT INTO mt_meta.daily_report AS s(dashboard_id,user_id,zone,send_time,widget_ids,enabled,email,attach_pdf) VALUES($1,$2,$3,$4,$5,true,$6,$7) ON CONFLICT(dashboard_id,user_id) DO UPDATE SET zone=excluded.zone,send_time=excluded.send_time,widget_ids=excluded.widget_ids,enabled=true,email=excluded.email,attach_pdf=excluded.attach_pdf")
      .bind(id).bind(user).bind(tz.name()).bind(time).bind(ids).bind(email).bind(attach_pdf).execute(pool).await.map_err(db_error)?;
    Ok(())
}
pub async fn history(
    pool: &PgPool,
    id: Uuid,
    user: Uuid,
) -> Result<(Option<Value>, Vec<Value>), AppError> {
    let row=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('time',to_char(send_time,'HH24:MI'),'zone',zone,'enabled',enabled,'email',email,'attachPdf',attach_pdf,'widgetIds',widget_ids) FROM mt_meta.daily_report WHERE dashboard_id=$1 AND user_id=$2").bind(id).bind(user).fetch_optional(pool).await.map_err(db_error)?;
    let issues=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('day',day,'status',status,'content',content,'hasPdf',pdf IS NOT NULL) FROM mt_meta.daily_issue WHERE dashboard_id=$1 AND user_id=$2 AND created_at>now()-interval '7 days' ORDER BY day DESC").bind(id).bind(user).fetch_all(pool).await.map_err(db_error)?;
    Ok((row, issues))
}

pub async fn pdf(
    pool: &PgPool,
    id: Uuid,
    user: Uuid,
    day: chrono::NaiveDate,
) -> Result<Vec<u8>, AppError> {
    access(pool, id, user).await?;
    sqlx::query_scalar("SELECT pdf FROM mt_meta.daily_issue WHERE dashboard_id=$1 AND user_id=$2 AND day=$3 AND pdf IS NOT NULL AND created_at>now()-interval '7 days'")
        .bind(id).bind(user).bind(day).fetch_optional(pool).await.map_err(db_error)?
        .ok_or_else(|| crate::error::not_found("日报 PDF"))
}
