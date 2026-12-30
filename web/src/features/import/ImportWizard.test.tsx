import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import { MemoryRouter } from 'react-router';
import type { Table } from '@/api/types';
import { commitImport, getImport, uploadImport, type ImportJob } from '@/api/imports';
import { deleteJob } from '@/api/exports';
import { emitLive } from '@/features/live/liveBus';
import { ImportWizard } from './ImportWizard';

// jsdom 里没有这些浏览器 API（antd 的 Modal / Tabs / Select 都要用）
if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = ((q: string) => ({ matches: false, media: q, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
}
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

const table: Table = {
  id: 't1', baseId: 'b1', name: '流水', description: null, primaryFieldId: 'f-title', position: 1024, createdAt: '', updatedAt: '', views: [],
  fields: [
    { id: 'f-title', tableId: 't1', name: '标题', type: 'singleLineText', options: null, isPrimary: true, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 1, createdAt: '', updatedAt: '' },
  ],
} as unknown as Table;

const job = {
  id: 'j1',
  status: 'analyzed',
  fileName: '两月.xlsx',
  sheets: [
    { index: 0, name: '一月', rows: 1, columns: [
      { index: 0, name: '标题', suggestedType: 'singleLineText', sample: ['甲'], distinct: 1, suggestedChoices: [] },
      { index: 1, name: '备注', suggestedType: 'longText', sample: ['文本'], distinct: 1, suggestedChoices: [] },
    ] },
    { index: 1, name: '二月', rows: 1, columns: [
      { index: 0, name: '标题', suggestedType: 'singleLineText', sample: ['乙'], distinct: 1, suggestedChoices: [] },
      { index: 1, name: '备注', suggestedType: 'number', sample: ['22'], distinct: 1, suggestedChoices: [] },
    ] },
  ],
} as unknown as ImportJob;

vi.mock('@/api', () => ({ listTables: async () => ({ items: [table] }) }));
vi.mock('@/api/imports', () => ({ commitImport: vi.fn(), getImport: vi.fn(), uploadImport: vi.fn() }));
vi.mock('@/api/exports', () => ({ deleteJob: vi.fn() }));
vi.mock('@/features/export/ExportMenu', () => ({ jobsPath: () => '/jobs' }));

const renderWizard = () =>
  render(
    <MemoryRouter>
      <App>
        <ImportWizard baseId="b1" preferredTableId="t1" initialJob={job} onClose={() => undefined} />
      </App>
    </MemoryRouter>,
  );

const clashPanel = (): HTMLElement | null => document.querySelector('[data-import-clash]');

describe('导入向导：同名但类型不一样的列', () => {
  it('先把冲突摆出来让人选，不自己改名；选「合成一个字段」后提示消失', async () => {
    renderWizard();
    const panel = await waitFor(() => {
      const el = clashPanel();
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    expect(panel.textContent).toContain('「一月」多行文本、「二月」数字 都叫「备注」，类型不一样');
    // 没选之前不许提交（校验里挂着这条）
    expect(document.body.textContent).toContain('先定一下合不合并');
    fireEvent.click(screen.getByText(/合成一个字段/));
    await waitFor(() => expect(clashPanel()).toBeNull());
    expect(document.body.textContent).not.toContain('先定一下合不合并');
  });

  it('选「另建一列」后直接改名，回车应用', async () => {
    renderWizard();
    await waitFor(() => expect(clashPanel()).not.toBeNull());
    fireEvent.click(screen.getByText(/「二月」另建一列/));
    const input = await screen.findByRole('textbox', { name: '新字段的名字' }) as HTMLInputElement;
    expect(input.value).toBe('备注 (二月)');
    fireEvent.change(input, { target: { value: '备注（二月）' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(clashPanel()).toBeNull());
  });
});

describe('导入向导：拖放文件', () => {
  it('拒绝不支持的文件，并允许拖入 CSV 后继续分析', async () => {
    render(<MemoryRouter><App><ImportWizard baseId="b1" onClose={() => undefined} /></App></MemoryRouter>);
    const drop = await waitFor(() => {
      const el = document.querySelector('[data-import-drop]');
      expect(el).not.toBeNull();
      return el!;
    });
    const analyze = document.querySelector('[data-import-analyze]') as HTMLButtonElement;
    fireEvent.drop(drop, { dataTransfer: { files: [new File(['x'], 'notes.pdf')] } });
    expect(analyze.disabled).toBe(true);
    fireEvent.drop(drop, { dataTransfer: { files: [new File(['标题\n任务'], '任务.csv')] } });
    await waitFor(() => expect(analyze.disabled).toBe(false));
    expect(drop.textContent).toContain('任务.csv');
  });
});

describe('导入向导的任务生命周期', () => {
  const analyzed = { ...job, syncRows: 1, sheets: [{ ...job.sheets[0]!, rows: 2 }] };
  const queued: ImportJob = { ...analyzed, status: 'queued' };
  const done: ImportJob = {
    ...queued, status: 'done',
    result: { tables: [], errors: [], errorsTruncated: false, aborted: false },
  };
  const changed = { type: 'jobs.changed', jobType: 'import', jobId: job.id, baseId: 'b1', status: 'running', progress: null } as const;
  beforeEach(() => { vi.mocked(getImport).mockResolvedValue(queued); });

  async function openOptions() {
    const close = vi.fn();
    render(<MemoryRouter><App><ImportWizard baseId="b1" preferredTableId="t1" initialJob={analyzed} onClose={close} /></App></MemoryRouter>);
    await waitFor(() => expect(document.querySelector('[data-import-map]')).not.toBeNull());
    fireEvent.click(document.querySelector('[data-import-next]')!);
    expect(document.body.textContent).toContain('超过同步上限 1 行');
    expect((screen.getByRole('radio', { name: /仅同步导入可用/ }) as HTMLInputElement).disabled).toBe(true);
    return close;
  }

  it('完成通知先于异步提交响应到达时，进入结果页立即补读', async () => {
    vi.mocked(commitImport).mockImplementationOnce(async () => {
      emitLive({ ...changed, status: 'done' });
      return { sync: false, job: queued };
    });
    vi.mocked(getImport).mockResolvedValueOnce(done);
    const close = await openOptions();
    fireEvent.click(document.querySelector('[data-import-start]')!);
    await waitFor(() => expect(document.querySelector('[data-import-result]')).not.toBeNull());
    expect(getImport).toHaveBeenCalledTimes(1);
    expect(getImport).toHaveBeenCalledWith(queued.id);
    fireEvent.click(document.querySelector('[data-import-done]')!);
    expect(close).toHaveBeenCalledWith(done);
    expect(deleteJob).not.toHaveBeenCalled();
  });

  it('重连后补上错过的终态，延迟的进行中响应和后续推送不能覆盖', async () => {
    let resolve!: (job: ImportJob) => void;
    vi.mocked(commitImport).mockResolvedValueOnce({ sync: false, job: queued });
    vi.mocked(getImport)
      .mockResolvedValueOnce(queued)
      .mockReturnValueOnce(new Promise((finish) => { resolve = finish; }))
      .mockResolvedValueOnce(done);
    const close = await openOptions();
    fireEvent.click(document.querySelector('[data-import-start]')!);
    await waitFor(() => expect(getImport).toHaveBeenCalledTimes(1));
    act(() => emitLive({ ...changed, jobId: 'other' }));
    expect(getImport).toHaveBeenCalledTimes(1);
    act(() => emitLive(changed));
    expect(getImport).toHaveBeenCalledTimes(2);
    await act(async () => emitLive({ type: 'ready' }));
    expect(document.querySelector('[data-import-result]')).not.toBeNull();
    await act(async () => resolve({ ...queued, status: 'running' }));
    act(() => { emitLive(changed); emitLive({ type: 'ready' }); });
    expect(getImport).toHaveBeenCalledTimes(3);
    expect(document.querySelector('[data-import-async]')).toBeNull();
    fireEvent.click(document.querySelector('[data-import-done]')!);
    expect(close).toHaveBeenCalledWith(done);
    expect(deleteJob).not.toHaveBeenCalled();
  });

  it.each(['关闭', '完成', 'Esc'])('提交转后台后点%s只关闭向导', async (action) => {
    vi.mocked(commitImport).mockResolvedValueOnce({ sync: false, job: queued });
    const close = await openOptions();
    fireEvent.click(document.querySelector('[data-import-start]')!);
    await waitFor(() => expect(document.querySelector('[data-import-async]')).not.toBeNull());
    if (action === 'Esc') fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape', keyCode: 27 });
    else fireEvent.click(document.querySelector(action === '完成' ? '[data-import-done]' : '.ant-modal-close')!);
    expect(close).toHaveBeenCalledWith(queued);
    expect(deleteJob).not.toHaveBeenCalled();
  });

  it('提交仍未返回时，Esc 不放弃任务', async () => {
    let resolve!: (value: { sync: boolean; job: ImportJob }) => void;
    vi.mocked(commitImport).mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
    const close = await openOptions();
    fireEvent.click(document.querySelector('[data-import-start]')!);
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape', keyCode: 27 });
    expect(close).not.toHaveBeenCalled();
    expect(deleteJob).not.toHaveBeenCalled();
    resolve({ sync: false, job: queued });
    await waitFor(() => expect(document.querySelector('[data-import-done]')).not.toBeNull());
  });

  it('未提交时只放弃分析中的任务', async () => {
    vi.mocked(deleteJob).mockResolvedValueOnce(undefined);
    await openOptions();
    fireEvent.click(document.querySelector('.ant-modal-close')!);
    expect(deleteJob).toHaveBeenCalledWith(analyzed, true);
  });

  it('多个 sheet 导入同一表时按表合并已写和回滚行数', async () => {
    const row = { tableId: 't1', name: '流水', inserted: 0, skipped: 0, createdFields: 0, createdChoices: 0 };
    const result = {
      aborted: true, errors: [], errorsTruncated: false,
      tables: [{ ...row, tableId: 't2', name: '已完成', inserted: 2 }, { ...row, rolledBack: 1 }, { ...row, rolledBack: 3 }],
    };
    vi.mocked(commitImport).mockResolvedValueOnce({ sync: true, job: { ...analyzed, status: 'done', result } });
    await openOptions();
    fireEvent.click(document.querySelector('[data-import-start]')!);
    await waitFor(() => expect(document.querySelectorAll('[data-import-table-result]')).toHaveLength(2));
    act(() => emitLive({ type: 'ready' }));
    expect(getImport).not.toHaveBeenCalled();
    expect(document.body.textContent).toContain('导入 2 行，回滚 4 行，遇错中止');
    expect(document.body.textContent).toContain('回滚 4 行');
    expect(document.body.textContent).not.toContain('一行都没写');
  });

  it('预览上更改分隔符会重新上传并按新分析结果映射', async () => {
    const file = new File(['标题,备注;金额\n甲,乙;123'], '测试.csv');
    vi.mocked(uploadImport).mockResolvedValueOnce({ ...analyzed, delimiter: ',' }).mockResolvedValueOnce({ ...analyzed, delimiter: ';', id: 'second' });
    render(<MemoryRouter><App><ImportWizard baseId="b1" onClose={() => undefined} /></App></MemoryRouter>);
    fireEvent.drop(document.querySelector('[data-import-drop]')!, { dataTransfer: { files: [file] } });
    fireEvent.click(document.querySelector('[data-import-analyze]')!);
    const input = await screen.findByRole('combobox', { name: '预览分隔符' });
    fireEvent.mouseDown(input);
    fireEvent.click(await screen.findByText('分号'));
    await waitFor(() => expect(uploadImport).toHaveBeenLastCalledWith('b1', file, ';'));
  });
});
