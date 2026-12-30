import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '../api/types.js';
import type { StatsAggregate } from '../api/types-m2-views.js';
import {
  aggregateValues,
  allGroupDefs,
  bucketKeyOfParts,
  bucketKeyOfValue,
  bucketRangeDates,
  computeStats,
  emptyGroupDef,
  groupDefs,
  groupKeysOf,
  medianOf,
  parseGroupBy,
  summaryFnsForType,
  summaryFnsForField,
} from './groupStats.js';

const field = (id: string, type: Field['type'], over: Partial<Field> = {}): Field => ({
  id, tableId: 't', name: id, type, options: null, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '', ...over,
} as Field);
const rec = (id: string, data: Record<string, unknown>): RecordItem => ({
  id, tableId: 't', version: 1, data, createdAt: '', updatedAt: '', createdBy: 'u', updatedBy: 'u',
} as unknown as RecordItem);
const TZ = 'Asia/Shanghai';
const spec = (fieldId: string, granularity: 'day' | 'week' | 'month' | 'year' = 'day') => ({ fieldId, granularity });

describe('关联与派生字段分组', () => {
  it('每个关联记录独立分组，空关联进入空组，筛选使用关联 id 数组', () => {
    const link = field('link', 'link');
    const rows = [rec('1', { link: ['a', 'b'] }), rec('2', { link: ['a'] }), rec('3', { link: [] })];
    const groups = computeStats({ rows, fields: [link], groupField: link, spec: spec('link'), aggregates: [], timeZone: TZ });
    expect(groups.map((g) => [g.key, g.count])).toEqual([['a', 2], ['b', 1], [null, 1]]);
    expect(groups[0]?.filter).toEqual({ fieldId: 'link', op: 'contains', value: ['a'] });
  });

  it('从 derived 读取数值和清单，数值汇总可用于统计', () => {
    const rollup = field('r', 'rollup', { options: { agg: 'sum' } });
    const values = field('v', 'conditionalRollup', { options: { agg: 'values' } });
    const rows = [
      { ...rec('1', {}), derived: { r: 30, v: ['a', 'b'] } },
      { ...rec('2', {}), derived: { r: 10, v: ['a'] } },
      { ...rec('3', {}), derived: { r: 0, v: [] } },
    ];
    expect(groupKeysOf(rows[0]!, values, spec('v'), TZ)).toEqual(['a', 'b']);
    const groups = computeStats({ rows, fields: [rollup, values], groupField: values, spec: spec('v'), aggregates: [{ fieldId: 'r', fn: 'sum' }], timeZone: TZ });
    expect(groups.map((g) => [g.key, g.count, g.values['0'], g.filter])).toEqual([
      ['a', 2, 40, null], ['b', 1, 30, null], [null, 1, 0, null],
    ]);
    expect(summaryFnsForField(rollup)).toContain('sum');
    expect(summaryFnsForField(values)).not.toContain('sum');
    expect(aggregateValues(rows, rollup, 'sum')).toBe(40);
  });
});

describe('parseGroupBy', () => {
  it('省略 / null / 空数组 = 不分组', () => {
    expect(parseGroupBy(undefined)).toEqual({ spec: null });
    expect(parseGroupBy(null)).toEqual({ spec: null });
    expect(parseGroupBy([])).toEqual({ spec: null });
  });

  it('字段 id 字符串与对象都解析成 GroupSpec，粒度默认 day', () => {
    expect(parseGroupBy('f1')).toEqual({ spec: { fieldId: 'f1', granularity: 'day' } });
    expect(parseGroupBy([{ fieldId: 'd1', granularity: 'month' }])).toEqual({ spec: { fieldId: 'd1', granularity: 'month' } });
  });

  it('M2 只支持一层分组：多项、空串、未知粒度都报错', () => {
    expect(parseGroupBy(['a', 'b']).error).toBeTruthy();
    expect(parseGroupBy(['a', 'b']).spec).toBeNull();
    expect(parseGroupBy('').error).toBeTruthy();
    expect(parseGroupBy({ fieldId: 'd1', granularity: 'decade' }).error).toBeTruthy();
    expect(parseGroupBy({ granularity: 'day' }).error).toBeTruthy();
  });
});

describe('日期桶', () => {
  it('日 / 周 / 月 / 年的桶键，周桶用周一的日期', () => {
    expect(bucketKeyOfParts(2026, 12, 31, 'day')).toBe('2026-12-31');
    // 2027-01-03 是周日，属于 2026-12-28（周一）开始的那一周
    expect(bucketKeyOfParts(2027, 1, 3, 'week')).toBe('2026-12-28');
    expect(bucketKeyOfParts(2027, 1, 4, 'week')).toBe('2027-01-04');
    expect(bucketKeyOfParts(2026, 12, 31, 'month')).toBe('2026-12');
    expect(bucketKeyOfParts(2026, 12, 31, 'quarter')).toBe('2026-Q4');
    expect(bucketKeyOfParts(2026, 12, 31, 'year')).toBe('2026');
  });

  it('date 字段按日期本身分桶，不做时区换算', () => {
    const f = field('d', 'date');
    expect(bucketKeyOfValue(f, '2026-12-31', 'day', TZ)).toBe('2026-12-31');
    expect(bucketKeyOfValue(f, '2026-12-31', 'month', TZ)).toBe('2026-12');
    expect(bucketKeyOfValue(f, null, 'day', TZ)).toBeNull();
    expect(bucketKeyOfValue(f, '不是日期', 'day', TZ)).toBeNull();
  });

  it('dateTime 字段按请求时区划日界', () => {
    const f = field('dt', 'dateTime');
    // UTC 23:30 在上海已经是第二天
    expect(bucketKeyOfValue(f, '2026-12-31T23:30:00Z', 'day', TZ)).toBe('2027-01-01');
    expect(bucketKeyOfValue(f, '2026-12-31T23:30:00Z', 'day', 'UTC')).toBe('2026-12-31');
    expect(bucketKeyOfValue(f, '2026-12-31T23:30:00Z', 'month', TZ)).toBe('2027-01');
  });

  it('桶键还原成闭区间，给 is_between 用', () => {
    expect(bucketRangeDates('2026-12-31', 'day')).toEqual({ start: '2026-12-31', end: '2026-12-31' });
    expect(bucketRangeDates('2026-12-28', 'week')).toEqual({ start: '2026-12-28', end: '2027-01-03' });
    expect(bucketRangeDates('2026-12', 'month')).toEqual({ start: '2026-12-01', end: '2026-12-31' });
    expect(bucketRangeDates('2028-02', 'month')).toEqual({ start: '2028-02-01', end: '2028-02-29' });
    expect(bucketRangeDates('2026', 'year')).toEqual({ start: '2026-01-01', end: '2026-12-31' });
    expect(bucketRangeDates('2026-12', 'day')).toBeNull();
  });
});

describe('groupKeysOf', () => {
  const status = field('s', 'singleSelect', { options: { choices: [{ id: 'a', name: '待办', color: 'gray' }, { id: 'b', name: '完成', color: 'green' }] } as Field['options'] });
  const tags = field('m', 'multiSelect', { options: { choices: [{ id: 'x', name: 'X', color: 'blue' }, { id: 'y', name: 'Y', color: 'red' }] } as Field['options'] });

  it('单选：选项 id；空值归空值组', () => {
    expect(groupKeysOf(rec('1', { s: 'a' }), status, spec('s'), TZ)).toEqual(['a']);
    expect(groupKeysOf(rec('1', {}), status, spec('s'), TZ)).toEqual([null]);
  });

  it('多选：一条记录同时属于多个组；空数组归空值组', () => {
    expect(groupKeysOf(rec('1', { m: ['x', 'y'] }), tags, spec('m'), TZ)).toEqual(['x', 'y']);
    expect(groupKeysOf(rec('1', { m: [] }), tags, spec('m'), TZ)).toEqual([null]);
  });

  it('复选框没有空值组：null 算未勾选', () => {
    const cb = field('c', 'checkbox');
    expect(groupKeysOf(rec('1', { c: true }), cb, spec('c'), TZ)).toEqual(['true']);
    expect(groupKeysOf(rec('1', { c: null }), cb, spec('c'), TZ)).toEqual(['false']);
  });

  it('文本 / 数字按字符串值', () => {
    expect(groupKeysOf(rec('1', { n: 12 }), field('n', 'number'), spec('n'), TZ)).toEqual(['12']);
    expect(groupKeysOf(rec('1', { t: 'abc' }), field('t', 'singleLineText'), spec('t'), TZ)).toEqual(['abc']);
    expect(groupKeysOf(rec('1', { t: '' }), field('t', 'singleLineText'), spec('t'), TZ)).toEqual([null]);
  });
});

describe('groupDefs / allGroupDefs', () => {
  const status = field('s', 'singleSelect', { options: { choices: [{ id: 'b', name: '完成', color: 'green' }, { id: 'a', name: '待办', color: 'gray' }] } as Field['options'] });
  const tags = field('m', 'multiSelect', { options: { choices: [{ id: 'x', name: 'X', color: 'blue' }] } as Field['options'] });

  it('单选 / 多选按选项顺序，filter 分别是 eq / contains', () => {
    const defs = groupDefs([], status, spec('s'), TZ);
    expect(defs.map((d) => d.key)).toEqual(['b', 'a']);
    expect(defs[0]).toMatchObject({ label: '完成', color: 'green', filter: { fieldId: 's', op: 'eq', value: 'b' } });
    expect(groupDefs([], tags, spec('m'), TZ)[0]?.filter).toEqual({ fieldId: 'm', op: 'contains', value: ['x'] });
  });

  it('复选框固定两组：已勾选在前', () => {
    const defs = groupDefs([], field('c', 'checkbox'), spec('c'), TZ);
    expect(defs.map((d) => [d.key, d.label])).toEqual([['true', '已勾选'], ['false', '未勾选']]);
    expect(defs[1]?.filter).toEqual({ fieldId: 'c', op: 'is_not_checked' });
    expect(allGroupDefs([rec('1', {})], field('c', 'checkbox'), spec('c'), TZ, true)).toEqual(defs);
  });

  it('日期桶与数字按值升序，日期桶的 filter 是 is_between', () => {
    const d = field('d', 'date');
    const rows = [rec('1', { d: '2026-12-15' }), rec('2', { d: '2026-11-02' }), rec('3', {})];
    const defs = groupDefs(rows, d, spec('d', 'month'), TZ);
    expect(defs.map((g) => g.key)).toEqual(['2026-11', '2026-12']);
    expect(defs[1]?.filter).toEqual({ fieldId: 'd', op: 'is_between', value: '2026-12-01', value2: '2026-12-31' });
    expect(groupDefs([rec('1', { n: 10 }), rec('2', { n: 9 })], field('n', 'number'), spec('n'), TZ).map((g) => g.key)).toEqual(['9', '10']);
  });

  it('已下线的选项 id 按 key 升序补在空值组之前；空值组只在确有空值时出现', () => {
    const rows = [rec('1', { s: 'zz' }), rec('2', { s: 'a' }), rec('3', { s: 'aa' })];
    const defs = allGroupDefs(rows, status, spec('s'), TZ);
    expect(defs.map((d) => d.key)).toEqual(['b', 'a', 'aa', 'zz']);
    expect(defs[2]?.filter).toEqual({ fieldId: 's', op: 'eq', value: 'aa' });
    const withEmpty = allGroupDefs([...rows, rec('4', {})], status, spec('s'), TZ);
    expect(withEmpty.at(-1)).toEqual(emptyGroupDef('s'));
    expect(allGroupDefs(rows, status, spec('s'), TZ, true).at(-1)).toEqual(emptyGroupDef('s'));
  });
});

describe('汇总函数', () => {
  const num = field('n', 'number');
  const rows = [rec('1', { n: 10 }), rec('2', { n: 30 }), rec('3', { n: null }), rec('4', {})];

  it('白名单：数值多 sum / avg / min / max，复选框多 checked / unchecked，日期多 earliest / latest', () => {
    expect(summaryFnsForType('singleLineText')).toEqual(['count', 'empty', 'distinct']);
    expect(summaryFnsForType('number')).toEqual(['count', 'empty', 'distinct', 'sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range']);
    expect(summaryFnsForType('autoNumber')).toEqual(['count', 'empty', 'distinct', 'sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range']);
    expect(summaryFnsForType('checkbox')).toEqual(['count', 'empty', 'distinct', 'checked', 'unchecked']);
    expect(summaryFnsForType('date')).toEqual(['count', 'empty', 'distinct', 'earliest', 'latest']);
  });

  it('count / empty / sum / avg / min / max', () => {
    expect(aggregateValues(rows, num, 'count')).toBe(2);
    expect(aggregateValues(rows, num, 'empty')).toBe(2);
    expect(aggregateValues(rows, num, 'sum')).toBe(40);
    expect(aggregateValues(rows, num, 'avg')).toBe(20);
    expect(aggregateValues(rows, num, 'min')).toBe(10);
    expect(aggregateValues(rows, num, 'max')).toBe(30);
    // 空集：sum 是 0，其余无定义
    expect(aggregateValues([], num, 'sum')).toBe(0);
    expect(aggregateValues([], num, 'avg')).toBeNull();
    expect(aggregateValues([], num, 'max')).toBeNull();
  });

  it('P4-1 固定向量：[1,2,3,4,null] → 中位数 2.5、总体标准差 1.118033989、极差 3；空集 / 单值 / 负数 / 重复 / 乱序', () => {
    const v = (ns: (number | null)[]) => ns.map((n, i) => rec(String(i), { n }));
    const near = (got: unknown, want: number) => expect(typeof got === 'number' ? Math.abs(got - want) : Number.NaN).toBeLessThan(1e-8);
    const vec = v([1, 2, 3, 4, null]);
    near(aggregateValues(vec, num, 'median'), 2.5);
    near(aggregateValues(vec, num, 'std_dev'), 1.118033988749895);
    expect(aggregateValues(vec, num, 'range')).toBe(3);
    // 空集（含只有 null 的集合）三项都是 null，不是 0
    for (const fn of ['median', 'std_dev', 'range'] as const) {
      expect(aggregateValues([], num, fn)).toBeNull();
      expect(aggregateValues(v([null, null]), num, fn)).toBeNull();
    }
    // 单值：中位数是自身，标准差与极差都是 0
    expect(aggregateValues(v([7]), num, 'median')).toBe(7);
    expect(aggregateValues(v([7]), num, 'std_dev')).toBe(0);
    expect(aggregateValues(v([7]), num, 'range')).toBe(0);
    // 负数与重复数：[-3,-3,5] 均值 -1/3，平方和 384/9
    const dup = v([5, -3, -3]);
    expect(aggregateValues(dup, num, 'median')).toBe(-3);
    near(aggregateValues(dup, num, 'std_dev'), 3.7712361663282534);
    expect(aggregateValues(dup, num, 'range')).toBe(8);
    // 乱序输入不改变结果
    near(aggregateValues(v([4, 1, 3, 2]), num, 'median'), 2.5);
    near(aggregateValues(v([4, 1, 3, 2]), num, 'std_dev'), 1.118033988749895);
    // 稳定性：大数带小数时两遍算法不能丢成 0（E[x²] − E[x]² 在 1e9 量级已经算不出 2/3）
    near(aggregateValues(v([1e9 + 1, 1e9 + 2, 1e9 + 3]), num, 'std_dev'), 0.816496580927726);
    expect(medianOf([3, 1, 2])).toBe(2);
    expect(medianOf([4, 1, 3, 2])).toBe(2.5);
    const input = [3, 1, 2];
    medianOf(input);
    expect(input).toEqual([3, 1, 2]);
  });

  it('数字公式按结果类型开放 median / std_dev / range，文本公式不开放；关联字段没有数值函数', () => {
    const formula = (resultType: string) => ({ id: 'f', type: 'formula', options: { resultType } } as unknown as Field);
    expect(summaryFnsForField(formula('number'))).toEqual(['count', 'empty', 'distinct', 'sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range']);
    expect(summaryFnsForField(formula('text'))).toEqual(['count', 'empty', 'distinct']);
    expect(summaryFnsForField(field('l', 'link'))).not.toContain('median');
    expect(summaryFnsForField(field('r', 'rollup', { options: { agg: 'values' } }))).not.toContain('median');
  });

  it('distinct 忽略空值，多选与顺序无关', () => {
    const tags = field('m', 'multiSelect');
    const list = [rec('1', { m: ['a', 'b'] }), rec('2', { m: ['b', 'a'] }), rec('3', { m: [] }), rec('4', {})];
    expect(aggregateValues(list, tags, 'distinct')).toBe(1);
    expect(aggregateValues(list, tags, 'count')).toBe(2);
  });

  it('checked / unchecked：null 算未勾选；earliest / latest 返回 ISO 字符串', () => {
    const cb = field('c', 'checkbox');
    const list = [rec('1', { c: true }), rec('2', { c: false }), rec('3', { c: null })];
    expect(aggregateValues(list, cb, 'checked')).toBe(1);
    expect(aggregateValues(list, cb, 'unchecked')).toBe(2);
    const d = field('d', 'date');
    const dates = [rec('1', { d: '2026-12-02' }), rec('2', { d: '2026-11-20' })];
    expect(aggregateValues(dates, d, 'earliest')).toBe('2026-11-20T00:00:00.000Z');
    expect(aggregateValues(dates, d, 'latest')).toBe('2026-12-02T00:00:00.000Z');
    expect(aggregateValues([], d, 'latest')).toBeNull();
  });
});

describe('computeStats', () => {
  const tags = field('m', 'multiSelect', { options: { choices: [{ id: 'x', name: 'X', color: 'blue' }, { id: 'y', name: 'Y', color: 'red' }] } as Field['options'] });
  const amount = field('n', 'number');
  const aggs: StatsAggregate[] = [{ fieldId: 'n', fn: 'sum' }, { fieldId: 'n', fn: 'count' }];

  it('不分组：恰好一个总计组，filter 是恒真的空 AND 组，values 的键是下标', () => {
    const groups = computeStats({ rows: [rec('1', { n: 5 }), rec('2', { n: 7 })], fields: [amount], groupField: null, spec: null, aggregates: aggs, timeZone: TZ });
    expect(groups).toHaveLength(1);
    expect(groups[0]).toMatchObject({ key: null, count: 2, filter: { conj: 'and', children: [] }, values: { 0: 12, 1: 2 } });
  });

  it('多选分组：一条记录在每个含它的组里各计一次；空列只在 alwaysIncludeEmpty 时出现', () => {
    const rows = [rec('1', { m: ['x', 'y'], n: 10 }), rec('2', { m: ['x'], n: 5 })];
    const groups = computeStats({ rows, fields: [amount], groupField: tags, spec: spec('m'), aggregates: aggs, timeZone: TZ });
    expect(groups.map((g) => [g.key, g.count, g.values[0]])).toEqual([['x', 2, 15], ['y', 1, 10]]);
    // 没有空值记录时不带空列；看板（alwaysIncludeEmpty）永远带
    const withEmpty = computeStats({ rows, fields: [amount], groupField: tags, spec: spec('m'), aggregates: aggs, timeZone: TZ, alwaysIncludeEmpty: true });
    expect(withEmpty.map((g) => [g.key, g.count])).toEqual([['x', 2], ['y', 1], [null, 0]]);
    // 确有空值记录（多选为空数组）时，即使不要求也带空列
    const hasEmpty = computeStats({ rows: [...rows, rec('3', { m: [], n: 1 })], fields: [amount], groupField: tags, spec: spec('m'), aggregates: aggs, timeZone: TZ });
    expect(hasEmpty.map((g) => [g.key, g.count])).toEqual([['x', 2], ['y', 1], [null, 1]]);
  });
});
