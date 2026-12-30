import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import {
  draftFromField, draftOptions, emptyDraft, hasDisplayAgg, numberFormatFromOptions, validateDraft, withDisplayFormat, withNumberFormat,
} from './fieldDraft';

const field = (type: Field['type'], options: Field['options']): Field => ({
  id: 'f', tableId: 't', name: '金额', type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const number = (format: 'number' | 'currency' | 'percent' | 'progress' | 'rating') => withNumberFormat(emptyDraft('number'), format);

describe('数字格式的草稿与载荷（合同 F1）', () => {
  it('默认是普通数字，载荷只有 precision（旧 {"precision":0} 往返字节级不变）', () => {
    expect(draftOptions(emptyDraft('number'))).toEqual({ precision: 2 });
    const legacy = draftFromField(field('number', { precision: 0 }));
    expect(legacy.numberFormat).toEqual({ format: 'number', symbol: '¥', max: null });
    expect(draftOptions(legacy)).toEqual({ precision: 0 });
    expect(Object.keys(draftOptions(legacy)!)).toEqual(['precision']);
  });

  it('切换格式时清掉不相关的键：符号只属于货币，满值只属于进度 / 评分并落到默认值', () => {
    const currency = withNumberFormat({ ...number('currency'), numberFormat: { format: 'currency', symbol: '$', max: 99 } }, 'currency');
    expect(currency.numberFormat).toEqual({ format: 'currency', symbol: '¥', max: null });
    expect(draftOptions(number('currency'))).toEqual({ precision: 2, format: 'currency', symbol: '¥' });
    expect(draftOptions(number('percent'))).toEqual({ precision: 2, format: 'percent' });
    expect(draftOptions(number('progress'))).toEqual({ precision: 2, format: 'progress', max: 1 });
    expect(draftOptions(number('rating'))).toEqual({ precision: 2, format: 'rating', max: 5 });
    // 货币 → 百分比：符号不再随载荷发送
    const switched = withNumberFormat({ ...number('currency'), numberFormat: { format: 'currency', symbol: '$', max: null } }, 'percent');
    expect(draftOptions(switched)).toEqual({ precision: 2, format: 'percent' });
    expect(draftOptions(withNumberFormat(number('rating'), 'number'))).toEqual({ precision: 2 });
  });

  it('已保存的格式化字段回到抽屉再保存，载荷不变', () => {
    const saved = { precision: 2, format: 'currency' as const, symbol: 'US$' };
    const draft = draftFromField(field('number', saved));
    expect(numberFormatFromOptions(saved)).toEqual({ format: 'currency', symbol: 'US$', max: null });
    expect(draftOptions(draft)).toEqual(saved);
    const progress = { precision: 1, format: 'progress' as const, max: 20 };
    expect(draftOptions(draftFromField(field('number', progress)))).toEqual(progress);
  });

  it('符号首尾空白去掉；没填的满值按默认', () => {
    const draft = { ...number('currency'), numberFormat: { format: 'currency' as const, symbol: '  € ', max: null } };
    expect(draftOptions(draft)).toEqual({ precision: 2, format: 'currency', symbol: '€' });
    expect(draftOptions({ ...number('rating'), numberFormat: { format: 'rating', symbol: '¥', max: null } })).toEqual({ precision: 2, format: 'rating', max: 5 });
  });

  it('保存前校验：空的或过长的符号、非法满值都拦下来并定位到对应项', () => {
    const named = (format: 'currency' | 'progress' | 'rating', symbol: string, max: number | null) =>
      ({ ...number(format), name: '金额', numberFormat: { format, symbol, max } });
    expect(validateDraft(named('currency', '  ', null))).toMatchObject({ field: 'symbol' });
    expect(validateDraft(named('currency', '💵💵💵💵💵💵💵💵💵💵💵💵💵', null))).toMatchObject({ field: 'symbol' });
    expect(validateDraft(named('progress', '¥', 0))).toMatchObject({ field: 'max' });
    expect(validateDraft(named('rating', '¥', 11))).toMatchObject({ field: 'max' });
    expect(validateDraft(named('rating', '¥', null))).toBeNull();
    expect(validateDraft(named('currency', '€', null))).toBeNull();
  });
});

describe('公式 / 汇总的显示配置草稿（合同 F1 §3）', () => {
  const formula = (resultType: 'number' | 'text', display = emptyDraft().display) => ({ ...emptyDraft('formula'), name: '使用率', formulaExpression: '{a} / {b}', formulaResultType: resultType, display });

  it('公式结果为数字时才带 display；默认与默认精度都不带键', () => {
    expect(draftOptions(formula('number'))).toEqual({ expression: '{a} / {b}', resultType: 'number' });
    const percent = withDisplayFormat(emptyDraft().display, 'percent');
    expect(draftOptions(formula('number', percent))).toEqual({ expression: '{a} / {b}', resultType: 'number', display: { format: 'percent' } });
    expect(draftOptions(formula('number', { ...percent, precision: 1 }))).toEqual({ expression: '{a} / {b}', resultType: 'number', display: { format: 'percent', precision: 1 } });
    expect(draftOptions(formula('text', percent))).toEqual({ expression: '{a} / {b}', resultType: 'text' });
  });

  it('切换显示格式同样清掉不相关的键，小数位保留', () => {
    const currency = withDisplayFormat({ ...withDisplayFormat(emptyDraft().display, 'currency'), symbol: '$', precision: 3 }, 'rating');
    expect(currency).toEqual({ format: 'rating', symbol: '¥', max: 5, precision: 3 });
    expect(withDisplayFormat(currency, '')).toEqual({ format: '', symbol: '¥', max: null, precision: 3 });
    const progress = withDisplayFormat(emptyDraft().display, 'progress');
    const rollup = { ...emptyDraft('rollup'), name: '合计', rollupLinkFieldId: 'l', rollupTargetFieldId: 'a', rollupAgg: 'sum' as const, display: { ...progress, max: 20 } };
    expect(draftOptions(rollup)).toEqual({ linkFieldId: 'l', targetFieldId: 'a', agg: 'sum', display: { format: 'progress', max: 20 } });
  });

  it('只有 sum / avg / min / max 的汇总带 display；计数类即使草稿里有也不发', () => {
    const percent = withDisplayFormat(emptyDraft().display, 'percent');
    expect(hasDisplayAgg('sum')).toBe(true);
    expect(hasDisplayAgg('max')).toBe(true);
    for (const agg of ['count', 'countFilled', 'countEmpty', 'countUnique', 'values'] as const) expect(hasDisplayAgg(agg)).toBe(false);
    // 日期类目标的 min / max 结果是日期字符串：同样没有数值 display（合同 F1 §3）
    expect(hasDisplayAgg('min', 'date')).toBe(false);
    expect(hasDisplayAgg('max', 'dateTime')).toBe(false);
    expect(hasDisplayAgg('sum', 'date')).toBe(true);
    expect(hasDisplayAgg('min', 'number')).toBe(true);
    expect(hasDisplayAgg('max')).toBe(true); // 目标类型未知时按旧口径只看 agg
    const rollup = { ...emptyDraft('rollup'), name: '合计', rollupLinkFieldId: 'l', rollupTargetFieldId: 'a', rollupAgg: 'count' as const, display: percent };
    expect(draftOptions(rollup)).toEqual({ linkFieldId: 'l', targetFieldId: 'a', agg: 'count' });
    expect(validateDraft(rollup)).toBeNull();
    const cond = { ...emptyDraft('conditionalRollup'), name: '合计', condTargetTableId: 'b', condTargetFieldId: 'a', condAgg: 'avg' as const, display: percent };
    expect(draftOptions(cond)).toEqual({ tableId: 'b', targetFieldId: 'a', agg: 'avg', filter: null, display: { format: 'percent' } });
  });

  it('显示配置的问题定位到 display', () => {
    const bad = withDisplayFormat(emptyDraft().display, 'currency');
    expect(validateDraft({ ...formula('number', { ...bad, symbol: '' }), name: '使用率' })).toMatchObject({ field: 'display' });
    expect(validateDraft({ ...formula('number', { ...withDisplayFormat(emptyDraft().display, 'rating'), max: 0 }), name: '使用率' })).toMatchObject({ field: 'display' });
    expect(validateDraft({ ...formula('number', { ...withDisplayFormat(emptyDraft().display, 'percent'), precision: 9 }), name: '使用率' })).toMatchObject({ field: 'display' });
    expect(validateDraft({ ...formula('number', { ...withDisplayFormat(emptyDraft().display, 'currency'), symbol: '¥' }), name: '使用率' })).toBeNull();
  });
});
