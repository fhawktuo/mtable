import { apiRequest, http } from './client';
import type { CreateViewInput, LinkCandidatesPage, ListResponse, LockMode, ReorderViewsInput, UpdateViewInput, View, ViewLockResponse, WorkspaceRole } from './types';
import type {
  DependencyEdge, DependenciesParams, DependenciesResponse, DuplicateViewInput, EventsParams, EventsResponse, FormPublic, KanbanParams, KanbanResponse,
  PatchDependencyInput, ShareResponse, StatsParams, StatsResponse, SubmitResponse,
} from './types-m2-views';

export function getView(viewId: string) {
  return http.get<View>(`/views/${viewId}`);
}

/** 建视图：类型建后不能改；没传的 config 键由服务端补默认值（合同 §1.2） */
export function createView(tableId: string, input: CreateViewInput) {
  return http.post<View>(`/tables/${tableId}/views`, input);
}

/** config 是部分合并：只替换出现的键 */
export function updateView(viewId: string, input: UpdateViewInput) {
  return http.patch<View>(`/views/${viewId}`, input);
}

/** 204；最后一个视图 → 409 LAST_VIEW */
export function deleteView(viewId: string) {
  return http.delete<void>(`/views/${viewId}`);
}

/** V3 同表复制：按勾选的维度复制配置，201 返回副本；来源不可见 → 404 */
export function duplicateView(viewId: string, input: DuplicateViewInput) {
  return http.post<View>(`/views/${viewId}/duplicate`, input);
}

/** V4 锁定 / 解锁（管理员会话）：幂等；锁着时所有人（含管理员）都不能改配置、改名、删除、移动、改分享 */
export function lockView(viewId: string, mode: LockMode) {
  return http.put<ViewLockResponse>(`/views/${viewId}/lock`, { mode });
}

/** A3 管理员查看和更新可见角色；null 表示不限制，revokePublic 确认撤销现有公开链接。 */
export function setViewVisibility(viewId: string, visibleRoles: WorkspaceRole[] | null, revokePublic = false) {
  return http.put<View>(`/views/${viewId}/visibility`, { visibleRoles, revokePublic });
}

/** 调整顺序；viewIds 必须恰好是这张表全部未删视图 */
export function reorderViews(tableId: string, input: ReorderViewsInput) {
  return apiRequest<ListResponse<View>>('PUT', `/tables/${tableId}/views/order`, { body: input });
}

/** 分组与汇总（列底汇总、分组标题、看板列底共用） */
export function getViewStats(viewId: string, params: StatsParams, signal?: AbortSignal) {
  return apiRequest<StatsResponse>('POST', `/views/${viewId}/stats`, { body: params, signal });
}

export function getKanban(viewId: string, params: KanbanParams = {}, signal?: AbortSignal) {
  return apiRequest<KanbanResponse>('POST', `/views/${viewId}/kanban`, { body: params, signal });
}

/** 日历与甘特共用：闭区间 [from, to]，跨度最多 92 天 */
export function getEvents(viewId: string, params: EventsParams, signal?: AbortSignal) {
  return apiRequest<EventsResponse>('POST', `/views/${viewId}/events`, { body: params, signal });
}

/** V2 甘特整表依赖：连线 + 冲突，不走日期窗口 */
export function getDependencies(viewId: string, params: DependenciesParams = {}, signal?: AbortSignal) {
  return apiRequest<DependenciesResponse>('POST', `/views/${viewId}/dependencies`, { body: params, signal });
}

/** V2 改一条依赖边的类型 / 缓冲（部分合并）；边不存在或任一端不可见 → 404，非法值 → 400 */
export function updateDependency(viewId: string, from: string, to: string, input: PatchDependencyInput) {
  return http.put<DependencyEdge>(`/views/${viewId}/dependencies/${from}/${to}`, input);
}

/** V2 把一条边的类型 / 缓冲清回默认（FS / 0） */
export function resetDependency(viewId: string, from: string, to: string) {
  return http.delete<void>(`/views/${viewId}/dependencies/${from}/${to}`);
}

/* ---------- 表单分享与公开面（§2.6） ---------- */

export function shareForm(viewId: string) {
  return http.post<ShareResponse>(`/views/${viewId}/share`, {});
}

export function rotateFormShare(viewId: string) {
  return http.post<ShareResponse>(`/views/${viewId}/share/rotate`);
}

export function revokeFormShare(viewId: string) {
  return http.delete<void>(`/views/${viewId}/share`);
}

/** 不需要登录 */
export function getPublicForm(token: string, signal?: AbortSignal) {
  return http.get<FormPublic>(`/public/forms/${encodeURIComponent(token)}`, undefined, signal);
}

/** 公开表单只可查询其已展示的关联字段候选；目标记录主字段会对填写者可见。 */
export function publicFormLinkCandidates(
  token: string,
  fieldId: string,
  params: { q?: string; limit?: number; cursor?: string | null; sourceValue?: string },
  signal?: AbortSignal,
) {
  return http.get<LinkCandidatesPage>(
    `/public/forms/${encodeURIComponent(token)}/link-candidates`,
    { fieldId, q: params.q || undefined, limit: params.limit, cursor: params.cursor || undefined, sourceValue: params.sourceValue },
    signal,
  );
}

/** 只写表单里列出的字段；关闭或过期 → 403 FORM_CLOSED */
export function submitPublicForm(token: string, data: Record<string, unknown>) {
  return http.post<SubmitResponse>(`/public/forms/${encodeURIComponent(token)}/submit`, { data });
}
