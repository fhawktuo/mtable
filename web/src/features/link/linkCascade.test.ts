import { describe, expect, it } from 'vitest';
import { cascadeChange } from './linkCascade';
import type { FieldOptions } from '@/api/types';

describe('关联级联草稿', () => {
  const link = (id: string, sourceFieldId?: string) => ({
    id, type: 'link', options: (sourceFieldId ? { filter: { sourceFieldId, targetFieldId: 'target' } } : null) as FieldOptions | null,
  });
  it('清空所有下级，保留无关字段', () => {
    const fields = [link('customer'), link('project', 'customer'), link('contract', 'project'), link('other')];
    const values = { customer: ['a'], project: ['p'], contract: ['c'], other: ['x'] };
    expect(cascadeChange(fields, values, 'customer', ['b'])).toEqual({ customer: ['b'], project: null, contract: null, other: ['x'] });
    expect(cascadeChange(fields, values, 'customer', ['a'])).toEqual(values);
  });
  it('遇到循环配置时停止遍历', () => {
    expect(cascadeChange([link('a', 'b'), link('b', 'a')], { a: ['x'], b: ['y'] }, 'a', ['z']))
      .toEqual({ a: ['z'], b: null });
  });
});
