import { apiRequest, http } from './client';
import type { BulkInput, BulkResponse, FilterGroup, LinkCandidatesPage, RecordData, RecordItem, SearchParams, SearchResponse } from './types';

export function searchRecords(viewId: string, params: SearchParams, signal?: AbortSignal) {
  return apiRequest<SearchResponse>('POST', `/views/${viewId}/records/search`, { body: pickSearchParams(params), signal });
}

/** 表查询没有视图默认值。仪表盘下钻可额外传已保存的组件 id 和分组条件。 */
export function searchTableRecords(tableId: string, params: SearchParams & { widgetId?: string; drill?: FilterGroup }, signal?: AbortSignal) {
  return apiRequest<SearchResponse>('POST', `/tables/${tableId}/records/search`, {
    query: { widgetId: params.widgetId }, body: { ...pickSearchParams(params), drill: params.drill }, signal,
  });
}

/** JSON.stringify 会丢掉值为 undefined 的键（= 不传） */
function pickSearchParams(params: SearchParams): SearchParams {
  return {
    filter: params.filter,
    sort: params.sort,
    limit: params.limit,
    cursor: params.cursor,
    timeZone: params.timeZone,
    groupBy: params.groupBy,
  };
}

/** 读一条。可选 timeZone：响应里的公式派生值（TODAY()、YEAR()、带时间的日期等）按这个时区算，与列表一致。 */
export function getRecord(recordId: string, timeZone?: string) {
  return http.get<RecordItem>(`/records/${recordId}`, { timeZone });
}

/** 按记录 id 批量读取目标表的主字段文本。 */
export function recordLabels(tableId: string, ids: string[]) {
  return http.post<{ items: { id: string; primary: string }[] }>(`/tables/${tableId}/record-labels`, { ids });
}

export function createRecord(tableId: string, data: RecordData, timeZone?: string) {
  return http.post<RecordItem>(`/tables/${tableId}/records`, { data }, { timeZone });
}

/** 部分更新；expectedVersion 与当前 version 不符 → 409 WRITE_CONFLICT。可选 timeZone：响应派生值按它算，与列表一致。 */
export function updateRecord(recordId: string, data: RecordData, expectedVersion: number, timeZone?: string) {
  return http.patch<RecordItem>(`/records/${recordId}`, { data }, { expectedVersion, timeZone });
}

export function deleteRecord(recordId: string, expectedVersion: number) {
  return http.delete<void>(`/records/${recordId}`, { expectedVersion });
}

export function bulkRecords(tableId: string, input: BulkInput, timeZone?: string) {
  return http.post<BulkResponse>(`/tables/${tableId}/records/bulk`, input, { timeZone });
}

/** 合同 API-M1 §2.6：撤销一次写入后受影响的记录与新版本 */
export interface UndoRecord {
  recordId: string;
  tableId: string;
  /** removed = 撤销新增（进回收站）；reverted = 回填旧值；restored = 从回收站恢复 */
  op: 'removed' | 'reverted' | 'restored';
  version: number;
}

export interface UndoResponse {
  transactionId: string;
  undoneAt: number;
  records: UndoRecord[];
}

/** 撤销一次写入。404 UNDO_NOT_FOUND / 410 UNDO_EXPIRED / 409 UNDO_CONFLICT（整批不撤）。 */
export function undoTransaction(transactionId: string) {
  return http.post<UndoResponse>(`/transactions/${transactionId}/undo`);
}

/** 链接候选 picker（合同 API-M7 §1.4）：按目标表主字段模糊搜可关联的记录；limit 默认 10、最大 50 */
export function linkCandidates(
  tableId: string,
  params: { linkFieldId: string; q?: string; limit?: number; cursor?: string | null; sourceValue?: string },
  signal?: AbortSignal,
) {
  return http.get<LinkCandidatesPage>(
    `/tables/${tableId}/link-candidates`,
    { linkFieldId: params.linkFieldId, q: params.q || undefined, limit: params.limit, cursor: params.cursor || undefined, sourceValue: params.sourceValue },
    signal,
  );
}
