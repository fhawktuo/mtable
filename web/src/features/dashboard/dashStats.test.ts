
import { describe, expect, it } from 'vitest';
import { createDb, liveFields, liveTables } from '../../../mock/db.js';
import type { ChartPoint } from '@/api/types-m2-dash';
import type { FilterGroup, RecordData, RecordItem } from '@/api/types';
import {
  aggregateOfEmpty, axisTickFormatter, bucketFilter, bucketLabel, compactNumber, computeWidgetData, fillBuckets, findFreeSpot, formatAggregate, formatNumberSep,
  formatFormulaValue, isBucketKey, limitPoints, pivotTotals, rectsOverlap, sortPoints, validateLayoutItem, validateWidgetSource, describeFilter, describeSource,
  isAdditiveFn,
} from '@/shared/dashStats';

const point = (key: string | null, label: string | null, agg: number | string | null, count = 1): ChartPoint =>
  ({ key, label, color: null, filter: { fieldId: 'f', op: 'is_empty' }, count, agg });

describe('布局校验（合同 §2.7：x 0–11、w 1–12、x+w ≤ 12、y ≥ 0、h 1–40）', () => {
  it('合法位置返回 null', () => {
    expect(validateLayoutItem({ x: 0, y: 0, w: 12, h: 40 })).toBeNull();
    expect(validateLayoutItem({ x: 11, y: 7, w: 1, h: 1 })).toBeNull();
  });
  it('越界 / 非整数都给出原因', () => {
    expect(validateLayoutItem({ x: 12, y: 0, w: 1, h: 1 })).toMatch(/x 必须/);
    expect(validateLayoutItem({ x: 0, y: 0, w: 0, h: 1 })).toMatch(/w 必须/);
    expect(validateLayoutItem({ x: 0, y: 0, w: 13, h: 1 })).toMatch(/w 必须/);
    expect(validateLayoutItem({ x: 7, y: 0, w: 6, h: 1 })).toMatch(/x \+ w/);
    expect(validateLayoutItem({ x: 0, y: -1, w: 1, h: 1 })).toMatch(/y 不能是负数/);
    expect(validateLayoutItem({ x: 0, y: 0, w: 1, h: 0 })).toMatch(/h 必须/);
    expect(validateLayoutItem({ x: 0, y: 0, w: 1, h: 41 })).toMatch(/h 必须/);
    expect(validateLayoutItem({ x: 0.5, y: 0, w: 1, h: 1 })).toMatch(/整数/);
    expect(validateLayoutItem(null)).toMatch(/必须是/);
  });
  it('新组件落在不重叠的位置', () => {
    expect(findFreeSpot([], 6, 8)).toEqual({ x: 0, y: 0, w: 6, h: 8 });
    // 顶部一行被占满 → 往下挪
    expect(findFreeSpot([{ x: 0, y: 0, w: 12, h: 2 }], 6, 8)).toEqual({ x: 0, y: 2, w: 6, h: 8 });
    // 左边有 3 列宽的组件 → 放在它右边
    expect(findFreeSpot([{ x: 0, y: 0, w: 3, h: 2 }], 6, 4)).toEqual({ x: 3, y: 0, w: 6, h: 4 });
    expect(rectsOverlap({ x: 0, y: 0, w: 3, h: 2 }, { x: 3, y: 0, w: 6, h: 4 })).toBe(false);
    expect(rectsOverlap({ x: 0, y: 0, w: 3, h: 2 }, { x: 2, y: 1, w: 6, h: 4 })).toBe(true);
  });
});

describe('数据源校验', () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const ledger = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
  const fields = liveFields(db, ledger.id);
  const byName = (n: string) => fields.find((f) => f.name === n)!;
  const ctx = { fieldsOf: (tableId: string) => (tableId === ledger.id ? fields : undefined) };
  const metric = (patch: Record<string, unknown>) => ({ tableId: ledger.id, aggregate: { fieldId: byName('金额').id, fn: 'sum' }, ...patch });

  it('合法的数据源通过', () => {
    expect(validateWidgetSource('metric', metric({}), ctx)).toBeNull();
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: byName('类型').id } }), ctx)).toBeNull();
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('日期').id, granularity: 'month' }, from: '2026-10', to: '2026-12' }), ctx)).toBeNull();
    expect(validateWidgetSource('text', { text: '# 你好' }, ctx)).toBeNull();
  });
  it('周桶先校验日期，再按所在周检查起止顺序', () => {
    const groupBy = { fieldId: byName('日期').id, granularity: 'week' };
    const check = (from: string, to: string) => validateWidgetSource('line', metric({ groupBy, from, to }), ctx);
    expect(check('2026-02-29', '2026-03-13')?.field).toBe('source.from');
    expect(check('2026-03-11', '2026-03-04')?.field).toBe('source.to');
    expect(check('2026-03-04', '2026-03-13')).toBeNull();
  });
  it('系列分组字段必须存在、互不重复且最多两个', () => {
    const groupBy = { fieldId: byName('日期').id, granularity: 'month' };
    const fieldId = byName('类型').id;
    expect(validateWidgetSource('line', metric({ groupBy, seriesBy: [{ fieldId }] }), ctx)).toBeNull();
    expect(validateWidgetSource('line', metric({ groupBy, seriesBy: [{ fieldId }, { fieldId }] }), ctx)?.field).toBe('source.seriesBy');
    expect(validateWidgetSource('line', metric({ groupBy, seriesBy: [groupBy] }), ctx)?.field).toBe('source.seriesBy');
    expect(validateWidgetSource('line', metric({ groupBy, seriesBy: [{ fieldId: 'missing' }] }), ctx)?.field).toBe('source.seriesBy[0].fieldId');
    expect(validateWidgetSource('line', metric({ groupBy, seriesBy: [{ fieldId }, { fieldId }, { fieldId }] }), ctx)?.field).toBe('source.seriesBy');
    expect(validateWidgetSource('line', metric({ groupBy, additionalAggregates: [{ fieldId: byName('金额').id, fn: 'count' }] }), ctx)).toBeNull();
    expect(validateWidgetSource('line', metric({ groupBy, additionalAggregates: [{ fieldId: byName('金额').id, fn: 'sum' }] }), ctx)?.field).toBe('source.additionalAggregates');
  });
  it('表不在本 Base / 字段不存在 / 函数不适用，各给出自己的 details.field', () => {
    expect(validateWidgetSource('metric', metric({ tableId: 'nope' }), ctx)?.field).toBe('source.tableId');
    expect(validateWidgetSource('metric', metric({ aggregate: { fieldId: 'nope', fn: 'sum' } }), ctx)?.field).toBe('source.aggregate.fieldId');
    // 文本字段不能 sum
    expect(validateWidgetSource('metric', metric({ aggregate: { fieldId: byName('摘要').id, fn: 'sum' } }), ctx)?.field).toBe('source.aggregate.fn');
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: 'nope' } }), ctx)?.field).toBe('source.groupBy.fieldId');
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: byName('类型').id, granularity: 'month' } }), ctx)?.field).toBe('source.groupBy.granularity');
    // 分类轴可以用于折线；只有日期轴能指定粒度和桶范围。
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('类型').id }, seriesBy: [{ fieldId: byName('摘要').id }] }), ctx)).toBeNull();
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('类型').id, granularity: 'month' } }), ctx)?.field).toBe('source.groupBy.granularity');
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('日期').id } }), ctx)).toBeNull();
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('日期').id }, from: '2026-11-01' }), ctx)?.field).toBe('source.groupBy.granularity');
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('日期').id }, stacked: true }), ctx)).toBeNull();
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: byName('类型').id }, stacked: true }), ctx)?.field).toBe('source.stacked');
    expect(validateWidgetSource('line', metric({ groupBy: { fieldId: byName('类型').id }, from: '2026-11' }), ctx)?.field).toBe('source.groupBy.granularity');
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: byName('类型').id }, limit: 201 }), ctx)?.field).toBe('source.limit');
    expect(validateWidgetSource('metric', metric({ filter: { conj: 'and', children: [{ fieldId: 'nope', op: 'eq', value: 1 }] } }), ctx)?.field).toBe('source.filter');
    expect(validateWidgetSource('text', { text: 'x'.repeat(20001) }, ctx)?.field).toBe('source.text');
  });
  it('指标卡的聚合公式：语法错与字段错都落在 source.aggregate.expr，图表组件不接受', () => {
    const expr = (source: string) => metric({ aggregate: { expr: source } });
    expect(validateWidgetSource('metric', expr(`SUM({${byName('金额').id}}) / COUNT()`), ctx)).toBeNull();
    expect(validateWidgetSource('metric', expr(`IF(SUM({${byName('金额').id}}) > 100, 1, 0)`), ctx)).toBeNull();
    expect(validateWidgetSource('metric', expr('{00000000-0000-4000-8000-000000000000} + 1'), ctx)).toEqual({ field: 'source.aggregate.expr', message: '字段只能写在汇总函数里，如 SUM([字段])' });
    expect(validateWidgetSource('metric', expr('SUM({00000000-0000-4000-8000-000000000000})'), ctx)?.message).toBe('SUM([00000000-0000-4000-8000-000000000000]) 引用的字段不属于这张表');
    expect(validateWidgetSource('metric', expr(`SUM({${byName('摘要').id}})`), ctx)?.field).toBe('source.aggregate.expr');
    expect(validateWidgetSource('metric', metric({ aggregate: { fieldId: byName('金额').id } }), ctx)?.field).toBe('source.aggregate.fn');
    expect(validateWidgetSource('bar', metric({ groupBy: { fieldId: byName('类型').id }, ...expr('COUNT()') }), ctx)?.field).toBe('source.aggregate');
  });
  it('图表配色：colorMode 限单系列柱 / 条 / 饼，color 限柱 / 条且必须是调色板键，与后端一致', () => {
    const bar = (patch: Record<string, unknown>) => metric({ groupBy: { fieldId: byName('类型').id }, ...patch });
    expect(validateWidgetSource('bar', bar({ colorMode: 'gradient', color: 'green' }), ctx)).toBeNull();
    expect(validateWidgetSource('pie', bar({ colorMode: 'highlight' }), ctx)).toBeNull();
    expect(validateWidgetSource('line', bar({ colorMode: 'single' }), ctx)).toBeNull();
    expect(validateWidgetSource('pie', bar({ colorMode: 'gradient' }), ctx)).toEqual({ field: 'source.colorMode', message: '只有柱状图 / 条形图支持渐变配色' });
    expect(validateWidgetSource('line', bar({ colorMode: 'category' }), ctx)).toEqual({ field: 'source.colorMode', message: '只有柱状图 / 条形图 / 饼图支持按分类或高亮配色' });
    expect(validateWidgetSource('bar', bar({ colorMode: 'rainbow' }), ctx)?.field).toBe('source.colorMode');
    expect(validateWidgetSource('bar', bar({ colorMode: 'category', seriesBy: [{ fieldId: byName('摘要').id }] }), ctx)).toEqual({ field: 'source.colorMode', message: '多系列图表按系列配色，不能指定 colorMode' });
    expect(validateWidgetSource('pie', bar({ color: 'green' }), ctx)).toEqual({ field: 'source.color', message: '只有柱状图 / 条形图支持指定 color' });
    expect(validateWidgetSource('bar', bar({ color: 'neon' }), ctx)).toEqual({ field: 'source.color', message: '配色必须是调色板里的颜色' });
  });
});

describe('排序与取前 N', () => {
  const pts = [
    point('a', '甲', 3, 2),
    point('b', '乙', 10, 5),
    point('c', '丙', null, 1),
    point(null, '未填写', 1, 1),
  ];
  it('默认按值倒序，null 恒排最后，空值组恒在最后', () => {
    expect(sortPoints(pts, undefined, false).map((p) => p.key)).toEqual(['b', 'a', 'c', null]);
    // 升序时 null 同样排在最后（c 在 b 之后）
    expect(sortPoints(pts, 'value_asc', false).map((p) => p.key)).toEqual(['a', 'b', 'c', null]);
    expect(sortPoints(pts, 'label', false).map((p) => p.label)).toEqual(['丙', '乙', '甲', '未填写']);
    expect(sortPoints(pts, 'key', false).map((p) => p.key)).toEqual(['a', 'b', 'c', null]);
  });
  it('日期按时间点排序，空值始终在末尾，同值沿用分组顺序', () => {
    for (const [low, high] of [['2026-09-07', '2026-09-08'], ['2026-09-08T00:00:00+08:00', '2026-09-07T23:00:00Z']] as const) {
      const data = [point('c', 'C', null), point('b', 'B', high), point('a', 'A', low)];
      expect(sortPoints(data, 'value_desc', false).map((p) => p.key)).toEqual(['b', 'a', 'c']);
      expect(sortPoints(data, 'value_asc', false).map((p) => p.key)).toEqual(['a', 'b', 'c']);
    }
    for (const value of [null, 6]) {
      expect(sortPoints([point('b', 'B', value), point('a', 'A', value)], undefined, false)
        .map((p) => p.key)).toEqual(['b', 'a']);
    }
  });
  it('日期粒度固定按键升序，且不截断', () => {
    const dated = [point('2026-12', '12月', 1), point('2026-10', '10月', 50), point('2026-11', '11月', 5)];
    expect(sortPoints(dated, 'value_desc', true).map((p) => p.key)).toEqual(['2026-10', '2026-11', '2026-12']);
    expect(limitPoints(dated, 1, true).length).toBe(3);
  });
  it('limit 默认 50、最大 200、最小 1', () => {
    const many = Array.from({ length: 230 }, (_, i) => point('k' + i, 'k' + i, i));
    expect(limitPoints(many, undefined, false).length).toBe(50);
    expect(limitPoints(many, 500, false).length).toBe(200);
    expect(limitPoints(many, 0, false).length).toBe(50);
    expect(limitPoints(many, 3, false).length).toBe(3);
  });
});

describe('折线 / 面积补空桶', () => {
  const tpl = { fieldId: 'f-date', fn: 'sum' };
  it('按粒度把中间缺的桶补齐，补上的桶 count 为 0、sum 为 0', () => {
    const out = fillBuckets([point('2026-10', '10月', 5), point('2026-12', '12月', 7)], 'month', tpl);
    expect(out.map((p) => p.key)).toEqual(['2026-10', '2026-11', '2026-12']);
    expect(out[1]!.count).toBe(0);
    expect(out[1]!.agg).toBe(0);
    expect(out[1]!.filter).toEqual({ fieldId: 'f-date', op: 'is_between', value: '2026-11-01', value2: '2026-11-30' });
  });
  it('from / to 决定范围；空值组仍在最后；avg 的空桶是 null', () => {
    const out = fillBuckets([point('2026-11-20', 'x', 1), point(null, '未填写', 1)], 'month', { fieldId: 'f-date', fn: 'avg' }, '2026-09', '2026-11');
    expect(out.map((p) => p.key)).toEqual(['2026-09', '2026-10', '2026-11', null]);
    expect(out[0]!.agg).toBeNull();
  });
  it('周桶用周一的日期做键，逐周补齐', () => {
    const out = fillBuckets([point('2026-11-02', 'x', 1), point('2026-11-16', 'y', 1)], 'week', tpl);
    expect(out.map((p) => p.key)).toEqual(['2026-11-02', '2026-11-09', '2026-11-16']);
    expect(out[1]!.filter).toEqual({ fieldId: 'f-date', op: 'is_between', value: '2026-11-09', value2: '2026-11-15' });
  });
  it('起止输入周中日期时，保留整周已有值和补齐的下钻范围', () => {
    const actual = point('2026-03-02', 'x', 7);
    const out = fillBuckets([actual], 'week', tpl, '2026-03-04', '2026-03-13');
    expect(out).toEqual([actual, expect.objectContaining({
      key: '2026-03-09', agg: 0, filter: { fieldId: 'f-date', op: 'is_between', value: '2026-03-09', value2: '2026-03-15' },
    })]);
    expect(fillBuckets([actual], 'week', tpl, '2026-03-04')).toEqual([actual]);
  });
  it('桶键形状与下钻条件', () => {
    expect(isBucketKey('2026-11', 'month')).toBe(true);
    expect(isBucketKey('2026-11-01', 'month')).toBe(false);
    expect(bucketFilter('f', '2026', 'year')).toEqual({ fieldId: 'f', op: 'is_between', value: '2026-01-01', value2: '2026-12-31' });
    expect(bucketLabel('2026-11', 'month')).toBe('11月');
    expect(bucketLabel('2026-11', 'month', true)).toBe('2026年11月');
    expect(bucketLabel('2026-11-05', 'week')).toBe('11/05');
    expect(bucketLabel('2026-11-05', 'day', true)).toBe('2026/11/05');
    expect(bucketLabel('2026', 'year')).toBe('2026');
  });
});

describe('数字格式化', () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const ledger = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
  const fields = liveFields(db, ledger.id);
  const amount = fields.find((f) => f.name === '金额')!;
  const date = fields.find((f) => f.name === '日期')!;
  it('千分位按字段精度，不带精度时去掉末尾的 0', () => {
    expect(formatNumberSep(1234567.891, 2)).toBe('1,234,567.89');
    expect(formatNumberSep(1234.5)).toBe('1,234.5');
    expect(formatNumberSep(1000, 0)).toBe('1,000');
    expect(formatNumberSep(Number.NaN)).toBe('-');
  });
  it('坐标轴短数字', () => {
    expect(compactNumber(12345)).toBe('1.2万');
    expect(compactNumber(12000)).toBe('1.2万');
    expect(compactNumber(250000000)).toBe('2.5亿');
    expect(compactNumber(1234.56)).toBe('1234.56');
    expect(compactNumber(7)).toBe('7');
  });
  it('坐标轴刻度整条轴用同一个单位', () => {
    const f = axisTickFormatter(11930.5);
    expect([0, 5000, 10000].map(f)).toEqual(['0', '5,000', '10,000']);
    expect([40000, 60000].map(axisTickFormatter(60000))).toEqual(['4万', '6万']);
    expect(axisTickFormatter(600000000)(250000000)).toBe('2.5亿');
    expect(axisTickFormatter(999)(1234.5)).toBe('1,234.50');
  });
  it('汇总值：计数不带小数、求和按精度、平均两位、日期给到日', () => {
    expect(formatAggregate(null, amount, 'sum', 'Asia/Shanghai')).toBe('-');
    expect(formatAggregate(5, amount, 'count', 'Asia/Shanghai')).toBe('5');
    expect(formatAggregate(1234.5, amount, 'sum', 'Asia/Shanghai')).toBe('1,234.50');
    expect(formatAggregate(1234.5, amount, 'avg', 'Asia/Shanghai')).toBe('1,234.50');
    expect(formatAggregate('2026-11-05T10:20:00Z', date, 'earliest', 'Asia/Shanghai')).toBe('2026-11-05');
  });

  it('P4：中位数 / 标准差至少两位；空集三项 null；都不是可加函数（不做透视合计）', () => {
    expect(formatAggregate(2.5, amount, 'median', 'Asia/Shanghai')).toBe('2.50');
    expect(formatAggregate(1.118, amount, 'std_dev', 'Asia/Shanghai')).toBe('1.12');
    expect(formatAggregate(3, amount, 'range', 'Asia/Shanghai')).toBe('3.00');
    expect(formatAggregate(null, amount, 'median', 'Asia/Shanghai')).toBe('-');
    for (const fn of ['median', 'std_dev', 'range']) {
      expect(aggregateOfEmpty(fn)).toBeNull();
      expect(isAdditiveFn(fn)).toBe(false);
    }
  });
});

describe('组件数据计算与展示文本', () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const ledger = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
  const fields = liveFields(db, ledger.id);
  const byName = (n: string) => fields.find((f) => f.name === n)!;
  const row = (data: RecordData): RecordItem => ({ id: 'r' + Math.random(), tableId: ledger.id, version: 1, data, createdAt: '2026-11-01T00:00:00Z', updatedAt: '2026-11-01T00:00:00Z', createdBy: 'me', updatedBy: 'me' });
  const rows = [
    row({ [byName('摘要').id]: 'a', [byName('金额').id]: 100, [byName('类型').id]: byName('类型').options!.choices![0]!.id, [byName('日期').id]: '2026-10-05' }),
    row({ [byName('摘要').id]: 'b', [byName('金额').id]: 50, [byName('类型').id]: byName('类型').options!.choices![1]!.id, [byName('日期').id]: '2026-11-05' }),
    row({ [byName('摘要').id]: 'c', [byName('金额').id]: 25, [byName('类型').id]: null, [byName('日期').id]: '2026-11-20' }),
  ];
  const tz = 'Asia/Shanghai';
  it('柱状图：分组 → 排序 → 空值组最后', () => {
    const data = computeWidgetData({ type: 'bar', source: { tableId: ledger.id, groupBy: { fieldId: byName('类型').id }, aggregate: { fieldId: byName('金额').id, fn: 'sum' } }, rows, fields, timeZone: tz });
    expect(data && 'points' in data ? data.points.map((p) => [p.key, p.agg]) : null).toEqual([
      [byName('类型').options!.choices![0]!.id, 100],
      [byName('类型').options!.choices![1]!.id, 50],
      [null, 25],
    ]);
  });
  it('饼图、柱图和条形图按每个关联记录分组，支持汇总派生数值', () => {
    const link = { ...byName('摘要'), id: 'link', type: 'link' as const };
    const rollup = { ...byName('金额'), id: 'rollup', type: 'rollup' as const, options: { agg: 'sum' as const } };
    const dataRows = [
      { ...rows[0]!, data: { link: ['a', 'b'] }, derived: { rollup: 30 } },
      { ...rows[1]!, data: { link: ['a'] }, derived: { rollup: 10 } },
    ];
    for (const type of ['pie', 'bar', 'hbar'] as const) {
      const source = { tableId: ledger.id, groupBy: { fieldId: link.id }, aggregate: { fieldId: rollup.id, fn: 'sum' as const } };
      expect(validateWidgetSource(type, source, { fieldsOf: () => [link, rollup] })).toBeNull();
      const data = computeWidgetData({ type, source, rows: dataRows, fields: [link, rollup], timeZone: tz });
      expect(data && 'points' in data ? data.points.map((p) => [p.key, p.agg]) : null).toEqual([['a', 40], ['b', 30]]);
    }
  });
  it('同一条记录内相同的查找值在一组内只计一次，保留不同记录的同额汇总', () => {
    const list = { ...byName('金额'), id: 'lookup', type: 'rollup' as const, options: { agg: 'values' as const } };
    const sum = { ...byName('金额'), id: 'sum', type: 'rollup' as const, options: { agg: 'sum' as const } };
    const dataRows = [
      { ...rows[0]!, derived: { lookup: [100, 100], sum: 200 } },
      { ...rows[1]!, derived: { lookup: [100, 300], sum: 200 } },
    ];
    const data = computeWidgetData({ type: 'bar', source: { tableId: ledger.id, groupBy: { fieldId: list.id }, aggregate: { fieldId: sum.id, fn: 'sum' } }, rows: dataRows, fields: [list, sum], timeZone: tz });
    expect(data && 'points' in data ? data.points.map((p) => [p.key, p.count, p.agg, p.filter]) : null).toEqual([['100', 2, 400, null], ['300', 1, 200, null]]);
  });
  it('派生字段分组和透视读取 derived，禁止生成无法执行的下钻筛选', () => {
    const rollup = { ...byName('金额'), id: 'rollup', type: 'conditionalRollup' as const, options: { agg: 'sum' as const } };
    const dataRows = [
      { ...rows[0]!, derived: { rollup: 20 } },
      { ...rows[1]!, derived: { rollup: 10 } },
    ];
    const data = computeWidgetData({ type: 'pie', source: { tableId: ledger.id, groupBy: { fieldId: rollup.id }, aggregate: { fieldId: rollup.id, fn: 'sum' } }, rows: dataRows, fields: [...fields, rollup], timeZone: tz });
    expect(data && 'points' in data ? data.points.map((p) => [p.key, p.agg, p.filter]) : null).toEqual([['20', 20, null], ['10', 10, null]]);
    const pivot = computeWidgetData({ type: 'pivot', source: { tableId: ledger.id, rowFieldId: rollup.id, colFieldId: byName('类型').id, aggregate: { fieldId: rollup.id, fn: 'sum' } }, rows: dataRows, fields: [...fields, rollup], timeZone: tz });
    expect(pivot && 'rows' in pivot ? pivot.rows.map((r) => [r.key, r.filter]) : null).toEqual([['10', null], ['20', null]]);
  });

  it('P4：图表按组算中位数 / 标准差 / 极差（按明细，不是各组结果再平均）；派生分组仍然不给下钻筛选', () => {
    const rollup = { ...byName('金额'), id: 'rollup', type: 'rollup' as const, options: { agg: 'sum' as const } };
    const c0 = byName('类型').options!.choices![0]!.id;
    const c1 = byName('类型').options!.choices![1]!.id;
    const dataRows = [
      { ...rows[0]!, data: { ...rows[0]!.data, [byName('类型').id]: c0 }, derived: { rollup: 1 } },
      { ...rows[1]!, data: { ...rows[1]!.data, [byName('类型').id]: c0 }, derived: { rollup: 3 } },
      { ...rows[2]!, data: { ...rows[2]!.data, [byName('类型').id]: c1 }, derived: { rollup: 10 } },
    ];
    type Pt = { key: string | null; agg: unknown; filter: unknown };
    const run = (aggregate: { fieldId: string; fn: 'median' | 'std_dev' | 'range' }, groupBy = { fieldId: byName('类型').id }) => {
      const data = computeWidgetData({ type: 'bar', source: { tableId: ledger.id, groupBy, aggregate }, rows: dataRows, fields: [...fields, rollup], timeZone: tz });
      return data && 'points' in data ? (data.points as Pt[]).map((p) => [p.key, p.agg, p.filter]) : null;
    };
    // 默认按值倒序：c1 一组只有 10 → 10；c0 一组 [1,3] → 中位数 2
    expect(run({ fieldId: rollup.id, fn: 'median' })).toEqual([[c1, 10, expect.any(Object)], [c0, 2, expect.any(Object)]]);
    // 标准差按组内明细：c0 组金额 [100, 50] → 25；c1 组 [25] → 0
    expect(run({ fieldId: byName('金额').id, fn: 'std_dev' })).toEqual([[c0, 25, expect.any(Object)], [c1, 0, expect.any(Object)]]);
    expect(run({ fieldId: byName('金额').id, fn: 'range' })).toEqual([[c0, 50, expect.any(Object)], [c1, 0, expect.any(Object)]]);
    // 以派生字段分组（按分组键升序）：每个点的 filter 都是 null → 组件上无法下钻
    expect(run({ fieldId: byName('金额').id, fn: 'median' }, { fieldId: rollup.id })).toEqual([['1', 100, null], ['3', 50, null], ['10', 25, null]]);
    expect(validateWidgetSource('bar', { tableId: ledger.id, groupBy: { fieldId: byName('类型').id }, aggregate: { fieldId: rollup.id, fn: 'std_dev' } }, { fieldsOf: () => [...fields, rollup] })).toBeNull();
  });

  it('P4：透视表合计按明细重算（中位数不是各格再平均），与可加函数按格求和的合计同形', () => {
    const c0 = byName('类型').options!.choices![0]!.id;
    const c1 = byName('类型').options!.choices![1]!.id;
    // 10 月：c0 [100]；11 月：c0 [50, 60]、c1 [25]
    const dataRows = [
      { ...rows[0]!, data: { ...rows[0]!.data, [byName('类型').id]: c0 } },
      { ...rows[1]!, data: { ...rows[1]!.data, [byName('类型').id]: c0 } },
      { ...rows[2]!, data: { ...rows[2]!.data, [byName('类型').id]: c1 } },
      { ...rows[1]!, id: 'extra', data: { ...rows[1]!.data, [byName('金额').id]: 60, [byName('类型').id]: c0 } },
    ];
    const pivot = (fn: 'median' | 'std_dev' | 'range' | 'sum') => {
      const data = computeWidgetData({ type: 'pivot', source: { tableId: ledger.id, rowFieldId: byName('类型').id, colFieldId: byName('日期').id, colGranularity: 'month', aggregate: { fieldId: byName('金额').id, fn } }, rows: dataRows, fields, timeZone: tz });
      return data && 'rows' in data ? data : null;
    };
    const med = pivot('median');
    expect(med?.rows.map((r) => [r.key, r.values])).toEqual([[c0, { '2026-10': 100, '2026-11': 55 }], [c1, { '2026-10': null, '2026-11': 25 }]]);
    // 行合计 c0 = median[100, 50, 60] = 60（不是 100 与 55 的平均）；列合计 11 月 = median[50, 60, 25]；总计 = median[100, 50, 60, 25]
    expect(med?.totals).toEqual({ row: [60, 25], col: [100, 50], grand: 55 });
    expect(pivot('range')?.totals).toEqual({ row: [50, 0], col: [0, 35], grand: 75 });
    expect(pivot('std_dev')?.totals).toEqual({
      row: [expect.closeTo(Math.sqrt(1400 / 3), 8), 0],
      col: [0, expect.closeTo(Math.sqrt(650 / 3), 8)],
      grand: expect.closeTo(Math.sqrt(2918.75 / 4), 8),
    });
    const sum = pivot('sum');
    expect(sum?.totals).toEqual({ ...pivotTotals(sum!) });
  });

  it('折线图：按月分组并补空桶', () => {
    const data = computeWidgetData({ type: 'line', source: { tableId: ledger.id, groupBy: { fieldId: byName('日期').id, granularity: 'month' }, aggregate: { fieldId: byName('金额').id, fn: 'count' } }, rows, fields, timeZone: tz });
    expect(data && 'points' in data ? data.points.map((p) => [p.key, p.count, p.agg]) : null).toEqual([['2026-10', 1, 1], ['2026-11', 2, 2]]);
  });
  it('多指标面积图按各自的汇总函数补齐日期空桶', () => {
    const fieldId = byName('金额').id;
    const check = { ...byName('摘要'), id: 'check', type: 'checkbox' as const };
    const data = computeWidgetData({
      type: 'area', rows, fields: [...fields, check], timeZone: tz,
      source: {
        tableId: ledger.id, groupBy: { fieldId: byName('日期').id, granularity: 'month' }, from: '2026-09', to: '2026-11',
        aggregate: { fieldId, fn: 'count' }, additionalAggregates: [{ fieldId: check.id, fn: 'unchecked' }, { fieldId, fn: 'avg' }],
      },
    });
    expect(data && 'series' in data ? data.series?.map((s) => s.points[0]) : null)
      .toMatchObject([0, 0, null].map((agg) => ({ key: '2026-09', count: 0, agg })));
  });
  it('单边日期范围对所有系列生效，无交集时只保留空日期组', () => {
    const fieldId = byName('金额').id;
    const groupBy = { fieldId: byName('日期').id, granularity: 'month' as const };
    const keys = (range: { from?: string; to?: string }, split: boolean, dataRows = rows) => {
      const data = computeWidgetData({
        type: 'line', rows: dataRows, fields, timeZone: tz,
        source: {
          tableId: ledger.id, groupBy, ...range,
          aggregate: { fieldId, fn: 'sum' }, additionalAggregates: [{ fieldId, fn: 'avg' }],
          seriesBy: split ? [{ fieldId: byName('类型').id }] : [],
        },
      });
      return data && 'series' in data ? data.series?.map((s) => s.points.map((p) => p.key)) : null;
    };
    expect(keys({ from: '2026-12' }, false, [...rows, row({})])).toEqual([[null], [null]]);
    expect(keys({ to: '2026-09' }, false)).toEqual([[], []]);
    expect(keys({ from: '2026-11' }, true)).toEqual(Array(6).fill(['2026-11']));
    expect(keys({ to: '2026-09' }, true)).toEqual(Array(6).fill([]));
    expect(keys({ from: '2026-11' }, true, [])).toEqual([]);
  });
  it('分类轴与系列独立组合，环图内环按原始记录汇总', () => {
    const link = { ...byName('摘要'), id: 'link', type: 'link' as const };
    const dataRows = rows.map((r, i) => ({ ...r, data: { ...r.data, [byName('摘要').id]: '同组', link: i === 0 ? ['a', 'b'] : [i === 1 ? 'a' : 'b'] } }));
    const source = { tableId: ledger.id, groupBy: { fieldId: byName('摘要').id }, seriesBy: [{ fieldId: link.id }],
      aggregate: { fieldId: byName('金额').id, fn: 'avg' as const } };
    for (const type of ['line', 'area', 'bar', 'pie'] as const) {
      const data = computeWidgetData({ type, source, rows: dataRows, fields: [...fields, link], timeZone: tz });
      const points = data && 'series' in data ? data : null;
      expect(points?.series?.map((s) => [s.dimensions[0]?.key, s.points[0]?.agg])).toEqual([['a', 75], ['b', 62.5]]);
      expect(points?.series?.[0]?.dimensions[0]?.filter).toMatchObject({ fieldId: link.id });
      expect(points?.axisTotals?.[0]?.agg).toBeCloseTo(175 / 3);
      expect(points?.axisTotals?.[0]?.count).toBe(3);
    }
  });
  it('负数求和时空选项排在首位，多指标保留该选项及下钻条件', () => {
    const cat = byName('类型');
    const [a, b] = cat.options!.choices!;
    const fieldId = byName('金额').id;
    const result = computeWidgetData({
      type: 'bar', rows: [row({ [cat.id]: a!.id, [fieldId]: -10 })], fields, timeZone: tz,
      source: { tableId: ledger.id, groupBy: { fieldId: cat.id }, sort: 'value_desc', limit: 1,
        aggregate: { fieldId, fn: 'sum' }, additionalAggregates: [{ fieldId, fn: 'avg' }] },
    });
    const data = result && 'series' in result ? result : null;
    expect(data?.seriesTotal).toBe(2);
    expect(data?.series?.[0]?.points).toEqual(data?.axisTotals);
    const empty = { key: b!.id, count: 0, filter: { fieldId: cat.id, op: 'eq', value: b!.id } };
    expect(data?.series).toMatchObject([
      { aggregateIndex: 0, dimensions: [], points: [{ ...empty, agg: 0 }] },
      { aggregateIndex: 1, dimensions: [], points: [{ ...empty, agg: null }] },
    ]);
  });
  it('多指标用主汇总项确定前 N，附加均值沿用入选分类', () => {
    const category = byName('摘要').id;
    const amount = byName('金额').id;
    const when = byName('日期').id;
    const dataRows = [row({ [category]: 'A', [amount]: 10, [when]: '2026-09-06' }),
      row({ [category]: 'B', [amount]: 6, [when]: '2026-09-06' }),
      row({ [category]: 'B', [amount]: 6, [when]: '2026-09-06' })];
    for (const seriesBy of [[], [{ fieldId: when }]]) {
      const source = { tableId: ledger.id, groupBy: { fieldId: category }, seriesBy, limit: 1,
        aggregate: { fieldId: amount, fn: 'sum' as const }, additionalAggregates: [{ fieldId: amount, fn: 'avg' as const }] };
      const result = computeWidgetData({ type: 'bar', source, rows: dataRows, fields, timeZone: tz });
      expect(result && 'series' in result ? result.series?.map((s) => s.points.map((p) => [p.key, p.agg])) : null)
        .toEqual([[['B', 12]], [['B', 6]]]);
    }
  });
  it('双维分类轴先统一排序并限制条数，再计算各系列', () => {
    const source = { tableId: ledger.id, groupBy: { fieldId: byName('摘要').id },
      seriesBy: [{ fieldId: byName('类型').id }], aggregate: { fieldId: byName('金额').id, fn: 'sum' as const }, limit: 1 };
    const data = computeWidgetData({ type: 'bar', source, rows, fields, timeZone: tz });
    const result = data && 'series' in data ? data : null;
    expect(result?.axisTotals?.map((p) => [p.key, p.agg])).toEqual([['a', 100]]);
    expect(result?.series?.flatMap((s) => s.points.map((p) => p.key))).toEqual(['a']);
  });
  it('多维图表按字段组合计算系列、补齐日期并保留各维度下钻', () => {
    const link = { ...byName('摘要'), id: 'link', type: 'link' as const };
    const derived = { ...byName('金额'), id: 'derived', type: 'conditionalRollup' as const, options: { agg: 'sum' as const } };
    const dataRows = [
      { ...rows[0]!, data: { ...rows[0]!.data, link: ['a', 'b'] }, derived: { derived: 7 } },
      { ...rows[1]!, data: { ...rows[1]!.data, link: ['a'] }, derived: { derived: 7 } },
      { ...rows[2]!, data: { ...rows[2]!.data, link: ['a'] }, derived: { derived: 9 } },
    ];
    const source = { tableId: ledger.id, groupBy: { fieldId: byName('日期').id, granularity: 'month' as const },
      seriesBy: [{ fieldId: link.id }, { fieldId: derived.id }], aggregate: { fieldId: byName('金额').id, fn: 'sum' as const } };
    const data = computeWidgetData({ type: 'line', source, rows: dataRows, fields: [...fields, link, derived], timeZone: tz });
    expect(data && 'series' in data ? data.seriesTotal : null).toBe(3);
    const series = data && 'series' in data ? data.series! : [];
    const a = series.find((s) => s.dimensions[0]?.key === 'a' && s.dimensions[1]?.key === '7')!;
    expect(a.points.map((p) => [p.key, p.agg])).toEqual([['2026-10', 100], ['2026-11', 50]]);
    expect(a.dimensions[0]?.filter).toMatchObject({ fieldId: 'link' });
    expect(a.dimensions[1]?.filter).toBeNull();
    expect(a.points[0]?.filter).toMatchObject({ fieldId: byName('日期').id });
    const multiple = computeWidgetData({ type: 'line', source: { ...source, seriesBy: [], additionalAggregates: [
      { fieldId: byName('金额').id, fn: 'count' },
    ] }, rows: dataRows, fields: [...fields, link, derived], timeZone: tz });
    const measures = multiple && 'series' in multiple ? multiple.series! : [];
    expect(measures.map((s) => [s.aggregateIndex, s.points.map((p) => p.agg)])).toEqual([[0, [100, 75]], [1, [1, 2]]]);
  });
  it('表格：筛选后按排序取前 limit 条，total 是筛选后的总数', () => {
    const data = computeWidgetData({ type: 'table', source: { tableId: ledger.id, sort: [{ fieldId: byName('金额').id, direction: 'desc' }], limit: 2 }, rows, fields, timeZone: tz });
    expect(data && 'records' in data ? [data.total, data.records.map((r) => r.data[byName('金额').id])] : null).toEqual([3, [100, 50]]);
  });
  it('透视表：行 × 列 + 合计', () => {
    const data = computeWidgetData({ type: 'pivot', source: { tableId: ledger.id, rowFieldId: byName('类型').id, colFieldId: byName('日期').id, colGranularity: 'month', aggregate: { fieldId: byName('金额').id, fn: 'sum' } }, rows, fields, timeZone: tz });
    const pivot = data && 'columns' in data ? data : null;
    expect(pivot?.columns.map((c) => c.key)).toEqual(['2026-10', '2026-11']);
    expect(pivot?.rows.map((r) => [r.label, r.count, r.values])).toEqual([
      // 空集上的 sum 是 0（§2.2）；空值组的 label 与 value 一样是 null，由前端显示成「未填写」
      ['收入', 1, { '2026-10': 100, '2026-11': 0 }],
      ['支出', 1, { '2026-10': 0, '2026-11': 50 }],
      [null, 1, { '2026-10': 0, '2026-11': 25 }],
    ]);
    expect(pivotTotals(pivot!)).toEqual({ row: [100, 50, 25], col: [100, 75], grand: 175 });
  });
  it('透视表仅为实际出现的月份和空日期生成列与下钻条件', () => {
    const colFieldId = byName('日期').id;
    const fieldId = byName('金额').id;
    const data = computeWidgetData({
      type: 'pivot', fields, timeZone: tz,
      source: { tableId: ledger.id, rowFieldId: byName('类型').id, colFieldId, colGranularity: 'month', aggregate: { fieldId, fn: 'sum' } },
      rows: [row({ [colFieldId]: '2026-01-05', [fieldId]: 3 }), row({ [colFieldId]: '2026-03-05', [fieldId]: 5 }), row({ [fieldId]: 7 })],
    });
    const pivot = data && 'columns' in data ? data : null;
    expect(pivot?.columns).toMatchObject([
      { key: '2026-01', filter: { op: 'is_between', value: '2026-01-01', value2: '2026-01-31' } },
      { key: '2026-03', filter: { op: 'is_between', value: '2026-03-01', value2: '2026-03-31' } },
      { key: null, filter: { op: 'is_empty' } },
    ]);
    expect(pivot?.totals).toEqual({ row: [null, null, 15], col: [3, 5, 7], grand: 15 });
  });
  it('空选项所在列的计数合计为 null，有明细而指标为空时为 0', () => {
    const category = byName('类型');
    const [a, b] = category.options!.choices!;
    const data = computeWidgetData({
      type: 'pivot', fields, timeZone: tz, rows: [row({ [category.id]: a!.id })],
      source: {
        tableId: ledger.id, rowFieldId: byName('日期').id, colFieldId: category.id,
        aggregate: { fieldId: byName('金额').id, fn: 'count' },
      },
    });
    const pivot = data && 'columns' in data ? data : null;
    expect(pivot?.rows[0]?.values).toEqual({ [a!.id]: 0, [b!.id]: 0 });
    expect(pivot?.totals).toEqual({ row: [0], col: [0, null], grand: 0 });
  });
  it('透视表的空值列使用空串键读取和合计', () => {
    const data = computeWidgetData({ type: 'pivot', source: { tableId: ledger.id, rowFieldId: byName('类型').id, colFieldId: byName('日期').id, aggregate: { fieldId: byName('金额').id, fn: 'sum' } },
      rows: [row({ [byName('金额').id]: 7 })], fields, timeZone: tz });
    const pivot = data && 'columns' in data ? data : null;
    expect(pivot?.columns.map((c) => c.key)).toEqual([null]);
    expect(pivot?.rows.find((r) => r.key === null)?.values['']).toBe(7);
    expect(pivotTotals(pivot!).grand).toBe(7);
  });
  it('text 组件的数据为 null', () => {
    expect(computeWidgetData({ type: 'text', source: { text: 'hi' } as never, rows: [], fields, timeZone: tz })).toBeNull();
  });
  it('指标卡的聚合公式按筛选后的记录算；算不出来是 null', () => {
    const source = (expr: string) => ({ tableId: ledger.id, aggregate: { expr } });
    const value = (expr: string, filter?: FilterGroup) => {
      const data = computeWidgetData({ type: 'metric', source: { ...source(expr), filter }, rows, fields, timeZone: tz });
      return data && 'value' in data ? data.value : null;
    };
    expect(value(`SUM({${byName('金额').id}}) / COUNT()`)).toBeCloseTo(175 / 3);
    expect(value(`ROUND(SUM({${byName('金额').id}}) / COUNT(), 2)`)).toBe(58.33);
    expect(value(`SUM({${byName('金额').id}}) / (COUNT() - 3)`)).toBeNull();
    expect(value(`AVG({${byName('金额').id}})`, { conj: 'and', children: [{ fieldId: byName('金额').id, op: 'gte', value: 50 }] })).toBe(75);
    expect(value(`IF(COUNT() > 10, 1, SUM({${byName('金额').id}}))`)).toBe(175);
    expect(value(`{${byName('金额').id}} + 1`)).toBeNull();
    expect(value(`SUM({${byName('摘要').id}})`)).toBeNull();
    // 公式结果最多 4 位小数、千分位
    expect(formatFormulaValue(175 / 3)).toBe('58.3333');
    expect(formatFormulaValue(16.25)).toBe('16.25');
    expect(formatFormulaValue(1234567.891)).toBe('1,234,567.891');
    expect(formatFormulaValue(null)).toBe('-');
  });
  it('筛选与数据源的展示文本', () => {
    const type = byName('类型');
    const filter = { conj: 'and' as const, children: [{ fieldId: byName('日期').id, op: 'is_within' as const, value: 'this_month' }, { fieldId: type.id, op: 'eq' as const, value: type.options!.choices![1]!.id }] };
    expect(describeFilter(filter, fields)).toBe('日期 本月 且 类型 等于 支出');
    expect(describeSource('metric', { tableId: ledger.id, filter, aggregate: { fieldId: byName('金额').id, fn: 'sum' } }, (id) => (id === ledger.id ? '收支流水' : undefined), fields)).toBe('收支流水 · 筛选 日期 本月 且 类型 等于 支出');
    expect(describeSource('metric', { tableId: ledger.id, aggregate: { fieldId: byName('金额').id, fn: 'sum' } }, () => '收支流水', fields)).toBe('收支流水');
    // 数组值的选项给名字，多选用 / 连接
    const array = { conj: 'and' as const, children: [{ fieldId: type.id, op: 'not_in' as const, value: [type.options!.choices![1]!.id] }] };
    expect(describeFilter(array, fields)).toBe('类型 不属于其中之一 支出');
    // 未来 / 过去 N 天给方向与天数（Q1）
    const days = { conj: 'and' as const, children: [{ fieldId: byName('日期').id, op: 'is_within' as const, value: { kind: 'past_days', n: 7 } }] };
    expect(describeFilter(days, fields)).toBe('日期 过去 7 天');
  });
});
