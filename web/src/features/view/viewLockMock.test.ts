import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import { createDb, liveViews } from '../../../mock/db';
import type { ViewConfig } from '../../api/types';
import { registerViewRoutes } from '../../../mock/handlers-views';
import { registerShareRoutes } from '../../../mock/handlers-shares';
import { identity } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';

type Reply = { status: number; body: any };

/** V4 视图锁的 mock 与服务端同一套规则：锁着时所有写路径 409、过期版本 412、锁是管理员操作、副本不带锁 */
function setup() {
  const db = createDb();
  const router = new Router();
  registerViewRoutes(router, db);
  registerShareRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  db.auth.members.set('u-editor', { role: 'editor', joinedAt: '' });
  async function call(method: string, path: string, body: unknown = undefined, as = ownerId): Promise<Reply> {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(`${method} ${path} 没有路由`);
    let status = 0;
    let response = '';
    const req = { headers: {} } as unknown as IncomingMessage;
    const res = {
      setHeader() {},
      statusCode: 0,
      end(text: string) {
        response = text;
        status = res.statusCode;
      },
    };
    const resHttp = res as unknown as ServerResponse;
    await identity.run(as, async () => {
      try {
        await resolved.route.handler(req, resHttp, resolved.params, new URLSearchParams(), body);
      } catch (err) {
        sendError(resHttp, err);
      }
    });
    return { status, body: response ? JSON.parse(response) : null };
  }
  return { db, ownerId, call };
}

const code = (r: Reply) => r.body?.error?.code;

describe('视图锁 mock（V4）', () => {
  it('锁着时 PATCH / 删除 / 移动 / 表单分享 / 公开链接全部 409；副本不带锁；解锁后恢复且幂等', async () => {
    const { db, call } = setup();
    const views = [...db.views.values()].filter((v) => !db.deleted.has(v.id));
    const grid = views.find((v) => v.type === 'grid')!;
    const kanban = [...db.views.values()].find((v) => v.type === 'kanban' && !db.deleted.has(v.id))!;
    const created = await call('POST', `/tables/${grid.tableId}/views`, { type: 'form', name: '报名' });
    expect(created.status).toBe(201);
    const form = created.body;
    const others = liveViews(db, grid.tableId);

    const saved = await call('PATCH', `/views/${grid.id}`, { config: { rowHeight: 56 } });
    expect(saved.status).toBe(200);
    expect(saved.body.configVersion).toBe(2);

    const locked = await call('PUT', `/views/${grid.id}/lock`, { mode: 'locked' });
    expect(locked.status).toBe(200);
    expect(locked.body).toMatchObject({ canConfigure: false, lock: { mode: 'locked' } });
    expect(locked.body.lock.lockedBy).toBeTruthy();
    const got = await call('GET', `/views/${grid.id}`);
    expect(got.body.configVersion).toBe(3);
    expect(got.body.lock.mode).toBe('locked');

    expect(code(await call('PATCH', `/views/${grid.id}`, { config: { rowHeight: 88 } }))).toBe('VIEW_LOCKED');
    expect(code(await call('PATCH', `/views/${grid.id}`, { name: '改名' }))).toBe('VIEW_LOCKED');
    expect((await call('GET', `/views/${grid.id}`)).body.config.rowHeight).toBe(56);

    await call('PUT', `/views/${kanban.id}/lock`, { mode: 'locked' });
    const del = await call('DELETE', `/views/${kanban.id}`);
    expect(del.status).toBe(409);
    await call('PUT', `/views/${kanban.id}/lock`, { mode: 'collaborative' });

    // 表格在首位且锁着：挪它 409；只交换后面两个放行，表格仍在首位
    expect(others[0]!.id).toBe(grid.id);
    expect(code(await call('PUT', `/tables/${grid.tableId}/views/order`, { viewIds: [others[1]!.id, grid.id, ...others.slice(2).map((v) => v.id)] }))).toBe('VIEW_LOCKED');
    const swapped = [others[0]!, others[2]!, others[1]!, ...others.slice(3)].map((v) => v.id);
    const ok = await call('PUT', `/tables/${grid.tableId}/views/order`, { viewIds: swapped });
    expect(ok.status).toBe(200);
    expect(ok.body.items[0].id).toBe(grid.id);

    await call('PUT', `/views/${form.id}/lock`, { mode: 'locked' });
    expect(code(await call('POST', `/views/${form.id}/share`))).toBe('VIEW_LOCKED');
    expect(code(await call('POST', `/views/${form.id}/share/rotate`))).toBe('VIEW_LOCKED');

    const amount = [...db.fields.values()].find((f) => f.tableId === grid.tableId && f.type === 'number')!;
    const pl = await call('POST', `/views/${grid.id}/public-links`, { fieldIds: [amount.id] });
    expect(code(pl)).toBe('VIEW_LOCKED');

    // 从锁定源复制：副本是快照，不带锁
    const copy = await call('POST', `/views/${grid.id}/duplicate`, { name: '副本', parts: ['rowHeight'] });
    expect(copy.status).toBe(201);
    expect(copy.body.lock).toEqual({ mode: 'collaborative' });
    expect(copy.body.configVersion).toBe(1);
    expect(copy.body.config.rowHeight).toBe(56);

    const unlocked = await call('PUT', `/views/${grid.id}/lock`, { mode: 'collaborative' });
    expect(unlocked.body).toEqual({ canConfigure: true, lock: { mode: 'collaborative' } });
    expect((await call('GET', `/views/${grid.id}`)).body.configVersion).toBe(4);
    // 重复解锁幂等：不再加版本
    await call('PUT', `/views/${grid.id}/lock`, { mode: 'collaborative' });
    expect((await call('GET', `/views/${grid.id}`)).body.configVersion).toBe(4);
    const again = await call('PATCH', `/views/${grid.id}`, { config: { rowHeight: 88 } });
    expect(again.status).toBe(200);
    expect(again.body.configVersion).toBe(5);
  });

  it('锁是管理员操作：编辑者 403；页面版本过期 412 不覆盖；非法 mode / 不存在的视图', async () => {
    const { db, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;

    const denied = await call('PUT', `/views/${grid.id}/lock`, { mode: 'locked' }, 'u-editor');
    expect(denied.status).toBe(403);
    expect(grid.lock?.mode ?? 'collaborative').toBe('collaborative');

    expect((await call('PUT', `/views/${grid.id}/lock`, { mode: 'frozen' })).status).toBe(400);
    expect((await call('PUT', `/views/${grid.id}/lock`, {})).status).toBe(400);
    expect((await call('PUT', '/views/nope/lock', { mode: 'locked' })).status).toBe(404);

    // 过期页面：带的版本与服务端不一致 → 412，配置不变
    await call('PATCH', `/views/${grid.id}`, { config: { rowHeight: 56 } });
    const stale = await call('PATCH', `/views/${grid.id}`, { configVersion: 1, config: { rowHeight: 88 } });
    expect(stale.status).toBe(412);
    expect(code(stale)).toBe('VERSION_CONFLICT');
    expect((grid.config as ViewConfig).rowHeight).toBe(56);
    const fresh = await call('PATCH', `/views/${grid.id}`, { configVersion: 2, config: { rowHeight: 88 } });
    expect(fresh.status).toBe(200);
    expect(fresh.body.configVersion).toBe(3);
    expect((await call('PATCH', `/views/${grid.id}`, { configVersion: 'x' })).status).toBe(400);
  });
});
