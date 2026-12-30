import type { IncomingMessage, ServerResponse } from 'node:http';
import { registerRecordRoutes } from '../../../mock/handlers-records.js';
import { Router } from '../../../mock/router.js';
import { describe, expect, it } from 'vitest';
import { createDb, isDeleted, liveFields, liveTables } from '../../../mock/db.js';
import { dashboardData, createDashboard, createWidget, deleteDashboard, listDashboards, renameDashboard, requireDashboard, saveLayout, updateWidget, widgetsOf } from '../../../mock/dash-store.js';

/** 内存 mock 的合同行为：重名 409、数据源 / 布局校验 400、单组件出错不影响其它 */
describe('dashboard mock', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const ledger = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
    const fields = liveFields(db, ledger.id);
    const byName = (n: string) => fields.find((f) => f.name === n)!;
    return { db, base, ledger, byName };
  };

  it('预置两个仪表盘，共 11 个组件，数据都能算出来', () => {
    const { db, base } = setup();
    const list = listDashboards(db, base.id);
    expect(list.map((d) => d.name)).toEqual(['家庭看板', '项目进度']);
    const widgets = list.flatMap((d) => widgetsOf(db, d.id));
    expect(widgets.length).toBe(11);
    // 合同 §2.7 是 9 种 type（说明书把「折线·面积」「饼·环」各算一种，所以写八种）
    expect(new Set(widgets.map((x) => x.type)).size).toBe(9);
    for (const d of list) {
      for (const item of dashboardData(db, d)) expect(item.error, d.name + ' ' + widgetsOf(db, d.id).find((x) => x.id === item.id)?.type + ' ' + JSON.stringify(item.error)).toBeUndefined();
    }
  });

  it('组件 50 条规则和下钻条件独立校验，只能用于组件所在的表', async () => {
    const { db, base, ledger, byName } = setup();
    const dash = createDashboard(db, base.id, '筛选下钻');
    const category = byName('类型');
    const rule = { fieldId: category.id, op: 'eq', value: category.options!.choices![0]!.id };
    const widget = createWidget(db, dash, { type: 'table', source: {
      tableId: ledger.id, filter: { conj: 'or', children: Array(50).fill(rule) },
    } });
    const router = new Router();
    registerRecordRoutes(router, db);
    const query = async (rules: number, tableId = ledger.id, extra: object = {}, widgetId = widget.id) => {
      const match = router.resolve('POST', '/tables/' + tableId + '/records/search');
      if (!('route' in match)) throw Error('未注册搜索接口');
      let page!: { records: { data: Record<string, unknown> }[]; page: { total: number; nextCursor: string | null } };
      const res = { setHeader() {}, end(s: string) { page = JSON.parse(s); } } as unknown as ServerResponse;
      await match.route.handler({} as IncomingMessage, res, match.params, new URLSearchParams({ widgetId }),
        { filter: { conj: 'and', children: Array(rules).fill({ fieldId: category.id, op: 'is_not_empty' }) }, ...extra });
      return page;
    };
    const page = await query(1);
    expect(page.page.total).toBeGreaterThan(0);
    expect(page.page.total).toBe((dashboardData(db, dash)[0]!.data as { total: number }).total);
    expect(page.records.every((row) => row.data[category.id] === rule.value)).toBe(true);
    await expect(query(51)).rejects.toMatchObject({ code: 'VALIDATION_FAILED' });
    await expect(query(1, liveTables(db, base.id).find((t) => t.id !== ledger.id)!.id)).rejects.toThrow(/数据源与查询表不一致/);
    const source = {
      ...widget.source, groupBy: { fieldId: category.id }, aggregate: { fieldId: byName('金额').id, fn: 'sum' },
    };
    const chart = createWidget(db, dash, { type: 'bar', source });
    const drill = { conj: 'and', children: [rule] };
    const search = (extra: object) => query(50, ledger.id, { limit: 1, drill, ...extra }, chart.id);
    const first = await search({});
    expect(first.page.total).toBe(page.page.total);
    const cursor = first.page.nextCursor;
    expect(cursor).toBeTruthy();
    expect((await search({ cursor })).records).toHaveLength(1);
    await expect(query(50, ledger.id, { drill })).rejects.toMatchObject({ code: 'VALIDATION_FAILED' });
    await expect(search({ drill: { conj: 'and', children: [rule, rule] } })).rejects.toMatchObject({ code: 'VALIDATION_FAILED' });
    await expect(search({ drill: { conj: 'and', children: [{ ...rule, fieldId: byName('摘要').id }] } })).rejects.toMatchObject({ code: 'VALIDATION_FAILED' });
    const other = { ...rule, value: category.options!.choices![1]!.id };
    const changed = { conj: 'and', children: [other] };
    expect((await search({ drill: changed })).page.total).toBe(0);
    await expect(search({ cursor, drill: changed })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
    updateWidget(db, chart, { source: { ...source, filter: changed } });
    await expect(search({ cursor })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
  });

  it('仪表盘名 1–100 字，同 Base 重名 409', () => {
    const { db, base } = setup();
    expect(() => createDashboard(db, base.id, '  ')).toThrow(/1–100/);
    expect(() => createDashboard(db, base.id, 'x'.repeat(101))).toThrow(/1–100/);
    expect(() => createDashboard(db, base.id, '家庭看板')).toThrow(/已有名为/);
    try {
      createDashboard(db, base.id, '家庭看板');
    } catch (err) {
      expect((err as { status: number; code: string }).status).toBe(409);
      expect((err as { code: string }).code).toBe('DUPLICATE_VALUE');
    }
    const created = createDashboard(db, base.id, '新看板');
    expect(created.position).toBeGreaterThan(listDashboards(db, base.id)[1]!.position);
    expect(() => renameDashboard(db, created, '项目进度')).toThrow(/已有名为/);
  });

  it('数据源校验：表必须属于本 Base，字段必须存在，函数必须适用，带 details.field', () => {
    const { db, base, ledger, byName } = setup();
    const dash = createDashboard(db, base.id, '校验');
    const expectIssue = (source: unknown, type: 'metric' | 'bar' = 'metric') => {
      try {
        createWidget(db, dash, { type, source });
      } catch (err) {
        const e = err as { status: number; details?: { field?: string } };
        expect(e.status).toBe(400);
        return e.details?.field;
      }
      throw new Error('should have thrown');
    };
    expect(expectIssue({ tableId: 'nope', aggregate: { fieldId: byName('金额').id, fn: 'sum' } })).toBe('source.tableId');
    expect(expectIssue({ tableId: ledger.id, aggregate: { fieldId: 'nope', fn: 'sum' } })).toBe('source.aggregate.fieldId');
    expect(expectIssue({ tableId: ledger.id, aggregate: { fieldId: byName('摘要').id, fn: 'sum' } })).toBe('source.aggregate.fn');
    expect(expectIssue({ tableId: ledger.id, groupBy: { fieldId: byName('分类').id, granularity: 'month' }, aggregate: { fieldId: byName('金额').id, fn: 'sum' } }, 'bar')).toBe('source.groupBy.granularity');
    expect(expectIssue({ tableId: ledger.id, filter: { conj: 'and', children: [{ fieldId: 'nope', op: 'eq', value: 1 }] }, aggregate: { fieldId: byName('金额').id, fn: 'sum' } })).toBe('source.filter');
  });

  it('建组件省略 layout 用默认位置；布局越界 400；整体保存必须带全部组件', () => {
    const { db, base, ledger, byName } = setup();
    const dash = createDashboard(db, base.id, '布局');
    const source = { tableId: ledger.id, aggregate: { fieldId: byName('金额').id, fn: 'sum' } };
    const a = createWidget(db, dash, { type: 'metric', source });
    expect(a.layout).toEqual({ x: 0, y: 0, w: 6, h: 8 });
    expect(() => createWidget(db, dash, { type: 'metric', source, layout: { x: 9, y: 0, w: 4, h: 2 } })).toThrow(/不能超过 12/);
    const b = createWidget(db, dash, { type: 'metric', source, layout: { x: 6, y: 0, w: 6, h: 8 } });
    expect(() => saveLayout(db, dash, [{ id: a.id, x: 1, y: 1, w: 3, h: 2 }])).toThrow(/全部组件/);
    const saved = saveLayout(db, dash, [{ id: a.id, x: 1, y: 1, w: 3, h: 2 }, { id: b.id, x: 4, y: 1, w: 8, h: 2 }]);
    expect(saved.find((x) => x.id === b.id)!.layout).toEqual({ x: 4, y: 1, w: 8, h: 2 });
  });

  it('组件类型不可改；删除仪表盘连组件一起删；表删了只是那个组件报错', () => {
    const { db, base, ledger, byName } = setup();
    const dash = createDashboard(db, base.id, '删除');
    const source = { tableId: ledger.id, aggregate: { fieldId: byName('金额').id, fn: 'sum' } };
    const a = createWidget(db, dash, { type: 'metric', source });
    const text = createWidget(db, dash, { type: 'text', source: { text: '# hi' } });
    expect(() => updateWidget(db, a, { type: 'bar' })).toThrow(/不能改/);
    expect(updateWidget(db, a, { title: ' 改名 ' }).title).toBe('改名');
    expect(dashboardData(db, dash).map((i) => 'data' in i)).toEqual([true, true]);
    db.deleted.add(ledger.id);
    const items = dashboardData(db, dash);
    expect(items[0]!.error?.code).toBe('RESOURCE_NOT_FOUND');
    expect(items[1]!.data).toBeNull();
    deleteDashboard(db, dash);
    expect(isDeleted(db, a.id)).toBe(true);
    expect(isDeleted(db, text.id)).toBe(true);
    expect(listDashboards(db, base.id).map((d) => d.name)).not.toContain('删除');
    expect(() => requireDashboard(db, dash.id)).toThrow();
  });
});
