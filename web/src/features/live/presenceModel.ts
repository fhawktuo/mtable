import type { PresenceEvent, PresenceState } from '@/api/live';

/** 一个在场条目：某人在这张表的某个格子（或整张表）上。 */
export interface PresenceEntry {
  tableId: string;
  recordId: string | null;
  fieldId: string | null;
  userId: string;
  userName: string | null;
  state: Exclude<PresenceState, 'gone'>;
  /** 最后一次心跳的时间 */
  at: number;
}

export type PresenceMap = Map<string, PresenceEntry>;

export function presenceKey(e: Pick<PresenceEvent, 'tableId' | 'recordId' | 'fieldId' | 'userId'>): string {
  return e.tableId + '|' + (e.recordId ?? '') + '|' + (e.fieldId ?? '') + '|' + e.userId;
}

export function cellKey(tableId: string, recordId: string, fieldId: string | null): string {
  return tableId + '|' + recordId + '|' + (fieldId ?? '');
}

/**
 * 纯函数：一帧在场进来后怎么改表。
 * - 别人走了：删掉；没有这条就原样返回。
 * - 只是心跳（状态、名字都没变）：原地更新时间并返回同一个 Map，订阅者不重渲染。
 * - 新来 / 状态变了：返回新 Map。
 */
export function applyPresence(map: PresenceMap, ev: PresenceEvent, now: number = Date.now()): PresenceMap {
  const key = presenceKey(ev);
  if (ev.state === 'gone') {
    if (!map.has(key)) return map;
    const next = new Map(map);
    next.delete(key);
    return next;
  }
  const cur = map.get(key);
  if (cur && cur.state === ev.state && cur.userName === ev.userName) {
    map.set(key, { ...cur, at: now });
    return map;
  }
  const next = new Map(map);
  next.set(key, {
    tableId: ev.tableId,
    recordId: ev.recordId,
    fieldId: ev.fieldId,
    userId: ev.userId,
    userName: ev.userName,
    state: ev.state,
    at: now,
  });
  return next;
}

/** 服务端 90 秒没心跳才清；这里 3 分钟兜底（比如错过 gone）。返回同一个 Map 表示没动。 */
export function prunePresence(map: PresenceMap, now: number = Date.now(), maxAgeMs = 180_000): PresenceMap {
  let next: PresenceMap | null = null;
  for (const [k, v] of map) {
    if (now - v.at <= maxAgeMs) continue;
    next ??= new Map(map);
    next.delete(k);
  }
  return next ?? map;
}

export interface PresenceView {
  /** 这张表上除自己以外的所有人（按人去重），正在编辑的排前面 */
  users: PresenceEntry[];
  /** 别人正在编辑的条目 */
  editing: PresenceEntry[];
}

export function presenceView(map: PresenceMap, tableId: string | null | undefined, selfId: string | null): PresenceView {
  const users: PresenceEntry[] = [];
  const editing: PresenceEntry[] = [];
  if (!tableId) return { users, editing };
  const seen = new Set<string>();
  for (const e of map.values()) {
    if (e.tableId !== tableId || e.userId === selfId) continue;
    if (e.state === 'editing') editing.push(e);
    if (seen.has(e.userId)) continue;
    seen.add(e.userId);
    users.push(e);
  }
  users.sort((a, b) => {
    if (a.state !== b.state) return a.state === 'editing' ? -1 : 1;
    return (a.userName ?? '').localeCompare(b.userName ?? '', 'zh-Hans-CN');
  });
  return { users, editing };
}
