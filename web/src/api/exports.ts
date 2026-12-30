import { ApiError, errorFromResponse, http } from './client';
import type { FilterGroup, SortItem } from './types';

/** 导出与任务（合同 API-M5 §2）：导入 / 导出共用一张任务表；.ics 见 §2.3（只有日历视图） */
export type ExportFormat = 'csv' | 'xlsx' | 'ics';
export type ExportFields = 'visible' | 'all';

export interface ExportRequest {
  format?: ExportFormat;
  fields?: ExportFields;
  /** 不传 = 用视图保存的筛选；传 null = 不用筛选；传了以这里为准 */
  filter?: FilterGroup | null;
  sort?: SortItem[] | null;
  timeZone?: string;
  /** XLSX 只有异步：传 false 也回 202 */
  async?: boolean;
  /** .ics 必填：闭区间 YYYY-MM-DD；默认当前可见时间段（合同 §2.3） */
  from?: string;
  to?: string;
}

/** import / export 挂在 Base 上；storageMigrate / storageCleanup 是系统任务（合同 API-M9 §2.4），baseId 为 null */
export type JobType = 'import' | 'export' | 'storageMigrate' | 'storageCleanup';
export type JobStatus = 'analyzed' | 'queued' | 'running' | 'done' | 'failed' | 'discarded' | 'cancelled';

export interface JobProgress {
  processed: number;
  total: number | null;
}

export interface Job {
  id: string;
  jobType: JobType;
  /** 系统任务没有 */
  baseId: string | null;
  tableId?: string | null;
  viewId?: string | null;
  fileName: string;
  requestedBy: { id: string | null; kind: string; name: string | null };
  status: JobStatus;
  rows: number | null;
  progress: JobProgress | null;
  size: number | null;
  error: string | null;
  createdAt: string;
  startedAt?: string | null;
  finishedAt: string | null;
  /** 结果文件的保留期；没有文件 = null */
  expiresAt: string | null;
  /** 文件已经不在了（到期自动删，或点了「删文件」）；任务行留着当日志 */
  fileDeletedAt?: string;
  /** 导出任务独有 */
  format?: ExportFormat;
  fields?: ExportFields;
  /** .ics 导出独有：导出的区间，以及标题不可见 / 为空而跳过的条数 */
  range?: { from: string; to: string } | null;
  skipped?: { noTitle: number } | null;
  /** 导入任务独有（详见 imports.ts） */
  result?: ImportJobResult | null;
}

/** 导入做完的结果（合同 API-M5 §1.2） */
export interface ImportJobResult {
  tables: { tableId: string; name: string; inserted: number; skipped: number; rolledBack?: number; createdFields: number; createdChoices: number; createdLinkedRecords?: number }[];
  errors: { sheet: number; row: number; column: string; reason: string; raw: string }[];
  errorsTruncated: boolean;
  /** onError = abort 时有错，出错的表整体回滚 */
  aborted?: boolean;
}

export interface JobList {
  items: Job[];
}

export interface ExportFile {
  blob: Blob;
  fileName: string;
  rows: number | null;
  /** .ics：标题不可见或为空而没写进文件的事件数（X-Export-Skipped）；表格导出为 null */
  skipped: number | null;
  /** 同步导出也留一行任务（再下一次、看记录），响应头 X-Export-Job */
  jobId: string | null;
}

export type ExportOutcome = { kind: 'file'; file: ExportFile } | { kind: 'job'; job: Job };

function fileNameFromDisposition(raw: string | null): string | null {
  if (!raw) return null;
  const star = /filename\*=UTF-8''([^;]+)/i.exec(raw);
  if (star) {
    try {
      return decodeURIComponent(star[1]!);
    } catch {
      // 解不开就用 ASCII 回退名
    }
  }
  const plain = /filename="?([^";]+)"?/i.exec(raw);
  return plain ? plain[1]! : null;
}

/**
 * 导出：CSV / .ics 且 async=false 时服务端直接回文件流，这里拿成 blob；其余回 202 + 任务。
 * 超过同步上限 → 抛 ApiError(EXPORT_TOO_LARGE)，调用方改异步再发。
 */
export async function requestExport(viewId: string, input: ExportRequest = {}): Promise<ExportOutcome> {
  const path = `/views/${viewId}/export`;
  let res: Response;
  try {
    res = await fetch('/api/v1' + path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
      body: JSON.stringify(input),
      credentials: 'same-origin',
    });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    throw new ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试');
  }
  if (res.status === 202) return { kind: 'job', job: (await res.json()) as Job };
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  const blob = await res.blob();
  const rows = res.headers.get('x-export-rows');
  const skipped = res.headers.get('x-export-skipped');
  return {
    kind: 'file',
    file: {
      blob,
      fileName: fileNameFromDisposition(res.headers.get('content-disposition')) ?? `导出.${input.format ?? 'csv'}`,
      rows: rows ? Number(rows) : null,
      skipped: skipped ? Number(skipped) : null,
      jobId: res.headers.get('x-export-job'),
    },
  };
}

/** 下载做好的导出文件（做完的才有；过期了 → 409 EXPORT_NOT_READY） */
export async function downloadExport(jobId: string): Promise<ExportFile> {
  const path = `/exports/${jobId}/file`;
  const res = await fetch('/api/v1' + path, { credentials: 'same-origin' });
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  const rows = res.headers.get('x-export-rows');
  const skipped = res.headers.get('x-export-skipped');
  return { blob: await res.blob(), fileName: fileNameFromDisposition(res.headers.get('content-disposition')) ?? jobId, rows: rows ? Number(rows) : null, skipped: skipped ? Number(skipped) : null, jobId };
}

export function getExport(jobId: string) {
  return http.get<Job>(`/exports/${jobId}`);
}

/** 排队 / 进行中 = 取消；做完 = 删掉文件；一律 204 */
export function deleteExport(jobId: string) {
  return http.delete<void>(`/exports/${jobId}`);
}

/** 任务列表里的「取消 / 删除」：导入、导出各有各的端点，都是 204 */
export function deleteJob(job: Pick<Job, 'id' | 'jobType'>, onlyAnalyzed = false) {
  return http.delete<void>(`/${job.jobType === 'import' ? 'imports' : 'exports'}/${job.id}${onlyAnalyzed ? '?onlyAnalyzed=true' : ''}`);
}

/** 一个 Base 下的导入 / 导出任务，新的在前（默认 50、上限 200） */
export function listJobs(baseId: string, signal?: AbortSignal) {
  return http.get<JobList>(`/bases/${baseId}/jobs`, { limit: 50 }, signal);
}

/** 让浏览器把 blob 存成文件 */
export function downloadBlob(blob: Blob, fileName: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = fileName;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
