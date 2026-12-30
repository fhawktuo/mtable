import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveEvent } from '@/api/live';
import { emitLive } from './liveBus';
import { basesRefreshKeys, createLiveRefreshQueue, dashboardRefreshKeys, tableRefreshKeys } from './liveRefresh';
import { useLiveRefresh } from './useLive';

const meta = (entity: string, id: string, tableId: string | null = null, baseId = 'base'): LiveEvent =>
  ({ type: 'meta.changed', entity, id, tableId, baseId, op: 'update', actor: null });
const records = (tableId: string): LiveEvent => ({ type: 'records.reordered', tableId, actor: null });

beforeEach(() => vi.useFakeTimers());
afterEach(() => { cleanup(); vi.useRealTimers(); });

describe('实时刷新', () => {
  it('立即刷新并合并窗口内不同目标，无关事件不会覆盖或延后刷新', () => {
    const refresh = vi.fn();
    const queue = createLiveRefreshQueue<'base' | 'table' | 'automations'>(refresh, 300);
    queue.add(['base']);
    expect([...refresh.mock.calls[0]![0]]).toEqual(['base']);
    vi.advanceTimersByTime(100);
    queue.add(['table']);
    queue.add(['automations']);
    vi.advanceTimersByTime(150);
    queue.add([]);
    vi.advanceTimersByTime(50);
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(new Set(refresh.mock.calls[1]![0])).toEqual(new Set(['table', 'automations']));
    queue.cancel();
  });

  it('只选择当前页面相关的事件', () => {
    expect(basesRefreshKeys(meta('field', 'f'))).toEqual([]);
    expect(basesRefreshKeys(meta('base', 'base'))).toEqual(['bases']);
    expect(tableRefreshKeys(meta('field', 'f', 'table'), 'base', 'table')).toEqual(['table']);
    expect(tableRefreshKeys(meta('view', 'v', 'other'), 'base', 'table')).toEqual(['base']);
    expect(tableRefreshKeys(meta('view', 'v', 'table'), 'base', 'table')).toEqual(['base', 'table']);
    expect(tableRefreshKeys(meta('table', 'table'), 'base', 'table')).toEqual(['base', 'table']);
    expect(tableRefreshKeys(meta('automation', 'a'), 'base', 'table')).toEqual(['base', 'automations']);
    expect(tableRefreshKeys(meta('table', 'table', null, 'other'), 'base', 'table')).toEqual([]);
    const tables = new Set(['table']);
    expect(dashboardRefreshKeys(records('other'), 'base', 'dash', tables)).toEqual([]);
    expect(dashboardRefreshKeys(records('table'), 'base', 'dash', tables)).toEqual(['data']);
    expect(dashboardRefreshKeys(meta('dashboard', 'dash'), 'base', 'dash', tables)).toEqual(['detail', 'data']);
    expect(dashboardRefreshKeys(meta('widget', 'w', null, 'other'), 'base', 'dash', tables)).toEqual([]);
    expect(dashboardRefreshKeys({ type: 'ready' }, 'base', 'dash', tables)).toEqual(['base', 'detail', 'data']);
  });

  it('页面切换和卸载会取消旧页面的待刷新任务', () => {
    const refresh = vi.fn();
    const { rerender, unmount } = renderHook(({ id }) =>
      useLiveRefresh((ev) => tableRefreshKeys(ev, 'base', id), refresh, 300, id), { initialProps: { id: 'a' } });
    act(() => {
      emitLive(meta('field', 'f', 'a'));
      emitLive(meta('table', 'a'));
      emitLive(meta('field', 'other', 'other'));
    });
    expect(refresh).toHaveBeenCalledTimes(1);
    rerender({ id: 'b' });
    act(() => { vi.advanceTimersByTime(400); emitLive(meta('field', 'f', 'b')); });
    expect(refresh).toHaveBeenCalledTimes(2);
    act(() => emitLive(meta('table', 'b')));
    unmount();
    act(() => vi.advanceTimersByTime(400));
    expect(refresh).toHaveBeenCalledTimes(2);
  });
});
