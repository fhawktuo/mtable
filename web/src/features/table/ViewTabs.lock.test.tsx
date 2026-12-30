import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { useState } from 'react';
import { App } from 'antd';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Me, Table, View, ViewType } from '@/api';
import { lockView } from '@/api/views';
import { useAuthStore } from '@/store/auth';
import { ViewTabs } from './ViewTabs';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/views', async (orig) => ({
  ...(await orig<typeof import('@/api/views')>()),
  lockView: vi.fn(),
}));

const view = (id: string, type: ViewType, name: string, position: number, over: Partial<View> = {}): View =>
  ({ id, tableId: 't1', type, name, position, createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z', lock: { mode: 'collaborative' }, configVersion: 1, ...over }) as View;

const table = (views: View[]): Table =>
  ({ id: 't1', baseId: 'b1', name: '订单', position: 1, createdAt: '', updatedAt: '', fields: [], views } as unknown as Table);

function Host({ initial }: { initial: Table }) {
  const [t, setT] = useState(initial);
  return <ViewTabs table={t} view={t.views[0] ?? null} setTable={(update) => setT((prev) => update(prev) ?? prev)} />;
}

const setRole = (role: NonNullable<Me['workspace']>['role']) => useAuthStore.setState({ me: { user: { id: 'u1' }, workspace: { role } } as Me });
const openMenu = async (name: string) => {
  fireEvent.click(screen.getByRole('button', { name: `视图 ${name} 的菜单` }));
  return screen.findByRole('menu');
};
const menuItem = (menu: HTMLElement, label: string) => [...menu.querySelectorAll('[role="menuitem"]')].find((el) => el.textContent?.trim() === label) as HTMLElement;

afterEach(cleanup);
beforeEach(() => {
  vi.mocked(lockView).mockReset();
  vi.mocked(lockView).mockImplementation(async (_id, mode) => ({ lock: mode === 'locked' ? { mode, lockedBy: 'u1', lockedAt: '2026-01-02T00:00:00.000Z' } : { mode }, canConfigure: mode !== 'locked' }));
});

describe('视图条的锁（V4）', () => {
  it('管理员菜单里有「锁定视图」：点了写回锁与版本、标签出锁图标、不能再拖；再点「解锁视图」恢复', async () => {
    setRole('admin');
    const grid = view('v1', 'grid', '表格', 1);
    const kanban = view('v2', 'kanban', '看板', 2);
    render(<MemoryRouter><App><Host initial={table([grid, kanban])} /></App></MemoryRouter>);
    expect(document.querySelector('[data-view-lock]')).toBeNull();
    expect(screen.getByRole('tab', { name: /表格/ }).getAttribute('draggable')).toBe('true');

    const menu = await openMenu('表格');
    expect(menuItem(menu, '解锁视图')).toBeUndefined();
    fireEvent.click(menuItem(menu, '锁定视图'));
    await waitFor(() => expect(document.querySelector('[data-view-id="v1"] [data-view-lock="locked"]')).not.toBeNull());
    expect(lockView).toHaveBeenCalledWith('v1', 'locked');
    expect(screen.getByRole('tab', { name: /表格/ }).getAttribute('draggable')).toBe('false');
    // 看板不受影响
    expect(document.querySelector('[data-view-id="v2"] [data-view-lock]')).toBeNull();

    // 锁着：重命名 / 删除 / 左移右移 / 公开链接都不可用，只有「解锁视图」
    cleanup();
    const lockedGrid = view('v1', 'grid', '表格', 1, { lock: { mode: 'locked', lockedBy: 'u1' }, configVersion: 4 });
    render(<MemoryRouter><App><Host initial={table([lockedGrid, kanban])} /></App></MemoryRouter>);
    const menu2 = await openMenu('表格');
    expect(menuItem(menu2, '锁定视图')).toBeUndefined();
    for (const label of ['重命名', '左移', '右移', '公开链接…', '删除']) expect(menuItem(menu2, label).getAttribute('aria-disabled')).toBe('true');
    expect(menuItem(menu2, '复制视图…').getAttribute('aria-disabled')).not.toBe('true');
    fireEvent.click(menuItem(menu2, '解锁视图'));
    await waitFor(() => expect(lockView).toHaveBeenLastCalledWith('v1', 'collaborative'));
    await waitFor(() => expect(document.querySelector('[data-view-lock]')).toBeNull());
  });

  it('相邻那个视图锁着时移不动；编辑者没有锁的入口，但锁图标照样显示', async () => {
    setRole('editor');
    const grid = view('v1', 'grid', '表格', 1);
    const kanban = view('v2', 'kanban', '看板', 2, { lock: { mode: 'locked', lockedBy: 'u1' } });
    const form = view('v3', 'form', '表单', 3);
    render(<MemoryRouter><App><Host initial={table([grid, kanban, form])} /></App></MemoryRouter>);
    expect(document.querySelector('[data-view-id="v2"] [data-view-lock="locked"]')).not.toBeNull();
    const menu = await openMenu('表格');
    expect(menuItem(menu, '锁定视图')).toBeUndefined();
    expect(menuItem(menu, '解锁视图')).toBeUndefined();
    expect(menuItem(menu, '右移').getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: '视图 表单 的菜单' }));
    // 先前打开的那个菜单还留在文档里，取最新的
    const menu3 = (await screen.findAllByRole('menu')).at(-1)!;
    expect(menuItem(menu3, '左移').getAttribute('aria-disabled')).toBe('true');
    expect(menuItem(menu3, '右移').getAttribute('aria-disabled')).toBe('true'); // 已经是最后一个
    expect(lockView).not.toHaveBeenCalled();
  });
});
