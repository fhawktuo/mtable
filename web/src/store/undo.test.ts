import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Me } from '@/api/auth';
import { http } from '@/api/client';
import { useAuthStore } from './auth';
import { useUndoStore } from './undo';
import { saveStack, storageKey } from '@/features/undo/undoStack';

// 被 import 时就装好了事务 id 处理器（store/undo.ts 模块级），这里走真实链路：
// fetch 回 X-MT-Transaction-Id → apiRequest → 栈 → sessionStorage

const me = (id: string | null): Me | null =>
  id ? ({ user: { id, name: id, email: null, createdAt: '', source: 'local' }, workspace: null, via: 'session' } as Me) : null;

const reply = (status: number, headers: Record<string, string> = {}, body: unknown = {}) =>
  new Response(status === 204 ? null : JSON.stringify(body), { status, headers });

beforeEach(() => {
  sessionStorage.clear();
  useAuthStore.setState({ me: null });
  useUndoStore.getState().attach(null);
  useUndoStore.getState().clear();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('C1 撤销栈 · 跟着登录态与响应头走', () => {
  it('登录后成功的记录写入（含 204）把事务 id 压栈并写进 sessionStorage；别的接口带头也不入栈', async () => {
    useAuthStore.setState({ me: me('u-1') });
    expect(useUndoStore.getState().userId).toBe('u-1');

    vi.stubGlobal('fetch', vi.fn(async () => reply(201, { 'x-mt-transaction-id': 't-1' }, { id: 'r1' })));
    await http.post('/tables/tb/records', { data: {} });
    vi.stubGlobal('fetch', vi.fn(async () => reply(200, { 'x-mt-transaction-id': 't-2' }, { id: 'r1' })));
    await http.patch('/records/r1', { data: { a: 1 } });
    vi.stubGlobal('fetch', vi.fn(async () => reply(204, { 'x-mt-transaction-id': 't-3' })));
    await http.delete('/records/r1');
    // 带了事务 id 但不是记录写入（比如将来的别的功能）：不入栈
    vi.stubGlobal('fetch', vi.fn(async () => reply(201, { 'x-mt-transaction-id': 't-x' }, {})));
    await http.post('/tables/tb/fields', { name: 'x' });
    // 失败响应即使带了头也不算
    vi.stubGlobal('fetch', vi.fn(async () => reply(500, { 'x-mt-transaction-id': 't-y' }, {})));
    await http.post('/tables/tb/records', { data: {} }).catch(() => undefined);

    const entries = useUndoStore.getState().entries;
    expect(entries.map((e) => [e.id, e.label])).toEqual([
      ['t-1', '新增记录'],
      ['t-2', '修改记录'],
      ['t-3', '删除记录'],
    ]);
    const raw = sessionStorage.getItem(storageKey('u-1'));
    expect(raw).not.toBeNull();
    expect(JSON.parse(raw!).map((e: { id: string }) => e.id)).toEqual(['t-1', 't-2', 't-3']);
  });

  it('没登录不入栈；退出账号清栈（内存 + sessionStorage）；换人各读各的栈', async () => {
    useAuthStore.setState({ me: me('u-1') });
    vi.stubGlobal('fetch', vi.fn(async () => reply(201, { 'x-mt-transaction-id': 't-1' }, {})));
    await http.post('/tables/tb/records', { data: {} });
    expect(useUndoStore.getState().entries).toHaveLength(1);

    // 退出：栈清空、键删掉（C1-4 退出账号清栈）
    useAuthStore.getState().setMe(null);
    expect(useUndoStore.getState().entries).toEqual([]);
    expect(sessionStorage.getItem(storageKey('u-1'))).toBeNull();

    // 没登录时写入不入栈
    vi.stubGlobal('fetch', vi.fn(async () => reply(201, { 'x-mt-transaction-id': 't-2' }, {})));
    await http.post('/tables/tb/records', { data: {} });
    expect(useUndoStore.getState().entries).toEqual([]);

    // 另一个人之前留了栈（同一标签页、没退出就直接换账号）：登录后读自己的，不串
    useUndoStore.getState().attach('u-2');
    useUndoStore.getState().push({ id: 't-9', label: '删除记录', at: Date.now() });
    useAuthStore.getState().setMe(me('u-1'));
    expect(useUndoStore.getState().entries).toEqual([]);
    useAuthStore.getState().setMe(me('u-2'));
    expect(useUndoStore.getState().entries.map((e) => e.id)).toEqual(['t-9']);
  });

  it('logout() 直接清掉存储里的栈：撤销栈所在的路由块没加载（比如在首页退出）也不留', async () => {
    saveStack('u-1', [{ id: 't-1', label: '修改记录', at: Date.now() }]);
    useAuthStore.setState({ me: me('u-1') });
    vi.stubGlobal('fetch', vi.fn(async () => reply(204)));
    await useAuthStore.getState().logout();
    expect(sessionStorage.getItem(storageKey('u-1'))).toBeNull();
    expect(useAuthStore.getState().me).toBeNull();
  });

  it('remove 只拿掉那一条；clear 整栈', () => {
    useUndoStore.getState().attach('u-3');
    useUndoStore.getState().push({ id: 'a', label: '修改记录', at: Date.now() });
    useUndoStore.getState().push({ id: 'b', label: '修改记录', at: Date.now() });
    useUndoStore.getState().remove('a');
    expect(useUndoStore.getState().entries.map((e) => e.id)).toEqual(['b']);
    useUndoStore.getState().remove('nope');
    expect(useUndoStore.getState().entries).toHaveLength(1);
    useUndoStore.getState().clear();
    expect(useUndoStore.getState().entries).toEqual([]);
    expect(sessionStorage.getItem(storageKey('u-3'))).toBeNull();
  });
});
