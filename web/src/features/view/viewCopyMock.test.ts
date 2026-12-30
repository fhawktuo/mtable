import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import type { FilterGroup, ViewConfig } from '../../api/types';
import { createDb, liveFields } from '../../../mock/db';
import { registerViewRoutes } from '../../../mock/handlers-views';
import { identity } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';

type Reply = { status: number; body: any };

/** V3 复制视图的 mock 与服务端规则一致：白名单复制、失效引用摘掉、不继承分享与投递设置 */
function setup() {
  const db = createDb();
  const router = new Router();
  registerViewRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  async function call(method: string, path: string, body: unknown = undefined): Promise<Reply> {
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
    await identity.run(ownerId, async () => {
      try {
        await resolved.route.handler(req, resHttp, resolved.params, new URLSearchParams(), body);
      } catch (err) {
        sendError(resHttp, err);
      }
    });
    return { status, body: response ? JSON.parse(response) : null };
  }
  return { db, call };
}

describe('复制视图 mock（V3）', () => {
  it('只勾筛选与列宽：这两项照搬，字段顺序 / 行高 / 分组 / 汇总回默认；副本同表、排最后', async () => {
    const { db, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const fields = liveFields(db, grid.tableId);
    const amount = fields.find((f) => f.type === 'number')!;
    const kind = fields.find((f) => f.type === 'singleSelect')!;
    const choiceId = (kind.options as { choices: { id: string }[] }).choices[0]!.id;
    const filter: FilterGroup = { conj: 'and', children: [{ fieldId: kind.id, op: 'eq', value: choiceId }] };
    const patched = await call('PATCH', `/views/${grid.id}`, {
      config: { filter, sort: [{ fieldId: amount.id, direction: 'desc' }], columnWidth: { [amount.id]: 200 }, rowHeight: 56,
        fieldOrder: [...fields.map((f) => f.id)].reverse(), hiddenFieldIds: [fields[1]!.id], groupFieldId: kind.id, summaries: { [amount.id]: 'sum' } },
    });
    expect(patched.status).toBe(200);
    const before = db.views.size;
    const copy = await call('POST', `/views/${grid.id}/duplicate`, { name: ' 账单 副本 ', parts: ['filter', 'columnWidth'] });
    expect(copy.status).toBe(201);
    expect(copy.body.name).toBe('账单 副本');
    expect(copy.body.tableId).toBe(grid.tableId);
    expect(copy.body.type).toBe('grid');
    expect(copy.body.position).toBeGreaterThan(grid.position);
    expect(copy.body.shareToken).toBeUndefined();
    expect(copy.body.config.filter).toEqual(filter);
    expect(copy.body.config.columnWidth).toEqual({ [amount.id]: 200 });
    expect(copy.body.config.rowHeight).toBe(36);
    expect(copy.body.config.fieldOrder).toEqual(fields.map((f) => f.id));
    expect(copy.body.config.hiddenFieldIds).toEqual([]);
    expect(copy.body.config.sort).toEqual([]);
    expect(copy.body.config.groupFieldId).toBeNull();
    expect(copy.body.config.summaries).toEqual({});
    expect(db.views.size).toBe(before + 1);
    // 源不受影响；不传 parts 只得到默认配置
    expect((await call('GET', `/views/${grid.id}`)).body.config).toEqual(patched.body.config);
    const plain = await call('POST', `/views/${grid.id}/duplicate`, { name: '空白' });
    expect(plain.body.config.filter).toBeNull();
    expect(plain.body.config.columnWidth).toEqual({});
  });

  it('全维度复制网格得到相同配置；删列后复制不带孤立引用', async () => {
    const { db, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const fields = liveFields(db, grid.tableId);
    const amount = fields.find((f) => f.type === 'number')!;
    const kind = fields.find((f) => f.type === 'singleSelect')!;
    const choiceId = (kind.options as { choices: { id: string }[] }).choices[0]!.id;
    await call('PATCH', `/views/${grid.id}`, {
      config: { filter: { conj: 'and', children: [{ fieldId: kind.id, op: 'eq', value: choiceId }] }, sort: [{ fieldId: amount.id, direction: 'desc' }],
        summaries: { [amount.id]: 'sum' }, groupFieldId: kind.id, columnWidth: { [kind.id]: 120 } },
    });
    const source = (await call('GET', `/views/${grid.id}`)).body as unknown as { config: ViewConfig };
    const all = ['fieldVisibility', 'fieldOrder', 'columnWidth', 'rowHeight', 'filter', 'grouping', 'sort', 'summaries'];
    const full = await call('POST', `/views/${grid.id}/duplicate`, { name: '完整副本', parts: [...all, 'filter'] });
    expect(full.status).toBe(201);
    expect(full.body.config).toEqual(source.config);
    // 删掉筛选与分组用的列：规则摘掉、分组回默认，其它列的排序 / 汇总 / 列宽保留
    db.deleted.add(kind.id);
    const afterDrop = await call('POST', `/views/${grid.id}/duplicate`, { name: '删列后', parts: ['filter', 'grouping', 'sort', 'summaries', 'columnWidth'] });
    expect(afterDrop.status).toBe(201);
    expect(afterDrop.body.config.filter).toBeNull();
    expect(afterDrop.body.config.groupFieldId).toBeNull();
    expect(afterDrop.body.config.sort).toEqual(source.config.sort);
    expect(afterDrop.body.config.summaries).toEqual(source.config.summaries);
    expect(afterDrop.body.config.columnWidth).toEqual({});
  });

  it('维度对这类视图没有意义 → 400；已分享表单的副本不带 token 与跳转，改副本不影响源', async () => {
    const { db, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const foreign = await call('POST', `/views/${grid.id}/duplicate`, { name: 'x', parts: ['rowHeight', 'summaries'] });
    expect(foreign.status).toBe(201); // 网格有行高与汇总
    const kanban = await call('POST', `/tables/${grid.tableId}/views`, { type: 'kanban', name: '看板' });
    expect(kanban.status).toBe(201);
    const bad = await call('POST', `/views/${kanban.body.id}/duplicate`, { name: 'x', parts: ['rowHeight'] });
    expect(bad.status).toBe(400);
    expect(bad.body.error.code).toBe('VALIDATION_FAILED');
    expect(bad.body.error.details.field).toBe('parts');
    expect(bad.body.error.message).toContain('看板视图没有「行高」可复制');
    expect((await call('POST', `/views/${kanban.body.id}/duplicate`, { name: 'x', parts: ['bogus'] })).status).toBe(400);

    const form = await call('POST', `/tables/${grid.tableId}/views`, { type: 'form', name: '报名' });
    expect(form.status).toBe(201);
    await call('PATCH', `/views/${form.body.id}`, { config: { form: { title: '报名表', successMessage: '收到', redirectUrl: '/thanks' } } });
    const shared = await call('POST', `/views/${form.body.id}/share`);
    expect(shared.status).toBe(201);
    const copy = await call('POST', `/views/${form.body.id}/duplicate`, { name: '报名 副本', parts: ['typeSpecific'] });
    expect(copy.status).toBe(201);
    expect(copy.body.type).toBe('form');
    expect(copy.body.shareToken ?? null).toBeNull();
    expect(copy.body.config.form.title).toBe('报名表');
    expect(copy.body.config.form.successMessage).toBe('收到');
    expect(copy.body.config.form.redirectUrl ?? null).toBeNull();
    // 改副本不影响源；源的 token 还在
    await call('PATCH', `/views/${copy.body.id}`, { name: '报名 副本 2', config: { form: { title: '另一张' } } });
    const source = await call('GET', `/views/${form.body.id}`);
    expect(source.body.name).toBe('报名');
    expect(source.body.config.form.title).toBe('报名表');
    expect(source.body.shareToken).toBe(shared.body.token);
    // 副本再分享拿到自己的 token
    expect((await call('POST', `/views/${copy.body.id}/share`)).body.token).not.toBe(shared.body.token);
  });

  it('不存在或已删除的来源 → 404；空名 → 400', async () => {
    const { db, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const missing = await call('POST', '/views/00000000-0000-0000-0000-000000000000/duplicate', { name: 'x' });
    expect(missing.status).toBe(404);
    expect(missing.body.error.code).toBe('RESOURCE_NOT_FOUND');
    expect((await call('POST', `/views/${grid.id}/duplicate`, { name: '  ' })).status).toBe(400);
    const copy = await call('POST', `/views/${grid.id}/duplicate`, { name: '待删' });
    await call('DELETE', `/views/${copy.body.id}`);
    expect(db.deleted.has(copy.body.id)).toBe(true);
    expect((await call('POST', `/views/${copy.body.id}/duplicate`, { name: 'x' })).status).toBe(404);
  });
});