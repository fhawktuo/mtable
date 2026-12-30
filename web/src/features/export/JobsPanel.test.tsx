import { App as AntApp } from 'antd';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Job } from '@/api/exports';
import { deleteJob, listJobs } from '@/api/exports';
import { emitLive } from '@/features/live/liveBus';
import { JobsPanel } from './JobsPanel';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/exports', () => ({ listJobs: vi.fn(), deleteJob: vi.fn(), downloadExport: vi.fn(), downloadBlob: vi.fn() }));
vi.mock('@/features/import/ImportWizard', () => ({ ImportWizard: () => null }));

const job = (id: string, fileName: string): Job => ({
  id, fileName, jobType: 'export', baseId: 'b1', requestedBy: { id: 'u1', kind: 'user', name: '张三' },
  status: 'done', rows: 10, progress: null, size: 100, error: null, createdAt: '2026-12-20T08:00:00Z', expiresAt: null, finishedAt: null,
});

afterEach(() => { cleanup(); vi.resetAllMocks(); });

describe('导入导出任务', () => {
  it('重连刷新任务，迟到的进行中响应不会撤掉下载按钮', async () => {
    const done = job('1', '报表.csv');
    const running = { items: [{ ...done, status: 'running' as const }] };
    let resolve!: (value: typeof running) => void;
    vi.mocked(listJobs)
      .mockResolvedValueOnce(running)
      .mockReturnValueOnce(new Promise((finish) => { resolve = finish; }))
      .mockResolvedValueOnce({ items: [done] });
    render(<MemoryRouter><AntApp><JobsPanel baseId="b1" /></AntApp></MemoryRouter>);
    await screen.findByText('进行中');
    const changed = { type: 'jobs.changed', jobType: 'export', jobId: '1', status: 'running', progress: null } as const;
    act(() => emitLive({ ...changed, baseId: 'b2' }));
    expect(listJobs).toHaveBeenCalledTimes(1);
    act(() => emitLive({ ...changed, baseId: 'b1' }));
    await act(async () => emitLive({ type: 'ready' }));
    expect(listJobs).toHaveBeenCalledTimes(3);
    expect(document.querySelector('[data-job-download]')).not.toBeNull();
    await act(async () => resolve(running));
    expect(document.querySelector('[data-job-download]')).not.toBeNull();
    expect(document.querySelector('[data-job-cancel]')).toBeNull();
  });

  it('搜索和清除筛选后仍能查看任务', async () => {
    vi.mocked(listJobs).mockResolvedValue({ items: [job('1', '账单.xlsx'), job('2', '报表.csv')] });
    render(<MemoryRouter><AntApp><JobsPanel baseId="b1" /></AntApp></MemoryRouter>);
    await screen.findByText('账单.xlsx');
    fireEvent.change(screen.getByLabelText('搜索任务'), { target: { value: '账单' } });
    expect(screen.queryByText('报表.csv')).toBeNull();
    fireEvent.change(screen.getByLabelText('搜索任务'), { target: { value: '没有' } });
    expect(screen.getByText('没有符合筛选条件的任务。')).toBeTruthy();
    fireEvent.click(screen.getByText('清除筛选'));
    expect(screen.getByText('报表.csv')).toBeTruthy();
  });

  it('删除文件前确认，完成后重新加载', async () => {
    vi.mocked(listJobs).mockResolvedValueOnce({ items: [job('1', '账单.xlsx')] })
      .mockResolvedValueOnce({ items: [{ ...job('1', '账单.xlsx'), fileDeletedAt: '2026-12-21T08:00:00Z' }] });
    vi.mocked(deleteJob).mockResolvedValue();
    render(<MemoryRouter><AntApp><JobsPanel baseId="b1" /></AntApp></MemoryRouter>);
    await screen.findByText('账单.xlsx');
    fireEvent.click(screen.getByText('删除文件'));
    expect(deleteJob).not.toHaveBeenCalled();
    await screen.findByText('删除任务文件？');
    const confirmation = document.querySelector('.ant-popconfirm-buttons') as HTMLElement;
    fireEvent.click(within(confirmation).getByText('删除文件'));
    await waitFor(() => expect(deleteJob).toHaveBeenCalledWith(expect.objectContaining({ id: '1' })));
    await screen.findByText(/文件已删除/);
  });

  it('请求失败后可以重试', async () => {
    vi.mocked(listJobs).mockRejectedValueOnce(new Error('网络故障')).mockResolvedValueOnce({ items: [] });
    render(<MemoryRouter><AntApp><JobsPanel baseId="b1" /></AntApp></MemoryRouter>);
    await screen.findByText(/加载失败：网络故障/);
    fireEvent.click(screen.getByText('重试'));
    await screen.findByText(/还没有导入或导出任务/);
  });
});
