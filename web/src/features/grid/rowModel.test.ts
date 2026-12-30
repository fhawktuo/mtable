import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import type { StatsGroup } from '@/api/types-m2-views';
import type { GridColumn } from './columnModel';
import { aggregatesOf, buildRows, groupLabel, secondaryFields, summaryEntries, type DisplayRow, type GroupHeader } from './rowModel';

const field = (id: string, over: Partial<Field> = {}): Field => ({ id, name: id, type: 'singleLineText', isPrimary: false, isRequired: false, position: 0, description: null, options: null, ...over } as unknown as Field);
const rec = (id: string): RecordItem => ({ id, version: 1, data: {}, createdAt: '2026-12-01T00:00:00Z', updatedAt: '2026-12-01T00:00:00Z', createdBy: null } as unknown as RecordItem);
const stat = (key: string | null, label: string | null, count: number, values: Record<string, number | string | null> = {}): StatsGroup => ({ key, value: key, label, color: null, count, filter: { fieldId: 'f', op: 'is_empty' } as StatsGroup['filter'], values });
const groupOf = (row: DisplayRow | undefined): GroupHeader | null => (row && row.kind === 'group' ? row.group : null);
const ordinals = (rows: DisplayRow[]) => rows.flatMap((r) => (r.kind === 'record' ? [r.ordinal] : []));

describe('buildRows', () => {
  it('不分组时只有记录行，序号从 1 连续递增', () => {
    const rows = buildRows([rec('a'), rec('b')], undefined, []);
    expect(rows.map((r) => r.kind)).toEqual(['record', 'record']);
    expect(ordinals(rows)).toEqual([1, 2]);
    expect(rows[0]?.rowKey).toBe('a');
  });

  it('组键变化处插入组标题，计数与汇总取 stats 的结果', () => {
    const stats = [stat('s1', '待办', 2, { 0: 120 }), stat(null, null, 1)];
    const rows = buildRows([rec('a'), rec('b'), rec('c')], ['s1', 's1', null], stats);
    expect(rows.map((r) => r.kind)).toEqual(['group', 'record', 'record', 'group', 'record']);
    expect(groupOf(rows[0])).toMatchObject({ key: 's1', label: '待办', count: 2, values: { 0: 120 } });
    const empty = groupOf(rows[3]);
    expect(empty?.key).toBeNull();
    expect(empty?.label).toBeNull();
    expect(groupLabel(empty ?? { key: null, label: null, color: null, count: 0, values: {} })).toBe('（空值）');
    expect(ordinals(rows)).toEqual([1, 2, 3]);
  });

  it('stats 还没回来时也插组标题（计数为 null，label 退化为组键）', () => {
    const rows = buildRows([rec('a')], ['x'], []);
    expect(rows).toHaveLength(2);
    expect(groupOf(rows[0])).toMatchObject({ key: 'x', label: 'x', count: null });
  });

  it('多选分组：同一条记录在两个组各出现一次，rowKey 不同、序号各算一次', () => {
    const rows = buildRows([rec('a'), rec('a')], ['g1', 'g2'], []);
    const records = rows.flatMap((r) => (r.kind === 'record' ? [r] : []));
    expect(records.map((r) => r.rowKey)).toEqual(['a|g1', 'a|g2']);
    expect(records.map((r) => r.ordinal)).toEqual([1, 2]);
  });

  it('分页边界：上一页末尾与下一页开头的组键相同，不会多插标题', () => {
    const page1 = buildRows([rec('a'), rec('b')], ['g', 'g'], []);
    const all = buildRows([rec('a'), rec('b'), rec('c')], ['g', 'g', 'g'], []);
    expect(page1.filter((r) => r.kind === 'group')).toHaveLength(1);
    expect(all.filter((r) => r.kind === 'group')).toHaveLength(1);
  });
});

describe('secondaryFields', () => {
  const columns: GridColumn[] = [
    { field: field('title', { isPrimary: true }), width: 200 },
    { field: field('status', { type: 'singleSelect' }), width: 160 },
    { field: field('owner'), width: 160 },
    { field: field('note', { type: 'longText' }), width: 160 },
  ];
  it('36 不带次要字段，56 一行，88 两行', () => {
    expect(secondaryFields(columns, 36)).toEqual([]);
    expect(secondaryFields(columns, 56).map((c) => c.field.id)).toEqual(['status']);
    expect(secondaryFields(columns, 88).map((c) => c.field.id)).toEqual(['status', 'owner']);
  });
  it('主字段不在第一列时也不会被当成次要字段', () => {
    const reordered = [columns[1]!, columns[0]!, columns[2]!, columns[3]!];
    expect(secondaryFields(reordered, 88).map((c) => c.field.id)).toEqual(['status', 'owner']);
  });
});

describe('summaries', () => {
  it('aggregatesOf 保持键顺序，summaryEntries 的下标与 values 的键对齐', () => {
    const aggs = aggregatesOf({ amount: 'sum', date: 'latest', ghost: 'count' });
    expect(aggs).toEqual([{ fieldId: 'amount', fn: 'sum' }, { fieldId: 'date', fn: 'latest' }, { fieldId: 'ghost', fn: 'count' }]);
    const entries = summaryEntries(aggs, [field('date', { type: 'date' }), field('amount', { type: 'number' })]);
    expect(entries.map((e) => [e.field.id, e.fn, e.index])).toEqual([['amount', 'sum', 0], ['date', 'latest', 1]]);
  });
  it('没有配置时得到空数组', () => {
    expect(aggregatesOf({})).toEqual([]);
    expect(summaryEntries([], [field('a')])).toEqual([]);
  });
});
