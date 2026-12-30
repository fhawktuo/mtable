import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Drawer, Segmented } from 'antd';
import { ReloadOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { listDeliveries, type DeliveryStatus, type Webhook, type WebhookDelivery } from '@/api/webhooks';
import { LoadError, Loading } from '@/components/LoadState';
import { browserTimeZone, formatDateTime } from '@/shared/format';
import { OP_LABELS, STATUS_CLASS, STATUS_LABELS, STATUS_ORDER, deliverySummary, isTerminal, prettyJson } from './webhookModel';

const PAGE = 50;
const POLL_MS = 1000;
const POLL_MAX = 30;
type Filter = DeliveryStatus | 'all';

const PRE = 'whitespace-pre-wrap break-all rounded bg-panel-3 p-2 font-mono text-xs max-h-64 overflow-auto';

/**
 * 投递日志抽屉（合同 API-M3 §3.6）：新的在前，一页 50，按状态筛。
 * 传了 watchId（「发送测试」拿到的 deliveryId）就每秒重取，直到这条出结果。
 * 父组件用 key 让每次打开都是新实例，所以筛选与分页状态都是打开时的初始值。
 */
export function DeliveryLogDrawer({ webhook, open, watchId, onClose }: {
  webhook: Webhook | null;
  open: boolean;
  watchId: string | null;
  onClose: () => void;
}) {
  const { message } = App.useApp();
  const timeZone = browserTimeZone();
  const wid = webhook?.id ?? null;
  const retries = webhook?.retries ?? 0;
  const [filter, setFilter] = useState<Filter>('all');
  const [items, setItems] = useState<WebhookDelivery[] | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set(watchId ? [watchId] : []));
  const seq = useRef(0);
  const cursorRef = useRef<string | null>(null);
  const polls = useRef(0);
  const notified = useRef<string | null>(null);

  const load = useCallback(
    async (mode: 'replace' | 'more') => {
      if (!wid) return;
      const v = ++seq.current;
      if (mode === 'more') setLoadingMore(true);
      else {
        setLoading(true);
        setError(null);
      }
      try {
        const params = mode === 'more' && cursorRef.current ? { cursor: cursorRef.current } : { limit: PAGE, status: filter === 'all' ? undefined : filter };
        const page = await listDeliveries(wid, params);
        if (v !== seq.current) return;
        cursorRef.current = page.nextCursor;
        setCursor(page.nextCursor);
        setItems((prev) => (mode === 'more' && prev ? [...prev, ...page.deliveries] : page.deliveries));
      } catch (err) {
        if (v === seq.current) setError(errorMessage(err));
      } finally {
        if (v === seq.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    },
    [wid, filter],
  );

  // 打开、换 Webhook、换筛选：从头取
  useEffect(() => {
    if (!open || !wid) return;
    setItems(null);
    setCursor(null);
    cursorRef.current = null;
    void load('replace');
    return () => {
      seq.current += 1;
    };
  }, [open, wid, load]);

  const watched = watchId ? (items?.find((d) => d.id === watchId) ?? null) : null;
  const waiting = watchId !== null && (!watched || !isTerminal(watched.status));

  useEffect(() => {
    if (!open || !watchId || !items) return;
    if (watched && isTerminal(watched.status)) {
      if (notified.current !== watchId) {
        notified.current = watchId;
        setExpanded((prev) => new Set(prev).add(watchId));
        if (watched.status === 'success') message.success('测试投递成功');
        else message.error(`测试投递${STATUS_LABELS[watched.status]}：${deliverySummary(watched, retries)}`);
      }
      return;
    }
    if (polls.current >= POLL_MAX) return;
    const timer = setTimeout(() => {
      polls.current += 1;
      void load('replace');
    }, POLL_MS);
    return () => clearTimeout(timer);
  }, [open, watchId, items, watched, load, retries, message]);

  const toggle = (id: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  return (
    <Drawer
      open={open}
      onClose={onClose}
      size={760}
      placement="right"
      destroyOnHidden
      title={`投递日志${webhook ? ` · ${webhook.name}` : ''}`}
      extra={
        <Segmented
          size="small"
          value={filter}
          onChange={(v) => setFilter(v as Filter)}
          options={[{ label: '全部', value: 'all' }, ...STATUS_ORDER.map((s) => ({ label: STATUS_LABELS[s], value: s }))]}
        />
      }
      styles={{ body: { padding: 16, display: 'flex', flexDirection: 'column' } }}
    >
      <div className="flex items-center gap-2 text-xs text-text-3 mb-1 shrink-0">
        <span className="flex-1" data-delivery-count>
          {waiting ? (
            <span className="text-warning">正在等这次测试的结果…</span>
          ) : items ? (
            `${items.length} 条${cursor ? '（还有更早的）' : ''} · 日志默认保留 30 天`
          ) : (
            ''
          )}
        </span>
        {error && <span className="text-danger">{error}</span>}
        <Button size="small" type="text" icon={<ReloadOutlined />} aria-label="刷新" loading={loading} onClick={() => void load('replace')} />
      </div>
      {!items ? (
        error ? <LoadError message={error} onRetry={() => void load('replace')} /> : <Loading />
      ) : items.length === 0 ? (
        <div className="py-12 text-center text-sm text-text-3" data-delivery-empty>
          {filter === 'all' ? '还没有投递记录' : `没有「${STATUS_LABELS[filter]}」的投递`}
        </div>
      ) : (
        <ol className="flex-1 min-h-0 overflow-auto" data-delivery-list>
          {items.map((d) => {
            const isOpen = expanded.has(d.id);
            return (
              <li key={d.id} className="border-b border-line py-2" data-delivery-id={d.id} data-status={d.status}>
                <button
                  type="button"
                  aria-expanded={isOpen}
                  className="w-full flex items-center gap-2 text-left cursor-pointer"
                  onClick={() => toggle(d.id)}
                >
                  <span className={`shrink-0 text-xs px-1.5 py-0.5 rounded ${STATUS_CLASS[d.status]}`}>{STATUS_LABELS[d.status]}</span>
                  <span className="shrink-0 text-xs text-text-3">{d.op ? OP_LABELS[d.op] : '测试'}</span>
                  <span className="flex-1 text-sm text-text-2 truncate">{deliverySummary(d, retries)}</span>
                  <span className="shrink-0 text-xs text-text-4 whitespace-nowrap">{formatDateTime(d.createdAt, timeZone, true)}</span>
                </button>
                {isOpen && <DeliveryDetail d={d} timeZone={timeZone} />}
              </li>
            );
          })}
        </ol>
      )}
      {cursor && (
        <Button size="small" loading={loadingMore} className="self-start mt-2 shrink-0" onClick={() => void load('more')}>
          加载更早的
        </Button>
      )}
    </Drawer>
  );
}

function DeliveryDetail({ d, timeZone }: { d: WebhookDelivery; timeZone: string }) {
  const req = d.request;
  const meta = [
    `delivery ${d.id}`,
    `第 ${d.attempts} 次`,
    d.finishedAt ? formatDateTime(d.finishedAt, timeZone, true) : null,
    d.nextAttemptAt ? `下次 ${formatDateTime(d.nextAttemptAt, timeZone, true)}` : null,
  ].filter(Boolean);
  return (
    <div className="mt-2 ml-1 flex flex-col gap-2 text-xs" data-delivery-detail>
      <div className="text-text-4">{meta.join(' · ')}</div>
      {req && (
        <div>
          <div className="text-text-3 mb-1">请求</div>
          <pre className={`${PRE} text-text-2`}>
            {req.method} {req.url}{'\n'}
            {Object.entries(req.headers).map(([k, v]) => `${k}: ${v}`).join('\n')}{'\n\n'}
            {prettyJson(req.body) ?? req.body}
          </pre>
        </div>
      )}
      <div>
        <div className="text-text-3 mb-1">响应</div>
        {d.error ? (
          <pre className={`${PRE} text-danger`}>{d.error}</pre>
        ) : (
          <pre className={`${PRE} text-text-2`}>
            {d.responseStatus ?? ''}{'\n'}
            {d.responseBody ? prettyJson(d.responseBody) ?? d.responseBody : '（空）'}
          </pre>
        )}
      </div>
    </div>
  );
}
