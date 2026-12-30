import type { LiveEvent } from '@/api/live';

/** 合并同一窗口内的刷新目标，保留首次立即刷新和窗口末尾的刷新。 */
export function createLiveRefreshQueue<Key extends string>(refresh: (keys: ReadonlySet<Key>) => void, waitMs: number) {
  let pending = new Set<Key>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let last = -Infinity;

  const flush = () => {
    timer = undefined;
    if (!pending.size) return;
    const keys = pending;
    pending = new Set();
    last = Date.now();
    refresh(keys);
  };

  return {
    add(keys: Iterable<Key>) {
      for (const key of keys) pending.add(key);
      if (!pending.size) return;
      const remaining = waitMs - (Date.now() - last);
      if (remaining <= 0) {
        if (timer !== undefined) clearTimeout(timer);
        flush();
      } else if (timer === undefined) {
        timer = setTimeout(flush, remaining);
      }
    },
    cancel() {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      pending.clear();
      last = -Infinity;
    },
  };
}

export function basesRefreshKeys(ev: LiveEvent): ('bases')[] {
  return ev.type === 'ready' || (ev.type === 'meta.changed' && ev.entity === 'base') ? ['bases'] : [];
}

export type TableRefreshKey = 'base' | 'table' | 'automations';

export function tableRefreshKeys(ev: LiveEvent, baseId: string, tableId: string): TableRefreshKey[] {
  if (ev.type === 'ready') return tableId ? ['base', 'table', 'automations'] : ['base', 'automations'];
  if (ev.type !== 'meta.changed' || ev.baseId !== baseId) return [];
  if (ev.entity === 'view') return tableId && ev.tableId === tableId ? ['base', 'table'] : ['base'];
  if (ev.entity === 'field') return tableId && ev.tableId === tableId ? ['table'] : [];
  const keys: TableRefreshKey[] = ['base'];
  if (tableId && ev.entity === 'table' && ev.id === tableId) keys.push('table');
  if (ev.entity === 'automation') keys.push('automations');
  return keys;
}

export type DashboardRefreshKey = 'base' | 'detail' | 'data';

export function dashboardRefreshKeys(
  ev: LiveEvent, baseId: string, dashboardId: string, tableIds: ReadonlySet<string> | undefined,
): DashboardRefreshKey[] {
  if (ev.type === 'ready') return ['base', 'detail', 'data'];
  if (ev.type === 'records.changed' || ev.type === 'records.reordered') {
    return !tableIds || tableIds.has(ev.tableId) ? ['data'] : [];
  }
  if (ev.type !== 'meta.changed' || ev.baseId !== baseId) return [];
  if ((ev.entity === 'dashboard' && ev.id === dashboardId) || ev.entity === 'widget') return ['detail', 'data'];
  if (ev.entity === 'table' || ev.entity === 'field' || ev.entity === 'view') return ['base', 'data'];
  return [];
}
