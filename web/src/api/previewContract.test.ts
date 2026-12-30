// @vitest-environment node
import type { IncomingMessage, ServerResponse } from 'node:http';
import { expect, it, vi } from 'vitest';
import type { PlanConfig } from './importPlans.js';
import { preview, write } from '../../mock/handlers-import-plans.js';
import { createFieldEntity, createTableFromInput } from '../../mock/handlers-schema.js';
import { createDb, insertRecordRow, liveRecords } from '../../mock/db.js';
import { sumTokens } from '../../mock/handlers-llm-calls.js';
import { createMockRouter } from '../../mock/plugin.js';
import { identity, rules } from '../../mock/permissions.js';
import { sendError } from '../../mock/util.js';

function setup() {
  const db = createDb();
  const router = createMockRouter(db);
  const me = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  async function call(method: string, path: string, body?: unknown) {
    const url = new URL(path, 'http://localhost');
    const found = router.resolve(method, url.pathname);
    if (!('route' in found)) throw Error(method + ' ' + path);
    let raw = '';
    const res = { setHeader() {}, statusCode: 200, end(s?: string) { raw = s ?? ''; } } as unknown as ServerResponse;
    try {
      await identity.run(me, () => found.route.handler(
        { headers: {} } as IncomingMessage, res, found.params, url.searchParams, body,
      ));
    } catch (error) { sendError(res, error); }
    return { status: res.statusCode, json: raw ? JSON.parse(raw) : null };
  }
  return { db, call };
}

it('真实环境专属操作明确提示不可用，预览没有推送密钥', async () => {
  const { call, db } = setup();
  const count = db.bases.size;
  for (const [method, path] of [
    ['GET', '/bases/example/archive'], ['POST', '/archives/restore'], ['GET', '/dashboards/example/daily/2026-12-29/pdf'],
  ] as const) {
    expect(await call(method, path, {})).toMatchObject({ status: 501, json: { error: { code: 'PREVIEW_UNAVAILABLE' } } });
  }
  expect(db.bases.size).toBe(count);
  expect((await call('GET', '/auth/push')).json).toEqual({ key: null });
  expect((await call('PUT', '/auth/push', { endpoint: 'device', enable: true })).status).toBe(400);
  expect((await call('PUT', '/auth/push', { endpoint: 'device', enable: false })).status).toBe(204);
});

it('表事件流保留各次变更的前后值，按操作筛选并从游标继续', async () => {
  const { db, call } = setup();
  const baseId = [...db.bases.keys()][0]!;
  const table = (await call('POST', '/bases/' + baseId + '/tables', { name: '事件' })).json;
  const title = table.primaryFieldId;
  const path = '/tables/' + table.id;
  const item = (await call('POST', path + '/records', { data: { [title]: '甲' } })).json;
  const same = (await call('PATCH', '/records/' + item.id, { data: { [title]: '甲' } })).json;
  await call('PATCH', '/records/' + item.id, { data: { [title]: '乙' } });
  await call('DELETE', '/records/' + item.id);
  const first = (await call('GET', path + '/events?limit=1')).json;
  expect(first.events).toMatchObject([{ tableId: table.id, op: 'insert', before: null, after: { data: { [title]: '甲' } } }]);
  const second = (await call('GET', path + '/events?since=' + first.nextCursor)).json;
  expect(second.events).toMatchObject([
    { op: 'update', before: same, after: { version: 3, data: { [title]: '乙' } } },
    { op: 'delete', before: { version: 3, data: { [title]: '乙' } }, after: null },
  ]);
  expect((await call('GET', path + '/events?ops=update')).json.events).toHaveLength(1);
  expect((await call('GET', path + '/events?since=no')).status).toBe(400);
  expect((await call('GET', path + '/events?ops=update,')).status).toBe(400);
  expect((await call('GET', '/tables/missing/events')).status).toBe(404);
  const live = (await call('POST', path + '/records', { data: { [title]: '丙' } })).json;
  rules(db).set(table.id + '/owner', {
    role: 'owner', tableId: table.id, revision: 1, hiddenFieldIds: [title], readOnlyFieldIds: [], rowMode: 'all', filter: null,
  });
  const empty = (await call('GET', path + '/events?limit=3')).json;
  expect(empty.events).toEqual([]);
  expect(empty.nextCursor).toBeTruthy();
  const last = (await call('GET', path + '/events?since=' + empty.nextCursor)).json;
  expect(last.events).toMatchObject([{ recordId: live.id, changedFieldIds: [] }]);
  expect(last.events[0].after.data).not.toHaveProperty(title);
  expect(last.nextCursor).toBeNull();
});

it('摘链与新增同版本时历史翻页不漏项，回收站恢复按空记录到当前值记一次修改', async () => {
  const { db, call } = setup();
  const base = [...db.bases.values()][0]!;
  const customers = createTableFromInput(db, base, { name: '客户' });
  const orders = createTableFromInput(db, base, { name: '订单' });
  const link = createFieldEntity(db, orders, { name: '客户', type: 'link', options: { tableId: customers.id } });
  const customer = (await call('POST', '/tables/' + customers.id + '/records', { data: { [customers.primaryFieldId]: '甲' } })).json;
  const order = (await call('POST', '/tables/' + orders.id + '/records', { data: { [link.id]: [customer.id] } })).json;
  await call('DELETE', '/records/' + customer.id);
  const history = '/records/' + order.id + '/history';
  const first = (await call('GET', history + '?limit=1')).json;
  expect(first.revisions).toMatchObject([{ op: 'update', version: 1, isCascade: true }]);
  expect((await call('GET', history + '?cursor=' + first.nextCursor)).json).toMatchObject({
    revisions: [{ op: 'insert', version: 1 }], nextCursor: null,
  });
  const emit = vi.spyOn(db.live, 'emit');
  expect((await call('POST', '/trash/record/' + customer.id + '/restore')).status).toBe(200);
  expect(emit).toHaveBeenCalledTimes(1);
  expect((await call('GET', '/tables/' + customers.id + '/events')).json.events).toMatchObject([
    { op: 'insert' }, { op: 'delete', before: { version: 1 } }, { op: 'update', before: null, after: { version: 3, data: customer.data } },
  ]);
});

it('导入方案预览和失败回滚不发事件，提交的新增和更新与历史、实时通知一致', async () => {
  const { db, call } = setup();
  const base = [...db.bases.values()][0]!;
  const customers = createTableFromInput(db, base, { name: '客户' });
  const orders = createTableFromInput(db, base, { name: '订单' });
  const link = createFieldEntity(db, orders, { name: '客户', type: 'link', options: { tableId: customers.id } });
  const config: PlanConfig = {
    tableId: orders.id, steps: [], matchGroups: [[orders.primaryFieldId]], updateFields: [link.id],
    mappings: [{ source: '单号', fieldId: orders.primaryFieldId }, { source: '客户', fieldId: link.id }],
    onMatch: 'update', onMissing: 'create', executionMode: 'confirm', createLinkedRecords: true,
  };
  const actor = { id: 'editor', name: '编辑' };
  db.auth.users.set(actor.id, { ...[...db.auth.users.values()][0]!, ...actor });
  const emit = vi.spyOn(db.live, 'emit');
  const events = async (tableId: string) => (await call('GET', '/tables/' + tableId + '/events')).json.events;
  const plan = (name: string) => preview(db, config, { 单号: '001', 客户: name });
  const commit = (result: ReturnType<typeof preview>) => identity.run(actor.id, () =>
    write(db, { config, id: 'plan-run', status: 'writing', updatedAt: '' }, [{ rowNumber: 1, source: result.cells, result }]));
  for (let i = 0; i < 3; i++) expect(plan('甲').action).toBe('create');
  expect(await events(customers.id)).toEqual([]);
  expect(emit).not.toHaveBeenCalled();
  commit(plan('甲'));
  expect(await events(customers.id)).toMatchObject([{ op: 'insert', actor, bulkId: 'plan-run', source: { importPlanRunId: 'plan-run' } }]);
  expect(emit).toHaveBeenCalledTimes(2);
  const stale = plan('乙');
  commit(plan('丙'));
  commit(stale);
  expect(stale.status).toBe('review');
  expect(emit).toHaveBeenCalledTimes(4);
  expect(await events(customers.id)).toHaveLength(2);
  const changes = await events(orders.id);
  expect(changes).toMatchObject([{ op: 'insert', actor }, { op: 'update', actor, changedFieldIds: [link.id] }]);
  const { revisions } = (await call('GET', '/records/' + changes[0].recordId + '/history')).json;
  expect(revisions).toMatchObject([{ id: changes[1].id, actor }, { id: changes[0].id, actor }]);
  expect(revisions[0]).not.toHaveProperty('event');
});

it('级联导入仅按匹配行保留的上级建下级，允许改名，筛选变化后拒绝旧预览', async () => {
  const { db, call } = setup();
  const base = [...db.bases.values()][0]!;
  const customers = createTableFromInput(db, base, { name: '客户' });
  const projects = createTableFromInput(db, base, { name: '项目' });
  const orders = createTableFromInput(db, base, { name: '订单' });
  const customer = (name: string) => insertRecordRow(db, customers.id, { [customers.primaryFieldId]: name }, db.clock());
  const a = customer('甲'), b = customer('乙');
  const owner = createFieldEntity(db, projects, { name: '所属客户', type: 'link', options: { tableId: customers.id, multiple: false } });
  const parent = createFieldEntity(db, orders, { name: '客户', type: 'link', options: { tableId: customers.id, multiple: false } });
  const child = createFieldEntity(db, orders, { name: '项目', type: 'link', options: {
    tableId: projects.id, multiple: false, filter: { sourceFieldId: parent.id, targetFieldId: owner.id },
  } });
  insertRecordRow(db, projects.id, { [projects.primaryFieldId]: '同名', [owner.id]: [b.id] }, db.clock());
  const order = insertRecordRow(db, orders.id, { [orders.primaryFieldId]: '001', [parent.id]: [a.id] }, db.clock());
  const config: PlanConfig = {
    tableId: orders.id, steps: [], matchGroups: [[orders.primaryFieldId]], updateFields: [child.id],
    mappings: [{ source: '单号', fieldId: orders.primaryFieldId }, { source: '客户', fieldId: parent.id }, { source: '项目', fieldId: child.id }],
    onMatch: 'update', onMissing: 'create', executionMode: 'confirm', createLinkedRecords: true,
  };
  const plan = (name: string) => preview(db, config, { 单号: '001', 客户: '未选中的客户', 项目: name });
  const commit = (result: ReturnType<typeof plan>) => write(db, { config, id: 'run', status: 'writing', updatedAt: '' },
    [{ rowNumber: 1, source: result.cells, result }]);
  const first = plan('同名');
  expect(first.plannedLinks).toEqual([{ fieldId: child.id, targetTableId: projects.id, name: '同名' }]);
  expect((await call('PATCH', '/fields/' + child.id, { name: '对应项目' })).status).toBe(200);
  commit(first);
  expect(first.status).toBe('updated');
  expect(liveRecords(db, customers.id)).toHaveLength(2);
  const project = liveRecords(db, projects.id).at(-1)!;
  expect(project.data[owner.id]).toEqual([a.id]);
  expect(db.records.get(order.id)?.data).toMatchObject({ [parent.id]: [a.id], [child.id]: [project.id] });
  const moved = insertRecordRow(db, projects.id, { [projects.primaryFieldId]: '迁移项目', [owner.id]: [a.id] }, db.clock());
  const withCreate = plan('迁移项目');
  config.createLinkedRecords = false;
  const withoutCreate = plan('迁移项目');
  expect((await call('PATCH', '/records/' + moved.id, { data: { [owner.id]: [b.id] } })).status).toBe(200);
  commit(withoutCreate);
  config.createLinkedRecords = true;
  commit(withCreate);
  for (const stale of [withoutCreate, withCreate]) {
    expect(stale).toMatchObject({ status: 'review', reason: expect.stringContaining('关联匹配') });
  }
  expect(db.records.get(order.id)?.data[child.id]).toEqual([project.id]);
  const second = plan('新项目');
  expect((await call('PATCH', '/fields/' + child.id, { options: { tableId: projects.id, multiple: false, filter: null } })).status).toBe(200);
  commit(second);
  expect(second).toMatchObject({ status: 'review', reason: expect.stringContaining('关联配置') });
  expect(liveRecords(db, projects.id)).toHaveLength(3);
});

it('新增街道会核对沿用的城市归属，以及街道表上实际需要回填的省市字段', async () => {
  const { db, call } = setup();
  const base = [...db.bases.values()][0]!;
  const table = (name: string) => createTableFromInput(db, base, { name });
  const provinces = table('省份'), cities = table('城市'), streets = table('街道'), shops = table('门店');
  const link = (from: typeof shops, name: string, to: typeof shops, source?: string, target?: string) =>
    createFieldEntity(db, from, { name, type: 'link', options: { tableId: to.id, multiple: false,
      filter: source && target ? { sourceFieldId: source, targetFieldId: target } : null } }).id;
  const owner = link(cities, '所属省', provinces);
  const province = link(streets, '省', provinces), city = link(streets, '市', cities, province, owner);
  const p = link(shops, '省', provinces), c = link(shops, '市', cities, p, owner), s = link(shops, '街道', streets, c, city);
  const a = insertRecordRow(db, provinces.id, { [provinces.primaryFieldId]: '甲省' }, db.clock()).id;
  const b = insertRecordRow(db, provinces.id, { [provinces.primaryFieldId]: '乙省' }, db.clock()).id;
  const town = insertRecordRow(db, cities.id, { [cities.primaryFieldId]: '城', [owner]: [a] }, db.clock()).id;
  const shop = insertRecordRow(db, shops.id, { [shops.primaryFieldId]: '店', [p]: [a], [c]: [town] }, db.clock()).id;
  const config: PlanConfig = {
    tableId: shops.id, steps: [], matchGroups: [[shops.primaryFieldId]], updateFields: [s],
    mappings: [{ source: '门店', fieldId: shops.primaryFieldId }, { source: '街道', fieldId: s }],
    onMatch: 'update', onMissing: 'create', executionMode: 'confirm', createLinkedRecords: true,
  };
  const plan = (name: string) => preview(db, config, { 门店: '店', 街道: name });
  const commit = (result: ReturnType<typeof plan>) => write(db, { config, id: 'run', status: 'writing', updatedAt: '' },
    [{ rowNumber: 1, source: result.cells, result }]);
  const original = plan('东街');
  expect((await call('PATCH', '/fields/' + city, { name: '所属城市' })).status).toBe(200);
  commit(original);
  expect(original.status).toBe('updated');
  const street = liveRecords(db, streets.id)[0]!;
  expect(street.data).toMatchObject({ [province]: [a], [city]: [town] });
  const stale = plan('西街');
  expect(stale.status).toBe('ready');
  expect((await call('PATCH', '/records/' + town, { data: { [owner]: [b] } })).status).toBe(200);
  commit(stale);
  for (const result of [stale, plan('西街')]) expect(result).toMatchObject({ status: 'review', reason: expect.stringContaining('上级关联') });
  expect((await call('PATCH', '/records/' + town, { data: { [owner]: [a] } })).status).toBe(200);
  const changed = plan('西街');
  expect(changed.status).toBe('ready');
  expect((await call('PATCH', '/fields/' + city, { options: { tableId: cities.id, multiple: false, filter: null } })).status).toBe(200);
  commit(changed);
  expect(changed).toMatchObject({ status: 'review', reason: expect.stringContaining('关联配置') });
  expect(liveRecords(db, streets.id)).toHaveLength(1);
  expect(db.records.get(shop)?.data[s]).toEqual([street.id]);
});

it('多选关联只允许预览缺失项换成实际 ID，其他同名替换退回核对', async () => {
  const { db, call } = setup();
  const base = [...db.bases.values()][0]!;
  const customers = createTableFromInput(db, base, { name: '客户' });
  const orders = createTableFromInput(db, base, { name: '订单' });
  const customer = (name: string) => insertRecordRow(db, customers.id, { [customers.primaryFieldId]: name }, db.clock());
  const original = customer('已有客户');
  const link = createFieldEntity(db, orders, { name: '客户', type: 'link', options: { tableId: customers.id, multiple: true } });
  const config: PlanConfig = {
    tableId: orders.id, steps: [], matchGroups: [], updateFields: [], onMatch: 'skip', onMissing: 'create',
    executionMode: 'confirm', createLinkedRecords: true,
    mappings: [{ source: '单号', fieldId: orders.primaryFieldId }, { source: '客户', fieldId: link.id }],
  };
  const plan = () => preview(db, config, { 单号: '001', 客户: '新客户|已有客户' });
  const commit = (result: ReturnType<typeof plan>) => write(db, { config, id: 'run', status: 'writing', updatedAt: '' },
    [{ rowNumber: 1, source: result.cells, result }]);
  const stale = plan();
  expect(stale.plannedLinks.map((item) => item.name)).toEqual(['新客户']);
  expect((await call('PATCH', '/records/' + original.id, { data: { [customers.primaryFieldId]: '旧客户' } })).status).toBe(200);
  const replacement = customer('已有客户');
  commit(stale);
  expect(stale.status).toBe('review');
  expect(liveRecords(db, customers.id)).toHaveLength(2);
  expect(liveRecords(db, orders.id)).toHaveLength(0);
  const fresh = plan();
  const created = customer('新客户');
  commit(fresh);
  expect(fresh.status).toBe('created');
  expect(liveRecords(db, customers.id)).toHaveLength(3);
  expect(liveRecords(db, orders.id)[0]!.data[link.id]).toEqual([created.id, replacement.id]);

  const payer = createFieldEntity(db, orders, { name: '付款方', type: 'link', options: { tableId: customers.id, multiple: false } });
  config.mappings.push({ source: '付款方', fieldId: payer.id });
  const shared = preview(db, config, { 单号: '002', 客户: '同一客户', 付款方: '同一客户' });
  commit(shared);
  expect(shared.status).toBe('created');
  expect(liveRecords(db, customers.id)).toHaveLength(4);
  const last = liveRecords(db, orders.id).at(-1)!;
  expect(last.data[payer.id]).toEqual(last.data[link.id]);
});

it('模型统计区分未知与实测零用量', async () => {
  const { call } = setup();
  const stats = (await call('GET', '/llm-calls/stats?taskKey=none')).json;
  expect(stats.total).toMatchObject({ promptTokens: null, completionTokens: null, calls: 0 });
  const rows = [{ promptTokens: null, completionTokens: 0 }];
  expect(sumTokens(rows, 'promptTokens')).toBeNull();
  expect(sumTokens(rows, 'completionTokens')).toBe(0);
});

it('设置规范化和密钥保留后没有变化就不写版本，过期版本照常冲突', async () => {
  const { call, db } = setup();
  const emit = vi.spyOn(db.live, 'emit');
  const path = '/settings';
  const doc = (await call('GET', path)).json.doc;
  const info = await call('PUT', path + '?expectedVersion=0', doc);
  expect(info.json).toMatchObject({ version: 0, recent: [] });
  expect(emit).not.toHaveBeenCalled();
  doc.ldap.bindPassword = 'sample-setting';
  doc.ldap.emailDomain = '@ example.org';
  doc.general.formRedirectHosts = ['example.test'];
  doc.storage.s3.prefix = 'archive';
  const first = await call('PUT', path + '?expectedVersion=0', doc);
  expect(first.json.version).toBe(1);
  expect(emit).toHaveBeenCalledWith({ type: 'settings.changed', version: 1 });
  expect(first.json.doc.ldap.emailDomain).toBe('example.org');
  const unchanged = first.json.doc;
  unchanged.general.defaultTz = ' Asia/Shanghai ';
  unchanged.general.formRedirectHosts = [' Example.Test ', 'example.test', ''];
  unchanged.storage.s3.prefix = ' / archive / ';
  unchanged.storage.localDir += ' ';
  unchanged.ldap.emailDomain = ' @ @ example.org ';
  const saved = await call('PUT', path + '?expectedVersion=1', unchanged);
  expect(saved.json).toMatchObject({ version: 1, recent: first.json.recent });
  expect((await call('PUT', path + '?expectedVersion=0', unchanged)).status).toBe(412);
  expect(emit).toHaveBeenCalledTimes(1);
});
