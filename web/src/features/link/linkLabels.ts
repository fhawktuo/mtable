import { createContext, useContext, useEffect, useSyncExternalStore } from 'react';
import { ApiError } from '@/api/client';
import { recordLabels } from '@/api/records';

type Labels = ReadonlyMap<string, string | null | undefined>;
type Request = { attempts: number };

interface LabelStore {
  labels: Labels;
  pending: Map<string, Request>;
  active: Map<string, number>;
  queued: Map<string, Request>;
  scheduled: boolean;
  listeners: Set<() => void>;
  subscribe: (listener: () => void) => () => void;
  snapshot: () => Labels;
}

const stores = new Map<string, LabelStore>();

function makeStore(): LabelStore {
  const store: LabelStore = {
    labels: new Map(), pending: new Map(), active: new Map(), queued: new Map(), scheduled: false, listeners: new Set(),
    subscribe: (listener) => {
      store.listeners.add(listener);
      return () => { store.listeners.delete(listener); };
    },
    snapshot: () => store.labels,
  };
  return store;
}

const emptyStore = makeStore();
export const SnapshotLinkLabels = createContext<Record<string, Record<string, string>> | null>(null);

function storeFor(tableId: string): LabelStore {
  let store = stores.get(tableId);
  if (!store) {
    store = makeStore();
    stores.set(tableId, store);
  }
  return store;
}

function publish(store: LabelStore, labels: Labels): void {
  store.labels = labels;
  for (const listener of store.listeners) listener();
}

async function fetchBatch(tableId: string, store: LabelStore, batch: [string, Request][]): Promise<void> {
  const current = () => batch.filter(([id, request]) => store.pending.get(id) === request);
  const active = current();
  if (!active.length) return;
  try {
    const { items } = await recordLabels(tableId, active.map(([id]) => id));
    const found = new Map(items.map((item) => [item.id, item.primary.trim() || '(未命名)']));
    const labels = new Map(store.labels);
    let changed = false;
    for (const [id] of current()) {
      labels.set(id, found.get(id) ?? null);
      store.pending.delete(id);
      changed = true;
    }
    if (changed) publish(store, labels);
  } catch (error) {
    const retry: [string, Request][] = [];
    const labels = new Map(store.labels);
    let changed = false;
    const permanent = error instanceof ApiError && error.status >= 400 && error.status < 500 && ![408, 429].includes(error.status);
    for (const [id, request] of current()) {
      request.attempts += 1;
      if (permanent) {
        labels.set(id, null);
        store.pending.delete(id);
        changed = true;
      } else {
        retry.push([id, request]);
        if (!labels.has(id)) {
          labels.set(id, undefined);
          changed = true;
        }
      }
    }
    if (changed) publish(store, labels);
    if (retry.length) {
      window.setTimeout(() => {
        const next = new Map(store.labels);
        const visible: [string, Request][] = [];
        let removed = false;
        for (const [id, request] of retry) {
          if (store.pending.get(id) !== request) continue;
          if (store.active.has(id)) visible.push([id, request]);
          else {
            store.pending.delete(id);
            removed = next.delete(id) || removed;
          }
        }
        if (removed) publish(store, next);
        if (visible.length) void fetchBatch(tableId, store, visible);
      }, Math.min(30_000, 1000 * 2 ** Math.min(retry[0]![1].attempts - 1, 5)));
    }
  }
}

/** 同一轮渲染中各单元格的请求按目标表合并。 */
function requestLabels(tableId: string, ids: string[]): void {
  const store = storeFor(tableId);
  for (const id of ids) {
    if (store.labels.has(id) || store.pending.has(id)) continue;
    const request = { attempts: 0 };
    store.pending.set(id, request);
    store.queued.set(id, request);
  }
  if (!store.queued.size || store.scheduled) return;
  store.scheduled = true;
  queueMicrotask(() => {
    store.scheduled = false;
    const batch = [...store.queued];
    store.queued.clear();
    for (let i = 0; i < batch.length; i += 1000) void fetchBatch(tableId, store, batch.slice(i, i + 1000));
  });
}

/** 丢弃变更记录的名称，旧请求的结果也会被忽略。 */
export function invalidateLinkLabels(tableId: string, ids?: string[]): void {
  const store = stores.get(tableId);
  if (!store) return;
  const labels = new Map(store.labels);
  let changed = false;
  if (ids) {
    for (const id of ids) {
      const hadLabel = labels.delete(id);
      const wasPending = store.pending.delete(id);
      changed ||= hadLabel || wasPending;
    }
  } else {
    changed = labels.size > 0 || store.pending.size > 0;
    labels.clear();
    store.pending.clear();
  }
  if (changed) publish(store, labels);
}

/** 登录身份变更或实时连接恢复时清空名称。 */
export function clearLinkLabels(): void {
  for (const tableId of stores.keys()) invalidateLinkLabels(tableId);
}

/** 同步读取已加载的名称，供浏览器剪贴板事件使用。 */
export function cachedLinkLabel(tableId: string, id: string): string | null | undefined {
  return stores.get(tableId)?.labels.get(id);
}

/** 获取当前展示的关联名称。空值表示记录不存在或当前账号不可读取。 */
export function useLinkLabels(tableId: string | null | undefined, ids: string[]): Labels {
  const snapshot = useContext(SnapshotLinkLabels);
  const store = tableId && !snapshot ? storeFor(tableId) : emptyStore;
  const labels = useSyncExternalStore(store.subscribe, store.snapshot, store.snapshot);
  const idsKey = JSON.stringify(ids);
  useEffect(() => {
    if (!tableId || snapshot) return;
    const ids = [...new Set(JSON.parse(idsKey) as string[])];
    for (const id of ids) store.active.set(id, (store.active.get(id) ?? 0) + 1);
    return () => {
      for (const id of ids) {
        const count = (store.active.get(id) ?? 1) - 1;
        if (count) store.active.set(id, count);
        else store.active.delete(id);
      }
    };
  }, [tableId, store, idsKey, snapshot]);
  useEffect(() => {
    if (tableId && !snapshot) requestLabels(tableId, JSON.parse(idsKey) as string[]);
  }, [tableId, idsKey, labels, snapshot]);
  if (snapshot && tableId) {
    const byId = snapshot[tableId];
    return new Map(ids.map((id) => [id, byId?.[id] ?? null]));
  }
  return labels;
}
