import { act, cleanup, render } from '@testing-library/react';
import type { Dispatch, SetStateAction } from 'react';
import { App } from 'antd';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { GanttView, Table, UpdateViewInput } from '@/api';
import { ApiError } from '@/api/client';
import { updateView } from '@/api/views';
import { useViewPatch, type ViewPatch } from './useViewPatch';

vi.mock('@/api/views', async (orig) => ({
  ...(await orig<typeof import('@/api/views')>()),
  updateView: vi.fn(),
}));

const base = (over: Partial<GanttView> = {}): GanttView => ({
  id: 'v1', tableId: 't1', type: 'gantt', name: '甘特', position: 1, createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  config: { filter: null, sort: [], startFieldId: 'f1', endFieldId: null, displayFieldId: null, titleFieldIds: [], titleSeparator: ' · ', includeWeekends: false, predecessorFieldId: null },
  lock: { mode: 'collaborative' }, configVersion: 3, ...over,
});

let api: ViewPatch<GanttView> | null = null;
function Harness({ view, setTable }: { view: GanttView; setTable: Dispatch<SetStateAction<Table | null>> }) {
  api = useViewPatch<GanttView>(view, setTable);
  return null;
}

afterEach(cleanup);
beforeEach(() => vi.mocked(updateView).mockReset());

describe('useViewPatch 与视图锁（V4）', () => {
  it('锁着的视图：改动只进页面状态，不发请求；刷新（版本变了）或解锁后回服务端配置', async () => {
    const setTable = vi.fn();
    const { rerender } = render(<App><Harness view={base({ lock: { mode: 'locked' } })} setTable={setTable} /></App>);
    const next = await act(() => api!.patchView({ config: { includeWeekends: true } }));
    expect(updateView).not.toHaveBeenCalled();
    expect(setTable).not.toHaveBeenCalled();
    expect(api!.saving).toBe(false);
    expect((next as GanttView | null)?.config.includeWeekends).toBe(true);
    expect(api!.view.config.includeWeekends).toBe(true);
    // 同一版本内再改一次：在临时状态上继续叠加
    await act(() => api!.patchView({ config: { titleSeparator: '-' } }));
    expect(api!.view.config).toMatchObject({ includeWeekends: true, titleSeparator: '-' });
    // 别人保存了配置（版本 4），页面重取：临时状态作废
    rerender(<App><Harness view={base({ lock: { mode: 'locked' }, configVersion: 4 })} setTable={setTable} /></App>);
    expect(api!.view.config.includeWeekends).toBe(false);
    // 管理员解锁（版本 5，锁回协作）：还是服务端配置
    await act(() => api!.patchView({ config: { includeWeekends: true } }));
    rerender(<App><Harness view={base({ configVersion: 5 })} setTable={setTable} /></App>);
    expect(api!.view.config.includeWeekends).toBe(false);
    expect(updateView).not.toHaveBeenCalled();
  });

  it('没锁的视图：PATCH 带上页面版本，成功后写回表；412 / 409 提示并丢掉本地状态', async () => {
    const setTable = vi.fn();
    const saved = base({ configVersion: 4, updatedAt: '2026-01-02T00:00:00.000Z', config: { ...base().config, includeWeekends: true } });
    vi.mocked(updateView).mockResolvedValueOnce(saved);
    render(<App><Harness view={base()} setTable={setTable} /></App>);
    const next = await act(() => api!.patchView({ config: { includeWeekends: true } }));
    expect(updateView).toHaveBeenCalledWith('v1', { config: { includeWeekends: true }, configVersion: 3 } satisfies UpdateViewInput);
    expect(api!.view.config.includeWeekends).toBe(true);
    expect(api!.view.configVersion).toBe(4);
    expect(setTable).toHaveBeenCalledTimes(1);
    expect(next?.configVersion).toBe(4);

    // 甲手里的版本已过期：服务端 412，本地状态丢掉，界面回到最后一次拿到的服务端视图
    vi.mocked(updateView).mockRejectedValueOnce(new ApiError(412, 'VERSION_CONFLICT', '视图「甘特」的配置已被别人修改，请刷新后重试'));
    const stale = await act(() => api!.patchView({ config: { includeWeekends: false } }));
    expect(stale).toBeNull();
    expect(api!.view.configVersion).toBe(3);

    vi.mocked(updateView).mockRejectedValueOnce(new ApiError(409, 'VIEW_LOCKED', '视图「甘特」已锁定，请先解锁再修改'));
    expect(await act(() => api!.patchView({ name: 'x' }))).toBeNull();
    expect(api!.view.configVersion).toBe(3);
  });
});
