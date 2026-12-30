import { App as AntApp } from 'antd';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '@/api/client';
import type { ExportFile, ExportOutcome } from '@/api/exports';
import { requestExport } from '@/api/exports';
import { ExportMenu } from './ExportMenu';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/exports', async (importOriginal) => ({ ...(await importOriginal<typeof import('@/api/exports')>()), requestExport: vi.fn(), downloadBlob: vi.fn() }));
vi.mock('@/api/client', async (importOriginal) => ({ ...(await importOriginal<typeof import('@/api/client')>()), downloadBlob: vi.fn() }));

const file = (rows: number, skipped: number | null): ExportOutcome => ({
  kind: 'file',
  file: { blob: new Blob(['x']), fileName: '日程-按天-20261225.ics', rows, skipped, jobId: 'j1' } satisfies ExportFile,
});

const openPanel = async (): Promise<void> => {
  fireEvent.click(screen.getByRole('button', { name: '导出' }));
  await screen.findByText('格式');
};

const runButton = (): HTMLElement => document.querySelector('[data-export-run]') as HTMLElement;

afterEach(() => { cleanup(); vi.resetAllMocks(); });

describe('ExportMenu 的 .ics（X1）', () => {
  it('日历视图：选 .ics 后就地改区间，导出后提示实际条数与跳过原因', async () => {
    vi.mocked(requestExport).mockResolvedValue(file(3, 1));
    render(
      <MemoryRouter><AntApp>
        <ExportMenu source={{ baseId: 'b1', viewId: 'v1', calendar: { from: '2026-12-01', to: '2027-01-31' } }} />
      </AntApp></MemoryRouter>,
    );
    await openPanel();
    fireEvent.click(screen.getByRole('radio', { name: 'iCalendar (.ics)' }));
    // 默认当前可见时间段；字段选项不适用
    expect((screen.getByLabelText('导出开始日期') as HTMLInputElement).value).toBe('2026-12-01');
    expect((screen.getByLabelText('导出结束日期') as HTMLInputElement).value).toBe('2027-01-31');
    expect(screen.queryByText('导出哪些字段')).toBeNull();
    expect(screen.getByText(/标题不可见或为空的事件会跳过/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText('导出结束日期'), { target: { value: '2026-12-31' } });
    // 结束早于开始：就地提示，不发请求
    fireEvent.change(screen.getByLabelText('导出开始日期'), { target: { value: '2027-01-05' } });
    fireEvent.click(runButton());
    await screen.findByText('开始日期不能晚于结束日期');
    expect(requestExport).not.toHaveBeenCalled();
    fireEvent.change(screen.getByLabelText('导出开始日期'), { target: { value: '2026-12-01' } });
    fireEvent.click(runButton());
    await waitFor(() => expect(requestExport).toHaveBeenCalledWith('v1', { format: 'ics', from: '2026-12-01', to: '2026-12-31', async: undefined }));
    await screen.findByText('已导出 3 个事件，跳过 1 条（标题不可见或为空）');
  });

  it('.ics 带上当前筛选但不带排序；没跳过就只报条数', async () => {
    vi.mocked(requestExport).mockResolvedValue(file(5, 0));
    const filter = { id: 'f1', conjunction: 'and', nodes: [] } as never;
    render(
      <MemoryRouter><AntApp>
        <ExportMenu source={{ baseId: 'b1', viewId: 'v1', filter, sort: [{ fieldId: 'x', direction: 'asc' }], calendar: { from: '2026-12-27', to: '2027-01-02' } }} />
      </AntApp></MemoryRouter>,
    );
    await openPanel();
    fireEvent.click(screen.getByRole('radio', { name: 'iCalendar (.ics)' }));
    expect(screen.getByText('带上当前的筛选')).toBeTruthy();
    expect(screen.queryByText('带上当前的筛选和排序')).toBeNull();
    fireEvent.click(runButton());
    await waitFor(() => expect(requestExport).toHaveBeenCalledWith('v1', { format: 'ics', from: '2026-12-27', to: '2027-01-02', filter, async: undefined }));
    await screen.findByText('已导出 5 个事件');
  });

  it('.ics 单窗口超过条数上限：不转后台，直接提示服务端的原因', async () => {
    vi.mocked(requestExport).mockRejectedValue(
      new ApiError(413, 'EXPORT_TOO_LARGE', '2026-03-01 到 2026-06-01 之间超过 5000 个事件，请缩小区间或加筛选后再导出', { from: '2026-03-01', to: '2026-06-01', limit: 5000, reason: 'window' }),
    );
    render(
      <MemoryRouter><AntApp>
        <ExportMenu source={{ baseId: 'b1', viewId: 'v1', calendar: { from: '2026-03-01', to: '2026-06-01' } }} />
      </AntApp></MemoryRouter>,
    );
    await openPanel();
    fireEvent.click(screen.getByRole('radio', { name: 'iCalendar (.ics)' }));
    fireEvent.click(runButton());
    await screen.findByText(/超过 5000 个事件/);
    expect(vi.mocked(requestExport)).toHaveBeenCalledTimes(1);
    expect(screen.queryByText('数据较多，转后台处理，完成后通知你。')).toBeNull();
  });

  it('非日历视图没有 .ics 选项；表格导出流程不变', async () => {
    vi.mocked(requestExport).mockResolvedValue({ kind: 'file', file: { blob: new Blob(['x']), fileName: '流水-表格-20261225.csv', rows: 12, skipped: null, jobId: 'j2' } });
    render(<MemoryRouter><AntApp><ExportMenu source={{ baseId: 'b1', viewId: 'v1' }} /></AntApp></MemoryRouter>);
    await openPanel();
    expect(screen.queryByText('iCalendar (.ics)')).toBeNull();
    expect(screen.getByText('导出哪些字段')).toBeTruthy();
    fireEvent.click(runButton());
    await waitFor(() => expect(requestExport).toHaveBeenCalledWith('v1', { format: 'csv', fields: 'visible', async: undefined }));
    await screen.findByText('已导出 12 行');
  });
});
