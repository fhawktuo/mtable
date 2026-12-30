import type { IncomingMessage, ServerResponse } from 'node:http';
import { expect, it } from 'vitest';
import { createDb } from '../../../mock/db.js';
import type { LiveEvent } from '@/api/live';
import { emitRecords, registerLiveRoutes } from '../../../mock/live.js';
import { identity } from '../../../mock/permissions.js';
import { OWNER_ID, registerAuthRoutes } from '../../../mock/handlers-auth.js';
import { registerMemberRoutes } from '../../../mock/handlers-members.js';
import { registerCommentRoutes } from '../../../mock/handlers-comments.js';
import { notificationsOf } from '../../../mock/handlers-automations.js';
import { notifyWatchers } from '../../../mock/notify.js';
import { Router } from '../../../mock/router.js';

it('管理员移出或自行退出时注销关注，重新入组后不会恢复旧订阅', async () => {
  const db = createDb();
  const routes = new Router();
  registerMemberRoutes(routes, db);
  registerCommentRoutes(routes, db);
  const row = [...db.records.values()][0]!;
  const user = { id: 'watcher', name: '小王', email: null, password: null, createdAt: new Date().toISOString() };
  db.auth.users.set(user.id, user);
  const join = () => db.auth.members.set(user.id, { role: 'editor', joinedAt: new Date().toISOString() });
  async function request(who: string, method: string, path = '/records/' + row.id + '/watch') {
    const route = routes.resolve(method, path);
    if (!('route' in route)) throw Error('找不到路由');
    let result = '';
    const response = { setHeader() {}, end(text?: string) { if (text) result = text; } } as unknown as ServerResponse;
    const req = { user: db.auth.users.get(who) } as unknown as IncomingMessage;
    await route.route.handler(req, response, route.params, new URLSearchParams(), null);
    return result ? JSON.parse(result) : null;
  }
  join();
  for (const who of [OWNER_ID, user.id]) {
    await request(user.id, 'PUT');
    expect(await request(user.id, 'GET')).toEqual({ watching: true, watchers: [{ userId: user.id, name: user.name }] });
    await request(who, 'DELETE', '/members/' + user.id);
    expect(db.watches.has(row.id)).toBe(false);
    await expect(request(user.id, 'PUT')).rejects.toMatchObject({ code: 'FORBIDDEN' });
    db.watches.set(row.id, new Set([user.id]));
    expect(await request(OWNER_ID, 'GET')).toEqual({ watching: false, watchers: [] });
    notifyWatchers(db, row, 'update', [], OWNER_ID, 'user', new Date().toISOString());
    expect(notificationsOf(db).some((n) => n.userId === user.id && n.recordId === row.id)).toBe(false);
    db.watches.delete(row.id);
    join();
    expect(await request(user.id, 'GET')).toEqual({ watching: false, watchers: [] });
  }
});

it('非所有者改名后在场心跳与记录事件都使用当前成员的新名字', async () => {
  const db = createDb();
  const routes = new Router();
  registerAuthRoutes(routes, db);
  registerLiveRoutes(routes, db);
  const user = { id: 'editor', name: '小王', email: null, password: null, createdAt: new Date().toISOString() };
  db.auth.users.set(user.id, user);
  db.auth.members.set(user.id, { role: 'editor', joinedAt: user.createdAt });
  const row = [...db.records.values()][0]!;
  const events: LiveEvent[] = [];
  db.live.emit = (ev) => events.push(ev);
  const req = { user } as unknown as IncomingMessage;
  const res = { setHeader() {}, end() {} } as unknown as ServerResponse;
  async function call(method: string, path: string, body: unknown) {
    const route = routes.resolve(method, path);
    if (!('route' in route)) throw Error('找不到路由');
    await identity.run(user.id, () => route.route.handler(req, res, route.params, new URLSearchParams(), body));
  }
  await call('PATCH', '/auth/me', { name: '小明' });
  await call('PUT', '/presence', { tableId: row.tableId, state: 'viewing' });
  identity.run(user.id, () => emitRecords(db, row.tableId, [row.id], 'insert'));
  expect(events).toMatchObject([
    { type: 'presence', userId: user.id, userName: '小明' },
    { type: 'records.changed', actor: { id: user.id, name: '小明', kind: 'user' } },
  ]);
});
