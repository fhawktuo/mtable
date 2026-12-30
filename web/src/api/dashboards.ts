import { apiRequest, http } from './client';
import type { ListResponse } from './types';
import type {
  CreateWidgetInput, Dashboard, DashboardData, DashboardDetail, SaveLayoutInput, UpdateDashboardInput, UpdateWidgetInput, Widget,
} from './types-m2-dash';

export function listDashboards(baseId: string) {
  return http.get<ListResponse<Dashboard>>(`/bases/${baseId}/dashboards`);
}

/** 同一 Base 内重名 → 409 DUPLICATE_VALUE；新建的排在最后 */
export function createDashboard(baseId: string, name: string) {
  return apiRequest<Dashboard>('POST', `/bases/${baseId}/dashboards`, { body: { name } });
}

export function getDashboard(dashboardId: string, signal?: AbortSignal) {
  return http.get<DashboardDetail>(`/dashboards/${dashboardId}`, undefined, signal);
}

export function updateDashboard(dashboardId: string, input: UpdateDashboardInput) {
  return http.patch<Dashboard>(`/dashboards/${dashboardId}`, input);
}

/** 204；连同它的全部组件 */
export function deleteDashboard(dashboardId: string) {
  return http.delete<void>(`/dashboards/${dashboardId}`);
}

export function createWidget(dashboardId: string, input: CreateWidgetInput) {
  return apiRequest<Widget>('POST', `/dashboards/${dashboardId}/widgets`, { body: input });
}

export function updateWidget(widgetId: string, input: UpdateWidgetInput) {
  return http.patch<Widget>(`/widgets/${widgetId}`, input);
}

export function deleteWidget(widgetId: string) {
  return http.delete<void>(`/widgets/${widgetId}`);
}

/** 整体保存：layout 必须恰好是仪表盘的全部组件 */
export function saveDashboardLayout(dashboardId: string, input: SaveLayoutInput) {
  return apiRequest<ListResponse<Widget>>('PUT', `/dashboards/${dashboardId}/layout`, { body: input });
}

/** 一次取回全部组件的数据；单个组件算不出来时对应项是 error。带上浏览器时区：相对筛选（本月）和周桶按它算 */
export function getDashboardData(dashboardId: string, filterState?: string, signal?: AbortSignal) {
  return http.get<DashboardData>(`/dashboards/${dashboardId}/data`, { timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone, f: filterState || undefined }, signal);
}

export function createDashboardFilter(id: string, input: import('./types-m2-dash').DashboardFilterInput) {
  return apiRequest<import('./types-m2-dash').DashboardFilter>('POST', `/dashboards/${id}/filters`, { body: input });
}
export function updateDashboardFilter(id: string, input: Partial<import('./types-m2-dash').DashboardFilterInput>) {
  return http.patch<import('./types-m2-dash').DashboardFilter>(`/filters/${id}`, input);
}
export function deleteDashboardFilter(id: string) {
  return http.delete<void>(`/filters/${id}`);
}
