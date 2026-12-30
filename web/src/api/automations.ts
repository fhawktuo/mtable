import { apiRequest, http } from './client';
import type { ListResponse } from './types';
import type {
  Automation, AutomationInput, Run, RunPage, RunParams, RunStatus, UpdateAutomationMeta,
} from './types-m3-automation';

export function listAutomations(baseId: string, signal?: AbortSignal) {
  return http.get<ListResponse<Automation>>(`/bases/${baseId}/automations`, undefined, signal);
}

/** 201；新建的未发布、停用 */
export function createAutomation(baseId: string, input: AutomationInput) {
  return http.post<Automation>(`/bases/${baseId}/automations`, input);
}

export function getAutomation(id: string, signal?: AbortSignal) {
  return http.get<Automation>(`/automations/${id}`, undefined, signal);
}

/** 整体替换编辑中的版本：没发布过直接改线上，已发布的进草稿（hasDraft: true） */
export function replaceAutomation(id: string, input: AutomationInput) {
  return apiRequest<Automation>('PUT', `/automations/${id}`, { body: input });
}

export function updateAutomationMeta(id: string, patch: UpdateAutomationMeta) {
  return http.patch<Automation>(`/automations/${id}`, patch);
}

/** 有草稿就把草稿变成线上版本；没有就把当前版本标为已发布 */
export function publishAutomation(id: string) {
  return http.post<Automation>(`/automations/${id}/publish`, {});
}

/** 200；没有草稿也 200 */
export function discardAutomationDraft(id: string) {
  return http.delete<Automation>(`/automations/${id}/draft`);
}

/** 软删 204 */
export function deleteAutomation(id: string) {
  return http.delete<void>(`/automations/${id}`);
}

/** 202 { runId }；记录类 / 按钮触发器必须带 recordId，没发布 409 AUTOMATION_NOT_PUBLISHED */
export interface AutomationFileInput {
  importId: string; sheet: number; bindings: Record<string, string>; createLinkedRecords: Record<string, boolean>;
  /** 触发器声明的变量的值 */
  vars?: Record<string, string>;
}
export function runAutomation(id: string, recordId?: string | null, file?: AutomationFileInput, vars?: Record<string, string>) {
  const body: Record<string, unknown> = { ...(file ?? (recordId ? { recordId } : {})) };
  if (vars) body.vars = vars;
  return http.post<{ runId: string }>(`/automations/${id}/run`, body);
}

/** 某一行在哪个节点出了什么错（处理节点逐行记录） */
export interface FlowIssue {
  step: string; stepName?: string | null; column?: string; message: string;
}
/** 核对页的一列：目标表的字段，值来自处理完的哪一列 */
/** options：单选 / 多选字段的可选选项名，核对页用下拉选 */
export interface FlowPreviewColumn { fieldId: string; name: string; source: string; type: string | null; options?: string[] }
export interface FlowPreviewRow {
  number: number; cells: Record<string, string>; data: Record<string, unknown>; action: string;
  /** 旧预览中关联来源的显示名称，提交仍使用 cells 的原值。 */
  displayCells?: Record<string, string>;
  status: 'ready' | 'skip' | 'review' | 'created' | 'updated'; reason: string | null;
  /** 匹配到的那条记录现在的值（按源列名的显示文本）：更新行对照「原值」 */
  before?: Record<string, string>;
  issue?: FlowIssue | null;
  /** 出错的是模型分类步骤：可以再调一次模型重试 */
  retryable?: boolean;
  /** 手动跳过的行：可以撤销跳过，恢复成跳之前的写入方式 */
  canUnskip?: boolean;
  plannedLinks: { fieldId: string; targetTableId: string; name: string }[];
}
export interface FlowPreviewQuery { after?: number; /** 在整份预览里搜索（值、源数据、原因） */ q?: string; /** 按状态筛 */ status?: string }
export function flowPreview(id: string, run: string, query: FlowPreviewQuery = {}) {
  const params = Object.fromEntries(Object.entries(query).filter(([, v]) => v !== undefined && v !== ''));
  return http.get<{ stepKey: string; stepName: string | null; tableId: string; columns: FlowPreviewColumn[]; rows: FlowPreviewRow[]; counts: Record<string, number>; writeCounts?: Record<string, number>; /** 搜索 / 筛选后剩几行（整份，不只是这一页） */ matched: number; next: number | null; canUpdate: boolean; previousVersion?: boolean }>(
    `/automations/${id}/runs/${run}/preview`, params);
}
export function editFlowRow(id: string, run: string, number: number, cells: Record<string, string>, action: string) {
  return http.patch<FlowPreviewRow>(`/automations/${id}/runs/${run}/preview/${number}`, { cells, action });
}
/** 批量保存（多行设成同一个值）：整批要么都保存，要么一行都不动；返回更新后的行 */
export function editFlowRows(id: string, run: string, rows: { number: number; cells: Record<string, string>; action: string }[]) {
  return http.patch<{ rows: FlowPreviewRow[] }>(`/automations/${id}/runs/${run}/preview/batch`, { rows });
}
export function skipFlowRows(id: string, run: string, numbers: number[]) {
  return http.post<void>(`/automations/${id}/runs/${run}/preview/batch/skip`, { numbers });
}
/** 撤销手动跳过：恢复成跳之前的写入方式 / 状态；返回这一行现在的样子 */
export function unskipFlowRow(id: string, run: string, number: number) {
  return http.post<FlowPreviewRow>(`/automations/${id}/runs/${run}/preview/${number}/unskip`, {});
}
export function skipFlowRow(id: string, run: string, number: number) {
  return http.post<void>(`/automations/${id}/runs/${run}/preview/${number}/skip`, {});
}
/** 再调一次模型给这一行分类，并重跑该节点里后面的操作；返回更新后的行。模型仍没给出结果时 400 带原因 */
export function retryFlowRow(id: string, run: string, number: number) {
  return http.post<FlowPreviewRow>(`/automations/${id}/runs/${run}/preview/${number}/retry`, {});
}
export function approveFlow(id: string, run: string) {
  return http.post<void>(`/automations/${id}/runs/${run}/approve`, {});
}

/** 新的在前；默认 50，上限 200 */
export function listRuns(id: string, params: RunParams = {}, signal?: AbortSignal) {
  return http.get<RunPage>(`/automations/${id}/runs`, { limit: params.limit, cursor: params.cursor, status: params.status }, signal);
}

export function getRun(id: string, runId: string, signal?: AbortSignal) {
  return http.get<Run>(`/automations/${id}/runs/${runId}`, undefined, signal);
}

export interface NotificationDeliveryStatus {
  id: string;
  stepPath: string;
  channel: 'email' | 'dingtalk' | 'wecom';
  recipientKey: string;
  status: 'queued' | 'sending' | 'sent' | 'failed';
  attempts: number;
  error: string | null;
  createdAt: string;
  finishedAt: string | null;
}

export function getRunDeliveries(id: string, runId: string, signal?: AbortSignal) {
  return http.get<NotificationDeliveryStatus[]>(`/automations/${id}/runs/${runId}/deliveries`, undefined, signal);
}

/** 202；将这条失败的外发通知重新加入投递队列 */
export function retryNotificationDelivery(id: string, runId: string, deliveryId: string) {
  return http.post<{ deliveryId: string }>(`/automations/${id}/runs/${runId}/deliveries/${deliveryId}/retry`, {});
}

/** 用同一触发上下文再排一次 → 202 { runId } */
export function rerunRun(id: string, runId: string) {
  return http.post<{ runId: string }>(`/automations/${id}/runs/${runId}/rerun`, {});
}

/** 从该运行最近一次失败的位置续跑已完成的容器步骤检查点。 */
export function resumeRun(id: string, runId: string) {
  return http.post<{ runId: string }>(`/automations/${id}/runs/${runId}/resume`, {});
}

/** 202 { runId, merged }；没绑 409 BUTTON_UNBOUND，自动化没发布 / 停用 / 已删 409 AUTOMATION_NOT_ACTIVE */
export function clickButton(recordId: string, fieldId: string) {
  return http.post<{ runId: string; merged: boolean }>(`/records/${recordId}/buttons/${fieldId}/click`, {});
}

export type { RunStatus };
