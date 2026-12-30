import type { RevisionField } from '../src/api/history.js';
import { liveFields, type MockDb, type RecordRow } from './db.js';
import { notificationsOf, type MockNotification } from './handlers-automations.js';
import { OWNER_ID } from './handlers-auth.js';
import { emitNotifications } from './live.js';
import { nowIso, uuid7 } from './util.js';

/**
 * mock 的系统通知来源（合同 API-M4 §6）：评论里被提及 / 被回复、关注的记录被改了、表单收到提交。
 * 真后端里「被改了」是变更缓冲 drain 时顺带算的；这里在 logRevision 里直接发。
 */

export const userName = (db: MockDb, userId: string | null | undefined): string | null =>
  (userId ? db.auth.users.get(userId)?.name : null) ?? null;

const baseIdOf = (db: MockDb, tableId: string): string => db.tables.get(tableId)?.baseId ?? '';

function text(v: unknown): string {
  if (v === null || v === undefined) return '(空)';
  if (typeof v === 'boolean') return v ? '是' : '否';
  if (Array.isArray(v)) return v.map(text).join('、');
  if (typeof v === 'object') return JSON.stringify(v);
  return String(v);
}

function clip(s: string, max: number): string {
  const chars = [...s];
  return chars.length > max ? chars.slice(0, max).join('') + '…' : s;
}

/** 记录标题：主字段的值截到 40 字，空则是「无标题记录」 */
export function recordTitle(db: MockDb, row: RecordRow): string {
  const fields = liveFields(db, row.tableId);
  const primary = fields.find((f) => f.isPrimary) ?? fields[0];
  const raw = primary ? (row.data[primary.id] ?? null) : null;
  const s = raw === null || raw === '' ? '' : text(raw);
  return s ? clip(s, 40) : '无标题记录';
}

function push(db: MockDb, n: Omit<MockNotification, 'id' | 'readAt' | 'createdAt'>, at: string): void {
  notificationsOf(db).push({ ...n, id: uuid7(db.clock()), readAt: null, createdAt: at });
  emitNotifications(db);
}

const userActor = (db: MockDb, kind: string, id: string | null) =>
  kind === 'user' && id ? { id, kind: 'user', name: userName(db, id) } : null;

/** 关注的人（不含操作者）收「被改了」/「被删了」；10 分钟内同一条记录合并 */
export function notifyWatchers(db: MockDb, row: RecordRow, op: 'update' | 'delete', changes: RevisionField[], actorId: string | null, actorKind: string, at: string): void {
  const watchers = db.watches.get(row.id);
  if (!watchers || watchers.size === 0) return;
  const who = actorKind === 'user' ? (userName(db, actorId) ?? '某人') : actorKind === 'automation' ? '自动化' : '系统';
  const title = op === 'delete' ? `「${recordTitle(db, row)}」被 ${who} 删了` : `「${recordTitle(db, row)}」被 ${who} 改了`;
  const body = op === 'delete' || changes.length === 0 ? null : changes.slice(0, 3).map((c) => `${c.name}：${text(c.before)} → ${text(c.after)}`).join('\n');
  for (const user of [...watchers]) {
    if (!db.auth.members.has(user) || !db.auth.users.has(user)) continue;
    if (user === actorId && actorKind === 'user') continue;
    const last = [...notificationsOf(db)].reverse().find((n) => n.userId === user && n.kind === 'record_updated' && n.recordId === row.id && Date.parse(n.createdAt) > Date.parse(at) - 600_000);
    if (last) {
      last.title = title;
      last.body = body;
      last.readAt = null;
      last.createdAt = at;
      emitNotifications(db);
    } else {
      push(
        db,
        { userId: user, baseId: baseIdOf(db, row.tableId), automationId: '', runId: '', title, body, tableId: row.tableId, recordId: row.id, kind: 'record_updated', actor: userActor(db, actorKind, actorId), commentId: null },
        at,
      );
    }
  }
  if (op === 'delete') db.watches.delete(row.id);
}

/** 表单收到新提交：告诉表单视图的创建者（没有就是 Base 的创建者）；同一个表单 10 分钟内合并 */
export function notifyFormSubmitted(db: MockDb, viewId: string, row: RecordRow): void {
  const view = db.views.get(viewId);
  if (!view) return;
  // mock 的视图 / Base 没记创建者：就发给 owner
  const to = OWNER_ID;
  if (!to) return;
  const title = `表单「${view.name}」收到新提交`;
  const now = nowIso(db.clock());
  const last = [...notificationsOf(db)].reverse().find((n) => n.userId === to && n.kind === 'form_submitted' && n.tableId === row.tableId && Date.parse(n.createdAt) > Date.parse(now) - 600_000);
  if (last) {
    last.recordId = row.id;
    last.readAt = null;
    last.createdAt = now;
    emitNotifications(db);
    return;
  }
  push(db, { userId: to, baseId: baseIdOf(db, row.tableId), automationId: '', runId: '', title, body: null, tableId: row.tableId, recordId: row.id, kind: 'form_submitted', actor: null, commentId: null }, now);
}

/** 评论里的 @提及 / 回复 → mention 通知（不合并） */
export function notifyMentions(db: MockDb, c: { id: string; tableId: string; recordId: string; authorId: string; body: string }, targets: { mentions: string[]; replies: string[] }): void {
  const author = userName(db, c.authorId) ?? '某人';
  const row = db.records.get(c.recordId);
  const title = row ? recordTitle(db, row) : '无标题记录';
  const now = nowIso(db.clock());
  const seen = new Set<string>();
  const send = (userId: string, verb: string) => {
    if (seen.has(userId) || userId === c.authorId) return;
    seen.add(userId);
    push(
      db,
      { userId, baseId: baseIdOf(db, c.tableId), automationId: '', runId: '', title: `${author} 在「${title}」里${verb}`, body: clip(c.body, 140), tableId: c.tableId, recordId: c.recordId, kind: 'mention', actor: { id: c.authorId, kind: 'user', name: author }, commentId: c.id },
      now,
    );
  };
  for (const u of targets.mentions) send(u, '提到了你');
  for (const u of targets.replies) send(u, '回复了你');
}
