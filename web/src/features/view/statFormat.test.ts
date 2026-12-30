import { describe, expect, it } from 'vitest';
import type { Field, Table } from '@/api/types';
import { aggregateValues, computeStats } from '@/shared/groupStats';
import { SUMMARY_FNS } from '@/shared/groupStats';
import type { RecordItem } from '@/api/types';
import { SUMMARY_FN_LABELS, formatStatNumber, formatStatValue, summaryFnHint } from './statFormat';

const field = (id: string, type: Field['type'], options: Field['options'] = null, tableId = 't'): Field => ({
  id, tableId, name: id, type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const currency = field('c', 'number', { precision: 2, format: 'currency', symbol: '¥' });
const TZ = 'Asia/Shanghai';

describe('列底 / 分组统计的数值口径（合同 F1）', () => {
  it('sum / avg / min / max 继承列的显示单位；平均值至少保留 2 位', () => {
    expect(formatStatValue(20, 'sum', currency, TZ)).toBe('¥20.00');
    expect(formatStatValue(10, 'avg', currency, TZ)).toBe('¥10.00');
    expect(formatStatValue(7.5, 'min', currency, TZ)).toBe('¥7.50');
    expect(formatStatValue(12.5, 'max', currency, TZ)).toBe('¥12.50');
    const coarse = field('c', 'number', { precision: 0, format: 'currency', symbol: '$' });
    expect(formatStatValue(20, 'sum', coarse, TZ)).toBe('$20');
    expect(formatStatValue(10.5, 'avg', coarse, TZ)).toBe('$10.50');
    expect(formatStatValue(0.375, 'sum', field('p', 'number', { precision: 1, format: 'percent' }), TZ)).toBe('37.5%');
  });

  it('进度 / 评分列的汇总用文字', () => {
    const progress = field('g', 'number', { precision: 2, format: 'progress', max: 1 });
    expect(formatStatValue(1.2, 'sum', progress, TZ)).toBe('120%');
    expect(formatStatValue(0.6, 'avg', progress, TZ)).toBe('60%');
    const rating = field('r', 'number', { precision: 2, format: 'rating', max: 5 });
    expect(formatStatValue(7, 'sum', rating, TZ)).toBe('7/5');
    expect(formatStatValue(3.5, 'avg', rating, TZ)).toBe('3.5/5');
  });

  it('count / empty / distinct / checked / unchecked 保持整数，不带单位', () => {
    for (const fn of ['count', 'empty', 'distinct', 'checked', 'unchecked'] as const) {
      expect(formatStatValue(2, fn, currency, TZ)).toBe('2');
    }
    expect(formatStatValue(null, 'sum', currency, TZ)).toBe('');
    expect(formatStatValue(undefined, 'count', currency, TZ)).toBe('');
  });

  it('普通数字保持原口径：按精度，平均值至少 2 位', () => {
    const plain = field('n', 'number', { precision: 0 });
    expect(formatStatValue(20, 'sum', plain, TZ)).toBe('20');
    expect(formatStatValue(10.5, 'avg', plain, TZ)).toBe('10.50');
    expect(formatStatValue(undefined, 'sum', undefined, TZ)).toBe('');
    expect(formatStatNumber(3, 'sum', undefined)).toBe('3.00');
    expect(formatStatValue('2026-11-05T10:20:00Z', 'earliest', field('d', 'dateTime'), TZ)).toBe('2026-11-05');
  });

  it('汇总列继承可见来源的格式；来源不可见按普通数字；计数类汇总列是整数', () => {
    const amount = field('amount', 'number', { precision: 2, format: 'currency', symbol: '¥' }, 'flow');
    const link = field('back', 'link', { tableId: 'flow', multiple: true, bidirectional: false, filter: null }, 't');
    const total = field('total', 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg: 'sum', filter: null });
    const count = field('count', 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg: 'count', filter: null });
    const schema = [
      { id: 'flow', fields: [amount] },
      { id: 't', fields: [link, total, count] },
    ] as unknown as Table[];
    expect(formatStatValue(28, 'sum', total, TZ, schema)).toBe('¥28.00');
    expect(formatStatValue(28, 'sum', total, TZ)).toBe('28.00');
    expect(formatStatValue(3, 'sum', count, TZ, schema)).toBe('3');
  });

  it('统计的原值不变：百分比列求和仍是比例相加，显示时才乘 100', () => {
    const percent = field('p', 'number', { precision: 2, format: 'percent' });
    const rec = (id: string, data: Record<string, unknown>): RecordItem => ({
      id, tableId: 't', version: 1, data, createdAt: '', updatedAt: '', createdBy: 'u', updatedBy: 'u',
    } as unknown as RecordItem);
    const rows = [rec('1', { p: 0.25 }), rec('2', { p: 0.5 }), rec('3', { p: null })];
    expect(aggregateValues(rows, percent, 'sum')).toBe(0.75);
    expect(aggregateValues(rows, percent, 'count')).toBe(2);
    const groups = computeStats({ rows, fields: [percent], groupField: null, spec: null, aggregates: [{ fieldId: 'p', fn: 'sum' }], timeZone: TZ });
    expect(groups[0]?.values['0']).toBe(0.75);
    expect(formatStatValue(groups[0]?.values['0'], 'sum', percent, TZ)).toBe('75.00%');
  });

  it('P4：中位数 / 标准差在整数列上至少 2 位，极差跟列精度；继承列单位；标准差有总体口径提示；每个函数都有中文名', () => {
    const plain = field('n', 'number', { precision: 0 });
    expect(formatStatValue(2.5, 'median', plain, TZ)).toBe('2.50');
    expect(formatStatValue(1.118033988749895, 'std_dev', plain, TZ)).toBe('1.12');
    expect(formatStatValue(3, 'range', plain, TZ)).toBe('3');
    expect(formatStatValue(2.5, 'median', currency, TZ)).toBe('¥2.50');
    expect(formatStatValue(1.5, 'std_dev', currency, TZ)).toBe('¥1.50');
    expect(formatStatValue(3, 'range', currency, TZ)).toBe('¥3.00');
    expect(formatStatValue(null, 'median', plain, TZ)).toBe('');
    expect(summaryFnHint('std_dev')).toMatch(/总体/);
    expect(summaryFnHint('median')).toBeNull();
    expect(summaryFnHint('range')).toBeNull();
    expect(summaryFnHint(null)).toBeNull();
    for (const fn of SUMMARY_FNS) expect(SUMMARY_FN_LABELS[fn], fn).toBeTruthy();
  });
});
