import { describe, expect, it } from 'vitest';
import type { Field, Table } from '@/api/types';
import type { ChartPoint } from '@/api/types-m2-dash';
import { aggregateNumberFormat, axisTickFormatter, formatAggregate, formatAggregateNumber } from '@/shared/dashStats';
import { groupValueText, numberDisplayOf } from '@/shared/numberFormat';
import { barOption, lineOption, multiSeriesOption } from './chartOptions';
import { relabelGroupField } from './chartGroupLabels';
import { readChartTheme, type ChartTheme } from './chartTheme';

/** 仪表盘的数值口径（合同 F1）：标签 / tooltip / 刻度按显示格式，图表的数据点保持原值 */
const theme: ChartTheme = { ...readChartTheme(), primary: 'var(--p)', text: 'var(--t)', textMuted: 'var(--t3)', border: 'var(--b)', panel: 'var(--panel)', palette: ['c0', 'c1', 'c2'], paletteOf: (c) => (c ? 'pal-' + c : 'none') };
const field = (options: Field['options']): Field => ({
  id: 'f', tableId: 't', name: '金额', type: 'number', options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const currency = field({ precision: 2, format: 'currency', symbol: '¥' });
const percent = field({ precision: 0, format: 'percent' });
const TZ = 'Asia/Shanghai';
const point = (key: string, label: string, agg: number | null): ChartPoint => ({ key, label, color: null, filter: { fieldId: 'f', op: 'is_empty' }, count: 2, agg });
type Option = { series: { data: { value: number }[] }[]; tooltip?: { formatter: (p: unknown) => string }; yAxis: { axisLabel: { formatter: (v: number) => string } } };
const valuesOf = (option: Option) => option.series[0]!.data.map((d) => d.value);
const tickOf = (option: Option) => option.yAxis.axisLabel.formatter;

describe('仪表盘汇总值的显示格式', () => {
  it('条件汇总继承可见来源，公开数字投影不含目标字段或筛选定义', () => {
    const source = { ...currency, tableId: 'hidden', id: 'amount' };
    const schema: Table[] = [{
      id: source.tableId, baseId: 'base', name: '来源', primaryFieldId: source.id, description: null,
      fields: [source], views: [], position: 0, createdAt: '', updatedAt: '',
    }];
    const total: Field = {
      ...currency, type: 'conditionalRollup',
      options: { tableId: source.tableId, targetFieldId: source.id, agg: 'sum', filter: { conj: 'and', children: [] } },
    };
    const display = aggregateNumberFormat(total, 'sum', schema);
    expect(display).toEqual({ format: 'currency', symbol: '¥', precision: 2 });
    expect(formatAggregateNumber(1234.5, display)).toBe(formatAggregate(1234.5, total, 'sum', TZ, schema));
    expect(aggregateNumberFormat(total, 'sum', [])).toEqual({ format: 'number' });
    expect(aggregateNumberFormat(total, 'count', schema)).toEqual({ format: 'number', precision: 0 });
  });

  it('指标卡 / 透视表的汇总值继承列的货币、百分比单位，并保留千分位；计数类不带单位', () => {
    expect(formatAggregate(20, currency, 'sum', TZ)).toBe('¥20.00');
    expect(formatAggregate(10, currency, 'avg', TZ)).toBe('¥10.00');
    expect(formatAggregate(1234.5, currency, 'max', TZ)).toBe('¥1,234.50');
    expect(formatAggregate(2, currency, 'count', TZ)).toBe('2');
    expect(formatAggregate(0.25, percent, 'sum', TZ)).toBe('25%');
    expect(formatAggregate(null, currency, 'sum', TZ)).toBe('-');
    // 没配格式的数字保持原口径
    expect(formatAggregate(1234.5, field({ precision: 2 }), 'sum', TZ)).toBe('1,234.50');
    expect(formatAggregate(5, field({ precision: 2 }), 'count', TZ)).toBe('5');
  });

  it('数值轴的刻度按显示格式换算文字', () => {
    const percentTick = axisTickFormatter(0.5, numberDisplayOf(percent));
    expect(percentTick(0.25)).toBe('25%');
    expect(percentTick(0)).toBe('0');
    const currencyTick = axisTickFormatter(20000, numberDisplayOf(currency));
    // 刻度沿用原规则：整数不带小数，非整数最多 2 位
    expect(currencyTick(5000)).toBe('¥5,000');
    expect(currencyTick(2500.5)).toBe('¥2,500.50');
    expect(currencyTick(0)).toBe('¥0');
    expect(axisTickFormatter(600000, numberDisplayOf(currency))(50000)).toBe('¥5万');
    // 没配格式的刻度不变
    expect(axisTickFormatter(999)(1234.5)).toBe('1,234.50');
  });

  it('柱图 / 折线图：tooltip 与刻度带单位，数据点仍是原值', () => {
    const display = numberDisplayOf(currency);
    const formatValue = (v: number | string | null) => formatAggregate(v, currency, 'sum', TZ);
    const points = [point('a', '甲', 20), point('b', '乙', 7.5)];
    const bar = barOption(points, { theme, formatValue, display, horizontal: false }) as unknown as Option;
    expect(valuesOf(bar)).toEqual([20, 7.5]);
    expect(bar.tooltip!.formatter({ dataIndex: 0 })).toContain('¥20.00');
    expect(tickOf(bar)(10)).toBe('¥10');
    const line = lineOption(points, { theme, formatValue, display, area: false, additive: true }) as unknown as Option;
    expect(valuesOf(line)).toEqual([20, 7.5]);
    expect(tickOf(line)(7.5)).toBe('¥7.50');
    const multi = multiSeriesOption([{ name: '甲', points, formatValue }], { theme, type: 'bar', additive: true, formatValue, display });
    expect(valuesOf(multi.option as unknown as Option)).toEqual([20, 7.5]);
  });
});

describe('分组标签与多系列轴的显示格式', () => {
  // 百分比分组列（precision=1）：组名要写 12.5%，数据 key 与下钻 filter 仍是原值 0.125
  const percent1 = field({ precision: 1, format: 'percent' });

  it('百比分分组的组名按显示格式写：0.125 → 12.5%', () => {
    expect(relabelGroupField(percent1)).toBe(true);
    expect(groupValueText(percent1, 0.125)).toBe('12.5%');
    expect(groupValueText(percent1, '0.125')).toBe('12.5%');
  });
  it('普通数字 / 未知字段不重写组名，保持原样文本', () => {
    expect(relabelGroupField(field({ precision: 2 }))).toBe(false);
    expect(groupValueText(field({ precision: 2 }), '0.125')).toBe('0.125');
    expect(relabelGroupField(undefined)).toBe(false);
  });
  it('金额 + 百分比双系列：轴刻度中性不带 ¥/%，tooltip 两系列各带 ¥ 与 %', () => {
    const money = [point('a', '甲', 20), point('b', '乙', 1500)];
    const rate = [point('a', '甲', 0.125), point('b', '乙', 0.25)];
    const { option } = multiSeriesOption([
      { name: '金额', points: money, formatValue: (v) => formatAggregate(v, currency, 'sum', TZ), display: numberDisplayOf(currency) },
      { name: '占比', points: rate, formatValue: (v) => formatAggregate(v, percent1, 'sum', TZ), display: numberDisplayOf(percent1) },
    ], { theme, type: 'bar', additive: true, formatValue: (v) => String(v) });
    const tick = (option as unknown as Option).yAxis.axisLabel.formatter;
    expect(tick(10)).toBe('10');
    expect(tick(20000)).toBe('20,000');
    const tooltip = option.tooltip as { formatter: (p: unknown) => string };
    const text = tooltip.formatter([{ data: { pointIndex: 0 }, seriesName: '金额' }, { data: { pointIndex: 2 }, seriesName: '占比' }]);
    expect(text).toContain('金额：¥20.00');
    expect(text).toContain('占比：12.5%');
  });
  it('单指标金额系列的数值轴仍带 ¥', () => {
    const points = [point('a', '甲', 20)];
    const { option } = multiSeriesOption(
      [{ name: '金额', points, formatValue: (v) => formatAggregate(v, currency, 'sum', TZ), display: numberDisplayOf(currency) }],
      { theme, type: 'bar', additive: true, formatValue: (v) => String(v) },
    );
    expect((option as unknown as Option).yAxis.axisLabel.formatter(10)).toBe('¥10');
  });
});
