import { App as AntApp } from 'antd';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { listTrash, restoreTrash, type TrashItem, type TrashList } from '@/api/trash';
import { ApiError } from '@/api/client';
import { emitLive } from '@/features/live/liveBus';
import { useAuthStore } from '@/store/auth';
import type { Me } from '@/api/auth';
import { TrashPanel } from './TrashPanel';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/trash', () => ({ listTrash: vi.fn(), restoreTrash: vi.fn(), purgeTrash: vi.fn() }));

const item = (id: string, name: string): TrashItem => ({
  kind: 'field', id, name, baseId: 'b1', deletedAt: '2026-12-20T08:00:00Z', expiresAt: '2027-01-20T08:00:00Z', deletedBy: null,
});

afterEach(() => { cleanup(); useAuthStore.setState({ me: null }); vi.resetAllMocks(); });

const page = (items: TrashItem[], nextCursor: string | null = null): TrashList => ({ items, page: { nextCursor, limit: 50 } });

describe('回收站', () => {
  it.each(['create', 'purge', 'ready', 'focus'])('工作台回收站收到 %s 后移除其他页面恢复或彻底删除的项', async (op) => {
    vi.mocked(listTrash).mockResolvedValueOnce(page([{ ...item('b1', '采购'), kind: 'base' }])).mockResolvedValue(page([]));
    render(<AntApp><TrashPanel /></AntApp>);
    await screen.findByText('采购');
    act(() => {
      if (op === 'focus') window.dispatchEvent(new Event('focus'));
      else if (op === 'ready') emitLive({ type: 'ready' });
      else emitLive({ type: 'meta.changed', entity: 'base', id: 'b1', baseId: 'b1', tableId: null, op, actor: null });
    });
    await screen.findByText(/工作台回收站是空的/);
    expect(screen.queryByText('采购')).toBeNull();
  });

  it('已展开的第二页有记录被恢复，重取新游标并保留仍有效的项', async () => {
    const row: TrashItem = { ...item('r1', '旧记录'), kind: 'record', tableId: 't1' };
    vi.mocked(listTrash)
      .mockResolvedValueOnce(page([item('1', '备注')], 'old'))
      .mockResolvedValueOnce(page([row]))
      .mockResolvedValueOnce(page([item('1', '备注')], 'new'))
      .mockResolvedValueOnce(page([item('3', '部门')]));
    render(<AntApp><TrashPanel baseId="b1" /></AntApp>);
    fireEvent.click(await screen.findByText('加载更多'));
    await screen.findByText('旧记录');
    act(() => emitLive({ type: 'meta.changed', entity: 'field', op: 'delete', tableId: 't2', baseId: 'b2', id: '1', actor: null }));
    expect(listTrash).toHaveBeenCalledTimes(2);
    act(() => emitLive({ type: 'records.changed', tableId: 't1', recordIds: ['r1'], ops: { update: 1 }, truncated: false, at: '', actor: null }));
    await screen.findByText('部门');
    expect(screen.queryByText('旧记录')).toBeNull();
    expect(screen.getByText('备注')).toBeTruthy();
    expect(listTrash).toHaveBeenLastCalledWith({ baseId: 'b1', limit: 50, cursor: 'new' });
  });

  it('旧的翻页响应不会给重连后的列表追加无效项', async () => {
    let finish!: (value: TrashList) => void;
    vi.mocked(listTrash).mockResolvedValueOnce(page([item('1', '备注')], 'next'))
      .mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce(page([item('3', '部门')]));
    render(<AntApp><TrashPanel baseId="b1" /></AntApp>);
    fireEvent.click(await screen.findByText('加载更多'));
    act(() => emitLive({ type: 'ready' }));
    await screen.findByText('部门');
    await act(async () => finish(page([item('2', '已清理')])));
    expect(screen.queryByText('已清理')).toBeNull();
  });

  it('恢复时条目已不存在，移除旧项并说明原因', async () => {
    useAuthStore.setState({ me: { user: { id: 'u1' }, workspace: { role: 'editor' } } as Me });
    vi.mocked(listTrash).mockResolvedValueOnce(page([item('1', '备注')])).mockResolvedValue(page([]));
    vi.mocked(restoreTrash).mockRejectedValueOnce(new ApiError(404, 'RESOURCE_NOT_FOUND', '字段不存在'));
    render(<AntApp><TrashPanel baseId="b1" /></AntApp>);
    await screen.findByText('备注');
    fireEvent.click(document.querySelector('[data-trash-restore]')!);
    await screen.findByText(/已不在回收站中/);
    expect(screen.queryByText('备注')).toBeNull();
    expect(listTrash).toHaveBeenCalledTimes(2);
  });

  it('用游标加载下一页并保留已有项目', async () => {
    useAuthStore.setState({ me: { user: { id: 'u1' }, workspace: { role: 'admin' } } as Me });
    vi.mocked(listTrash).mockResolvedValueOnce({ items: [item('1', '备注')], page: { limit: 50, nextCursor: 'next' } })
      .mockResolvedValueOnce({ items: [item('2', '金额')], page: { limit: 50, nextCursor: null } });
    render(<AntApp><TrashPanel baseId="b1" /></AntApp>);
    await screen.findByText('备注');
    fireEvent.click(screen.getByText('加载更多'));
    await screen.findByText('金额');
    expect(screen.getByText('备注')).toBeTruthy();
    expect(listTrash).toHaveBeenLastCalledWith({ baseId: 'b1', limit: 50, cursor: 'next' });
    expect(screen.queryByText('加载更多')).toBeNull();
  });

  it('工作台只查询 Base 回收站', async () => {
    vi.mocked(listTrash).mockResolvedValue({ items: [], page: { limit: 50, nextCursor: null } });
    render(<AntApp><TrashPanel /></AntApp>);
    await screen.findByText(/工作台回收站是空的/);
    await waitFor(() => expect(listTrash).toHaveBeenCalledWith({ limit: 50 }));
    expect(screen.queryByLabelText('回收站类型')).toBeNull();
  });
  it('按类型筛选时重新查询第一页', async () => {
    vi.mocked(listTrash).mockResolvedValueOnce({ items: [], page: { limit: 50, nextCursor: null } })
      .mockResolvedValueOnce({ items: [item('1', '备注')], page: { limit: 50, nextCursor: null } });
    render(<AntApp><TrashPanel baseId="b1" /></AntApp>);
    await screen.findByText(/回收站是空的/);
    fireEvent.mouseDown(screen.getByLabelText('回收站类型'));
    fireEvent.click(await screen.findByText('字段'));
    await screen.findByText('备注');
    expect(listTrash).toHaveBeenLastCalledWith({ baseId: 'b1', kind: 'field', limit: 50 });
  });
});
