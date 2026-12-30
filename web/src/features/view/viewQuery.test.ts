import { describe, expect, it } from 'vitest';
import type { FilterGroup } from '@/api/types';
import { andFilter } from './viewQuery';

describe('看板分页使用与首屏相同的筛选树', () => {
  const amount = (value: number) => ({ fieldId: 'amount', op: 'eq' as const, value });
  const column = { fieldId: 'done', op: 'is_checked' as const };
  const either: FilterGroup = { conj: 'or', children: [amount(10), amount(20)] };

  it('AND 在末尾追加列条件，不改动原视图和内层分组', () => {
    const base: FilterGroup = { conj: 'and', children: [either, amount(10)] };
    expect(andFilter(base, column)).toEqual({ conj: 'and', children: [either, amount(10), column] });
    expect(base.children).toEqual([either, amount(10)]);
  });

  it('OR 整组与列条件相交，保留嵌套的 AND', () => {
    const nested: FilterGroup = { conj: 'or', children: [{ conj: 'and', children: [amount(10)] }, amount(20)] };
    expect(andFilter(nested, column)).toEqual({ conj: 'and', children: [nested, column] });
    expect(andFilter(nested, null)).toEqual(nested);
  });

  it('无筛选、空组与无列条件分别匹配服务端的序列化结果', () => {
    const emptyOr: FilterGroup = { conj: 'or', children: [] };
    const single = { conj: 'and', children: [column] };
    expect(andFilter(null, column)).toEqual(single);
    expect(andFilter({ conj: 'and', children: [] }, column)).toEqual(single);
    expect(andFilter(emptyOr, column)).toEqual({ conj: 'and', children: [emptyOr, column] });
    expect(andFilter(undefined, undefined)).toBeNull();
  });
});
