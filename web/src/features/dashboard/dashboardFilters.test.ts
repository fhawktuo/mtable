import { describe, expect, it } from 'vitest';
import { assembleTable, createDb, liveFields, liveTables } from '../../../mock/db.js';
import { createDashboard, createWidget, dashboardData } from '../../../mock/dash-store.js';
import { createFilter, deleteFilter, patchFilter } from '../../../mock/dashboard-filter-store.js';
import {
  dateWindow, defaultFilterOptions, effectiveDashboardFilter, filterOptionKey, filterSummary, filteredWidgetSource, filterValueAllowed,
  periodLabel, periodOf, periodRange, shiftPeriod, stripPeriodOffset,
} from '../../shared/dashboardFilters.js';
import { computeWidgetData } from '../../shared/dashStats.js';
import { bucketRangeDates } from '../../shared/groupStats.js';
import { nextBucketKey } from '../../shared/dashStats.js';

describe('仪表盘筛选', () => {
  it('区分滚动区间、自然月份与季度', () => {
    expect(dateWindow({ preset: 'last_month' }, '2026-01-31')).toEqual(['2025-12-01', '2025-12-31']);
    expect(dateWindow({ direction: 'last', count: 1, unit: 'month', anchor: 'today', includeToday: true }, '2026-03-31'))
      .toEqual(['2026-02-28', '2026-03-31']);
    expect(dateWindow({ direction: 'this', count: 1, unit: 'week', anchor: 'today', includeToday: false }, '2027-01-03'))
      .toEqual(['2026-12-28', '2027-01-03']);
    expect(bucketRangeDates('2026-Q1', 'quarter')).toEqual({ start: '2026-01-01', end: '2026-03-31' });
    expect(nextBucketKey('2026-Q4', 'quarter')).toBe('2027-Q1');
  });

  it('配置的选项限制查看值，旧链接回退到默认值', () => {
    const options = [{ preset: 'this_month' as const }, { preset: 'this_year' as const }];
    expect(defaultFilterOptions('date', {}, []).some((o) => 'preset' in o && o.preset === 'this_year')).toBe(true);
    expect(filterValueAllowed('date', options, { preset: 'this_year' })).toBe(true);
    expect(filterValueAllowed('date', options, { preset: 'last_month' })).toBe(false);
    expect(filterValueAllowed('select', [{ values: ['a'] }, { values: ['b'] }], { values: ['a', 'b'] })).toBe(true);
    expect(filterValueAllowed('select', [{ values: ['a'] }], { values: ['b'] })).toBe(false);
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const meta = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
    const table = assembleTable(db, meta);
    const date = table.fields.find((f) => f.name === '日期')!;
    const amount = table.fields.find((f) => f.name === '金额')!;
    const dash = createDashboard(db, base.id, '选项测试');
    const widget = createWidget(db, dash, { type: 'metric', source: { tableId: table.id, aggregate: { fieldId: amount.id, fn: 'sum' } } });
    const f = createFilter(db, dash.id, { label: '日期', kind: 'date', bindings: { [table.id]: date.id },
      value: options[0]!, options, appliesTo: { mode: 'all' }, required: false });
    const input = { filters: [f], widget, tableId: table.id, tables: [table], rows: [], timeZone: 'Asia/Shanghai', nowMs: Date.parse('2026-12-17T00:00:00Z') };
    expect(effectiveDashboardFilter({ ...input, state: { [f.id]: { preset: 'last_month' } } }).filter)
      .toEqual(effectiveDashboardFilter({ ...input, state: {} }).filter);
    expect(() => patchFilter(db, f.id, { value: { preset: 'last_month' } })).toThrow();
  });

  it('默认值与会话分离，组件私有条件和全局条件同时生效', () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const table = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
    const fields = liveFields(db, table.id);
    const field = (name: string) => fields.find((f) => f.name === name)!;
    const dash = createDashboard(db, base.id, '筛选测试');
    const metric = createWidget(db, dash, { type: 'metric', source: {
      tableId: table.id, aggregate: { fieldId: field('金额').id, fn: 'sum' },
      filter: { conj: 'and', children: [{ fieldId: field('类型').id, op: 'eq', value: field('类型').options!.choices!.find((c) => c.name === '支出')!.id }] },
    } });
    const f = createFilter(db, dash.id, { label: '日期范围', kind: 'date', bindings: { [table.id]: field('日期').id },
      value: { from: '2026-11-01', to: '2026-11-30' }, appliesTo: { mode: 'all' }, required: false });
    const selected = dashboardData(db, dash);
    const cleared = dashboardData(db, dash, { [f.id]: null });
    expect(selected[0]?.id).toBe(metric.id);
    expect(selected[0]?.data).not.toEqual(cleared[0]?.data);
    expect(selected[0]?.filter?.children.length).toBe(1);
    expect(cleared[0]?.filter).toBeUndefined();
    expect(dashboardData(db, dash)[0]?.data).toEqual(selected[0]?.data);
    patchFilter(db, f.id, { required: true });
    expect(dashboardData(db, dash, { [f.id]: null })[0]?.needsValue?.filterId).toBe(f.id);
    patchFilter(db, f.id, { appliesTo: { mode: 'some', widgetIds: [] } });
    expect(dashboardData(db, dash)[0]?.notFiltered?.reason).toBe('excluded');
    deleteFilter(db, f.id);
    expect(dashboardData(db, dash, { [f.id]: null })[0]?.data).toEqual(cleared[0]?.data);
  });

  it('预览对筛选后的关联和派生字段分组汇总', () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const meta = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
    const table = assembleTable(db, meta);
    const date = table.fields.find((f) => f.name === '日期')!;
    const amount = table.fields.find((f) => f.name === '金额')!;
    const link = { ...amount, id: 'link', type: 'link' as const };
    const rollup = { ...amount, id: 'rollup', type: 'rollup' as const, options: { agg: 'sum' as const } };
    const conditional = { ...rollup, id: 'conditional', type: 'conditionalRollup' as const };
    const dash = createDashboard(db, base.id, '预览测试');
    const widget = createWidget(db, dash, { type: 'metric', source: { tableId: table.id, aggregate: { fieldId: amount.id, fn: 'sum' } } });
    const f = createFilter(db, dash.id, { label: '日期', kind: 'date', bindings: { [table.id]: date.id },
      value: { from: '2026-12-01', to: '2026-12-31' }, appliesTo: { mode: 'all' }, required: false });
    const row = { id: 'a', tableId: table.id, version: 1, createdAt: '', updatedAt: '', createdBy: '', updatedBy: '' };
    const rows = [
      { ...row, data: { [date.id]: '2026-12-01', link: ['x'] }, derived: { rollup: 30, conditional: 20 } },
      { ...row, id: 'b', data: { [date.id]: '2026-11-01', link: ['y'] }, derived: { rollup: 10, conditional: 5 } },
    ];
    const source = { tableId: table.id, groupBy: { fieldId: link.id }, aggregate: { fieldId: rollup.id, fn: 'sum' as const } };
    const effective = effectiveDashboardFilter({ filters: [f], state: {}, widget: { ...widget, type: 'pie', source },
      tableId: table.id, tables: [table], rows, timeZone: 'Asia/Shanghai' });
    const data = computeWidgetData({ type: 'pie', source: filteredWidgetSource(source, 'pie', effective), rows,
      fields: [...table.fields, link, rollup, conditional], timeZone: 'Asia/Shanghai' });
    expect(data && 'points' in data ? data.points.map((p) => [p.key, p.agg]) : null).toEqual([['x', 30]]);
    const pivot = computeWidgetData({ type: 'pivot', source: filteredWidgetSource({
      tableId: table.id, rowFieldId: conditional.id, colFieldId: link.id, aggregate: { fieldId: rollup.id, fn: 'sum' },
    }, 'pivot', effective), rows, fields: [...table.fields, link, rollup, conditional], timeZone: 'Asia/Shanghai' });
    expect(pivot && 'rows' in pivot ? pivot.rows.map((p) => [p.key, p.filter]) : null).toEqual([['20', null]]);
  });
});

describe('仪表盘日期筛选按周期翻页', () => {
  const thisWeek = { direction: 'this' as const, count: 1, unit: 'week' as const, anchor: 'today' as const, includeToday: false };
  const dateFilter = { kind: 'date' as const, bindings: {} };

  it('只有自然周期可翻页，预设自带的基准偏移叠加在 offset 上', () => {
    expect(periodOf({ preset: 'last_month' })).toEqual({ unit: 'month', offset: -1 });
    expect(periodOf({ preset: 'last_month', offset: -1 })).toEqual({ unit: 'month', offset: -2 });
    expect(periodOf({ preset: 'last_year' })).toEqual({ unit: 'year', offset: -1 });
    expect(periodOf({ preset: 'today' })).toBeNull();
    expect(periodOf({ direction: 'last', count: 30, unit: 'day', anchor: 'today', includeToday: true })).toBeNull();
    expect(periodOf({ ...thisWeek })).toEqual({ unit: 'week', offset: 0 });
    expect(periodOf({ ...thisWeek, unit: 'weekCalendar' })).toBeNull();
    expect(periodOf({ from: '2026-01-01', to: '2026-01-31' })).toBeNull();
  });

  it('翻页改 offset、回到本期时去掉 offset，边界停在 ±120', () => {
    expect(shiftPeriod({ preset: 'this_month' }, -1)).toEqual({ preset: 'this_month', offset: -1 });
    expect(shiftPeriod({ preset: 'last_month' }, -1)).toEqual({ preset: 'last_month', offset: -1 });
    const back = shiftPeriod(shiftPeriod({ preset: 'this_month' }, -1), 1);
    expect(back).toEqual({ preset: 'this_month' });
    expect('offset' in back).toBe(false);
    expect(shiftPeriod({ preset: 'this_month', offset: 120 }, 1)).toEqual({ preset: 'this_month', offset: 120 });
    expect(shiftPeriod({ preset: 'today' }, 1)).toEqual({ preset: 'today' });
    expect(shiftPeriod({ ...thisWeek, offset: 2 }, -3)).toEqual({ ...thisWeek, offset: -1 });
    expect(stripPeriodOffset({ preset: 'this_week', offset: -1 })).toEqual({ preset: 'this_week' });
    expect(filterOptionKey({ preset: 'this_week', offset: -1 })).toBe(filterOptionKey({ preset: 'this_week' }));
  });

  it('翻页后的区间按整周期计算，前后端规则一致', () => {
    expect(dateWindow({ preset: 'this_month', offset: -2 }, '2026-01-15')).toEqual(['2025-11-01', '2025-11-30']);
    expect(dateWindow({ preset: 'last_month', offset: -1 }, '2026-01-15')).toEqual(['2025-11-01', '2025-11-30']);
    expect(dateWindow({ preset: 'this_week', offset: -1 }, '2026-01-15')).toEqual(['2026-01-05', '2026-01-11']);
    expect(dateWindow({ preset: 'this_week', offset: 1 }, '2026-01-15')).toEqual(['2026-01-19', '2026-01-25']);
    expect(dateWindow({ preset: 'this_year', offset: -1 }, '2026-01-15')).toEqual(['2025-01-01', '2025-12-31']);
    expect(dateWindow({ ...thisWeek, unit: 'month', offset: -1 }, '2024-03-10')).toEqual(['2024-02-01', '2024-02-29']);
    expect(dateWindow({ ...thisWeek, offset: 0 }, '2026-01-15')).toEqual(dateWindow(thisWeek, '2026-01-15'));
    expect(periodRange({ unit: 'week', offset: -1 }, '2026-01-15')).toEqual(['2026-01-05', '2026-01-11']);
  });

  it('显示解析出的周期，选项校验忽略 offset 但拒绝非法 offset', () => {
    expect(periodLabel({ unit: 'month', offset: -1 }, '2026-01-15')).toBe('2025年12月');
    expect(periodLabel({ unit: 'year', offset: -1 }, '2026-01-15')).toBe('2025年');
    expect(periodLabel({ unit: 'week', offset: 0 }, '2026-01-15')).toBe('2026年第3周');
    expect(periodLabel({ unit: 'week', offset: 0 }, '2027-01-03')).toBe('2026年第53周');
    expect(filterSummary({ preset: 'this_month', offset: -1 }, dateFilter, [], '2026-01-15')).toBe('2025年12月');
    expect(filterSummary({ preset: 'this_month' }, dateFilter, [], '2026-01-15')).toBe('本月');
    const options = [{ preset: 'this_month' as const }, { preset: 'this_year' as const }];
    expect(filterValueAllowed('date', options, { preset: 'this_month', offset: -3 })).toBe(true);
    expect(filterValueAllowed('date', options, { preset: 'last_month', offset: -3 })).toBe(false);
    expect(filterValueAllowed('date', options, { preset: 'this_month', offset: 1.5 })).toBe(false);
    expect(filterValueAllowed('date', options, { preset: 'this_month', offset: 121 })).toBe(false);
  });
});

it('日期公式支持以最后一天为锚点的日期筛选，负时区不会偏移一天', () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const meta = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
  const date = liveFields(db, meta.id).find((f) => f.name === '日期')!;
  db.fields.set(date.id, { ...date, type: 'formula', options: { resultType: 'date', expression: 'TODAY()' } });
  const table = assembleTable(db, meta);
  const amount = table.fields.find((f) => f.name === '金额')!;
  const dash = createDashboard(db, base.id, '公式日期');
  const widget = createWidget(db, dash, { type: 'metric', source: { tableId: table.id, aggregate: { fieldId: amount.id, fn: 'sum' } } });
  const f = createFilter(db, dash.id, { label: '最近一天', kind: 'date', bindings: { [table.id]: date.id },
    value: { direction: 'last', count: 1, unit: 'day', includeToday: true, anchor: 'lastDateInData' }, appliesTo: { mode: 'all' }, required: false });
  const result = effectiveDashboardFilter({ filters: [f], state: {}, widget, tableId: table.id, tables: [table], rows: [], timeZone: 'America/Los_Angeles', anchors: { [f.id]: '2026-03-01' } });
  expect(result.filter?.children).toContainEqual({ fieldId: date.id, op: 'is_between', value: '2026-02-28', value2: '2026-03-01' });
});
