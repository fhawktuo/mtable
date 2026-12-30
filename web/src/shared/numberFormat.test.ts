import { describe, expect, it } from 'vitest';
import type { DisplayOptions, Field, Table } from '../api/types.js';
import { machineText } from './format.js';
import {
  editHintOf, formatByDisplay, formatNumberValue, groupValueText, maxIssue, numberDisplayOf, progressRatioOf, ratingFilledOf, rollupSourceField, symbolIssue, trimZeros,
} from './numberFormat.js';

const field = (id: string, type: Field['type'], options: Field['options'] = null, tableId = 't'): Field => ({
  id, tableId, name: id, type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const table = (id: string, fields: Field[]): Table => ({
  id, baseId: 'b', name: id, description: null, primaryFieldId: fields[0]!.id, position: 0, fields, views: [], createdAt: '', updatedAt: '',
} as Table);

const percent = (id: string, precision = 2) => field(id, 'number', { precision, format: 'percent' });
const currency = (id: string, symbol = '¥', precision = 2) => field(id, 'number', { precision, format: 'currency', symbol });
const progress = (id: string, max = 1, precision = 2) => field(id, 'number', { precision, format: 'progress', max });
const rating = (id: string, max = 5, precision = 2) => field(id, 'number', { precision, format: 'rating', max });

/** 流水（金额 ¥，精度 0）→ 关联 → 预算表上的汇总列 */
const flowAmount = currency('amount', '¥', 0);
const flowLink = field('toBudget', 'link', { tableId: 'budget', multiple: false, bidirectional: false, filter: null }, 'flow');
const flow = table('flow', [flowAmount, flowLink]);
const back = field('back', 'link', { tableId: 'flow', multiple: true, bidirectional: true, reverseFieldId: 'toBudget', filter: null }, 'budget');
const rollup = (id: string, agg: 'sum' | 'avg' | 'min' | 'max' | 'count', display?: DisplayOptions) =>
  field(id, 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg, filter: null, ...(display ? { display } : {}) }, 'budget');
const budget = table('budget', [back, rollup('total', 'sum')]);
const schema = [flow, budget];

describe('F1-2 数字显示格式：解析与文本', () => {
  it('百分比按 precision 显示 value×100', () => {
    expect(formatNumberValue(percent('p', 1), 0.125)).toBe('12.5%');
    expect(formatNumberValue(percent('p'), 0.25)).toBe('25.00%');
    expect(formatNumberValue(percent('p', 0), 1.2)).toBe('120%');
    expect(formatNumberValue(percent('p', 1), 0.29)).toBe('29.0%');
  });

  it('进度按 value/max 写成百分数并去掉末尾的 0；超界只截断图形', () => {
    const f = progress('g');
    const display = numberDisplayOf(f)!;
    expect(formatNumberValue(f, 1.2)).toBe('120%');
    expect(progressRatioOf(display, 1.2)).toBe(1);
    expect(progressRatioOf(display, 0.5)).toBe(0.5);
    expect(progressRatioOf(display, -1)).toBe(0);
    expect(formatNumberValue(progress('g', 1, 3), 0.755)).toBe('75.5%');
    expect(formatNumberValue(f, 1 / 3)).toBe('33.33%');
    expect(formatNumberValue(progress('g', 20), 15)).toBe('75%');
  });

  it('评分显示 值/满分，星数四舍五入并截到满分', () => {
    const f = rating('r');
    expect(formatNumberValue(f, 3)).toBe('3/5');
    expect(formatNumberValue(rating('r', 5, 1), 3.5)).toBe('3.5/5');
    expect(formatNumberValue(f, 7)).toBe('7/5');
    expect(ratingFilledOf(numberDisplayOf(f)!, 3.5)).toBe(4);
    expect(ratingFilledOf(numberDisplayOf(f)!, 7)).toBe(5);
    expect(ratingFilledOf(numberDisplayOf(f)!, -1)).toBe(0);
  });

  it('null / 空值一律是空文本', () => {
    for (const f of [percent('p'), currency('c'), progress('g'), rating('r'), field('n', 'number', { precision: 2 })]) {
      expect(formatNumberValue(f, null)).toBe('');
      expect(formatNumberValue(f, undefined)).toBe('');
      expect(machineText(f, null, 'Asia/Shanghai')).toBe('');
    }
  });

  it('货币：¥20.00、零 ¥0.00、负数 -¥1.50，符号可换', () => {
    expect(formatNumberValue(currency('c'), 20)).toBe('¥20.00');
    expect(formatNumberValue(currency('c'), 12.5)).toBe('¥12.50');
    expect(formatNumberValue(currency('c'), 0)).toBe('¥0.00');
    expect(formatNumberValue(currency('c'), -1.5)).toBe('-¥1.50');
    expect(formatNumberValue(currency('c', '$'), 12.5)).toBe('$12.50');
    expect(formatNumberValue(currency('c', 'HK$'), -20)).toBe('-HK$20.00');
  });

  it('旧 {"precision":0} 仍是普通数字、固定小数位；不认识的 format 也按普通数字', () => {
    const legacy = field('n', 'number', { precision: 0 });
    expect(numberDisplayOf(legacy)).toMatchObject({ format: 'number', precision: 0 });
    expect(formatNumberValue(legacy, 12)).toBe('12');
    expect(formatNumberValue(field('n', 'number', { precision: 2 }), 12.5)).toBe('12.50');
    expect(formatNumberValue(field('n', 'number', null), 1)).toBe('1.00');
    expect(formatNumberValue(field('n', 'number', { precision: 2, format: 'bogus' as never }), 1.5)).toBe('1.50');
  });

  it('公式列只认 options.display：没有就是普通数字，不做任何推测', () => {
    const plain = field('f', 'formula', { expression: '{a} + {b}', resultType: 'number' });
    expect(formatNumberValue(plain, 42)).toBe('42.00');
    expect(formatNumberValue(field('f', 'formula', { expression: 'x', resultType: 'number', display: { format: 'percent', precision: 1 } }), 0.125)).toBe('12.5%');
    expect(formatNumberValue(field('f', 'formula', { expression: 'x', resultType: 'number', display: { format: 'currency' } }), 20)).toBe('¥20.00');
    expect(numberDisplayOf(field('f', 'formula', { expression: 'x', resultType: 'text' }))).toBeNull();
    expect(numberDisplayOf(field('s', 'singleLineText'))).toBeNull();
    // 自动编号保持整数串，不走数字格式
    expect(numberDisplayOf(field('a', 'autoNumber'))).toBeNull();
  });

  it('汇总列继承可见来源的格式与精度；来源不可见降级为普通数字；显式 display 优先', () => {
    expect(formatNumberValue(rollup('total', 'sum'), 28, schema)).toBe('¥28');
    expect(formatNumberValue(rollup('total', 'avg'), 14.5, schema)).toBe('¥15');
    expect(formatNumberValue(rollup('total', 'sum'), 28)).toBe('28.00');
    expect(formatNumberValue(rollup('total', 'sum'), 28, [budget])).toBe('28.00');
    expect(rollupSourceField(rollup('total', 'sum'), schema)).toBe(flowAmount);
    expect(rollupSourceField(rollup('total', 'sum'), [budget])).toBeUndefined();
    expect(formatNumberValue(rollup('total', 'sum', { format: 'percent', precision: 1 }), 0.125, schema)).toBe('12.5%');
  });

  it('计数类汇总是整数，不继承来源格式', () => {
    expect(formatNumberValue(rollup('total', 'count'), 3, schema)).toBe('3');
    expect(numberDisplayOf(rollup('total', 'count'), schema)).toMatchObject({ format: 'number', precision: 0 });
  });

  it('条件汇总同理；来源是公式列时取它的 display', () => {
    const ratio = field('ratio', 'formula', { expression: 'a / b', resultType: 'number', display: { format: 'percent', precision: 0 } }, 'src');
    const src = table('src', [ratio, field('name', 'singleLineText')]);
    const total = field('total', 'conditionalRollup', { tableId: 'src', targetFieldId: 'ratio', agg: 'avg', filter: null });
    expect(formatNumberValue(total, 0.25, [src])).toBe('25%');
    expect(formatNumberValue(total, 0.25)).toBe('0.25');
    expect(formatNumberValue(field('t', 'conditionalRollup', { tableId: 'src', targetFieldId: 'ratio', agg: 'sum', filter: null, display: { format: 'rating' } }), 3, [src])).toBe('3/5');
  });

  it('分组标题：配了格式的列按格式写，普通数字保持原样', () => {
    expect(groupValueText(currency('c'), 12.5)).toBe('¥12.50');
    expect(groupValueText(percent('p'), 0.5, [])).toBe('50.00%');
    expect(groupValueText(field('n', 'number', { precision: 2 }), 12.5)).toBe('12.5');
    expect(groupValueText(rollup('total', 'sum'), 28, schema)).toBe('¥28');
    expect(groupValueText(undefined, '甲')).toBe('甲');
  });

  it('带千分位的写法只换数字部分，单位与符号不变', () => {
    const display = numberDisplayOf(currency('c'))!;
    expect(formatByDisplay(display, 1234.5, (n, p) => n.toLocaleString('zh-CN', { minimumFractionDigits: p, maximumFractionDigits: p }))).toBe('¥1,234.50');
  });
});

describe('机器口径与编辑提示', () => {
  it('复制 / 导出用的 machineText 不带单位，仍是原值', () => {
    expect(machineText(currency('c'), 12.5, 'Asia/Shanghai')).toBe('12.50');
    expect(machineText(percent('p', 3), 0.125, 'Asia/Shanghai')).toBe('0.125');
    expect(machineText(rating('r'), 3, 'Asia/Shanghai')).toBe('3.00');
    expect(machineText(rollup('total', 'sum'), 28, 'Asia/Shanghai')).toBe('28');
    expect(machineText(field('f', 'formula', { expression: 'x', resultType: 'number', display: { format: 'percent' } }), 0.5, 'Asia/Shanghai')).toBe('0.50');
  });

  it('机器口径只补零不舍入，与后端导出同一约定', () => {
    // 0.125 precision=1 导出原值，不按显示精度舍入；300 precision=2 补零到 300.00
    expect(machineText(field('n', 'number', { precision: 1 }), 0.125, 'Asia/Shanghai')).toBe('0.125');
    expect(machineText(field('n', 'number', { precision: 2 }), 300, 'Asia/Shanghai')).toBe('300.00');
    expect(machineText(field('n', 'number', { precision: 0 }), 0.5, 'Asia/Shanghai')).toBe('0.5');
    // 极大 / 极小值展开成普通十进制，不出科学计数法
    expect(machineText(field('n', 'number', { precision: 0 }), 1e21, 'Asia/Shanghai')).toBe('1000000000000000000000');
    expect(machineText(field('n', 'number', { precision: 0 }), 1.25e-7, 'Asia/Shanghai')).toBe('0.000000125');
  });

  it('编辑提示按格式给单位，编辑器本身不缩放', () => {
    expect(editHintOf(numberDisplayOf(percent('p'))!)).toBe('按比例输入，0.25 显示为 25.00%');
    expect(editHintOf(numberDisplayOf(percent('p', 0))!)).toBe('按比例输入，0.25 显示为 25%');
    expect(editHintOf(numberDisplayOf(progress('g'))!)).toBe('满值 1，按比例输入：0.5 显示为 50%');
    expect(editHintOf(numberDisplayOf(progress('g', 20))!)).toBe('满值 20，按比例输入：10 显示为 50%');
    expect(editHintOf(numberDisplayOf(rating('r'))!)).toBe('满分 5');
    expect(editHintOf(numberDisplayOf(currency('c'))!)).toBeNull();
    expect(editHintOf(numberDisplayOf(field('n', 'number', { precision: 2 }))!)).toBeNull();
  });

  it('符号与满值的校验', () => {
    expect(symbolIssue('¥')).toBeNull();
    expect(symbolIssue('€')).toBeNull();
    expect(symbolIssue('💵💵💵💵💵💵💵💵💵💵💵💵')).toBeNull();
    expect(symbolIssue('💵💵💵💵💵💵💵💵💵💵💵💵💵')).toBe('货币符号最多 12 个字');
    expect(symbolIssue('')).toBe('货币符号不能为空');
    expect(symbolIssue('   ')).toBe('货币符号不能为空');
    expect(symbolIssue('a\nb')).toBe('货币符号不能包含控制字符');
    expect(symbolIssue(42)).toBe('货币符号不能为空');
    expect(maxIssue('progress', 0.5)).toBeNull();
    expect(maxIssue('progress', 0)).toBe('进度满值必须是大于 0 的数字');
    expect(maxIssue('progress', Number.POSITIVE_INFINITY)).toBe('进度满值必须是大于 0 的数字');
    expect(maxIssue('rating', 10)).toBeNull();
    expect(maxIssue('rating', 11)).toBe('评分满分必须是 1–10 的整数');
    expect(maxIssue('rating', 2.5)).toBe('评分满分必须是 1–10 的整数');
    expect(maxIssue('currency', -3)).toBeNull();
    expect(trimZeros('120.00')).toBe('120');
    expect(trimZeros('75.50')).toBe('75.5');
    expect(trimZeros('33.33')).toBe('33.33');
    expect(trimZeros('-0.00')).toBe('0');
  });
});
