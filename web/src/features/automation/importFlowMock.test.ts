import type { IncomingMessage, ServerResponse } from 'node:http';
import { afterEach, expect, it, vi } from 'vitest';
import { createDb, insertRecordRow, liveRecords } from '../../../mock/db.js';
import { registerAutomationRoutes } from '../../../mock/handlers-automations.js';
import { registerImportPlanRoutes } from '../../../mock/handlers-import-plans.js';
import { registerImportRoutes } from '../../../mock/handlers-imports.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { Router } from '../../../mock/router.js';

function fixture() {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const orders = createTableFromInput(db, base, { name: '订单' });
  const delivery = createTableFromInput(db, base, { name: '派送' });
  const router = new Router();
  registerImportRoutes(router, db);
  registerImportPlanRoutes(router, db);
  registerAutomationRoutes(router, db);
  async function call<Response = Record<string, unknown>>(method: string, path: string, body?: unknown) {
    const url = new URL(path, 'http://localhost');
    const route = router.resolve(method, url.pathname);
    if (!('route' in route)) throw Error(path);
    let result!: Response;
    const response = { setHeader() {}, end(text: string) { if (text) result = JSON.parse(text); } } as unknown as ServerResponse;
    await route.route.handler({ headers: {} } as IncomingMessage, response, route.params, url.searchParams, body);
    return result;
  }
  const upload = (csv = '标题,备注\n甲,一\n乙,二') => call('POST', '/imports', [
    { name: 'baseId', data: Buffer.from(base.id) },
    { name: 'file', data: Buffer.from(csv), fileName: '订单.csv' },
  ]);
  const plan = (table: typeof orders) => ({
    tableId: table.id, mappings: [{ source: '标题', fieldId: table.primaryFieldId }], steps: [],
    onMatch: 'skip', onMissing: 'create', matchGroups: [], updateFields: [], executionMode: 'confirm', createLinkedRecords: false,
  });
  return { db, base, orders, delivery, call, upload, plan };
}

afterEach(() => vi.useRealTimers());

it.each(['自动化', '导入方案'])('%s 自动写入前按组核对重复匹配键，保留空键行的原始错误', async (kind) => {
  vi.useFakeTimers();
  const { db, base, orders, call, upload, plan } = fixture();
  const note = createFieldEntity(db, orders, { name: '备注', type: 'singleLineText' });
  const config = { ...plan(orders), matchGroups: [[orders.primaryFieldId], [note.id]], executionMode: 'automatic' };
  config.mappings.push({ source: '备注', fieldId: note.id });
  const input = { importId: (await upload('标题,备注\nA,B\nB,A\n a ,C\nD, b \n,E\n,F')).id, sheet: 0 };
  type Row = { status: string; reason: string | null };
  let rows: Row[];
  if (kind === '自动化') {
    const auto = await call('POST', '/bases/' + base.id + '/automations', {
      tableId: orders.id, name: '导入订单', trigger: { type: 'file_uploaded', config: {} },
      steps: [{ key: 'orders', type: 'import_records', config: { input: '{{trigger.rows}}', plan: config } }],
    });
    const path = '/automations/' + auto.id;
    await call('POST', path + '/publish');
    const run = await call('POST', path + '/run', input);
    await vi.advanceTimersByTimeAsync(500);
    rows = (await call<{ rows: Row[] }>('GET', path + '/runs/' + run.runId + '/preview')).rows;
  } else {
    const created = await call('POST', '/bases/' + base.id + '/import-plans', { name: '导入订单', config });
    const path = '/import-plans/' + created.id;
    await call('POST', path + '/publish', { revision: created.revision });
    const run = await call('POST', path + '/runs', input);
    const page = await call<{ items: { result: Row }[] }>('GET', '/import-plan-runs/' + run.id + '/rows');
    rows = page.items.map((row) => row.result);
  }
  expect(rows.map((r) => r.status)).toEqual(['ready', 'ready', 'review', 'review', 'review', 'review']);
  expect(rows.slice(2).map((r) => r.reason)).toEqual(['文件内匹配键重复', '文件内匹配键重复', '匹配字段为空', '匹配字段为空']);
  expect(liveRecords(db, orders.id)).toHaveLength(0);
});

it('处理方案按目标字段保留文本空格', async () => {
  const { db, base, orders, call, plan } = fixture();
  const created = await call('POST', '/bases/' + base.id + '/import-plans', { name: '原样导入', config: plan(orders) });
  const path = '/import-plans/' + created.id;
  await call('POST', path + '/publish', { revision: created.revision });
  const upload = await call('POST', '/imports', [
    { name: 'baseId', data: Buffer.from(base.id) },
    { name: 'file', data: Buffer.from('标题\n  原文  \n'), fileName: '原文.csv' },
  ]);
  const run = await call('POST', path + '/runs', { importId: upload.id, sheet: 0 });
  expect((await call('POST', '/import-plan-runs/' + run.id + '/confirm')).status).toBe('done');
  expect(liveRecords(db, orders.id).map((r) => r.data[orders.primaryFieldId])).toEqual(['  原文  ']);
});

it('导入方案重新核对时锁住先前已写入的行', async () => {
  const { db, base, orders, call, upload, plan } = fixture();
  const config = { ...plan(orders), matchGroups: [[orders.primaryFieldId]] };
  const created = await call('POST', '/bases/' + base.id + '/import-plans', { name: '导入订单', config });
  const path = '/import-plans/' + created.id;
  await call('POST', path + '/publish', { revision: created.revision });
  const run = await call('POST', path + '/runs', { importId: (await upload()).id, sheet: 0 });
  const url = '/import-plan-runs/' + run.id;
  insertRecordRow(db, orders.id, { [orders.primaryFieldId]: '乙' }, db.clock());
  expect((await call('POST', url + '/confirm')).status).toBe('partial');
  await call('POST', url + '/reopen');
  const rows = await call<{ items: { rowNumber: number }[] }>('GET', url + '/rows');
  const [first, second] = rows.items.map((row) => row.rowNumber);
  await expect(call('PATCH', url + '/rows/' + first, { cells: { 标题: '修订' }, action: 'skip' })).rejects.toThrow();
  await call('PATCH', url + '/rows/' + second, { cells: { 标题: '乙' }, action: 'skip' });
  expect((await call('POST', url + '/confirm')).status).toBe('done');
  expect(liveRecords(db, orders.id).map((r) => r.data[orders.primaryFieldId]).sort()).toEqual(['乙', '甲']);
});

it('跳过行不会进入下游，已发布新版时旧运行继续按原配置核对', async () => {
  vi.useFakeTimers();
  const { db, base, orders, delivery, call, upload, plan } = fixture();
  const initial = {
    tableId: orders.id, name: '派送订单', trigger: { type: 'file_uploaded', config: {} },
    steps: [
      { key: 'orders', type: 'import_records', config: { input: '{{trigger.rows}}', plan: plan(orders) } },
      { key: 'delivery', type: 'import_records', config: { input: '{{steps.orders.rows}}', plan: plan(delivery) } },
    ],
  };
  const auto = await call('POST', '/bases/' + base.id + '/automations', initial);
  const path = '/automations/' + auto.id;
  await call('POST', path + '/publish');
  const run = await call('POST', path + '/run', { importId: (await upload()).id, sheet: 0 });
  const url = path + '/runs/' + run.runId;
  await vi.advanceTimersByTimeAsync(500);
  await call('POST', url + '/preview/2/skip');
  await call('POST', url + '/approve');
  await vi.advanceTimersByTimeAsync(500);
  expect(await call('GET', url + '/preview')).toMatchObject({ counts: { ready: 1 }, previousVersion: false });
  await call('PUT', path, { ...initial, steps: initial.steps.slice(0, 1) });
  await call('POST', path + '/publish');
  expect(await call('GET', url + '/preview')).toMatchObject({ stepKey: 'delivery', previousVersion: true });
  await expect(call('POST', url + '/rerun')).rejects.toMatchObject({ code: 'WRITE_CONFLICT' });
  await call('POST', url + '/approve');
  await vi.advanceTimersByTimeAsync(500);
  expect((await call('GET', url)).status).toBe('success');
  for (const table of [orders, delivery]) {
    expect(liveRecords(db, table.id).map((r) => r.data[table.primaryFieldId])).toEqual(['甲']);
  }
});

it('自动化导入新增、更新和关联行均保留运行来源，不再触发监听更新的自动化', async () => {
  vi.useFakeTimers();
  const { db, base, orders, delivery, call, upload, plan } = fixture();
  const link = createFieldEntity(db, orders, { name: '派送', type: 'link', options: { tableId: delivery.id } });
  insertRecordRow(db, orders.id, { [orders.primaryFieldId]: '甲' }, db.clock());
  const config = { ...plan(orders), matchGroups: [[orders.primaryFieldId]], onMatch: 'update', updateFields: [link.id], createLinkedRecords: true };
  config.mappings.push({ source: '备注', fieldId: link.id });
  const watcher = await call('POST', '/bases/' + base.id + '/automations', {
    tableId: orders.id, name: '监听修改', trigger: { type: 'record_updated', config: {} },
    steps: [{ key: 'notice', type: 'send_notification', config: { title: '修改', body: '修改' } }],
  });
  const watch = '/automations/' + watcher.id;
  await call('POST', watch + '/publish');
  await call('PATCH', watch, { active: true });
  const auto = await call('POST', '/bases/' + base.id + '/automations', {
    tableId: orders.id, name: '改订单', trigger: { type: 'file_uploaded', config: {} },
    steps: [{ key: 'orders', type: 'import_records', config: { input: '{{trigger.rows}}', plan: config } }],
  });
  const path = '/automations/' + auto.id;
  await call('POST', path + '/publish');
  const run = await call('POST', path + '/run', { importId: (await upload()).id, sheet: 0 });
  const url = path + '/runs/' + run.runId;
  await vi.advanceTimersByTimeAsync(500);
  expect(db.history.size).toBe(0);
  await call('POST', url + '/preview/1/skip');
  await call('POST', url + '/preview/1/unskip');
  await call('POST', url + '/approve');
  await vi.advanceTimersByTimeAsync(500);
  expect((await call('GET', url)).status).toBe('success');
  expect(await call('GET', watch + '/runs')).toMatchObject({ runs: [] });
  const changes = [...db.history.values()].flat();
  expect(changes.map((r) => r.op).sort()).toEqual(['insert', 'insert', 'insert', 'update']);
  for (const r of changes) expect(r).toMatchObject({ actor: { kind: 'automation' }, event: { source: { automationId: auto.id, runId: run.runId } } });
});

it('批量修改整批校验，跳过可反复提交，撤销只恢复手动跳过的行', async () => {
  vi.useFakeTimers();
  const { db, base, orders, call, upload, plan } = fixture();
  const config = { ...plan(orders), matchGroups: [[orders.primaryFieldId]] };
  const auto = await call('POST', '/bases/' + base.id + '/automations', {
    tableId: orders.id, name: '改订单', trigger: { type: 'file_uploaded', config: {} },
    steps: [{ key: 'orders', type: 'import_records', config: { input: '{{trigger.rows}}', plan: config } }],
  });
  const path = '/automations/' + auto.id;
  await call('POST', path + '/publish');
  const run = await call('POST', path + '/run', { importId: (await upload()).id, sheet: 0 });
  const url = path + '/runs/' + run.runId;
  const preview = url + '/preview';
  await vi.advanceTimersByTimeAsync(500);
  const edit = (number: number, title: string) => ({ number, cells: { 标题: title }, action: 'create' });
  const batch = (...rows: unknown[]) => call('PATCH', preview + '/batch', { rows });
  await expect(batch(edit(1, '丙'), edit(2, '丙'))).rejects.toThrow('匹配键相同');
  await expect(batch(edit(1, '丙'), edit(1, '丁'))).rejects.toThrow('行号不能重复');
  const read = () => call<{ rows: { cells: { 标题: string } }[] }>('GET', preview);
  expect((await read()).rows.map((r) => r.cells.标题)).toEqual(['甲', '乙']);
  expect(await batch(edit(1, '丙'), edit(2, '丁'))).toMatchObject({
    rows: [{ cells: { 标题: '丙' } }, { cells: { 标题: '丁' } }],
  });
  await expect(call('POST', preview + '/batch/skip', { numbers: [1, 0] })).rejects.toThrow();
  expect(await read()).toMatchObject({ counts: { ready: 2 } });
  await call('POST', preview + '/batch/skip', { numbers: [1, 2, 2] });
  await call('POST', preview + '/batch/skip', { numbers: [1] });
  expect(await call('GET', preview + '?status=skip')).toMatchObject({
    counts: { skip: 2 }, rows: [{ canUnskip: true }, { canUnskip: true }],
  });
  expect(await call('POST', preview + '/1/unskip')).toMatchObject({ status: 'ready', cells: { 标题: '丙' }, action: 'create' });
  expect(await read()).toMatchObject({ rows: [{ canUnskip: false }, { canUnskip: true }] });
  await expect(call('POST', preview + '/1/unskip')).rejects.toThrow();
  await expect(batch(edit(1, '甲'), edit(2, '乙'))).rejects.toThrow('该行无法编辑');
  await call('POST', url + '/approve');
  await vi.advanceTimersByTimeAsync(500);
  expect(liveRecords(db, orders.id).map((r) => r.data[orders.primaryFieldId])).toEqual(['丙']);
});
