import type { AggregateValue, ChartColorMode, ChartPoint } from '@/api/types-m2-dash';
import type { DateGranularity } from '@/api/types-m2-views';
import type { PaletteColorKey } from '@/theme/palette';
import { axisTickFormatter, bucketLabel, isAdditiveFn } from '@/shared/dashStats';
import type { NumberDisplay } from '@/shared/numberFormat';
import type { DashEChartOption } from './echarts';
import type { ChartTheme } from './chartTheme';

/**
 * 图表 option 的纯函数：喂分组点和主题，吐 ECharts option。不碰 DOM，方便单测。
 * 每个数据点都带 pointIndex，点击时能找回原来的 ChartPoint 做下钻。
 */

export interface ChartText {
  /** 数值的展示文本（按字段精度 / 千分位 / 显示格式） */
  formatValue: (v: AggregateValue) => string;
  /** 列的显示格式（合同 F1）：只换算数值轴的刻度文字（百分比 ×100、货币加符号），数据点保持原值 */
  display?: NumberDisplay | null;
}

/** ECharts 的线性渐变（纯对象，不必引入 graphic.LinearGradient） */
export interface LinearGradientLike {
  type: 'linear';
  x: number; y: number; x2: number; y2: number;
  colorStops: { offset: number; color: string }[];
}
type ItemColor = string | LinearGradientLike;
type Item = { name: string; value: number; pointIndex: number; itemStyle?: { color?: ItemColor } };

/** 给十六进制色加透明度；其他格式（CSS 变量名、currentColor）原样返回 */
export function withAlpha(color: string, alpha: number): string {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(color.trim());
  if (!m) return color;
  const hex = m[1]!.length === 3 ? m[1]!.split('').map((c) => c + c).join('') : m[1]!;
  const n = parseInt(hex, 16);
  const a = Math.round(alpha * 100) / 100;
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

/** 不上色的那几根 / 块：浅灰；拿不到可加透明度的文字色时退回边框色 */
function muted(theme: ChartTheme): string {
  const faded = withAlpha(theme.textMuted, 0.28);
  return faded === theme.textMuted ? theme.border : faded;
}

/** 单系列柱 / 条的配色（合同 §2.7 colorMode）。缺省 single：整个系列一个主题色，有选项色的点仍用选项色 */
export interface BarColor {
  colorMode?: ChartColorMode;
  color?: PaletteColorKey | null;
}

export function barColors(points: ChartPoint[], theme: ChartTheme, opts: BarColor & { horizontal: boolean }): (ItemColor | undefined)[] {
  const base = opts.color ? theme.paletteOf(opts.color) : theme.primary;
  const values = points.map((p) => (typeof p.agg === 'number' ? p.agg : 0));
  const top = values.indexOf(Math.max(...values));
  const maxAbs = values.reduce((m, v) => (Math.abs(v) > m ? Math.abs(v) : m), 0);
  return points.map((p, i) => {
    const v = values[i]!;
    // 负值（亏损、退款）统一用危险色，不参与配色模式
    if (v < 0) return theme.danger;
    switch (opts.colorMode) {
      case 'category':
        return p.color ? theme.paletteOf(p.color) : theme.palette[i % theme.palette.length]! ?? base;
      case 'gradient': {
        // 值越大越深：透明度按占比递增，柱内从值端到底端再淡一点
        const a = 0.4 + 0.6 * (maxAbs > 0 ? Math.abs(v) / maxAbs : 1);
        const solid = withAlpha(base, a);
        const light = withAlpha(base, a * 0.55);
        return { type: 'linear', x: 0, y: 0, x2: opts.horizontal ? 1 : 0, y2: opts.horizontal ? 0 : 1, colorStops: [{ offset: 0, color: opts.horizontal ? light : solid }, { offset: 1, color: opts.horizontal ? solid : light }] };
      }
      case 'highlight':
        return i === top ? base : muted(theme);
      default:
        return p.color ? theme.paletteOf(p.color) : base;
    }
  });
}

/** 扇区颜色：有选项色用选项色，否则按顺序从调色板取；highlight 时只给最大的扇区上色 */
export function pieColors(shown: ChartPoint[], theme: ChartTheme, colorMode?: ChartColorMode): string[] {
  if (colorMode === 'highlight') {
    let top = -1;
    let best = 0;
    shown.forEach((p, i) => { if (typeof p.agg === 'number' && p.agg > best) { best = p.agg; top = i; } });
    return shown.map((_, i) => (i === top ? theme.primary : muted(theme)));
  }
  return shown.map((p, i) => pointColor(p, i, theme, true));
}

function escapeTooltip(value: unknown): string {
  const escapes: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  return String(value).replace(/[&<>"']/g, (c) => escapes[c]!);
}

const axisLabel = (theme: ChartTheme) => ({ color: theme.textMuted, fontSize: 12 });
const axisLine = (theme: ChartTheme) => ({ lineStyle: { color: theme.border } });
const splitLine = (theme: ChartTheme) => ({ lineStyle: { color: theme.border } });

function tooltipBase(theme: ChartTheme) {
  return {
    trigger: 'item' as const,
    confine: true,
    backgroundColor: theme.tooltipBg,
    borderWidth: 0,
    padding: [6, 10] as [number, number],
    textStyle: { color: theme.tooltipText, fontSize: 12 },
    extraCssText: 'border-radius:6px;box-shadow:none;',
  };
}

/** 坐标轴的单位按这组点里最大的绝对值定 */
function maxValue(points: ChartPoint[]): number {
  return points.reduce((m, p) => (typeof p.agg === 'number' && Math.abs(p.agg) > m ? Math.abs(p.agg) : m), 0);
}

/** 扇区颜色：有选项色用选项色，否则按顺序从调色板取 */
export function pointColor(p: ChartPoint, index: number, theme: ChartTheme, autoPalette: boolean): string {
  if (p.color) return theme.paletteOf(p.color);
  return autoPalette ? theme.palette[index % theme.palette.length]! : theme.primary;
}

export function barOption(points: ChartPoint[], opts: ChartText & { horizontal: boolean; theme: ChartTheme } & BarColor): DashEChartOption {
  const { theme, horizontal } = opts;
  const colors = barColors(points, theme, opts);
  const items: Item[] = points.map((p, i) => ({
    name: p.label == null ? '' : String(p.label),
    value: typeof p.agg === 'number' ? p.agg : 0,
    pointIndex: i,
    itemStyle: { color: colors[i] },
  }));
  const labels = items.map((it) => it.name);
  const formatter = (params: unknown) => {
    const p = (Array.isArray(params) ? params[0] : params) as { dataIndex: number; name?: string };
    const point = points[p.dataIndex];
    return point ? '<b>' + escapeTooltip(point.label ?? '未填写') + '</b>：' + escapeTooltip(opts.formatValue(point.agg)) + ' · ' + point.count + ' 条' : '';
  };
  const valueAxis = {
    type: 'value' as const,
    axisLabel: { ...axisLabel(theme), formatter: axisTickFormatter(maxValue(points), opts.display) },
    splitLine: splitLine(theme),
  };
  const categoryAxis = {
    type: 'category' as const,
    data: labels,
    axisTick: { show: false },
    axisLine: axisLine(theme),
    axisLabel: { ...axisLabel(theme), interval: 'auto' as const, hideOverlap: true, overflow: 'truncate' as const, width: horizontal ? 84 : 72 },
  };
  return {
    animationDuration: 300,
    grid: { left: 8, right: 16, top: 24, bottom: 4, containLabel: true },
    tooltip: { ...tooltipBase(theme), formatter },
    ...(horizontal
      ? { xAxis: valueAxis, yAxis: { ...categoryAxis, inverse: true } }
      : { xAxis: categoryAxis, yAxis: valueAxis }),
    series: [{
      type: 'bar',
      data: items,
      barMaxWidth: 48,
      itemStyle: { borderRadius: horizontal ? [0, 4, 4, 0] : [4, 4, 0, 0] },
      emphasis: { itemStyle: { opacity: 0.85 } },
    }],
  };
}

/** 饼图 / 环图只画有值的部分；返回 option 和实际画出来的点（图例与点击要用） */
export function pieOption(points: ChartPoint[], opts: ChartText & { theme: ChartTheme; colorMode?: ChartColorMode }): { option: DashEChartOption; shown: ChartPoint[] } {
  const { theme } = opts;
  const shown = points.filter((p) => typeof p.agg === 'number' && p.agg > 0);
  const colors = pieColors(shown, theme, opts.colorMode);
  const items: Item[] = shown.map((p, i) => ({
    name: p.label == null ? '' : String(p.label),
    value: p.agg as number,
    pointIndex: points.indexOf(p),
    itemStyle: { color: colors[i] },
  }));
  const formatter = (params: unknown) => {
    const p = (Array.isArray(params) ? params[0] : params) as { dataIndex: number; percent?: number };
    const point = shown[p.dataIndex];
    return point ? '<b>' + escapeTooltip(point.label ?? '未填写') + '</b>：' + escapeTooltip(opts.formatValue(point.agg)) + ' · ' + (p.percent ?? 0) + '%' : '';
  };
  return {
    shown,
    option: {
      animationDuration: 300,
      tooltip: { ...tooltipBase(theme), formatter },
      series: [{
        type: 'pie',
        showEmptyCircle: false,
        radius: ['54%', '82%'],
        center: ['50%', '50%'],
        label: { show: false },
        labelLine: { show: false },
        itemStyle: { borderColor: theme.panel, borderWidth: 2 },
        emphasis: { scaleSize: 4 },
        data: items,
      }],
    },
  };
}

/** 内环为维度一的汇总，外环为两个维度的组合。 */
export function nestedPieOption(
  totals: ChartPoint[], groups: NamedChartSeries[], opts: ChartText & { theme: ChartTheme },
): { option: DashEChartOption; points: ChartPoint[]; normalized: boolean } {
  const { theme } = opts;
  const points: ChartPoint[] = [];
  const inner: Item[] = [];
  const outer: Item[] = [];
  let normalized = false;
  for (const [i, total] of totals.entries()) {
    if (typeof total.agg !== 'number' || total.agg <= 0) continue;
    const name = String(total.label ?? '未填写');
    inner.push({ name, value: total.agg, pointIndex: points.push(total) - 1, itemStyle: { color: pointColor(total, i, theme, true) } });
    const children = groups.flatMap((g, index) => {
      const point = g.points.find((p) => p.key === total.key);
      return point && typeof point.agg === 'number' && point.agg > 0 ? [{ point, group: g, index, value: point.agg }] : [];
    });
    const sum = children.reduce((n, child) => n + child.value, 0);
    if (Math.abs(sum - total.agg) > 1e-8) normalized = true;
    if (!sum) {
      outer.push({ name: '未显示的系列', value: total.agg, pointIndex: -1, itemStyle: { color: theme.border } });
      continue;
    }
    for (const child of children) {
      // 多选分组或非加性指标可能重叠，按该内环的角度分配外环。
      const value = total.agg * child.value / sum;
      outer.push({
        name: name + ' · ' + child.group.name, value, pointIndex: points.push(child.point) - 1,
        itemStyle: { color: theme.palette[child.index % theme.palette.length] ?? theme.primary },
      });
    }
  }
  const formatter = (params: unknown) => {
    const item = params as { data?: { pointIndex?: number; name?: string } };
    const point = points[item.data?.pointIndex ?? -1];
    return point ? '<b>' + escapeTooltip(item.data?.name ?? '') + '</b>：' + escapeTooltip(opts.formatValue(point.agg)) + ' · ' + point.count + ' 条' : '';
  };
  const style = { type: 'pie' as const, center: ['50%', '50%'] as [string, string], startAngle: 90, clockwise: true,
    stillShowZeroSum: false, showEmptyCircle: false, label: { show: false }, labelLine: { show: false },
    itemStyle: { borderColor: theme.panel, borderWidth: 1 }, emphasis: { scaleSize: 4 } };
  return { points, normalized, option: { animationDuration: 300, tooltip: { ...tooltipBase(theme), formatter }, series: [
    { ...style, radius: ['22%', '48%'], data: inner },
    { ...style, radius: ['51%', '82%'], data: outer },
  ] } };
}

export function lineOption(
  points: ChartPoint[],
  opts: ChartText & { theme: ChartTheme; area: boolean; granularity?: DateGranularity; additive: boolean },
): DashEChartOption {
  const { theme } = opts;
  const xLabel = (p: ChartPoint) => (opts.granularity && p.key ? bucketLabel(p.key, opts.granularity, false) : p.label == null ? '' : String(p.label));
  const items: Item[] = points.map((p, i) => ({
    name: xLabel(p),
    value: typeof p.agg === 'number' ? p.agg : 0,
    pointIndex: i,
  }));
  const formatter = (params: unknown) => {
    const p = (Array.isArray(params) ? params[0] : params) as { dataIndex: number };
    const point = points[p.dataIndex];
    return point ? '<b>' + escapeTooltip(point.key && opts.granularity ? bucketLabel(point.key, opts.granularity, true) : point.label ?? '') + '</b>：' + escapeTooltip(opts.formatValue(point.agg)) + ' · ' + point.count + ' 条' : '';
  };
  // 稀疏刻度：点多了隔几个标一个，像 p08 那样只留 1月 / 3月 / 5月
  const n = items.length;
  const interval = n <= 8 ? 'auto' : Math.ceil(n / 8) - 1;
  return {
    animationDuration: 300,
    grid: { left: 8, right: 16, top: 24, bottom: 4, containLabel: true },
    tooltip: { ...tooltipBase(theme), formatter },
    xAxis: { type: 'category', boundaryGap: false, data: items.map((it) => it.name), axisTick: { show: false }, axisLine: axisLine(theme), axisLabel: { ...axisLabel(theme), interval, hideOverlap: true } },
    yAxis: {
      type: 'value',
      axisLabel: { ...axisLabel(theme), formatter: axisTickFormatter(maxValue(points), opts.display) },
      splitLine: splitLine(theme),
      // 计数类汇总不会小于 0，从 0 起画；金额 / 平均值交给 echarts 自己定
      min: opts.additive ? 0 : undefined,
    },
    series: [{
      type: 'line',
      data: items,
      smooth: false,
      symbol: 'circle',
      symbolSize: 6,
      showSymbol: n <= 40,
      lineStyle: { width: 2, color: theme.primary },
      itemStyle: { color: theme.primary },
      areaStyle: opts.area ? { color: theme.primary, opacity: 0.12 } : undefined,
      emphasis: { focus: 'series' },
    }],
  };
}

export interface NamedChartSeries {
  name: string;
  points: ChartPoint[];
  formatValue?: (v: AggregateValue) => string;
  /** 本系列汇总列的显示格式；各系列一致时数值轴沿用，不一致（含计数类的 null）时轴退中性数字 */
  display?: NumberDisplay | null;
}

/** 轴刻度只由换算和前后缀决定：格式相同、货币同符号、进度同满值就视为一致（精度不影响刻度文字） */
function sameAxisDisplay(a: NumberDisplay, b: NumberDisplay): boolean {
  if (a.format !== b.format) return false;
  if (a.format === 'currency') return a.symbol === b.symbol;
  if (a.format === 'progress') return a.max === b.max;
  return true;
}

/**
 * 多系列数值轴的单位（合同 F1）：各系列的显示格式一致时沿用该格式，不一致时轴用中性纯数字，
 * 不把首个系列的货币符号 / 百分号套到别的系列上；带 null（计数类）的系列同样让轴回中性。
 * 系列都没带 display 时退回整个 option 的单一 display（单指标行为不变）。
 */
export function axisDisplayOf(displays: (NumberDisplay | null | undefined)[], fallback?: NumberDisplay | null): NumberDisplay | null {
  const given = displays.filter((d) => d !== undefined) as (NumberDisplay | null)[];
  if (!given.length) return fallback ?? null;
  const first = given[0]!;
  return given.every((d) => d !== null && first !== null && sameAxisDisplay(first, d)) ? first : null;
}

/** 多系列共用横轴，缺少的数据保留为空，点击仍能定位原始分组。 */
export function multiSeriesOption(
  series: NamedChartSeries[],
  opts: ChartText & { theme: ChartTheme; type: 'bar' | 'hbar' | 'line' | 'area'; granularity?: DateGranularity; additive: boolean; axisTotals?: ChartPoint[]; stacked?: boolean },
): { option: DashEChartOption; points: ChartPoint[] } {
  const { theme, type } = opts;
  const axis = new Map<string | null, ChartPoint>();
  for (const group of series) for (const point of group.points) {
    const previous = axis.get(point.key);
    if (!previous || (typeof point.agg === 'number' && Math.abs(point.agg) > Math.abs(typeof previous.agg === 'number' ? previous.agg : 0))) axis.set(point.key, point);
  }
  const ticks = opts.axisTotals
    ? opts.axisTotals.flatMap((p) => axis.has(p.key) ? [axis.get(p.key)!] : [])
    : [...axis.values()];
  if (opts.granularity) ticks.sort((a, b) => a.key === null ? 1 : b.key === null ? -1 : a.key.localeCompare(b.key));
  const display = axisDisplayOf(series.map((s) => s.display), opts.display);
  const base = type === 'bar' || type === 'hbar'
    ? barOption(ticks, { ...opts, display, horizontal: type === 'hbar' })
    : lineOption(ticks, { ...opts, display, area: type === 'area' });
  const points: ChartPoint[] = [];
  const formatters: ((v: AggregateValue) => string)[] = [];
  const items = series.map((group, i) => {
    const color = theme.palette[i % theme.palette.length] ?? theme.primary;
    const byKey = new Map(group.points.map((p) => [p.key, p]));
    const data = ticks.map((tick) => {
      const point = byKey.get(tick.key);
      if (!point) return { value: '-' as const, pointIndex: -1 };
      const pointIndex = points.push(point) - 1;
      formatters.push(group.formatValue ?? opts.formatValue);
      return { value: typeof point.agg === 'number' ? point.agg : '-' as const, pointIndex };
    });
    return { name: group.name, color, data };
  });
  const plot = type === 'bar' || type === 'hbar'
    ? items.map(({ name, color, data }) => ({
      name, type: 'bar' as const, data, barMaxWidth: 48,
      itemStyle: { color, borderRadius: type === 'hbar' ? [0, 4, 4, 0] as [number, number, number, number] : [4, 4, 0, 0] as [number, number, number, number] },
    }))
    : items.map(({ name, color, data }) => ({
      name, type: 'line' as const, data, smooth: false, symbol: 'circle', symbolSize: 6, showSymbol: ticks.length <= 40,
      stack: opts.stacked ? 'total' : undefined,
      lineStyle: { width: 2, color }, itemStyle: { color },
      areaStyle: type === 'area' ? { color, opacity: 0.12 } : undefined, emphasis: { focus: 'series' as const },
    }));
  const formatter = (params: unknown) => {
    const items = (Array.isArray(params) ? params : [params]) as { data?: { pointIndex?: number }; seriesName?: string }[];
    let label = '';
    const lines: string[] = [];
    for (const item of items) {
      const index = item.data?.pointIndex ?? -1;
      const point = points[index];
      if (!point) continue;
      label ||= String(opts.granularity && point.key ? bucketLabel(point.key, opts.granularity, true) : point.label ?? '未填写');
      lines.push(escapeTooltip(item.seriesName ?? '') + '：' + escapeTooltip((formatters[index] ?? opts.formatValue)(point.agg)));
    }
    return lines.length ? '<b>' + escapeTooltip(label) + '</b><br/>' + lines.join('<br/>') : '';
  };
  return { option: { ...base, tooltip: { ...tooltipBase(theme), trigger: 'axis', axisPointer: { type: type === 'bar' || type === 'hbar' ? 'shadow' : 'line' }, formatter }, series: plot }, points };
}

/** 合计只在可加的汇总函数下有意义（求和 / 计数），平均值 / 最大值相加没有意义 */
export { isAdditiveFn };
