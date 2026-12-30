import type { StorageBackend, StorageJob, StorageJobResult } from '@/api/settings';
import { humanSize } from '@/features/export/jobsModel';

export const BACKEND_LABEL: Record<StorageBackend, string> = { local: '本地目录', s3: 'S3 对象存储' };

export const storageJobTitle = (job: Pick<StorageJob, 'jobType'>): string => (job.jobType === 'storageMigrate' ? '迁移' : '清理');

/** 一行里跟着状态走的那句话（数的是文件，不是行） */
export function storageJobLine(job: Pick<StorageJob, 'jobType' | 'status' | 'progress' | 'error'> & Partial<StorageJobResult>): string {
  switch (job.status) {
    case 'queued':
    case 'analyzed':
      return '等后台开始处理';
    case 'running':
      return job.progress ? `已处理 ${job.progress.processed}${job.progress.total ? ` / ${job.progress.total}` : ''} 个文件` : '正在处理…';
    case 'done': {
      const r = job;
      if (r.failed == null) return '未返回处理结果，请先核对文件';
      const n = job.jobType === 'storageMigrate' ? `拷了 ${r.migrated ?? 0} 个，跳过 ${r.skipped ?? 0} 个` : `删了 ${r.deleted ?? 0} 个`;
      return [n, r.failed > 0 ? `${r.failed} 个失败` : null, humanSize(r.bytes ?? 0) || null].filter(Boolean).join(' · ');
    }
    case 'failed':
      return job.error ?? '失败了';
    case 'cancelled':
      return '已取消';
    default:
      return '';
  }
}

export function storageIssue(job: StorageJob): string | null {
  if (job.status !== 'done') return null;
  if (job.failed == null) return '结果未知';
  if (job.failed === 0) return null;
  return job.total === job.failed ? '全部失败' : '部分失败';
}
