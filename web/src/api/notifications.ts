import { http } from './client';

/** 站内通知（合同 API-M3 §6、API-M4 §6）：每个收件人一行；来源有四种 kind */
export interface Notification {
  id: string;
  userId: string;
  baseId: string;
  /** Base 已删 → null */
  baseName: string | null;
  automationId: string | null;
  /** 自动化已删（或不是自动化发的）→ null */
  automationName: string | null;
  runId: string | null;
  title: string;
  body: string | null;
  /** 点进去看的那条记录；没有链接两个都是 null */
  tableId: string | null;
  recordId: string | null;
  /** 哪来的（合同 API-M4 §6、API-M5）：自动化 / 评论里被提及或被回复 / 关注的记录被改了 / 公开表单收到提交 / 导入做完 / 导出可以下了 */
  kind: NotificationKind;
  /** 是谁引起的；自动化、匿名表单 → null */
  actor: { id: string | null; kind: string; name: string | null } | null;
  /** mention 才有 */
  commentId: string | null;
  /** 已读的时间；没读过 = null */
  readAt: string | null;
  createdAt: string;
}

export type NotificationKind = 'automation' | 'mention' | 'record_updated' | 'form_submitted' | 'import_finished' | 'export_ready';

export interface NotificationPage {
  items: Notification[];
  nextCursor: string | null;
  /** 我的全部未读数，不受筛选和分页影响 */
  unreadCount: number;
}

// 用 type 而不是 interface：http.get 的查询参数要能按索引签名传
export type NotificationParams = {
  limit?: number;
  cursor?: string;
  unread?: boolean;
};

/** 收件箱：新的在前（默认 30、上限 100）；unread=true 只看未读 */
export function listNotifications(params: NotificationParams = {}, signal?: AbortSignal) {
  return http.get<NotificationPage>('/notifications', params, signal);
}

export function getUnreadCount(signal?: AbortSignal) {
  return http.get<{ count: number }>('/notifications/unread-count', undefined, signal);
}

/** 标记已读（已读过也成功，不改原来的已读时间） */
export function markNotificationRead(id: string) {
  return http.post<Notification>(`/notifications/${id}/read`, {});
}

export function markAllNotificationsRead() {
  return http.post<{ updated: number }>('/notifications/read-all', {});
}

/** 从我的收件箱删掉一条 */
export function deleteNotification(id: string) {
  return http.delete<void>(`/notifications/${id}`);
}
