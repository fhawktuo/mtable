import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import type { KanbanStack } from '@/api/types-m2-views';
import { applyStackMove, defaultStackFn, movedValue, presetForStack } from './kanbanModel';

const field = (id: string, type: Field['type'], options: Field['options'] = null): Field => ({
  id, tableId: 't', name: id, type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
// 列只需要 key / value 两项
const stack = (key: string | null, value: string | boolean | null = key) => ({ key, value });

describe('defaultStackFn', () => {
  it('数值求和、复选框计勾选、日期取最晚、其余计数', () => {
    expect(defaultStackFn(field('n', 'number'))).toBe('sum');
    expect(defaultStackFn(field('c', 'checkbox'))).toBe('checked');
    expect(defaultStackFn(field('d', 'date'))).toBe('latest');
    expect(defaultStackFn(field('s', 'singleSelect'))).toBe('count');
    expect(defaultStackFn(field('t', 'singleLineText'))).toBe('count');
    expect(defaultStackFn(field('formula', 'formula', { resultType: 'number' } as Field['options']))).toBe('sum');
    expect(defaultStackFn(field('rollup', 'rollup', { agg: 'count' } as Field['options']))).toBe('sum');
  });
});

describe('movedValue', () => {
  it('单选：改成目标列的选项；拖到空列就清空', () => {
    const status = field('s', 'singleSelect');
    expect(movedValue(status, 'todo', stack('todo'), stack('doing'))).toBe('doing');
    expect(movedValue(status, 'todo', stack('todo'), stack(null, null))).toBeNull();
  });

  it('复选框：按目标列是「已勾选」还是「未勾选」', () => {
    const cb = field('c', 'checkbox');
    // 合同：复选框分组的 key 是 'true' / 'false'，value 是布尔值
    expect(movedValue(cb, false, stack('false', false), stack('true', true))).toBe(true);
    expect(movedValue(cb, true, stack('true', true), stack('false', false))).toBe(false);
    expect(movedValue(cb, null, stack('false', false), stack('true', true))).toBe(true);
    // 复选框没有空列：拖到 key 为 null 的列不改
    expect(movedValue(cb, true, stack('true', true), stack(null, null))).toBe(true);
  });

  it('多选：去掉源列的选项、加上目标列的选项，其余选项不动', () => {
    const tags = field('m', 'multiSelect');
    expect(movedValue(tags, ['a', 'b'], stack('a'), stack('c'))).toEqual(['b', 'c']);
    // 目标列本来就在里面：只去掉源列的
    expect(movedValue(tags, ['a', 'b'], stack('a'), stack('b'))).toEqual(['b']);
    // 从空列拖出：只加不减
    expect(movedValue(tags, [], stack(null, null), stack('a'))).toEqual(['a']);
    // 拖到空列：去掉源列的选项，剩下的保留（可能为空数组）
    expect(movedValue(tags, ['a', 'b'], stack('a'), stack(null, null))).toEqual(['b']);
    expect(movedValue(tags, ['a'], stack('a'), stack(null, null))).toEqual([]);
  });

  it('值没有变化时返回 undefined，表示不用写', () => {
    const status = field('s', 'singleSelect');
    // 记录其实已经在目标列（别人先拖过了）：不用再写
    expect(movedValue(status, 'doing', stack('todo'), stack('doing'))).toBeUndefined();
    expect(movedValue(status, null, stack(null, null), stack(null, null))).toBeUndefined();
    const tags = field('m', 'multiSelect');
    expect(movedValue(tags, ['a'], stack('b'), stack('a'))).toBeUndefined();
    // 当前值不是数组（脏数据）时按空数组处理
    expect(movedValue(tags, 'a', stack('b'), stack('c'))).toEqual(['c']);
  });
});

describe('presetForStack', () => {
  it('列内新建：空列不预填，其余按分组字段的类型给值', () => {
    expect(presetForStack(field('s', 'singleSelect'), stack(null, null))).toEqual({});
    expect(presetForStack(field('s', 'singleSelect'), stack('todo'))).toEqual({ s: 'todo' });
    expect(presetForStack(field('m', 'multiSelect'), stack('x'))).toEqual({ m: ['x'] });
    expect(presetForStack(field('c', 'checkbox'), stack('true', true))).toEqual({ c: true });
    expect(presetForStack(field('c', 'checkbox'), stack('false', false))).toEqual({ c: false });
  });
});

it('目标列的同一记录还在后页时，移动不会增加其数量或提前插入副本', () => {
  const record = { id: 'r' } as RecordItem;
  record.data = { tags: ['a', 'b'] };
  const stacks: KanbanStack[] = ['a', 'b'].map((key) => ({
    key, value: key, label: key, color: null, values: null, filter: null,
    count: key === 'a' ? 1 : 105, records: key === 'a' ? [record] : [], nextCursor: 'cursor',
  }));
  const moved = applyStackMove(stacks, field('tags', 'multiSelect'), record, ['b'], 'UTC');
  expect(moved.map((s) => s.count)).toEqual([0, 105]);
  expect(moved[1]).toEqual(stacks[1]);
});
