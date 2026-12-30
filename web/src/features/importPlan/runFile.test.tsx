import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { http } from '@/api/client';
import { uploadImport, type ImportJob } from '@/api/imports';
import { plansApi, type ImportPlan, type PlanRun } from '@/api/importPlans';
import { RunFileModal } from '@/features/automation/RunFileModal';
import { RunPlanModal } from './RunPlanModal';

vi.mock('@/api/imports', () => ({ uploadImport: vi.fn() }));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

function job(id: string): ImportJob {
  return { id, fileName: id + '.csv', sheets: [{ index: 2, name: '明细', rows: 1, columns: [{ name: '标题' }] }] } as ImportJob;
}

function modal(kind: string) {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} }));
  const remove = vi.spyOn(http, 'delete').mockResolvedValue(undefined);
  const start = vi.spyOn(plansApi, 'start').mockResolvedValue({ id: 'run' } as PlanRun);
  const run = vi.fn().mockResolvedValue(undefined);
  const close = vi.fn();
  const plan = { id: 'p', name: '导入', baseId: 'b', version: 1,
    published: { steps: [], mappings: [{ source: '标题', fieldId: 'title' }] } } as unknown as ImportPlan;
  const { unmount } = render(kind === '自动化'
    ? <RunFileModal baseId="b" steps={[]} tables={[]} onClose={close} onRun={run} />
    : <RunPlanModal plan={plan} open onClose={close} onStarted={close} />);
  const select = (name: string) => fireEvent.change(document.querySelector('input[type=file]')!, {
    target: { files: [new File(['x'], name + '.csv')] },
  });
  const button = () => screen.queryByText(kind === '自动化' ? '运行自动化' : '生成预览')?.closest('button');
  return { remove, start, run, close, select, button, unmount };
}

it.each(['自动化', '旧导入方案'])('%s 换文件失败清空原任务，重新选择后只能提交新任务', async (kind) => {
  vi.mocked(uploadImport).mockResolvedValueOnce(job('first')).mockRejectedValueOnce(new Error('空文件')).mockResolvedValueOnce(job('next'));
  const { remove, start, run, close, select, button, unmount } = modal(kind);
  select('first');
  await screen.findByText(/first\.csv/);
  expect(button()?.disabled).toBe(false);
  select('empty');
  await screen.findByText('空文件');
  expect(remove).toHaveBeenCalledWith('/imports/first');
  expect(screen.queryByText(/first\.csv|明细 · 1 行/)).toBeNull();
  expect(!button() || button()?.disabled).toBe(true);
  expect(run).not.toHaveBeenCalled();
  expect(start).not.toHaveBeenCalled();
  select('next');
  await screen.findByText(/next\.csv/);
  fireEvent.click(button()!);
  await waitFor(() => expect(close).toHaveBeenCalledOnce());
  if (kind === '自动化') expect(run).toHaveBeenCalledWith(expect.objectContaining({ importId: 'next', sheet: 2 }));
  else expect(start).toHaveBeenCalledWith('p', 'next', 2, { 标题: '标题' }, false);
  unmount();
  expect(remove).toHaveBeenCalledOnce();
});

it('上传中离开页面，收到迟到的临时文件时释放一次', async () => {
  let finish!: (value: ImportJob) => void;
  vi.mocked(uploadImport).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const { select, remove, unmount } = modal('自动化');
  select('late');
  await waitFor(() => expect(uploadImport).toHaveBeenCalledOnce());
  unmount();
  await act(async () => finish(job('late')));
  expect(remove).toHaveBeenCalledOnce();
  expect(remove).toHaveBeenCalledWith('/imports/late');
});

it('取消运行后立即释放未消费的临时文件，卸载不重复清理', async () => {
  vi.mocked(uploadImport).mockResolvedValueOnce(job('unused'));
  const { select, remove, close, unmount } = modal('旧导入方案');
  select('unused');
  await screen.findByText(/unused\.csv/);
  fireEvent.click(screen.getByRole('button', { name: /取\s*消/ }));
  expect(close).toHaveBeenCalledOnce();
  expect(remove).toHaveBeenCalledWith('/imports/unused');
  unmount();
  expect(remove).toHaveBeenCalledOnce();
});

it('运行提交后离开页面，不删除正在消费的文件', async () => {
  vi.mocked(uploadImport).mockResolvedValueOnce(job('running'));
  let finish!: () => void;
  const { select, remove, run, close, button, unmount } = modal('自动化');
  run.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
  select('running');
  await screen.findByText(/running\.csv/);
  fireEvent.click(button()!);
  unmount();
  await act(async () => finish());
  expect(remove).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
});
