import type { Job, JobStatus } from '@/api/exports';

/** 任务状态的中文名 */
export const JOB_STATUS_LABEL: Record<JobStatus, string> = {
  analyzed: '待确认',
  queued: '排队中',
  running: '进行中',
  done: '已完成',
  failed: '失败',
  discarded: '已丢弃',
  cancelled: '已取消',
};

export const isJobInProgress = (status: JobStatus): boolean => status === 'analyzed' || status === 'queued' || status === 'running';

/** 排队 / 进行中的能取消（做完的取消没意义） */
export const canCancelJob = (job: Pick<Job, 'status'>): boolean => job.status === 'queued' || job.status === 'running';

/** 做完、文件还在的导出才能下 */
export const canDownloadJob = (job: Pick<Job, 'status' | 'jobType' | 'fileDeletedAt'>): boolean =>
  job.jobType === 'export' && job.status === 'done' && !job.fileDeletedAt;

/** 能点「删文件」：做完、文件还在（任务行本身留着当日志，不删行） */
export const canDeleteJob = (job: Pick<Job, 'status' | 'jobType' | 'fileDeletedAt'>): boolean => canDownloadJob(job);

export const humanSize = (bytes: number | null | undefined): string => {
  if (bytes === null || bytes === undefined) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
};

/** 进度条用的百分比；没有总数就不知道百分比 */
export const progressPercent = (p: { processed: number; total: number | null } | null | undefined): number | null =>
  p && p.total ? Math.min(100, Math.max(0, Math.round((p.processed / p.total) * 100))) : null;

/** .ics 导出按事件计数，表格导出按行 */
export const isIcsJob = (job: Pick<Job, 'format'>): boolean => job.format === 'ics';
const unitOf = (job: Pick<Job, 'format'>): string => (isIcsJob(job) ? '个事件' : '行');

/** .ics 完成后的一句：跳过了几条标题不可见 / 为空的事件；没跳过就是空串 */
export const skippedNote = (skipped: number | null | undefined): string =>
  skipped && skipped > 0 ? `，跳过 ${skipped} 条（标题不可见或为空）` : '';

/** 同步导出拿到文件后的那句话：表格按行，.ics 按事件并带跳过条数 */
export const exportedMessage = (format: string, rows: number | null, skipped: number | null = null): string => {
  if (rows === null) return '已导出';
  return format === 'ics' ? `已导出 ${rows} 个事件${skippedNote(skipped)}` : `已导出 ${rows} 行`;
};

/** 一行里跟着状态走的那句话 */
export function jobLine(job: Job): string {
  const unit = unitOf(job);
  const range = isIcsJob(job) && job.range ? `${job.range.from} ~ ${job.range.to}` : '';
  switch (job.status) {
    case 'queued':
    case 'analyzed':
      return '等后台开始处理';
    case 'running':
      return [range || null, job.progress ? `已处理 ${job.progress.processed}${job.progress.total ? ` / ${job.progress.total}` : ''} ${unit}` : '正在处理…'].filter(Boolean).join(' · ');
    case 'done':
      return [
        range || null,
        job.rows !== null ? `${job.rows} ${unit}` : null,
        job.fileDeletedAt ? '文件已删除' : humanSize(job.size) || null,
        isIcsJob(job) ? skippedNote(job.skipped?.noTitle).slice(1) || null : null,
      ]
        .filter(Boolean)
        .join(' · ');
    case 'failed':
      return job.error ?? '失败了';
    case 'discarded':
      return '已丢弃';
    case 'cancelled':
      return '已取消';
    default:
      return '';
  }
}

/** 状态的颜色（文字色） */
export function statusClass(status: JobStatus): string {
  if (status === 'done') return 'text-success';
  if (status === 'failed') return 'text-danger';
  if (isJobInProgress(status)) return 'text-primary';
  return 'text-text-3';
}
