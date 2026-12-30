import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render } from '@testing-library/react';
import type { Field, Table } from '@/api/types';
import type { ChartPoint, ChartSource, PointsData, SeriesSource } from '@/api/types-m2-dash';
import type { DashEChartOption } from './echarts';
import { ChartWidget } from './ChartWidget';

// 不画真的 ECharts：抓下 option 与点击回调，直接断言轴 / 类目 / 下钻
const { captured, clicks } = vi.hoisted(() => ({
  captured: [] as { option: DashEChartOption; onPointClick?: (idx: number) => void }[],
  clicks: [] as number[],
}));
vi.mock('./EChart', () => ({
  EChart: ({ option, onPointClick }: { option: DashEChartOption; onPointClick?: (idx: number) => void }) => {
    captured.push({ option, onPointClick });
    return <div data-testid="chart-option" onClick={() => { clicks.push(0); onPointClick?.(0); }} />;
  },
}));

afterEach(() => { captured.length = 0; clicks.length = 0; cleanup(); });

const TZ = 'Asia/Shanghai';
const noop = () => {};
const field = (id: string, name: string, options: Field['options']): Field => ({
  id, tableId: 't', name, type: 'number', options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const ratio = field('ratio', '占比', { precision: 1, format: 'percent' });
const amount = field('amount', '金额', { precision: 2, format: 'currency', symbol: '¥' });
const table = { id: 't', name: '订单', fields: [ratio, amount, field('dim', '渠道', { precision: 0 })] } as unknown as Table;

const point = (key: string, label: string, agg: number): ChartPoint =>
  ({ key, label, color: null, filter: { fieldId: 'ratio', op: 'eq', value: key }, count: 3, agg });

/** 取最新一次渲染的 option，并把各层类型收窄 */
function lastOption() {
  return captured.at(-1)!.option;
}
const categoryData = (option: DashEChartOption) => (option.xAxis as { data: string[] }).data;
const valueTick = (option: DashEChartOption) => (option.yAxis as { axisLabel: { formatter: (v: number) => string } }).axisLabel.formatter;
const tooltipOf = (option: DashEChartOption) => (option.tooltip as { formatter: (p: unknown) => string }).formatter;

describe('ChartWidget 分组标签的显示格式', () => {
  it('百比分字段分组的柱图：轴类目写 12.5%，下钻仍带原值 key 与 filter', () => {
    const data: PointsData = { points: [point('0.125', '0.125', 9), point('0.25', '0.25', 4)] };
    const source: ChartSource = { tableId: 't', groupBy: { fieldId: 'ratio' }, aggregate: { fieldId: 'amount', fn: 'sum' } };
    const onDrill = vi.fn();
    render(<ChartWidget type="bar" data={data} source={source} table={table} timeZone={TZ} onDrill={onDrill} />);
    expect(categoryData(lastOption())).toEqual(['12.5%', '25.0%']);
    fireEvent.click(document.querySelector('[data-testid="chart-option"]')!);
    expect(onDrill).toHaveBeenCalledWith(expect.objectContaining({ key: '0.125', label: '12.5%', filter: { fieldId: 'ratio', op: 'eq', value: '0.125' } }));
  });

  it('金额 + 百分比双指标：轴刻度中性无 ¥/%，两系列 tooltip 各带 ¥ 与 %', () => {
    const data: PointsData = {
      points: [],
      seriesTotal: 2,
      series: [
        // 横轴是占比（分组标签按显示格式），系列维度是渠道（一月）
        { dimensions: [{ key: 'k', label: '一月', color: null, filter: null }], aggregateIndex: 0, points: [point('0.125', '0.125', 20)] },
        { dimensions: [{ key: 'k', label: '一月', color: null, filter: null }], aggregateIndex: 1, points: [point('0.125', '0.125', 0.125)] },
      ],
    };
    const source: SeriesSource = {
      tableId: 't', groupBy: { fieldId: 'ratio' }, seriesBy: [{ fieldId: 'dim' }],
      aggregate: { fieldId: 'amount', fn: 'sum' }, additionalAggregates: [{ fieldId: 'ratio', fn: 'sum' }],
    };
    render(<ChartWidget type="bar" data={data} source={source} table={table} timeZone={TZ} onDrill={noop} />);
    const option = lastOption();
    expect(valueTick(option)(10)).toBe('10');
    const text = tooltipOf(option)([
      { data: { pointIndex: 0 }, seriesName: '一月 · 金额 · 求和' },
      { data: { pointIndex: 1 }, seriesName: '一月 · 占比 · 求和' },
    ]);
    expect(text).toContain('¥20.00');
    expect(text).toContain('12.5%');
    expect(categoryData(option)).toEqual(['12.5%']);
  });

  it('单指标金额的轴仍带 ¥', () => {
    const data: PointsData = { points: [point('k', '一月', 20)] };
    const source: ChartSource = { tableId: 't', groupBy: { fieldId: 'dim' }, aggregate: { fieldId: 'amount', fn: 'sum' } };
    render(<ChartWidget type="bar" data={data} source={source} table={table} timeZone={TZ} onDrill={noop} />);
    expect(valueTick(lastOption())(10)).toBe('¥10');
  });
});
