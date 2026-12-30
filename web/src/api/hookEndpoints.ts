import { http } from './client';
import type { HookEndpointCreated, HookEndpointInfo, HookEndpointRotated, HookMode } from './types-m12-hooks';

/* ---------- 入站 Webhook 端点（editor 以上，登录态；合同 API-M12 §3） ---------- */

/** 给已发布、触发器为 webhook_received 的自动化生成（或重新启用）端点；凭据原文只在这个响应里出现一次 */
export function createHookEndpoint(automationId: string, mode: HookMode) {
  return http.post<HookEndpointCreated>(`/automations/${automationId}/hook-endpoint`, { mode });
}

/** 端点元数据（没有凭据）；没建过 → 404 */
export function getHookEndpoint(automationId: string) {
  return http.get<HookEndpointInfo>(`/automations/${automationId}/hook-endpoint`);
}

/** 轮换：旧凭据立刻失效；端点已停用 → 403 HOOK_CLOSED */
export function rotateHookEndpoint(automationId: string) {
  return http.post<HookEndpointRotated>(`/automations/${automationId}/hook-endpoint/rotate`);
}

/** 停用：204，幂等；凭据同时作废 */
export function disableHookEndpoint(automationId: string) {
  return http.delete<void>(`/automations/${automationId}/hook-endpoint`);
}

/** 投递地址：站点地址 + 端点路径 */
export function hookDeliveryUrl(origin: string, path: string) {
  return `${origin}${path}`;
}
