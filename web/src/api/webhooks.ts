import { http } from './client';

/* ---------- 出站 Webhook（合同 API-M3 §3） ---------- */

export type WebhookOp = 'insert' | 'update' | 'delete';
export type WebhookMethod = 'POST' | 'PUT' | 'PATCH';
/** pending 待发送 → sending 发送中 → success | failed；skipped = 到点时 Webhook 已停用 / 删除 */
export type DeliveryStatus = 'pending' | 'sending' | 'success' | 'failed' | 'skipped';

export interface Webhook {
  id: string;
  tableId: string;
  name: string;
  ops: WebhookOp[];
  /** 为空 = 所有字段的变化都触发 */
  fieldIds: string[] | null;
  url: string;
  method: string;
  headers: Record<string, string>;
  /** 为空 = 发默认载荷 JSON */
  bodyTemplate: string | null;
  /** 密钥只写不读 */
  hasSecret: boolean;
  /** 失败后最多再试几次（0–5） */
  retries: number;
  active: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CreateWebhookInput {
  name: string;
  ops?: WebhookOp[];
  fieldIds?: string[];
  url: string;
  method?: WebhookMethod;
  headers?: Record<string, string>;
  bodyTemplate?: string | null;
  secret?: string;
  retries?: number;
  active?: boolean;
}

/** 没传的键 = 不改；fieldIds / bodyTemplate 传 null = 清空 */
export interface UpdateWebhookInput {
  name?: string;
  ops?: WebhookOp[];
  fieldIds?: string[] | null;
  url?: string;
  method?: WebhookMethod;
  headers?: Record<string, string>;
  bodyTemplate?: string | null;
  /** 不传 = 不变；空串 = 清掉 */
  secret?: string;
  retries?: number;
  active?: boolean;
}

/** 日志里记下的实际请求（不含 mtable 自动加的 X-Mt-* 与签名头） */
export interface OutgoingRequest {
  method: string;
  url: string;
  headers: Record<string, string>;
  body: string;
}

export interface WebhookDelivery {
  id: string;
  webhookId: string;
  eventId: string | null;
  recordId: string | null;
  /** 「发送测试」的投递没有 op */
  op: WebhookOp | null;
  status: DeliveryStatus;
  /** 含本次 */
  attempts: number;
  request: OutgoingRequest | null;
  responseStatus: number | null;
  responseBody: string | null;
  error: string | null;
  ms: number | null;
  /** 仅 pending 时有 */
  nextAttemptAt?: string;
  createdAt: string;
  finishedAt?: string;
}

export interface DeliveryPage {
  deliveries: WebhookDelivery[];
  nextCursor: string | null;
}

export interface DeliveryParams {
  limit?: number;
  cursor?: string | null;
  status?: DeliveryStatus;
}

export function listWebhooks(tableId: string, signal?: AbortSignal) {
  return http.get<{ items: Webhook[] }>(`/tables/${tableId}/webhooks`, undefined, signal);
}

/** 内网 / 本机地址默认 422 WEBHOOK_TARGET_REJECTED；重名 409，details.field = "name" */
export function createWebhook(tableId: string, input: CreateWebhookInput) {
  return http.post<Webhook>(`/tables/${tableId}/webhooks`, input);
}

export function updateWebhook(id: string, input: UpdateWebhookInput) {
  return http.patch<Webhook>(`/webhooks/${id}`, input);
}

/** 软删；还没发出的投递下一轮变 skipped */
export function deleteWebhook(id: string) {
  return http.delete<void>(`/webhooks/${id}`);
}

/** 202：按普通投递发一次（X-Mt-Event: test），拿 deliveryId 轮询日志 */
export function sendWebhookTest(id: string) {
  return http.post<{ deliveryId: string }>(`/webhooks/${id}/test`, {});
}

/** 新的在前；默认 50，上限 200 */
export function listDeliveries(id: string, params: DeliveryParams = {}, signal?: AbortSignal) {
  return http.get<DeliveryPage>(`/webhooks/${id}/deliveries`, { limit: params.limit, cursor: params.cursor, status: params.status }, signal);
}
