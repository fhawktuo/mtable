import { ApiError, errorFromResponse } from './client';
import type { FieldOptionsInput, FieldType } from './types';
import type { ImportJobResult, Job } from './exports';

export type { ImportJobResult };

/** 导入（合同 API-M5 §1）：上传分析 → 人确认映射 → 提交（同步 / 异步） */

export interface ImportColumn {
  index: number;
  name: string;
  suggestedType: FieldType;
  suggestedPrecision?: number | null;
  sample: string[];
  distinct: number;
  suggestedChoices: string[];
}

export interface ImportSheet {
  index: number;
  name: string;
  rows: number;
  columns: ImportColumn[];
}

/** 导入任务比导出多出来的字段（提交前 result 为 null） */
export interface ImportJobDetail {
  encoding: string;
  delimiter: string | null;
  /** 服务端配置的同步导入行数上限，旧任务可能没有。 */
  syncRows?: number;
  sheets: ImportSheet[];
  timeZone?: string;
  onError?: 'skip' | 'abort';
  newChoices?: boolean;
  newLinkedRecords?: boolean;
  result: ImportJobResult | null;
}

export type ImportJob = Job & ImportJobDetail;

/** 新建字段的规格（合同 §1.2 的 newField） */
export interface NewFieldSpec {
  name: string;
  type: FieldType;
  options?: FieldOptionsInput;
  isPrimary?: boolean;
  isRequired?: boolean;
}

export type MappingTo = { fieldId: string } | { newField: NewFieldSpec };

export interface ImportMapping {
  column: number;
  to: MappingTo | null;
}

export interface ImportTarget {
  sheet: number;
  tableId?: string | null;
  newTable?: { name: string } | null;
  mapping: ImportMapping[];
}

export interface CommitRequest {
  onError: 'skip' | 'abort';
  newChoices?: boolean;
  newLinkedRecords?: boolean;
  timeZone?: string;
  targets: ImportTarget[];
}

/** 上传：multipart（file + baseId）→ 201，status = analyzed */
export async function uploadImport(baseId: string, file: File, delimiter?: string): Promise<ImportJob> {
  const form = new FormData();
  form.append('baseId', baseId);
  form.append('file', file, file.name);
  if (delimiter) form.append('delimiter', delimiter);
  const path = '/imports';
  let res: Response;
  try {
    res = await fetch('/api/v1' + path, { method: 'POST', body: form, credentials: 'same-origin' });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    throw new ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试');
  }
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  return (await res.json()) as ImportJob;
}

/** 提交：未超过同步行数上限时 200 当场做完；否则 202 排队 */
export async function commitImport(jobId: string, body: CommitRequest): Promise<{ sync: boolean; job: ImportJob }> {
  const path = `/imports/${jobId}/commit`;
  const res = await fetch('/api/v1' + path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify(body),
    credentials: 'same-origin',
  });
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  const job = (await res.json()) as ImportJob;
  return { sync: res.status === 200, job };
}

export function getImport(jobId: string) {
  return fetch(`/api/v1/imports/${jobId}`, { credentials: 'same-origin' }).then(async (res) => {
    if (!res.ok) throw await errorFromResponse(res, undefined, `/imports/${jobId}`);
    return (await res.json()) as ImportJob;
  });
}
