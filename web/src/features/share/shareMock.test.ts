import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import { createWidget, listDashboards, widgetsOf } from '../../../mock/dash-store';
import { createDb, insertRecordRow } from '../../../mock/db';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema';
import { registerShareRoutes } from '../../../mock/handlers-shares';
import { identity, rules } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';
import { PUBLISHABLE_TYPES } from '../../api/publicShares';

type Reply = { status: number; body: any };

/** 走一遍 mock：管理（owner 身份）→ 访客（匿名 + 授权）→ 撤销 */
function setup() {
  const db = createDb();
  const router = new Router();
  registerShareRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
  async function call(method: string, path: string, body: unknown = undefined, headers: Record<string, string> = {}, as: string | null = null): Promise<Reply> {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(`${method} ${path} 没有路由`);
    let status = 0;
    let response = '';
    const req = { headers } as unknown as IncomingMessage;
    const res = {
      setHeader() {},
      statusCode: 0,
      end(text: string) {
        response = text;
        status = res.statusCode;
      },
    };
    const resHttp = res as unknown as ServerResponse;
    const run = async () => {
      try {
        await resolved.route.handler(req, resHttp, resolved.params, new URLSearchParams(), body);
      } catch (err) {
        sendError(resHttp, err);
      }
    };
    if (as) await identity.run(as, run);
    else await identity.run('', run);
    return { status, body: response ? JSON.parse(response) : null };
  }
  const admin = (method: string, path: string, body?: unknown) => call(method, path, body, {}, ownerId);
  return { db, grid, admin, call };
}

describe('公开链接 mock 与合同一致', () => {
  it('公开图表保留系列与关联分组名称，主字段不可见时只给占位', async () => {
    const { db, admin, call } = setup();
    const base = [...db.bases.values()][0]!;
    const dash = listDashboards(db, base.id)[0]!;
    const clients = createTableFromInput(db, base, { name: '客户' });
    const jobs = createTableFromInput(db, base, { name: '订单' });
    const link = createFieldEntity(db, jobs, { name: '客户', type: 'link', options: { tableId: clients.id } });
    const amount = createFieldEntity(db, jobs, { name: '金额', type: 'number' });
    const ids = ['甲', '乙'].map((name, i) => {
      const client = insertRecordRow(db, clients.id, { [clients.primaryFieldId]: name }, db.clock());
      insertRecordRow(db, jobs.id, { [jobs.primaryFieldId]: '共用分类', [link.id]: [client.id], [amount.id]: 10 + i }, db.clock());
      return client.id;
    });
    const widgets = [{ groupBy: { fieldId: link.id } }, { groupBy: { fieldId: jobs.primaryFieldId }, seriesBy: [{ fieldId: link.id }] }]
      .map((dimensions) => createWidget(db, dash, { type: 'bar', title: '金额', source: {
        tableId: jobs.id, ...dimensions, aggregate: { fieldId: amount.id, fn: 'sum' },
      } }));
    const publish = async () => {
      const created = await admin('POST', '/dashboards/' + dash.id + '/public-links', { fieldIds: widgets.map((w) => w.id) });
      expect(created.status).toBe(201);
      const opened = await call('POST', '/public/shares/open', { token: created.body.token });
      return async () => (await call('GET', '/public/shares/report', undefined, { authorization: 'Bearer ' + opened.body.grant })).body.cards;
    };
    const read = await publish();
    const cards = await read();
    expect(cards[0].rows).toEqual([{ label: '乙', value: 11 }, { label: '甲', value: 10 }]);
    expect(cards[1].rows).toContainEqual({ label: '指标 1 · 甲 · 共用分类', value: 10 });
    expect(cards[1].rows).toContainEqual({ label: '指标 1 · 乙 · 共用分类', value: 11 });
    for (const id of ids) expect(JSON.stringify(cards)).not.toContain(id);
    const role = clients.id + '/owner';
    rules(db).set(role, { role: 'owner', tableId: clients.id, revision: 1, hiddenFieldIds: [clients.primaryFieldId],
      readOnlyFieldIds: [], rowMode: 'all', filter: null });
    expect((await read())[0].rows[0].label).toBe('关联记录不可用');
    const restricted = await publish();
    rules(db).delete(role);
    expect((await restricted())[1].rows[0].label).toBe('指标 1 · 关联记录不可用 · 共用分类');
  });
  it('多指标只投影金额显示参数和计数精度，保留原始数值', async () => {
    const { db, admin, call } = setup();
    const dash = listDashboards(db, [...db.bases.keys()][0]!)[0]!;
    const amount = [...db.fields.values()].find((f) => f.name === '金额' && f.type === 'number')!;
    amount.options = { format: 'currency', precision: 2, symbol: '¥' };
    const category = [...db.fields.values()].find((f) => f.tableId === amount.tableId && f.name === '分类')!;
    const widget = createWidget(db, dash, { type: 'bar', title: '分类', source: {
      tableId: amount.tableId, groupBy: { fieldId: category.id },
      aggregate: { fieldId: amount.id, fn: 'sum' }, additionalAggregates: [{ fieldId: amount.id, fn: 'count' }],
    } });
    const created = await admin('POST', '/dashboards/' + dash.id + '/public-links', { fieldIds: [widget.id] });
    expect(created.status).toBe(201);
    const opened = await call('POST', '/public/shares/open', { token: created.body.token });
    const result = await call('GET', '/public/shares/report', undefined, { authorization: 'Bearer ' + opened.body.grant });
    const card = result.body.cards[0];
    expect(card.numberFormats).toEqual([{ format: 'currency', precision: 2, symbol: '¥' }, { format: 'number', precision: 0 }]);
    for (const formatIndex of [0, 1]) expect(card.rows).toContainEqual(expect.objectContaining({ formatIndex, value: expect.any(Number) }));
    for (const id of [amount.id, amount.tableId, category.id, widget.id]) expect(JSON.stringify(card)).not.toContain(id);
  });

  it('只读记录和报告不提供网格查询，日报设置按用户保存', async () => {
    const { db, grid, admin, call } = setup();
    const field = [...db.fields.values()].find(f => f.tableId === grid.tableId && f.isPrimary)!;
    const record = [...db.records.values()].find(r => r.tableId === grid.tableId && !db.deleted.has(r.id))!;
    const dash = listDashboards(db, [...db.bases.keys()][0]!)[0]!;
    const widget = widgetsOf(db, dash.id).find(w => w.type === 'metric')!;
    for (const [kind, id, key] of [['record', record.id, field.id], ['dashboard', dash.id, widget.id]] as const) {
      const path = '/' + kind + 's/' + id + '/public-links';
      const created = await admin('POST', path, { fieldIds:[key] });
      expect(created.status).toBe(201);
      const opened = await call('POST', '/public/shares/open', { token:created.body.token });
      expect(opened.body.kind).toBe(kind);
      const auth = { authorization:'Bearer ' + opened.body.grant };
      expect((await call('GET','/public/shares/meta', undefined, auth)).status).toBe(403);
      const result = await call('GET','/public/shares/report', undefined, auth);
      expect(result.status).toBe(200);
      expect(result.body.cards[0].rows).toHaveLength(1);
      expect(Object.keys(result.body.cards[0].rows[0]).sort()).toEqual(['label','value']);
      if (kind === 'dashboard') expect(result.body.cards[0].numberFormats).toEqual([{ format: 'number', precision: 2 }]);
      expect(JSON.stringify(result.body)).not.toContain(id);
      await admin('DELETE', '/public-links/'+created.body.id);
      expect((await call('GET','/public/shares/report', undefined, auth)).status).toBe(403);
    }
    const path = '/dashboards/' + dash.id + '/daily';
    const settings = { enabled:true, time:'07:00',zone:'Asia/Shanghai',widgetIds:[widget.id],email:false };
    expect((await admin('PUT',path,settings)).status).toBe(204);
    expect((await admin('GET',path)).body.subscription).toEqual(settings);
    expect((await call('GET',path)).status).toBe(403);
  });

  it('创建 → 打开 → meta / rows / stats → 轮换让旧授权失效 → 撤销后关闭', async () => {
    const { db, grid, admin, call } = setup();
    const fields = [...db.fields.values()].filter((f) => f.tableId === grid.tableId && PUBLISHABLE_TYPES.has(f.type) && !db.deleted.has(f.id));
    const fieldIds = fields.slice(0, 2).map((f) => f.id);
    // 非管理员不能创建
    const editor = [...db.auth.members.entries()].find(([, m]) => m.role === 'editor');
    if (editor) {
      const denied = await call('POST', `/views/${grid.id}/public-links`, { fieldIds }, {}, editor[0]);
      expect(denied.status).toBe(403);
    }
    const created = await admin('POST', `/views/${grid.id}/public-links`, { fieldIds, password: 'open-sesame' });
    expect(created.status).toBe(201);
    expect(created.body.token).toHaveLength(43);
    expect(created.body.hasPassword).toBe(true);
    const list = await admin('GET', `/views/${grid.id}/public-links`);
    expect(list.body.items).toHaveLength(1);
    expect(list.body.items[0].token).toBeUndefined();
    // 访客：需要密码 → 错密码 → 对
    const token = created.body.token;
    expect((await call('POST', '/public/shares/open', { token })).body.error.code).toBe('VIEW_SHARE_RESTRICTED');
    expect((await call('POST', '/public/shares/open', { token, password: 'nope' })).body.error.details.reason).toBe('password_invalid');
    const opened = await call('POST', '/public/shares/open', { token, password: 'open-sesame' });
    expect(opened.status).toBe(200);
    expect(opened.body.grant).toMatch(/^ms1\./);
    const auth = { authorization: `Bearer ${opened.body.grant}` };
    const meta = await call('GET', '/public/shares/meta', undefined, auth);
    expect(meta.status).toBe(200);
    expect(meta.body.columns.map((c: { id: string }) => c.id)).toEqual(fieldIds);
    expect(meta.body.columns.every((c: { options: unknown }) => !JSON.stringify(c.options ?? {}).includes('expression'))).toBe(true);
    const rows = await call('POST', '/public/shares/rows', { limit: 2 }, auth);
    expect(rows.status).toBe(200);
    expect(rows.body.records[0].cells).toHaveProperty(fieldIds[0]!);
    expect(Object.keys(rows.body.records[0])).toEqual(['id', 'cells']);
    // 隐藏列筛选 400；tableId 400
    const hiddenField = [...db.fields.values()].find((f) => f.tableId === grid.tableId && !fieldIds.includes(f.id) && !db.deleted.has(f.id))!;
    expect((await call('POST', '/public/shares/rows', { filter: { conj: 'and', children: [{ fieldId: hiddenField.id, op: 'eq', value: 'x' }] } }, auth)).status).toBe(400);
    expect((await call('POST', '/public/shares/rows', { tableId: grid.tableId }, auth)).status).toBe(400);
    const stats = await call('POST', '/public/shares/stats', {}, auth);
    expect(stats.status).toBe(200);
    expect(stats.body.count).toBeGreaterThan(0);
    expect((await call('POST', '/public/shares/stats', { aggregates: [] }, auth)).status).toBe(400);
    // 没有 / 坏授权
    expect((await call('GET', '/public/shares/meta')).body.error.details.reason).toBe('grant_missing');
    // 轮换：旧 token 404、旧授权关闭、新 token 可用
    const rotated = await admin('POST', `/public-links/${created.body.id}/rotate`);
    expect(rotated.body.version).toBe(2);
    expect((await call('POST', '/public/shares/open', { token })).status).toBe(404);
    expect((await call('GET', '/public/shares/meta', undefined, auth)).body.error.code).toBe('VIEW_SHARE_RESTRICTED');
    const reopened = await call('POST', '/public/shares/open', { token: rotated.body.token, password: 'open-sesame' });
    expect(reopened.status).toBe(200);
    // 撤销
    expect((await admin('DELETE', `/public-links/${created.body.id}`)).status).toBe(204);
    expect((await admin('DELETE', `/public-links/${created.body.id}`)).status).toBe(204);
    const closed = await call('POST', '/public/shares/open', { token: rotated.body.token, password: 'open-sesame' });
    expect(closed.body.error).toMatchObject({ code: 'VIEW_SHARE_CLOSED', details: { reason: 'revoked' } });
    expect((await admin('GET', `/views/${grid.id}/public-links`)).body.items).toHaveLength(0);
    // 已撤销的链接再轮换 → 404（和真实后端一致）
    expect((await admin('POST', `/public-links/${created.body.id}/rotate`)).status).toBe(404);
  });

  it('轮换只作废本链接的授权；发布时的筛选快照一直生效', async () => {
    const { db, grid, admin, call } = setup();
    const fields = [...db.fields.values()].filter((f) => f.tableId === grid.tableId && PUBLISHABLE_TYPES.has(f.type) && !db.deleted.has(f.id));
    const fieldIds = fields.slice(0, 2).map((f) => f.id);
    const a = await admin('POST', `/views/${grid.id}/public-links`, { fieldIds });
    const b = await admin('POST', `/views/${grid.id}/public-links`, { fieldIds });
    const openedA = await call('POST', '/public/shares/open', { token: a.body.token });
    const openedB = await call('POST', '/public/shares/open', { token: b.body.token });
    const authA = { authorization: `Bearer ${openedA.body.grant}` };
    const authB = { authorization: `Bearer ${openedB.body.grant}` };
    expect((await call('GET', '/public/shares/meta', undefined, authA)).status).toBe(200);
    // 轮换 A：A 的授权失效，B 的照常
    await admin('POST', `/public-links/${a.body.id}/rotate`);
    expect((await call('GET', '/public/shares/meta', undefined, authA)).body.error.code).toBe('VIEW_SHARE_RESTRICTED');
    expect((await call('GET', '/public/shares/meta', undefined, authB)).status).toBe(200);
    // 发布时视图有筛选：之后把筛选清掉，旧链接仍按快照收着
    const primary = fields.find((f) => f.isPrimary) ?? fields[0]!;
    grid.config.filter = { conj: 'and', children: [{ fieldId: primary.id, op: 'is_empty', value: null }] };
    const snapshot = await admin('POST', `/views/${grid.id}/public-links`, { fieldIds });
    const openedS = await call('POST', '/public/shares/open', { token: snapshot.body.token });
    const authS = { authorization: `Bearer ${openedS.body.grant}` };
    expect((await call('POST', '/public/shares/rows', {}, authS)).body.page.total).toBe(0);
    grid.config.filter = null;
    expect((await call('POST', '/public/shares/rows', {}, authS)).body.page.total).toBe(0);
    // 新发的链接没有快照 → 能看见全部
    const fresh = await admin('POST', `/views/${grid.id}/public-links`, { fieldIds });
    const openedF = await call('POST', '/public/shares/open', { token: fresh.body.token });
    expect((await call('POST', '/public/shares/rows', {}, { authorization: `Bearer ${openedF.body.grant}` })).body.page.total).toBeGreaterThan(0);
  });
});
