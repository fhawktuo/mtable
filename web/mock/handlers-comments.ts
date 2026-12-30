import type { ServerResponse } from 'node:http';
import { COMMENT_EMOJIS, type Comment, type CommentMark, type Thread, type WatchStatus } from '../src/api/comments.js';
import { isDeleted, liveFields, type MockDb } from './db.js';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import { requireRecord } from './handlers-records.js';
import { allowed, policyOf } from './permissions.js';
import { notifyMentions, userName } from './notify.js';
import { emitComments } from './live.js';
import type { Router } from './router.js';
import { badRequest, forbidden, HttpError, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/**
 * 合同 API-M4 §5 / §6.1 的内存实现：评论、表情回应、解决、关注、角标。
 * 被提及 / 被回复的人收 mention 通知；「关注的记录被改了」在 handlers-records 的 logRevision 里发。
 */
const DEFAULT_LIMIT = 50;
const MAX_LIMIT = 200;
const MAX_BODY = 10_000;

export interface MockComment {
  id: string;
  tableId: string;
  recordId: string;
  fieldId: string | null;
  parentId: string | null;
  authorId: string;
  body: string;
  mentionUserIds: string[];
  /** 表情 → 给了的人 */
  reactions: Record<string, string[]>;
  resolvedAt: string | null;
  resolvedBy: string | null;
  deletedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface CommentsStore {
  comments: Map<string, MockComment>;
  /** recordId → 关注的人 */
  watches: Map<string, Set<string>>;
}

const byCreated = (a: MockComment, b: MockComment) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id);

function toComment(db: MockDb, c: MockComment): Comment {
  return {
    id: c.id,
    tableId: c.tableId,
    recordId: c.recordId,
    fieldId: c.fieldId,
    parentId: c.parentId,
    body: c.deletedAt ? '' : c.body,
    author: { id: c.authorId, kind: 'user', name: userName(db, c.authorId) },
    mentionUserIds: c.mentionUserIds,
    reactions: Object.fromEntries(Object.entries(c.reactions).filter(([, u]) => u.length > 0)),
    createdAt: c.createdAt,
    updatedAt: c.updatedAt,
    resolvedAt: c.resolvedAt,
    resolvedBy: c.resolvedBy,
    replyCount: 0,
    deleted: !!c.deletedAt,
  };
}

function visibleRoots(db: MockDb, tableId: string, openOnly: boolean, recordId?: string): MockComment[] {
  const policy = policyOf(db, tableId);
  const fields = liveFields(db, tableId);
  const visible = new Set(fields.filter((f) => !policy?.hiddenFieldIds.includes(f.id)).map((f) => f.id));
  return [...db.comments.comments.values()].filter((c) => {
    if (c.tableId !== tableId || c.parentId || c.deletedAt || (openOnly && c.resolvedAt)) return false;
    if ((recordId && recordId !== c.recordId) || (c.fieldId && !visible.has(c.fieldId))) return false;
    const row = db.records.get(c.recordId);
    return row && row.tableId === tableId && !isDeleted(db, row.id) && allowed(fields, row, policy);
  });
}

function threadsOf(db: MockDb, roots: MockComment[]): Thread[] {
  const repliesByRoot = new Map(roots.map((root) => [root.id, [] as MockComment[]]));
  for (const c of db.comments.comments.values()) {
    if (c.parentId) repliesByRoot.get(c.parentId)?.push(c);
  }
  return roots.map((root) => {
    const replies = repliesByRoot.get(root.id)!.sort(byCreated);
    return { root: { ...toComment(db, root), replyCount: replies.length }, replies: replies.map((c) => toComment(db, c)) };
  });
}

/** 与真实服务的时间戳微秒数和 UUID 游标保持一致，上一页的末条讨论即使被删除也可继续翻页。 */
const createdMicros = (root: MockComment) => Date.parse(root.createdAt) * 1000;
function beforeCursor(raw: string) {
  const match = /^(\d+)\.([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i.exec(raw);
  const at = Number(match?.[1]);
  if (!match || !Number.isSafeInteger(at) || at <= 0) {
    throw new HttpError(400, 'CURSOR_INVALID', 'cursor 格式不对，请原样回传上一次响应里的 nextCursor');
  }
  const id = match[2]!.toLowerCase();
  return (root: MockComment) => createdMicros(root) < at || (createdMicros(root) === at && root.id < id);
}

const getComment = (db: MockDb, id: string): MockComment => {
  const c = db.comments.comments.get(id);
  if (!c) throw notFound('评论');
  return c;
};

function bodyOf(v: unknown, field = 'body'): string {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) throw badRequest('请求体必须是 JSON 对象', { field });
  const b = (v as { body?: unknown }).body;
  if (typeof b !== 'string') throw badRequest('请求体里要有 body', { field });
  const n = [...b].length;
  if (n < 1 || n > MAX_BODY) throw badRequest(`正文要 1–${MAX_BODY} 字符`, { field });
  return b;
}

export function registerCommentRoutes(r: Router, db: MockDb): void {
  r.get('/records/:recordId/comments', async (_req, res, params) => {
    const row = requireRecord(db, params.recordId!);
    sendJson(res, 200, { threads: threadsOf(db, visibleRoots(db, row.tableId, false, row.id).sort(byCreated)) });
  });

  r.post('/records/:recordId/comments', async (req, res, params, _q, body) => {
    const row = requireRecord(db, params.recordId!);
    const user = requestUser(req as AuthedRequest, db);
    const text = bodyOf(body);
    const b = body as { fieldId?: unknown; parentId?: unknown; mentionUserIds?: unknown };
    let fieldId: string | null = typeof b.fieldId === 'string' ? b.fieldId : null;
    const parentId = typeof b.parentId === 'string' ? b.parentId : null;
    let replies: string[] = [];
    if (parentId) {
      const parent = getComment(db, parentId);
      if (parent.recordId !== row.id) throw badRequest('只能回复同一条记录下的评论', { field: 'parentId' });
      if (parent.parentId !== null) throw badRequest('讨论只有一层：请回复第一条', { field: 'parentId' });
      if (parent.deletedAt) throw badRequest('这条讨论已作废', { field: 'parentId' });
      fieldId = parent.fieldId;
      if (parent.authorId !== user.id) replies = [parent.authorId];
    } else if (fieldId && !liveFields(db, row.tableId).some((f) => f.id === fieldId)) {
      throw badRequest('字段不在这张表里', { field: 'fieldId' });
    }
    const mentionIds: string[] = [];
    for (const uid of Array.isArray(b.mentionUserIds) ? b.mentionUserIds : []) {
      if (typeof uid !== 'string' || uid === user.id || mentionIds.includes(uid)) continue;
      if (!roleOf(db, uid)) throw badRequest('被提及的人要是本空间的成员', { field: 'mentionUserIds' });
      mentionIds.push(uid);
    }
    const now = nowIso(db.clock());
    const c: MockComment = {
      id: uuid7(db.clock()),
      tableId: row.tableId,
      recordId: row.id,
      fieldId,
      parentId,
      authorId: user.id,
      body: text,
      mentionUserIds: mentionIds,
      reactions: {},
      resolvedAt: null,
      resolvedBy: null,
      deletedAt: null,
      createdAt: now,
      updatedAt: now,
    };
    db.comments.comments.set(c.id, c);
    emitComments(db, c, 'create');
    notifyMentions(db, c, { mentions: mentionIds, replies });
    sendJson(res, 201, toComment(db, c));
  });

  r.get('/tables/:tableId/comments', async (_req, res, params, query) => {
    const meta = db.tables.get(params.tableId!);
    if (!meta || isDeleted(db, meta.id)) throw notFound('表');
    const state = query.get('state') ?? 'open';
    if (state !== 'open' && state !== 'all') throw badRequest('state 只能是 open 或 all', { field: 'state' });
    let limit = DEFAULT_LIMIT;
    if (query.has('limit')) {
      limit = Number(query.get('limit'));
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LIMIT) throw badRequest(`limit 必须是 1–${MAX_LIMIT} 的整数`, { field: 'limit' });
    }
    const cursor = query.get('cursor');
    let roots = visibleRoots(db, meta.id, state === 'open');
    if (cursor) roots = roots.filter(beforeCursor(cursor));
    roots.sort((a, b) => byCreated(b, a));
    const last = roots.length > limit ? roots[limit - 1] : null;
    const nextCursor = last ? createdMicros(last) + '.' + last.id : null;
    sendJson(res, 200, { threads: threadsOf(db, roots.slice(0, limit)), nextCursor });
  });

  r.get('/tables/:tableId/comment-marks', async (_req, res, params) => {
    const meta = db.tables.get(params.tableId!);
    if (!meta || isDeleted(db, meta.id)) throw notFound('表');
    const counts = new Map<string, CommentMark>();
    for (const c of visibleRoots(db, meta.id, true)) {
      const key = `${c.recordId}|${c.fieldId ?? ''}`;
      const m = counts.get(key);
      if (m) m.count++;
      else counts.set(key, { recordId: c.recordId, fieldId: c.fieldId, count: 1 });
    }
    sendJson(res, 200, { marks: [...counts.values()] });
  });

  r.patch('/comments/:id', async (req, res, params, _q, body) => {
    const user = requestUser(req as AuthedRequest, db);
    const c = getComment(db, params.id!);
    const text = bodyOf(body);
    if (c.deletedAt) throw forbidden('这条评论已作废');
    if (c.authorId !== user.id) throw forbidden('只能改自己的评论');
    c.body = text;
    c.updatedAt = nowIso(db.clock());
    emitComments(db, c, 'update');
    sendJson(res, 200, toComment(db, c));
  });

  r.delete('/comments/:id', async (req, res, params) => {
    const user = requestUser(req as AuthedRequest, db);
    const c = getComment(db, params.id!);
    const role = roleOf(db, user.id);
    if (c.authorId !== user.id && role !== 'admin' && role !== 'owner') throw forbidden('只能删自己的评论');
    if (!c.deletedAt) {
      c.deletedAt = nowIso(db.clock());
      c.body = '';
      c.updatedAt = c.deletedAt;
      emitComments(db, c, 'delete');
    }
    sendNoContent(res);
  });

  const resolve = async (req: AuthedRequest, res: ServerResponse, params: Record<string, string>, on: boolean) => {
    const user = requestUser(req, db);
    const c = getComment(db, params.id!);
    if (c.parentId !== null) throw badRequest('只有讨论的第一条能标记解决', { field: 'parentId' });
    c.resolvedAt = on ? nowIso(db.clock()) : null;
    c.resolvedBy = on ? user.id : null;
    emitComments(db, c, on ? 'resolve' : 'reopen');
    sendJson(res, 200, toComment(db, c));
  };
  r.put('/comments/:id/resolve', async (req, res, params) => resolve(req as AuthedRequest, res, params, true));
  r.delete('/comments/:id/resolve', async (req, res, params) => resolve(req as AuthedRequest, res, params, false));

  r.put('/comments/:id/reactions/:emoji', async (req, res, params) => {
    const user = requestUser(req as AuthedRequest, db);
    const emoji = decodeURIComponent(params.emoji!);
    if (!(COMMENT_EMOJIS as readonly string[]).includes(emoji)) throw badRequest('这个表情不能回应', { field: 'emoji' });
    const c = getComment(db, params.id!);
    if (c.deletedAt) throw forbidden('这条评论已作废');
    const list = c.reactions[emoji] ?? [];
    const i = list.indexOf(user.id);
    if (i >= 0) list.splice(i, 1);
    else list.push(user.id);
    c.reactions[emoji] = list;
    emitComments(db, c, 'reaction');
    sendJson(res, 200, toComment(db, c));
  });

  r.get('/records/:recordId/watch', async (req, res, params) => {
    requireRecord(db, params.recordId!);
    const user = requestUser(req as AuthedRequest, db);
    const users = [...(db.watches.get(params.recordId!) ?? [])].filter((id) => roleOf(db, id) && db.auth.users.has(id));
    const ws: WatchStatus = { watching: users.includes(user.id), watchers: users.map((userId) => ({ userId, name: userName(db, userId) ?? '某人' })) };
    sendJson(res, 200, ws);
  });
  r.put('/records/:recordId/watch', async (req, res, params) => {
    const row = requireRecord(db, params.recordId!);
    const user = requestUser(req as AuthedRequest, db);
    if (!roleOf(db, user.id)) throw forbidden('仅空间成员可关注记录');
    let set = db.watches.get(row.id);
    if (!set) db.watches.set(row.id, (set = new Set()));
    set.add(user.id);
    sendNoContent(res);
  });
  r.delete('/records/:recordId/watch', async (req, res, params) => {
    requireRecord(db, params.recordId!);
    const user = requestUser(req as AuthedRequest, db);
    db.watches.get(params.recordId!)?.delete(user.id);
    sendNoContent(res);
  });
}
