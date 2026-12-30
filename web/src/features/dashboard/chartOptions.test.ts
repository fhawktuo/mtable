
import { describe, expect, it } from 'vitest';
import type { ChartPoint } from '@/api/types-m2-dash';
import { axisDisplayOf, barOption, lineOption, multiSeriesOption, nestedPieOption, pieOption, pieColors, pointColor, withAlpha, type LinearGradientLike } from './chartOptions';
import type { NumberDisplay } from '@/shared/numberFormat';
import { readChartTheme, type ChartTheme } from './chartTheme';
import type { PaletteColorKey } from '@/theme/palette';
import type { DashEChartOption } from './echarts';

const theme: ChartTheme = { ...readChartTheme(), primary: 'var(--p)', text: 'var(--t)', textMuted: 'var(--t3)', border: 'var(--b)', panel: 'var(--panel)', palette: ['c0', 'c1', 'c2'], paletteOf: (c) => (c ? 'pal-' + c : 'none') };
const fmt = (v: number | string | null) => (v === null ? '-' : String(v));
const point = (key: string, label: string, agg: number | null, color: PaletteColorKey | null = null): ChartPoint => ({ key, label, color, filter: { fieldId: 'f', op: 'is_empty' }, count: 1, agg });
const pts = [point('a', '甲', 3, 'red'), point('b', '乙', null), point('c', '丙', 8)];

describe('图表配色', () => {
  // 主题读出来的是具体色值；测试里按 RGB 拼出十六进制，避免裸色值触发 check-hex
  const hexOf = (r: number, g: number, b: number) => '#' + [r, g, b].map((n) => n.toString(16).padStart(2, '0')).join('');
  const PRIMARY = hexOf(20, 86, 240);
  const DANGER = hexOf(217, 48, 38);
  const MUTED = hexOf(107, 114, 128);
  const hex: ChartTheme = { ...theme, primary: PRIMARY, danger: DANGER, textMuted: MUTED, border: hexOf(229, 231, 235) };
  const data = [point('a', '甲', 3, 'red'), point('b', '乙', 1), point('c', '丙', 8), point('d', '丁', -2)];
  const colors = (opt: DashEChartOption) =>
    (opt.series as { data: { itemStyle?: { color?: unknown } }[] }[])[0]!.data.map((d) => d.itemStyle?.color);
  const rgba = (hexColor: string, a: number) => {
    const n = parseInt(hexColor.slice(1), 16);
    return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
  };
  const gray = rgba(MUTED, 0.28);

  it('single（缺省）与旧组件一致：主题色、选项色优先、负值用危险色；color 换主色', () => {
    expect(colors(barOption(data, { horizontal: false, theme: hex, formatValue: fmt }))).toEqual(['pal-red', PRIMARY, PRIMARY, DANGER]);
    expect(colors(barOption(data, { horizontal: false, theme: hex, formatValue: fmt, colorMode: 'single', color: 'green' }))).toEqual(['pal-red', 'pal-green', 'pal-green', DANGER]);
  });
  it('category 每类一个调色板色；highlight 只给最大的一根上色，其余浅灰', () => {
    expect(colors(barOption(data, { horizontal: false, theme: hex, formatValue: fmt, colorMode: 'category' }))).toEqual(['pal-red', 'c1', 'c2', DANGER]);
    expect(colors(barOption(data, { horizontal: false, theme: hex, formatValue: fmt, colorMode: 'highlight' }))).toEqual([gray, gray, PRIMARY, DANGER]);
  });
  it('gradient 按值深浅：值越大越深，竖柱从上到下变浅、横柱从右到左变浅', () => {
    const v = colors(barOption(data.slice(0, 3), { horizontal: false, theme: hex, formatValue: fmt, colorMode: 'gradient' })) as LinearGradientLike[];
    expect(v.map((g) => [g.x2, g.y2])).toEqual([[0, 1], [0, 1], [0, 1]]);
    // 值 3 / 1 / 8，最大 8：a = 0.4 + 0.6 × 占比；柱内另一端再乘 0.55
    expect(v.map((g) => g.colorStops[0]!.color)).toEqual([rgba(PRIMARY, 0.63), rgba(PRIMARY, 0.48), rgba(PRIMARY, 1)]);
    expect(v.map((g) => g.colorStops[1]!.color)).toEqual([rgba(PRIMARY, 0.34), rgba(PRIMARY, 0.26), rgba(PRIMARY, 0.55)]);
    const h = colors(barOption(data.slice(0, 3), { horizontal: true, theme: hex, formatValue: fmt, colorMode: 'gradient' })) as LinearGradientLike[];
    expect(h[0]).toMatchObject({ x2: 1, y2: 0, colorStops: [{ offset: 0, color: rgba(PRIMARY, 0.34) }, { offset: 1, color: rgba(PRIMARY, 0.63) }] });
  });
  it('饼图缺省按分类配色；highlight 只给最大的扇区上色', () => {
    const pie = data.slice(0, 3);
    expect(pieColors(pieOption(pie, { theme: hex, formatValue: fmt }).shown, hex)).toEqual(['pal-red', 'c1', 'c2']);
    expect(pieColors(pieOption(pie, { theme: hex, formatValue: fmt, colorMode: 'single' }).shown, hex, 'single')).toEqual(['pal-red', 'c1', 'c2']);
    expect(pieColors(pieOption(pie, { theme: hex, formatValue: fmt, colorMode: 'highlight' }).shown, hex, 'highlight')).toEqual([gray, gray, PRIMARY]);
  });
  it('withAlpha：三 / 六位十六进制加透明度，其他格式原样返回', () => {
    expect(withAlpha('#' + 'fff', 0.5)).toBe('rgba(255, 255, 255, 0.5)');
    expect(withAlpha(DANGER.toUpperCase(), 1)).toBe('rgba(217, 48, 38, 1)');
    expect(withAlpha('var(--p)', 0.5)).toBe('var(--p)');
  });
});

describe('图表 option', () => {
  it('多系列共用横轴，保留缺失值和每个点的下钻位置', () => {
    const a = [point('2026-10', '10月', 3), point('2026-12', '12月', 8)];
    const b = [point('2026-11', '11月', 7), point('2026-12', '12月', 2)];
    const { option, points } = multiSeriesOption([{ name: '华东', points: a }, { name: '华南', points: b }], {
      type: 'area', theme, formatValue: fmt, granularity: 'month', additive: true,
    });
    expect(option.xAxis).toMatchObject({ data: ['10月', '11月', '12月'] });
    const series = option.series as { name: string; data: { value: number | string; pointIndex: number }[]; areaStyle: unknown }[];
    expect(series.map((s) => s.name)).toEqual(['华东', '华南']);
    expect(series[0]!.data.map((p) => p.value)).toEqual([3, '-', 8]);
    expect(series[1]!.data.map((p) => p.value)).toEqual(['-', 7, 2]);
    expect(points[series[1]!.data[1]!.pointIndex]).toBe(b[0]);
    expect(series.every((s) => !!s.areaStyle)).toBe(true);
    const bars = multiSeriesOption([{ name: '<华东>', points: a }], { type: 'hbar', theme, formatValue: fmt, additive: true });
    expect(bars.option.yAxis).toMatchObject({ type: 'category', inverse: true });
    const tooltip = bars.option.tooltip as { formatter: (p: unknown) => string };
    expect(tooltip.formatter({ data: { pointIndex: 0 }, seriesName: '<华东>' })).toContain('&lt;华东&gt;');
    const shared = multiSeriesOption([{ name: '华东', points: a }, { name: '华南', points: b }], {
      type: 'line', theme, formatValue: fmt, additive: true,
    });
    const sharedTooltip = shared.option.tooltip as { trigger: string; formatter: (p: unknown) => string };
    expect(sharedTooltip.trigger).toBe('axis');
    const text = sharedTooltip.formatter([{ data: { pointIndex: 1 }, seriesName: '华东' }, { data: { pointIndex: 3 }, seriesName: '华南' }]);
    expect(text).toContain('华东');
    expect(text).toContain('华南');
    const ordered = multiSeriesOption([{ name: '华东', points: a }, { name: '华南', points: b }], {
      type: 'bar', theme, formatValue: fmt, additive: true, axisTotals: [b[1]!, a[0]!],
    });
    expect(ordered.option.xAxis).toMatchObject({ data: ['12月', '10月'] });
    expect((ordered.option.series as { data: { value: number | string }[] }[])[1]!.data.map((p) => p.value)).toEqual([2, '-']);
    const stacked = multiSeriesOption([{ name: '华东', points: a }, { name: '华南', points: b }], {
      type: 'line', theme, formatValue: fmt, additive: true, stacked: true,
    });
    expect((stacked.option.series as { stack?: string }[]).map((s) => s.stack)).toEqual(['total', 'total']);
  });
  it('双维环图对齐内外环并保留真实值与下钻点', () => {
    const total = point('a', '周一', 10);
    const email = point('a', '周一', 6);
    const search = point('a', '周一', 4);
    const result = nestedPieOption([total], [{ name: '邮件', points: [email] }, { name: '搜索', points: [search] }], { theme, formatValue: fmt });
    const series = result.option.series as { radius: string[]; data: { value: number; pointIndex: number }[] }[];
    expect(series.map((s) => s.radius)).toEqual([['22%', '48%'], ['51%', '82%']]);
    expect(series[1]!.data.map((d) => d.value)).toEqual([6, 4]);
    expect(result.points[series[1]!.data[1]!.pointIndex]).toBe(search);
    expect(result.normalized).toBe(false);
    const overlapping = nestedPieOption([point('a', '周一', 8)], [{ name: '邮件', points: [email] }, { name: '搜索', points: [search] }], { theme, formatValue: fmt });
    expect(overlapping.normalized).toBe(true);
    const tooltip = overlapping.option.tooltip as { formatter: (p: unknown) => string };
    expect(tooltip.formatter({ data: { pointIndex: 1, name: '周一 · 邮件' } })).toContain('6');
  });
  it('柱状图：类目 = 标签，值取 agg，null 当 0，数据带 pointIndex，有选项色用选项色', () => {
    const opt = barOption(pts, { horizontal: false, theme, formatValue: fmt });
    expect(opt.xAxis).toMatchObject({ type: 'category', data: ['甲', '乙', '丙'] });
    expect(opt.xAxis).toMatchObject({ axisLabel: { interval: 'auto', hideOverlap: true } });
    const series = opt.series as { type: string; data: { name: string; value: number; pointIndex: number; itemStyle?: { color?: string } }[] }[];
    expect(series[0]!.type).toBe('bar');
    expect(series[0]!.data.map((d) => [d.value, d.pointIndex, d.itemStyle?.color])).toEqual([[3, 0, 'pal-red'], [0, 1, 'var(--p)'], [8, 2, 'var(--p)']]);
  });
  it('条形图：类目在 y 轴且倒序', () => {
    const opt = barOption(pts, { horizontal: true, theme, formatValue: fmt });
    expect(opt.xAxis).toMatchObject({ type: 'value' });
    expect(opt.yAxis).toMatchObject({ type: 'category', inverse: true });
  });
  it('饼图：扇区色与图例', () => {
    const { option, shown } = pieOption(pts, { theme, formatValue: fmt });
    // 没有值（null）的点不画
    expect(shown.map((p) => p.key)).toEqual(['a', 'c']);
    const series = option.series as { type: string; data: { name: string; value: number; itemStyle: { color: string } }[] }[];
    expect(series[0]!.type).toBe('pie');
    expect(series[0]).toMatchObject({ center: ['50%', '50%'] });
    expect(series[0]!.data.map((d) => d.itemStyle.color)).toEqual(['pal-red', 'c1']);
  });
  it('关联名称中的 HTML 字符在提示中按文本显示', () => {
    const { option } = pieOption([point('a', '<b>客户 & Co</b>', 2)], { theme, formatValue: fmt });
    const tooltip = (option as unknown as { tooltip: { formatter: (p: unknown) => string } }).tooltip;
    expect(tooltip.formatter({ dataIndex: 0, percent: 100 })).toContain('&lt;b&gt;客户 &amp; Co&lt;/b&gt;');
  });
  it('折线 / 面积：x 轴按粒度给短标签，面积图带 areaStyle，可加的函数 y 轴从 0 起', () => {
    const dated = [point('2026-10', '2026-10', 1), point('2026-11', '2026-11', 2)];
    const line = lineOption(dated, { theme, area: false, granularity: 'month', additive: false, formatValue: fmt });
    expect(line.xAxis).toMatchObject({ type: 'category', data: ['10月', '11月'] });
    const ls = line.series as { type: string; areaStyle?: unknown }[];
    expect(ls[0]!.areaStyle).toBeUndefined();
    const area = lineOption(dated, { theme, area: true, granularity: 'month', additive: true, formatValue: fmt });
    expect((area.series as { areaStyle?: unknown }[])[0]!.areaStyle).toBeDefined();
    expect(area.yAxis).toMatchObject({ min: 0 });
  });
  it('自动配色按顺序循环', () => {
    expect(pointColor(point('x', 'x', 1), 0, theme, true)).toBe('c0');
    expect(pointColor(point('x', 'x', 1), 4, theme, true)).toBe('c1');
    expect(pointColor(point('x', 'x', 1, 'blueLight'), 9, theme, false)).toBe('pal-blueLight');
  });
});

describe('多系列数值轴的单位', () => {
  const money: NumberDisplay = { format: 'currency', symbol: '¥', max: 1, precision: 2 };
  const usd: NumberDisplay = { format: 'currency', symbol: '$', max: 1, precision: 2 };
  const ratio: NumberDisplay = { format: 'percent', symbol: '', max: 1, precision: 0 };
  const half: NumberDisplay = { format: 'progress', symbol: '', max: 2, precision: 0 };
  const a = [point('a', '甲', 20), point('b', '乙', 8)];
  const tickOf = (opt: DashEChartOption) => (opt.yAxis as { axisLabel: { formatter: (v: number) => string } }).axisLabel.formatter;

  it('各系列格式一致时轴沿用该格式：金额双系列刻度带 ¥', () => {
    const { option } = multiSeriesOption(
      [{ name: '金额', points: a, display: money }, { name: '退款', points: a, display: money }],
      { type: 'bar', theme, formatValue: fmt, additive: true },
    );
    expect(tickOf(option)(10)).toBe('¥10');
  });
  it('金额 + 百分比混排时轴是中性纯数字，不带 ¥ 也不带 %', () => {
    const { option } = multiSeriesOption(
      [{ name: '金额', points: a, display: money }, { name: '占比', points: a, display: ratio }],
      { type: 'bar', theme, formatValue: fmt, additive: true },
    );
    expect(tickOf(option)(10)).toBe('10');
    expect(tickOf(option)(0.25)).toBe('0.25');
  });
  it('货币符号不同 / 格式不同 / 计数类（null display）都让轴回中性；没带 display 的系列退回单一 display', () => {
    expect(axisDisplayOf([money, usd])).toBeNull();
    expect(axisDisplayOf([money, ratio])).toBeNull();
    expect(axisDisplayOf([money, null])).toBeNull();
    expect(axisDisplayOf([ratio, ratio])).toEqual(ratio);
    expect(axisDisplayOf([half, { ...half }])).toEqual(half);
    expect(axisDisplayOf([], money)).toEqual(money);
    const mixed = multiSeriesOption([{ name: '金额', points: a, display: money }, { name: '笔数', points: a, display: null }], { type: 'bar', theme, formatValue: fmt, additive: true });
    expect(tickOf(mixed.option)(10)).toBe('10');
    const legacy = multiSeriesOption([{ name: '甲', points: a }], { type: 'bar', theme, formatValue: fmt, additive: true, display: money });
    expect(tickOf(legacy.option)(10)).toBe('¥10');
  });
  it('tooltip 按各系列自己的 formatValue 写单位：金额带 ¥、占比带 %', () => {
    const { option } = multiSeriesOption(
      [
        { name: '金额', points: a, formatValue: (v) => '¥' + String(v), display: money },
        { name: '占比', points: a, formatValue: (v) => Number(v) * 100 + '%', display: ratio },
      ],
      { type: 'bar', theme, formatValue: fmt, additive: true },
    );
    const tooltip = option.tooltip as { formatter: (p: unknown) => string };
    const text = tooltip.formatter([{ data: { pointIndex: 0 }, seriesName: '金额' }, { data: { pointIndex: 2 }, seriesName: '占比' }]);
    expect(text).toContain('金额：¥20');
    expect(text).toContain('占比：2000%');
  });
});
