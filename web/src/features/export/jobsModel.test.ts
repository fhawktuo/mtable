import { describe, expect, it } from 'vitest';
import type { Job } from '@/api/exports';
import { canCancelJob, canDeleteJob, canDownloadJob, exportedMessage, humanSize, isJobInProgress, jobLine, progressPercent } from './jobsModel';

const job = (patch: Partial<Job>): Job => ({
  id: 'j1', jobType: 'export', baseId: 'b', fileName: '流水-表格-20261211.csv', requestedBy: { id: 'u', kind: 'user', name: '阿明' },
  status: 'queued', rows: null, progress: null, size: null, error: null, createdAt: '2026-12-11T00:00:00Z', finishedAt: null, expiresAt: null,
  ...patch,
});

describe('jobsModel', () => {
  it('哪些状态算进行中、能取消、能下、能删', () => {
    expect(['analyzed', 'queued', 'running'].every((s) => isJobInProgress(s as never))).toBe(true);
    expect(isJobInProgress('done')).toBe(false);
    expect(canCancelJob(job({ status: 'running' }))).toBe(true);
    expect(canCancelJob(job({ status: 'done' }))).toBe(false);
    expect(canDownloadJob(job({ status: 'done' }))).toBe(true);
    expect(canDownloadJob(job({ status: 'done', jobType: 'import' }))).toBe(false);
    expect(canDownloadJob(job({ status: 'done', fileDeletedAt: '2026-12-12T00:00:00Z' }))).toBe(false);
    expect(canDeleteJob(job({ status: 'done' }))).toBe(true);
    expect(canDeleteJob(job({ status: 'failed' }))).toBe(false);
    expect(canDeleteJob(job({ status: 'queued' }))).toBe(false);
  });

  it('状态行：做完给行数与大小，进行中给进度，失败给原因', () => {
    expect(jobLine(job({ status: 'done', rows: 1234, size: 190_464 }))).toBe('1234 行 · 186 KB');
    expect(jobLine(job({ status: 'done', rows: 1234, size: 190_464, fileDeletedAt: '2026-12-12T00:00:00Z' }))).toBe('1234 行 · 文件已删除');
    expect(jobLine(job({ status: 'running', progress: { processed: 3000, total: 12000 } }))).toBe('已处理 3000 / 12000 行');
    expect(jobLine(job({ status: 'running', progress: { processed: 3, total: null } }))).toBe('已处理 3 行');
    expect(jobLine(job({ status: 'failed', error: '文件存储不可用' }))).toBe('文件存储不可用');
    expect(jobLine(job({ status: 'queued' }))).toBe('等后台开始处理');
  });

  it('大小与百分比', () => {
    expect(humanSize(null)).toBe('');
    expect(humanSize(0)).toBe('0 B');
    expect(humanSize(1023)).toBe('1023 B');
    expect(humanSize(1536)).toBe('2 KB');
    expect(humanSize(1.5 * 1024 * 1024)).toBe('1.5 MB');
    expect(progressPercent({ processed: 2500, total: 10000 })).toBe(25);
    expect(progressPercent({ processed: 3, total: null })).toBeNull();
    expect(progressPercent(null)).toBeNull();
  });

  it('状态行：.ics 任务按事件计，带区间和跳过条数（X1）', () => {
    const ics = job({
      status: 'done', format: 'ics', fileName: '日程-按天-20261225.ics', rows: 3, size: 4096,
      range: { from: '2026-11-01', to: '2027-01-31' }, skipped: { noTitle: 1 },
    });
    expect(jobLine(ics)).toBe('2026-11-01 ~ 2027-01-31 · 3 个事件 · 4 KB · 跳过 1 条（标题不可见或为空）');
    expect(jobLine({ ...ics, skipped: { noTitle: 0 } })).toBe('2026-11-01 ~ 2027-01-31 · 3 个事件 · 4 KB');
    expect(jobLine({ ...ics, skipped: null, fileDeletedAt: '2026-12-26T00:00:00Z' })).toBe('2026-11-01 ~ 2027-01-31 · 3 个事件 · 文件已删除');
    expect(jobLine({ ...ics, status: 'running', progress: { processed: 2, total: null } })).toBe('2026-11-01 ~ 2027-01-31 · 已处理 2 个事件');
    expect(jobLine({ ...ics, status: 'failed', error: '2026-03-01 到 2026-03-31 之间超过 5000 个事件，请缩小区间或加筛选后再导出' }))
      .toBe('2026-03-01 到 2026-03-31 之间超过 5000 个事件，请缩小区间或加筛选后再导出');
    // 表格导出不受影响
    expect(jobLine(job({ status: 'done', rows: 3, size: 4096 }))).toBe('3 行 · 4 KB');
  });

  it('同步导出后的提示：表格按行，.ics 按事件并带跳过条数', () => {
    expect(exportedMessage('csv', 12, null)).toBe('已导出 12 行');
    expect(exportedMessage('xlsx', null, null)).toBe('已导出');
    expect(exportedMessage('ics', 3, 0)).toBe('已导出 3 个事件');
    expect(exportedMessage('ics', 3, 1)).toBe('已导出 3 个事件，跳过 1 条（标题不可见或为空）');
  });
});
