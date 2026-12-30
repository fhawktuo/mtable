//! 实时（合同 API-M4 §4）：SSE 推送、在场、信号的合并。
//!
//! 数据库里的信号（mt-db::live::listen）流进这里，攒 150 毫秒合并成帧，经 [Hub] 广播给各条 SSE 连接。
//! 每个实例一条 LISTEN，所以多副本也能收到彼此实例上的变更；在场也走同一条总线，各副本各自记一份、各自过期。
//! 不回放：客户端落后太多就断开它，让它重连后靠 ready 全量重取追平。

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
};
use mt_core::{
    field::invalid,
    history::{ActorKind, ActorRef},
    live::{Entity, LiveEvent, MAX_RECORD_IDS, Signal},
};
use mt_db::Pools;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_stream::{StreamExt, wrappers::BroadcastStream};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::Body,
    identity::{Ident, Identity},
    state::AppState,
};

/// 每人同时最多几条流（标签页），合同 §4.1。
pub const MAX_STREAMS_PER_USER: usize = 5;
/// 记录变更攒多久再推（合同 §4.3）。
pub const BATCH_MS: u64 = 150;
/// 在场多久没再报就算离开（合同 §4.2）。
pub const VIEWING_TTL: Duration = Duration::from_secs(90);
pub const EDITING_TTL: Duration = Duration::from_secs(15);

/// 在场快照里的一行。
pub struct PresenceRow {
    pub table_id: Uuid,
    pub record_id: Option<Uuid>,
    pub field_id: Option<Uuid>,
    pub user_id: Uuid,
    /// 在编辑某条记录（带 recordId 的都算）
    pub editing: bool,
}

/// 帧的广播中心 + 每人开了几条流的计数。
/// 一个人开着的其中一条流：(流号, 结束它的开关)
type StreamSlot = (u64, oneshot::Sender<()>);

pub struct Hub {
    /// (帧号, 只推给谁（None = 所有人）, 帧)
    tx: broadcast::Sender<(u64, Option<Uuid>, Arc<LiveEvent>)>,
    seq: AtomicU64,
    /// 每个人开着的流：(流号, 结束它的开关)。满了挤掉最旧的：浏览器翻页后旧连接要等下一次心跳写失败才会被发现，
    /// 不挤掉的话新页面会连不上（e2e 里连点几页就撞上限额了）。
    streams: Mutex<HashMap<Uuid, Vec<StreamSlot>>>,
    /// 当前的在场表（run 任务维护；新连上的流先补一份快照，这样后打开的人也能立刻看见先来的人）
    presence: Mutex<PresenceMap>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(2048);
        Self {
            tx,
            seq: AtomicU64::new(0),
            streams: Mutex::new(HashMap::new()),
            presence: Mutex::new(HashMap::new()),
        }
    }

    /// 此刻所有在场条目：后连上的流先补一份，立刻能看见先来的人。
    pub fn presence_snapshot(&self) -> Vec<PresenceRow> {
        self.presence
            .lock()
            .map(|m| {
                m.iter()
                    .map(|(k, (user, _))| PresenceRow {
                        table_id: k.1,
                        record_id: k.2,
                        field_id: k.3,
                        user_id: *user,
                        editing: k.2.is_some(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn publish(&self, ev: LiveEvent) {
        self.publish_to(None, ev);
    }

    fn publish_to(&self, target: Option<Uuid>, ev: LiveEvent) {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.tx.send((id, target, Arc::new(ev)));
    }

    /// 占一个流的名额；这个人已经开满 MAX_STREAMS_PER_USER 条就挤掉最旧的（结束那条流）。离开时由 [StreamGuard] 归还并广播 gone。
    fn acquire(
        self: &Arc<Self>,
        pools: Arc<Pools>,
        user: Uuid,
        client_id: Option<Uuid>,
    ) -> StreamGuard {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        let mut map = self.streams.lock().unwrap();
        let list = map.entry(user).or_default();
        while list.len() >= MAX_STREAMS_PER_USER {
            let (old, stop) = list.remove(0);
            tracing::info!(user = %user, stream = old, "实时连接到上限，挤掉最旧的一条");
            let _ = stop.send(());
        }
        list.push((id, tx));
        StreamGuard {
            hub: self.clone(),
            pools,
            user,
            client_id,
            id,
            rx: Some(rx),
        }
    }
}

/// 一条 SSE 连接的守卫：连接结束（客户端断开、服务端关闭）时归还名额，并让这条连接报过的在场全部变成 gone。
pub struct StreamGuard {
    hub: Arc<Hub>,
    pools: Arc<Pools>,
    user: Uuid,
    client_id: Option<Uuid>,
    id: u64,
    /// 被挤掉时收到信号 → 流结束
    rx: Option<oneshot::Receiver<()>>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.hub.streams.lock()
            && let Some(list) = map.get_mut(&self.user)
        {
            list.retain(|(id, _)| *id != self.id);
            if list.is_empty() {
                map.remove(&self.user);
            }
        }
        if let Some(client_id) = self.client_id {
            let pools = self.pools.clone();
            let user = self.user;
            tokio::spawn(async move {
                mt_db::live::notify(
                    &pools.meta,
                    &Signal::Leave {
                        client_id,
                        user_id: user,
                    },
                )
                .await;
            });
        }
    }
}

/// SSE 的流：先来一帧 ready，之后是广播；客户端落后太多（Lagged）就结束流，让它重连。
pub struct LiveStream {
    inner: Pin<Box<dyn tokio_stream::Stream<Item = Result<Event, Infallible>> + Send>>,
    _guard: StreamGuard,
}

impl tokio_stream::Stream for LiveStream {
    type Item = Result<Event, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

/// 读 underlying 直到 `until` 完成（tokio-stream 的 take_until 要 time 特性，自己写一个短的）。
struct TakeUntil<S, F> {
    stream: Pin<Box<S>>,
    until: Pin<Box<F>>,
    done: bool,
}

impl<S, F> TakeUntil<S, F> {
    fn new(stream: S, until: F) -> Self {
        Self {
            stream: Box::pin(stream),
            until: Box::pin(until),
            done: false,
        }
    }
}

impl<S: tokio_stream::Stream, F: Future> tokio_stream::Stream for TakeUntil<S, F> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        if self.until.as_mut().poll(cx).is_ready() {
            self.done = true;
            return Poll::Ready(None);
        }
        self.stream.as_mut().poll_next(cx)
    }
}

fn frame((seq, _target, ev): (u64, Option<Uuid>, Arc<LiveEvent>)) -> Result<Event, Infallible> {
    let data = serde_json::to_string(&*ev).unwrap_or_default();
    Ok(Event::default()
        .id(seq.to_string())
        .event(ev.kind())
        .data(data))
}

/// 在场与记录变更共用显示名缓存，资料更新时逐项失效，重连时全部失效。
struct Names {
    meta: mt_db::PgPool,
    cache: HashMap<Uuid, String>,
}

impl Names {
    fn new(meta: mt_db::PgPool) -> Self {
        Self {
            meta,
            cache: HashMap::new(),
        }
    }

    async fn get(&mut self, id: Uuid) -> Option<String> {
        if let Some(n) = self.cache.get(&id) {
            return Some(n.clone());
        }
        // 暂时读不到名字时不缓存空值，下一次心跳可以自行恢复。
        let n = mt_db::live::user_name(&self.meta, id).await.ok()??;
        self.cache.insert(id, n.clone());
        Some(n)
    }

    async fn actor(&mut self, id: Option<Uuid>, kind: ActorKind) -> Option<ActorRef> {
        let id = id?;
        Some(ActorRef {
            id: Some(id),
            kind,
            name: self.get(id).await,
        })
    }
}

/// 在场的键：(连接, 表, 记录, 字段)；值：谁、什么时候过期。
type PresenceKey = (Uuid, Uuid, Option<Uuid>, Option<Uuid>);
type PresenceMap = HashMap<PresenceKey, (Uuid, tokio::time::Instant)>;

#[derive(Default, Clone)]
struct Pending {
    record_ids: Vec<Uuid>,
    ops: BTreeMap<String, u64>,
    actors: HashSet<(Option<Uuid>, ActorKind)>,
}

/// 收信号、攒批、广播。常驻任务，由 mt-server 启动时 spawn。
/// 系统设置变了（settings.changed）或 LISTEN 刚连上时顺手 [crate::settings::reload]：
/// 多副本时别的实例上改的设置也靠这条总线同步过来。
pub async fn run(pools: Arc<Pools>, hub: Arc<Hub>, state: AppState) {
    let (tx, mut rx) = mpsc::channel::<mt_db::live::Input>(4096);
    tokio::spawn(mt_db::live::listen(pools.meta.clone(), tx));
    let mut names = Names::new(pools.meta.clone());
    let mut batch: Vec<Signal> = Vec::new();
    let mut flush = tokio::time::interval(Duration::from_millis(BATCH_MS));
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            sig = rx.recv() => {
                match sig {
                    None => break,
                    Some(mt_db::live::Input::Signal(sig @ Signal::Records { .. })) => {
                        batch.push(sig)
                    }
                    // 系统设置改了（本实例或别的实例）：先重载本实例，再告诉前端（合同 API-M9 §3.3）
                    Some(mt_db::live::Input::Signal(Signal::Settings { version })) => {
                        if let Err(e) = crate::settings::reload(&state).await {
                            tracing::error!(error = %e, version, "重载系统设置失败，继续用旧的");
                        }
                        hub.publish(LiveEvent::SettingsChanged { version });
                    }
                    Some(mt_db::live::Input::Signal(other)) => {
                        apply(other, &hub, &mut names).await
                    }
                    // LISTEN 刚连上（启动或重连）：期间漏掉的信号找不回来，让所有客户端全量重取；
                    // 设置也一样：断线期间改的靠这次重载补上
                    Some(mt_db::live::Input::Connected) => {
                        names.cache.clear();
                        if let Err(e) = crate::settings::reload(&state).await {
                            tracing::error!(error = %e, "重载系统设置失败，继续用旧的");
                        }
                        hub.publish(LiveEvent::Ready)
                    }
                }
            }
            _ = flush.tick() => {
                if !batch.is_empty() {
                    flush_records(&mut batch, &mut names, &hub).await;
                }
            }
            _ = sweep.tick() => {
                let now = tokio::time::Instant::now();
                let expired: Vec<_> = {
                    let mut presence = hub.presence.lock().unwrap_or_else(|e| e.into_inner());
                    let expired: Vec<_> = presence.iter().filter(|(_, (_, at))| *at <= now).map(|(k, (u, _))| (*k, *u)).collect();
                    for (k, _) in &expired {
                        presence.remove(k);
                    }
                    expired
                };
                for (k, user) in expired {
                    hub.publish(gone(k, user));
                }
            }
        }
    }
}

fn gone(k: PresenceKey, user: Uuid) -> LiveEvent {
    LiveEvent::Presence {
        table_id: k.1,
        record_id: k.2,
        field_id: k.3,
        user_id: user,
        user_name: None,
        state: "gone".into(),
    }
}

async fn flush_records(batch: &mut Vec<Signal>, names: &mut Names, hub: &Hub) {
    let mut by_table: BTreeMap<Uuid, Pending> = BTreeMap::new();
    for sig in batch.drain(..) {
        let Signal::Records {
            table_id,
            record_id,
            op,
            actor_id,
            actor_kind,
        } = sig
        else {
            continue;
        };
        let p = by_table.entry(table_id).or_default();
        if !p.record_ids.contains(&record_id) {
            p.record_ids.push(record_id);
        }
        *p.ops.entry(op).or_insert(0) += 1;
        p.actors.insert((actor_id, actor_kind));
    }
    for (table_id, p) in by_table {
        let actor = if p.actors.len() == 1 {
            let (id, kind) = *p.actors.iter().next().unwrap();
            names.actor(id, kind).await
        } else {
            None
        };
        hub.publish(LiveEvent::RecordsChanged {
            table_id,
            truncated: p.record_ids.len() > MAX_RECORD_IDS,
            record_ids: p.record_ids.into_iter().take(MAX_RECORD_IDS).collect(),
            ops: p.ops,
            actor,
            at: chrono::Utc::now(),
        });
    }
}

async fn apply(sig: Signal, hub: &Hub, names: &mut Names) {
    match sig {
        Signal::Meta {
            entity,
            op,
            base_id,
            table_id,
            id,
            actor_id,
            actor_kind,
        } => hub.publish(LiveEvent::MetaChanged {
            base_id,
            table_id,
            entity,
            id,
            op,
            actor: names.actor(actor_id, actor_kind).await,
        }),
        Signal::ProfileChanged { user_id } => {
            names.cache.remove(&user_id);
        }
        Signal::Notifications { user_id } => {
            hub.publish_to(Some(user_id), LiveEvent::NotificationsChanged)
        }
        Signal::Presence {
            client_id,
            table_id,
            record_id,
            field_id,
            user_id,
            state,
        } => {
            let key = (client_id, table_id, record_id, field_id);
            {
                let mut presence = hub.presence.lock().unwrap_or_else(|e| e.into_inner());
                if state == "gone" {
                    if presence.remove(&key).is_some() {
                        drop(presence);
                        hub.publish(gone(key, user_id));
                    }
                    return;
                }
                let ttl = if state == "editing" {
                    EDITING_TTL
                } else {
                    VIEWING_TTL
                };
                presence.insert(key, (user_id, tokio::time::Instant::now() + ttl));
            }
            hub.publish(LiveEvent::Presence {
                table_id,
                record_id,
                field_id,
                user_id,
                user_name: names.get(user_id).await,
                state,
            });
        }
        Signal::Leave { client_id, .. } => {
            let keys: Vec<_> = {
                let mut presence = hub.presence.lock().unwrap_or_else(|e| e.into_inner());
                let keys: Vec<_> = presence
                    .keys()
                    .filter(|k| k.0 == client_id)
                    .copied()
                    .collect();
                keys.iter()
                    .filter_map(|k| presence.remove(k).map(|(user, _)| (*k, user)))
                    .collect()
            };
            for (k, user) in keys {
                hub.publish(gone(k, user));
            }
        }
        Signal::Comments {
            table_id,
            record_id,
            comment_id,
            op,
        } => hub.publish(LiveEvent::CommentsChanged {
            table_id,
            record_id,
            comment_id,
            op,
        }),
        Signal::Jobs {
            base_id,
            job_id,
            job_type,
            status,
            progress,
        } => hub.publish(LiveEvent::JobsChanged {
            base_id,
            job_id,
            job_type,
            status,
            progress,
        }),
        Signal::Records { .. } => {}
        // 设置改了：先广播给页面；本实例自己的配置副本由 run() 里的重载钩子换（合同 API-M9 §3）
        // 在 run() 里处理（要先重载本实例的设置）
        Signal::Settings { .. } => {}
    }
}

/// 元数据写完库之后广播 meta.changed（合同 §4.1）。先查它在哪个 Base / 表下面；查不到就只记日志。
pub async fn meta_changed(st: &AppState, ident: &Identity, entity: Entity, op: &str, id: Uuid) {
    meta_changed_by(st, ident, ActorKind::User, entity, op, id).await;
}

/// 指定操作者种类的元数据变更信号。
pub async fn meta_changed_by(
    st: &AppState,
    ident: &Identity,
    actor_kind: ActorKind,
    entity: Entity,
    op: &str,
    id: Uuid,
) {
    match mt_db::live::locate(&st.pools.meta, entity, id).await {
        Ok(Some((base_id, table_id))) => {
            mt_db::live::notify(
                &st.pools.meta,
                &Signal::Meta {
                    entity: entity.as_str().to_string(),
                    op: op.to_string(),
                    base_id,
                    table_id,
                    id,
                    actor_id: Some(ident.user_id),
                    actor_kind,
                },
            )
            .await;
        }
        Ok(None) => {
            tracing::warn!(entity = entity.as_str(), %id, "meta.changed：找不到对象所在的位置")
        }
        Err(e) => tracing::warn!(error = %e, "meta.changed：查位置失败"),
    }
}

/* ---------- HTTP ---------- */

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsQuery {
    /// 这个标签页的 id（前端生成，放在 EventSource 的地址里）：在场按它归属，连接断了它报过的都算走了。
    #[serde(default)]
    pub client_id: Option<Uuid>,
}

/// GET /events：一条 SSE。只认 Cookie（EventSource 带不了别的头），25 秒一条心跳注释。
pub async fn events(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Query(q): Query<EventsQuery>,
) -> Result<axum::response::Response, ApiError> {
    let mut guard = st
        .live
        .acquire(st.pools.clone(), ident.user_id, q.client_id);
    // 被更新的连接挤掉：结束这条流（客户端会重连；如果是浏览器翻页留下的旧连接，它的页面早就不在了）
    let stop = guard.rx.take();
    let evicted = async {
        match stop {
            Some(rx) => {
                let _ = rx.await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    let rx = st.live.tx.subscribe();
    let user = ident.user_id;
    // 先补一份在场快照：后打开的人立刻能看见先来的人（否则要等对方下一次心跳，最多 30 秒）
    let mut opening = vec![frame((0, None, Arc::new(LiveEvent::Ready)))];
    for row in st.live.presence_snapshot() {
        if !crate::scope::for_table(&st, &ident, row.table_id)
            .await?
            .is_all()
        {
            continue;
        }
        let user_name = mt_db::live::user_name(&st.pools.meta, row.user_id)
            .await
            .ok()
            .flatten();
        opening.push(frame((
            0,
            None,
            Arc::new(LiveEvent::Presence {
                table_id: row.table_id,
                record_id: row.record_id,
                field_id: row.field_id,
                user_id: row.user_id,
                user_name,
                state: if row.editing { "editing" } else { "viewing" }.into(),
            }),
        )));
    }
    let ready = tokio_stream::iter(opening);
    let rest = BroadcastStream::new(rx)
        // 落后太多（Lagged）：结束流，客户端会重连并收到 ready 全量重取
        .take_while(|item| item.is_ok())
        .filter_map(move |item| {
            item.ok()
                .filter(|(_, target, _)| target.is_none_or(|u| u == user))
        })
        .then(move |item| {
            let st = st.clone();
            let mut who = ident.clone();
            async move {
                let (seq, target, event) = item;
                let member =
                    mt_db::members::member_get(&st.pools.meta, mt_db::DEFAULT_WORKSPACE_ID, user)
                        .await
                        .ok()??;
                who.role = Some(member.role);
                let table = match &*event {
                    LiveEvent::RecordsChanged { table_id, .. }
                    | LiveEvent::RecordsReordered { table_id, .. }
                    | LiveEvent::CommentsChanged { table_id, .. }
                    | LiveEvent::Presence { table_id, .. } => Some(*table_id),
                    LiveEvent::MetaChanged { table_id, .. } => *table_id,
                    _ => None,
                };
                if let Some(table) = table
                    && !crate::scope::for_table(&st, &who, table)
                        .await
                        .ok()?
                        .is_all()
                {
                    if matches!(&*event, LiveEvent::Presence { .. }) {
                        return None;
                    }
                    return Some(frame((seq, target, Arc::new(LiveEvent::Ready))));
                }
                Some(frame((seq, target, event)))
            }
        })
        .filter_map(|frame| frame);
    let stream = LiveStream {
        inner: Box::pin(TakeUntil::new(ready.chain(rest), evicted)),
        _guard: guard,
    };
    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            // 15 秒一跳：也是服务端发现死连接的最长时间（写失败才知道对方早走了）
            .interval(Duration::from_secs(15))
            .text("ping"),
    );
    // X-Accel-Buffering：nginx 这类反代别缓冲；no-transform：中间件别改 body
    Ok((
        [
            (axum::http::header::CACHE_CONTROL, "no-cache, no-transform"),
            (
                axum::http::HeaderName::from_static("x-accel-buffering"),
                "no",
            ),
        ],
        sse,
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceIn {
    pub client_id: Uuid,
    pub table_id: Uuid,
    #[serde(default)]
    pub record_id: Option<Uuid>,
    #[serde(default)]
    pub field_id: Option<Uuid>,
    #[serde(default)]
    pub state: String,
}

/// PUT /presence：报一次「我在看 / 在编辑」。只记在内存里（经 NOTIFY 总线转发，多副本也一致）。
pub async fn presence(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(input): Body<PresenceIn>,
) -> Result<StatusCode, ApiError> {
    let (record_id, field_id) = check_presence(&input)?;
    mt_db::tables::base_of(&st.pools.meta, input.table_id).await?;
    mt_db::live::notify(
        &st.pools.meta,
        &Signal::Presence {
            client_id: input.client_id,
            table_id: input.table_id,
            record_id,
            field_id,
            user_id: ident.user_id,
            state: input.state,
        },
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// DELETE /presence：离开时主动撤掉。
pub async fn leave(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Body(input): Body<PresenceIn>,
) -> Result<StatusCode, ApiError> {
    let (record_id, field_id) = check_presence(&input)?;
    mt_db::live::notify(
        &st.pools.meta,
        &Signal::Presence {
            client_id: input.client_id,
            table_id: input.table_id,
            record_id,
            field_id,
            user_id: ident.user_id,
            state: "gone".into(),
        },
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

fn check_presence(input: &PresenceIn) -> Result<(Option<Uuid>, Option<Uuid>), ApiError> {
    match input.state.as_str() {
        "viewing" | "editing" | "gone" => {}
        _ => {
            return Err(ApiError(invalid(
                "state",
                "只能是 viewing、editing 或 gone",
            )));
        }
    }
    if input.state == "editing" {
        if input.record_id.is_none() {
            return Err(ApiError(invalid(
                "recordId",
                "报「正在编辑」必须带 recordId",
            )));
        }
        Ok((input.record_id, input.field_id))
    } else {
        Ok((None, None))
    }
}
