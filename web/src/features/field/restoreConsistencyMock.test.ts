import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it, vi } from 'vitest';
import { createDb, createViewEntity, insertRecordRow, liveViews } from '../../../mock/db.js';
import { createDashboard, createWidget } from '../../../mock/dash-store.js';
import { createFilter } from '../../../mock/dashboard-filter-store.js';
import { registerDashboardRoutes } from '../../../mock/handlers-dash.js';
import { createFieldEntity, createTableFromInput, registerSchemaRoutes, updateFieldFromInput } from '../../../mock/handlers-schema.js';
import { mirrorLinkWrites, registerRecordRoutes, undoAction } from '../../../mock/handlers-records.js';
import { registerTrashRoutes } from '../../../mock/handlers-trash.js';
import { registerViewRoutes } from '../../../mock/handlers-views.js';
import { Router } from '../../../mock/router.js';

function fixture() {
  const db = createDb();
  const router = new Router();
  registerSchemaRoutes(router, db);
  registerRecordRoutes(router, db);
  registerTrashRoutes(router, db);
  registerDashboardRoutes(router, db);
  registerViewRoutes(router, db);
  const base = [...db.bases.values()][0]!;
  const table = createTableFromInput(db, base, { name: '客户A' });
  const call = async (method: string, path: string, body?: unknown, query = new URLSearchParams()): Promise<unknown> => {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(path);
    let data: unknown;
    const response = { setHeader() {}, end(text?: string) { if (text) data = JSON.parse(text); } } as unknown as ServerResponse;
    await resolved.route.handler({ headers: {} } as IncomingMessage, response, resolved.params, query, body);
    return data;
  };
  return { db, base, table, call };
}

describe('回收站和撤销的约束', () => {
  it('预览恢复记录和彻底删除字段时发送与真库一致的事件', async () => {
    const { db, base, table, call } = fixture();
    const field = createFieldEntity(db, table, { name: '备注', type: 'singleLineText' });
    const row = insertRecordRow(db, table.id, {}, db.clock());
    const emit = vi.spyOn(db.live, 'emit');
    await call('DELETE', '/records/' + row.id);
    await call('POST', '/trash/record/' + row.id + '/restore');
    expect(emit).toHaveBeenLastCalledWith(expect.objectContaining({
      type: 'records.changed', tableId: table.id, recordIds: [row.id], ops: { update: 1 },
    }));
    await call('DELETE', '/fields/' + field.id);
    await call('DELETE', '/trash/field/' + field.id);
    expect(emit).toHaveBeenLastCalledWith(expect.objectContaining({
      type: 'meta.changed', entity: 'field', op: 'purge', id: field.id, baseId: base.id, tableId: table.id,
    }));
  });
  it.each([
    ['firstDateInData', '2026-01-01', 10],
    ['lastDateInData', '2026-03-01', 20],
  ] as const)('恢复日期列后，仪表盘按日期公式的 %s 锚点和原时区筛选', async (anchor, day, expected) => {
    const { db, base, table, call } = fixture();
    const date = createFieldEntity(db, table, { name: '原日期', type: 'date' });
    const formula = createFieldEntity(db, table, { name: '日期公式', type: 'formula',
      options: { expression: '{' + date.id + '}', resultType: 'date' } });
    const amount = createFieldEntity(db, table, { name: '金额', type: 'number' });
    for (const [value, n] of [['2026-03-01', 20], [null, 30], ['2026-01-01', 10]] as const) {
      insertRecordRow(db, table.id, { [date.id]: value, [amount.id]: n }, db.clock());
    }
    const dash = createDashboard(db, base.id, '公式日期');
    createWidget(db, dash, { type: 'metric', source: { tableId: table.id, aggregate: { fieldId: amount.id, fn: 'sum' } } });
    createFilter(db, dash.id, { label: '日期', kind: 'date', bindings: { [table.id]: formula.id },
      value: { direction: 'this', count: 1, unit: 'day', includeToday: true, anchor }, appliesTo: { mode: 'all' }, required: false });
    const load = () => call('GET', '/dashboards/' + dash.id + '/data', undefined, new URLSearchParams({ timeZone: 'America/Los_Angeles' }));
    await call('DELETE', '/fields/' + date.id);
    expect(await load()).toMatchObject({ widgets: [{ data: { value: 0 } }] });
    await call('POST', '/trash/field/' + date.id + '/restore');
    expect(await load()).toMatchObject({ widgets: [{
      data: { value: expected }, filter: { children: [{ fieldId: formula.id, op: 'is_between', value: day, value2: day }] },
    }] });
  });

  it('目标表删除后，关联的筛选、分组、看板与图表都按空值处理，恢复后保留原关系', async () => {
    const { db, base, table, call } = fixture();
    const other = createTableFromInput(db, base, { name: '明细' });
    const link = createFieldEntity(db, table, { name: '明细', type: 'link', options: { tableId: other.id } });
    const done = createFieldEntity(db, table, { name: '完成', type: 'checkbox' });
    const target = insertRecordRow(db, other.id, {}, db.clock());
    const row = insertRecordRow(db, table.id, { [link.id]: [target.id], [done.id]: true }, db.clock());
    const view = liveViews(db, table.id)[0]!;
    const board = createViewEntity(db, table.id, { type: 'kanban', name: '看板',
      config: { groupFieldId: done.id, stackFieldId: link.id, stackFn: 'count' } }, db.clock);
    const dash = createDashboard(db, base.id, '关联统计');
    const groupBy = { fieldId: link.id };
    const aggregates = ['count', 'empty', 'distinct'].map((fn) => ({ fieldId: link.id, fn }));
    createWidget(db, dash, { type: 'bar', source: { tableId: table.id, groupBy, aggregate: aggregates[0] } });
    await call('DELETE', '/tables/' + other.id);
    for (const deleted of [true, false]) {
      if (!deleted) {
        expect(await call('POST', '/trash/table/' + other.id + '/restore')).toMatchObject({
          restored: expect.arrayContaining([{ kind: 'field', id: other.primaryFieldId }]),
        });
        expect(db.deleted.has(target.id)).toBe(false);
      }
      const key = deleted ? null : target.id;
      const count = deleted ? 0 : 1;
      const data = { [link.id]: deleted ? [] : [target.id] };
      const filter = { conj: 'and', children: [deleted ? { fieldId: link.id, op: 'is_empty' } : { fieldId: link.id, op: 'contains', value: [target.id] }] };
      expect(await call('POST', '/views/' + view.id + '/records/search', { groupBy, filter }))
        .toMatchObject({ recordGroups: [key], records: [{ id: row.id, data }] });
      expect(await call('POST', '/views/' + view.id + '/stats', { groupBy, aggregates }))
        .toMatchObject({ groups: [{ key, count: 1, values: { 0: count, 1: 1 - count, 2: count } }] });
      expect(await call('POST', '/views/' + board.id + '/kanban', {})).toMatchObject({
        stacks: expect.arrayContaining([expect.objectContaining({ key: 'true', values: { 0: count },
          records: [expect.objectContaining({ data: expect.objectContaining(data) })] })]),
      });
      expect(await call('GET', '/dashboards/' + dash.id + '/data')).toMatchObject({
        widgets: [{ data: { points: [{ key, count: 1, agg: count }] } }],
      });
    }
  });

  it('按空间恢复时保留更早单独删除的字段', async () => {
    const { db, base, table, call } = fixture();
    const field = createFieldEntity(db, table, { name: '先删', type: 'number' });
    const row = insertRecordRow(db, table.id, {}, db.clock());
    await call('DELETE', '/fields/' + field.id);
    await call('DELETE', '/bases/' + base.id);
    expect(db.deleted.has(table.id)).toBe(true);
    expect(await call('POST', '/trash/base/' + base.id + '/restore')).toMatchObject({
      restored: expect.arrayContaining([{ kind: 'table', id: table.id }]),
    });
    expect(db.deleted.has(row.id)).toBe(false);
    expect(db.deleted.has(field.id)).toBe(true);
  });

  it('必填只检查在用记录，失效历史不能恢复', async () => {
    const { db, table, call } = fixture();
    const field = createFieldEntity(db, table, { name: '必填', type: 'singleLineText' });
    const row = insertRecordRow(db, table.id, {}, db.clock());
    expect(() => updateFieldFromInput(db, field, { isRequired: true })).toThrow('1 条记录为空');
    await call('DELETE', '/records/' + row.id);
    const action = [...db.undoActions.keys()].at(-1)!;
    updateFieldFromInput(db, field, { isRequired: true });
    await expect(call('POST', '/trash/record/' + row.id + '/restore')).rejects.toMatchObject({ code: 'RESTORE_CONFLICT' });
    expect(() => undoAction(db, action)).toThrow('必填字段不能为空');
    expect(db.deleted.has(row.id)).toBe(true);
  });

  it('不能恢复第二个自动编号，先删除替代列后可以恢复', async () => {
    const { db, table, call } = fixture();
    const first = createFieldEntity(db, table, { name: '编号一', type: 'autoNumber' });
    await call('DELETE', '/fields/' + first.id);
    const second = createFieldEntity(db, table, { name: '编号二', type: 'autoNumber' });
    await expect(call('POST', '/trash/field/' + first.id + '/restore')).rejects.toMatchObject({ code: 'RESTORE_CONFLICT' });
    await call('DELETE', '/fields/' + second.id);
    await call('POST', '/trash/field/' + first.id + '/restore');
    expect(db.deleted.has(first.id)).toBe(false);
  });

  it('普通恢复不恢复旧关联，撤销恢复双向镜像，字段恢复检查对端编辑', async () => {
    const { db, base, table, call } = fixture();
    const other = createTableFromInput(db, base, { name: '订单A' });
    const link = createFieldEntity(db, table, { name: '订单', type: 'link', options: { tableId: other.id, bidirectional: true } });
    const reverse = db.fields.get(link.options!.reverseFieldId!)!;
    const target = insertRecordRow(db, other.id, {}, db.clock());
    const row = insertRecordRow(db, table.id, { [link.id]: [target.id] }, db.clock());
    mirrorLinkWrites(db, row, {});
    await call('DELETE', '/records/' + row.id);
    undoAction(db, [...db.undoActions.keys()].at(-1)!);
    expect(target.data[reverse.id]).toEqual([row.id]);
    await call('DELETE', '/records/' + row.id);
    await call('POST', '/trash/record/' + row.id + '/restore');
    expect(target.data[reverse.id] ?? []).toEqual([]);
    expect(row.data[link.id] ?? []).toEqual([]);
    await call('PATCH', '/records/' + row.id, { data: { [link.id]: [target.id] } });
    for (const edited of [false, true]) {
      await call('DELETE', '/fields/' + link.id);
      if (edited) await call('PATCH', '/records/' + target.id, { data: { [reverse.id]: [] } });
      await call('POST', '/trash/field/' + link.id + '/restore');
      expect(link.options?.bidirectional).toBe(!edited);
      expect(reverse.options?.bidirectional).toBe(!edited);
      expect(row.data[link.id]).toEqual([target.id]);
    }
  });
});
