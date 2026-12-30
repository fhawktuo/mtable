import type { Notification } from '../src/api/notifications.js';
import { automationNameOf, notificationsOf, type MockNotification } from './handlers-automations.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import { emitNotifications } from './live.js';
import { badRequest, notFound, nowIso, sendJson, sendNoContent } from './util.js';

/**
 * 合同 §6 站内通知的内存实现：收件箱、未读数、标记已读、删除。
 * 通知本身由 handlers-automations 的「发送通知」步骤写入；M4 之前没有登录，收件箱就是默认用户的。
 */
const DEFAULT_LIMIT = 30;
const MAX_LIMIT = 100;

function toNotification(db: MockDb, n: MockNotification): Notification {
  const base = db.bases.get(n.baseId);
  return {
    ...n,
    baseName: base && !db.deleted.has(n.baseId) ? base.name : null,
    automationName: automationNameOf(db, n.automationId),
  };
}

const unreadCount = (db: MockDb) => notificationsOf(db).filter((n) => n.readAt === null).length;

// 新的在前：created_at DESC, id DESC（与真后端一致）
const newestFirst = (a: MockNotification, b: MockNotification) => b.createdAt.localeCompare(a.createdAt) || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0);

export function registerNotificationRoutes(r: Router, db: MockDb): void {
  r.get('/notifications', async (_req, res, _params, query) => {
    for (const key of query.keys()) {
      if (key !== 'limit' && key !== 'cursor' && key !== 'unread') throw badRequest('不认识的查询参数：' + key, { field: key });
    }
    let limit = DEFAULT_LIMIT;
    if (query.has('limit')) {
      limit = Number(query.get('limit'));
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LIMIT) throw badRequest('limit 必须是 1–' + MAX_LIMIT + ' 的整数', { field: 'limit' });
    }
    const unread = query.get('unread');
    if (unread !== null && unread !== 'true' && unread !== 'false') throw badRequest('unread 只能是 true 或 false', { field: 'unread' });
    const cursor = query.get('cursor');
    if (cursor !== null && !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z\.[0-9a-z-]+$/i.test(cursor)) throw badRequest('cursor 不合法', { field: 'cursor' });

    const all = notificationsOf(db).filter((n) => unread !== 'true' || n.readAt === null).sort(newestFirst);
    let start = 0;
    if (cursor) {
      const [at, id] = cursor.split('.') as [string, string];
      const i = all.findIndex((n) => n.createdAt === decodeURIComponent(at) && n.id === id);
      if (i < 0) throw badRequest('cursor 无效', { field: 'cursor' });
      start = i + 1;
    }
    const page = all.slice(start, start + limit);
    const last = page[page.length - 1];
    sendJson(res, 200, {
      items: page.map((n) => toNotification(db, n)),
      nextCursor: last && start + limit < all.length ? encodeURIComponent(last.createdAt) + '.' + last.id : null,
      unreadCount: unreadCount(db),
    });
  });

  r.get('/notifications/unread-count', async (_req, res) => {
    sendJson(res, 200, { count: unreadCount(db) });
  });

  r.post('/notifications/read-all', async (_req, res) => {
    const updated = unreadCount(db);
    for (const n of notificationsOf(db)) if (!n.readAt) n.readAt = nowIso();
    emitNotifications(db);
    sendJson(res, 200, { updated });
  });

  r.post('/notifications/:id/read', async (_req, res, params) => {
    const n = notificationsOf(db).find((x) => x.id === params.id);
    if (!n) throw notFound('通知');
    // 已读过：不改原来的已读时间
    if (!n.readAt) n.readAt = nowIso();
    emitNotifications(db);
    sendJson(res, 200, toNotification(db, n));
  });

  r.delete('/notifications/:id', async (_req, res, params) => {
    const list = notificationsOf(db);
    const i = list.findIndex((x) => x.id === params.id);
    if (i < 0) throw notFound('通知');
    list.splice(i, 1);
    emitNotifications(db);
    sendNoContent(res);
  });
}
