import { describe, expect, it } from 'vitest';
import { cleanVars, initialVars, missingRequired } from './RunVariables';

const variables = [
  { key: 'category', required: true },
  { key: 'tag', default: '默认标签' },
  { key: 'note' },
];

describe('运行时变量表单', () => {
  it('有默认值的先填上，必填没填的报出来', () => {
    expect(initialVars(variables)).toEqual({ tag: '默认标签' });
    expect(missingRequired(variables, { tag: '默认标签' })).toEqual(['category']);
    expect(missingRequired(variables, { category: '  ', tag: 'x' })).toEqual(['category']);
    expect(missingRequired(variables, { category: '交通' })).toEqual([]);
  });
  it('提交前去掉空白值', () => {
    expect(cleanVars({ category: ' 交通 ', tag: '', note: '  ' })).toEqual({ category: '交通' });
  });
});
