import { http } from './client';
import type { ActorRef } from './history';

/** 合同 API-M4 §4：服务端推下来的一帧（SSE 的 event 名 = type）。 */
export type LiveEntity = 'base' | 'table' | 'field' | 'view' | 'dashboard' | 'widget' | 'automation' | 'webhook';
export type PresenceState = 'viewing' | 'editing' | 'gone';

export type LiveActor = ActorRef;

export interface PresenceEvent {
  tableId: string;
  recordId: string | null;
  fieldId: string | null;
  userId: string;
  userName: string | null;
  state: PresenceState;
}

export type LiveEvent =
  | { type: 'ready' }
  | { type: 'records.changed'; tableId: string; recordIds: string[]; truncated: boolean; ops: Record<string, number>; actor: LiveActor | null; at: string }
  | { type: 'records.reordered'; tableId: string; actor: LiveActor | null }
  | { type: 'meta.changed'; baseId: string; tableId: string | null; entity: LiveEntity | string; id: string; op: string; actor: LiveActor | null }
  | { type: 'comments.changed'; tableId: string; recordId: string; commentId: string; op: string }
  | { type: 'notifications.changed' }
  /** 系统设置改了（合同 API-M9 §3）：版本不一样就重取 */
  | { type: 'settings.changed'; version: number }
  /** 导入 / 导出任务变了（排队 → 进行中 → 做完）；按 Base 广播，帧里带当前状态与进度 */
  | { type: 'jobs.changed'; baseId: string | null; jobId: string; jobType: string; status: string; progress: { processed: number; total: number | null } | null }
  | ({ type: 'presence' } & PresenceEvent);

export const LIVE_EVENT_TYPES = ['ready', 'records.changed', 'records.reordered', 'meta.changed', 'comments.changed', 'notifications.changed', 'jobs.changed', 'settings.changed', 'presence'] as const;

const CLIENT_KEY = 'mt_client_id';

/** 每个标签页一个：在场状态按它区分（同一账号开两个标签页算两个人在场）。 */
export function liveClientId(): string {
  let id = window.sessionStorage.getItem(CLIENT_KEY);
  if (!id) {
    id = crypto.randomUUID();
    window.sessionStorage.setItem(CLIENT_KEY, id);
  }
  return id;
}

/** 只认 Cookie 的长连接（EventSource 自带重连；服务端 25 秒一个心跳）。 */
export function openEvents(): EventSource {
  return new EventSource('/api/v1/events?clientId=' + encodeURIComponent(liveClientId()));
}

export interface PresenceBody {
  /** 哪个标签页报的：流断开时服务端按它撤掉这个人报过的在场 */
  clientId?: string;
  tableId: string;
  recordId?: string;
  fieldId?: string;
  state: PresenceState;
}

export const reportPresence = (body: PresenceBody) => http.put<void>('/presence', body);
export const leavePresence = (body: PresenceBody) => http.delete<void>('/presence', undefined, body);
