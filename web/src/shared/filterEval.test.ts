import { expect, it } from 'vitest';
import type { Field, FilterGroup, RecordItem } from '../api/types';
import { matchesFilter, validateFilter } from './filterEval';

it('多选至少缺一项和均不含的真值表', () => {
  const fields = [{ type: 'multiSelect', id: 'tags' } as Field];
  const evaluate = (op: 'not_contains_all' | 'not_contains') => {
    const rule = { fieldId: 'tags', op, value: ['A', 'B', 'B'] };
    const filter: FilterGroup = { conj: 'or', children: [rule] };
    expect(validateFilter(filter, fields)).toBeNull();
    expect(validateFilter({ ...filter, children: [{ ...rule, value: [] }] }, fields)).toBe('VALIDATION_FAILED');
    return [[], ['A'], ['B'], ['A', 'B'], ['C']].map(tags =>
      matchesFilter({ id: 'r', tableId: 't', version: 1, createdAt: '', updatedAt: '', createdBy: 'u', updatedBy: 'u', data: { tags } } satisfies RecordItem, filter, { fields, timeZone: 'UTC', nowMs: 0 }));
  };
  expect(evaluate('not_contains_all')).toEqual([true, true, true, false, true]);
  expect(evaluate('not_contains')).toEqual([true, false, false, false, true]);
});
