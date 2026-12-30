import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import { cellValueOf, fieldValueType, isReadOnlyType } from '@/shared/fieldMeta';
import { operatorsForField } from '@/shared/fieldOperators';
import { summaryFnsForField } from '@/shared/groupStats';
import { saveFormula, showFormula } from './formulaModel';

const id = '00000000-0000-0000-0000-000000000001';
const price = { id, name: '单价', type: 'number' } as Field;

describe('公式字段', () => {
  it('将可读名称与稳定的字段引用互换', () => {
    expect(showFormula(`{${id}} * 2`, [price])).toBe('[单价] * 2');
    expect(saveFormula('[单价] * 2', [price])).toEqual({ expression: `{${id}} * 2`, error: undefined });
    expect(saveFormula('[未知] + 1', [price]).error).toBeTruthy();
  });
  it('按结果类型筛选、汇总，读取 derived', () => {
    const f = { id: 'f', type: 'formula', options: { resultType: 'number' } } as Field;
    const r = { data: {}, derived: { f: 15 } } as unknown as RecordItem;
    expect(isReadOnlyType('formula')).toBe(true);
    expect(fieldValueType(f)).toBe('number');
    expect(cellValueOf(r, f)).toBe(15);
    expect(operatorsForField(f)).toContain('gt');
    expect(summaryFnsForField(f)).toContain('sum');
  });
});
