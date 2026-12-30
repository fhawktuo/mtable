import { useMemo } from 'react';
import type { AggregateValue, ChartPoint, ChartSource, PointsData, SeriesSource } from '@/api/types-m2-dash';
import type { Field, Table } from '@/api/types';
import { bucketLabel, formatAggregate, isAdditiveFn } from '@/shared/dashStats';
import { SUMMARY_FN_LABELS } from '@/features/view/statFormat';
import { EChart } from './EChart';
import { barOption, lineOption, multiSeriesOption, nestedPieOption, pieOption, pieColors, pointColor } from './chartOptions';
import { readChartTheme, type ChartTheme } from './chartTheme';
import { relabelGroupField } from './chartGroupLabels';
import { cn } from '@/shared/cn';
import { fieldValueType, isDateType } from '@/shared/fieldMeta';
import { useLookupTables } from '@/shared/lookup';
import { numberDisplayOf, type NumberDisplay } from '@/shared/numberFormat';
import { useGroupLabel } from './useGroupLabel';

/** 列的显示格式（合同 F1）：汇总列继承来源格式要靠当前可见的表；计数类与没有字段时不带格式 */
const displayOf = (field: Field | undefined, tables: Table[], fn: string | undefined): NumberDisplay | null => {
  const counting = !fn || fn === 'count' || fn === 'empty' || fn === 'distinct' || fn === 'checked' || fn === 'unchecked';
  return counting || !field ? null : numberDisplayOf(field, tables);
};

export type ChartWidgetType = 'bar' | 'hbar' | 'pie' | 'line' | 'area';

interface ChartWidgetProps {
  type: ChartWidgetType;
  data: PointsData;
  source: ChartSource | SeriesSource;
  table?: Table;
  timeZone: string;
  onDrill: (point: ChartPoint) => void;
}

export function ChartWidget(props: ChartWidgetProps) {
  return props.data.series ? <MultiChartWidget {...props} /> : <SingleChartWidget {...props} />;
}

function MultiChartWidget({ type, data, source, table, timeZone, onDrill }: ChartWidgetProps) {
  const theme = useMemo<ChartTheme>(() => readChartTheme(), []);
  const tables = useLookupTables();
  const series = data.series ?? [];
  const dimensions = source.seriesBy ?? [];
  const aggregates = [source.aggregate, ...(source.additionalAggregates ?? [])];
  const axisField = table?.fields.find((f) => f.id === source.groupBy.fieldId);
  // 横轴是关联列或配了货币 / 百分比 / 进度 / 评分的数值列时，组名按显示格式写；key 与下钻 filter 保持原值
  const axisRelabel = relabelGroupField(axisField, tables);
  const firstField = table?.fields.find((f) => f.id === dimensions[0]?.fieldId);
  const secondField = table?.fields.find((f) => f.id === dimensions[1]?.fieldId);
  const axisLabel = useGroupLabel(axisField, [
    ...series.flatMap((s) => s.points.map((p) => p.key)),
    ...(data.axisTotals ?? []).map((p) => p.key),
  ]);
  const firstLabel = useGroupLabel(firstField, series.map((s) => s.dimensions[0]?.key ?? null));
  const secondLabel = useGroupLabel(secondField, series.map((s) => s.dimensions[1]?.key ?? null));
  const labels = [firstLabel, secondLabel];
  const groups = series.map((s) => {
    const aggregate = aggregates[s.aggregateIndex] ?? source.aggregate;
    const field = table?.fields.find((f) => f.id === aggregate.fieldId);
    const dimensionName = s.dimensions.map((d, i) => {
      const grain = dimensions[i]?.granularity;
      return grain && d.key ? bucketLabel(d.key, grain, true) : labels[i]?.(d.key, d.label) ?? '未填写';
    }).join(' · ');
    const measureName = aggregates.length > 1 ? (field?.name ?? '字段') + ' · ' + SUMMARY_FN_LABELS[aggregate.fn] : '';
    const name = [dimensionName, measureName].filter(Boolean).join(' · ');
    const points = s.points.map((p) => {
      const filters = [p.filter, ...s.dimensions.map((d) => d.filter)];
      return {
        ...p,
        label: axisRelabel ? axisLabel(p.key, p.label) : p.label,
        filter: filters.every((f) => f !== null) ? { conj: 'and' as const, children: filters as NonNullable<typeof p.filter>[] } : null,
      };
    });
    return {
      name, points, aggregate,
      formatValue: (v: AggregateValue) => formatAggregate(v, field, aggregate.fn, timeZone, tables),
      display: displayOf(field, tables, aggregate.fn),
    };
  });
  const truncation = data.seriesTotal != null && data.seriesTotal > groups.length
    ? <span className="col-span-full text-xs text-text-3">显示 {groups.length} / {data.seriesTotal} 个系列</span> : null;
  if (type === 'pie' && data.axisTotals) {
    const aggregate = source.aggregate;
    const field = table?.fields.find((f) => f.id === aggregate.fieldId);
    const totals = data.axisTotals.map((p) => axisRelabel ? { ...p, label: axisLabel(p.key, p.label) } : p);
    const { option, points, normalized } = nestedPieOption(totals, groups, {
      theme, formatValue: (v) => formatAggregate(v, field, aggregate.fn, timeZone, tables),
    });
    return <div data-chart-dual-pie className="h-full min-h-0 flex flex-col gap-1">
      <div className="flex-1 min-h-0"><EChart option={option} empty={points.length ? undefined : '没有可显示的正数'}
        onPointClick={(idx) => { const p = points[idx]; if (p?.filter) onDrill(p); }} /></div>
      <div className="max-h-20 overflow-auto text-xs text-text-2 flex flex-col gap-1">
        <div className="flex flex-wrap gap-x-3 gap-y-1"><span>内环</span>{totals.filter((p) => typeof p.agg === 'number' && p.agg > 0).map((p) =>
          <button key={p.key ?? 'empty'} type="button" disabled={!p.filter} onClick={() => onDrill(p)} className="inline-flex items-center gap-1">
            <span className="size-2 rounded-full" style={{ background: pointColor(p, totals.indexOf(p), theme, true) }} />{String(p.label ?? '未填写')}
          </button>)}</div>
        <div className="flex flex-wrap gap-x-3 gap-y-1"><span>外环</span>{groups.map((g, i) =>
          <span key={i} className="inline-flex items-center gap-1"><span className="size-2 rounded-full" style={{ background: theme.palette[i % theme.palette.length] ?? theme.primary }} />{g.name}</span>)}</div>
        {normalized && <span className="text-text-3">外环按各组合的正值比例分配角度，悬浮查看实际汇总。</span>}
        {truncation}
      </div>
    </div>;
  }
  if (type === 'pie') return <div className="h-full overflow-auto grid grid-cols-[repeat(auto-fit,minmax(220px,1fr))] gap-3">
    {truncation}
    {groups.map((g, i) => <div key={i} className="h-[190px] min-w-0">
      <div className="text-xs text-text-2 truncate" title={g.name}>{g.name}</div>
      <div className="h-[168px]"><SingleChartWidget type="pie" data={{ points: g.points }} source={{ ...source, aggregate: g.aggregate }} table={table} timeZone={timeZone} onDrill={onDrill} /></div>
    </div>)}
    {!groups.length && <div className="text-xs text-text-3">没有数据</div>}
  </div>;
  const aggregate = source.aggregate;
  const aggField = table?.fields.find((f) => f.id === aggregate.fieldId);
  // 轴的单位由 multiSeriesOption 按各系列 display 推导：一致沿用，不一致（如金额 + 百分比）用中性数字
  const { option, points } = multiSeriesOption(groups, {
    theme, type, axisTotals: data.axisTotals, stacked: 'stacked' in source && source.stacked,
    granularity: source.groupBy.granularity ?? (axisField && isDateType(fieldValueType(axisField)) ? 'day' : undefined), additive: aggregates.every((a) => isAdditiveFn(a.fn)),
    formatValue: (v) => formatAggregate(v, aggField, aggregate.fn, timeZone, tables),
  });
  const click = (idx: number) => { const p = points[idx]; if (p?.filter) onDrill(p); };
  return <div className="h-full min-h-0 flex flex-col gap-1">
    <div className="flex flex-wrap gap-x-3 gap-y-1 max-h-16 overflow-auto text-xs text-text-2">
      {groups.map((g, i) => <span key={i} className="inline-flex items-center gap-1.5" title={g.name}>
        <span className="size-2 rounded-full shrink-0" style={{ background: theme.palette[i % theme.palette.length] ?? theme.primary }} />{g.name}
      </span>)}
    </div>
    <div className="flex-1 min-h-0"><EChart option={option} onPointClick={click} empty={points.length ? undefined : '没有数据'} /></div>
    {truncation}
  </div>;
}

function SingleChartWidget({ type, data, source, table, timeZone, onDrill }: ChartWidgetProps) {
  const theme = useMemo<ChartTheme>(() => readChartTheme(), []);
  const aggregate = 'aggregate' in source ? source.aggregate : undefined;
  const aggField = table?.fields.find((f) => f.id === aggregate?.fieldId);
  const tables = useLookupTables();
  const formatValue = (v: AggregateValue) => formatAggregate(v, aggField, aggregate?.fn, timeZone, tables);
  const display = displayOf(aggField, tables, aggregate?.fn);
  const groupField = table?.fields.find((f) => f.id === source.groupBy.fieldId);
  const groupLabel = useGroupLabel(groupField, data.points.map((p) => p.key));
  const relabel = relabelGroupField(groupField, tables);
  const points = data.points.map((p) => relabel ? { ...p, label: groupLabel(p.key, p.label) } : p);
  const empty = points.length === 0 ? '没有数据' : undefined;

  const click = (idx: number) => {
    const p = points[idx];
    // 空值组没有可下钻的记录集合之外的语义，但合同里它的 filter 是 is_empty，照样能下钻
    if (p?.filter) onDrill(p);
  };

  if (type === 'pie') {
    const colorMode = 'colorMode' in source ? source.colorMode : undefined;
    const { option, shown } = pieOption(points, { theme, formatValue, colorMode });
    const colors = pieColors(shown, theme, colorMode);
    const total = shown.reduce((s, p) => s + (p.agg as number), 0);
    return (
      <div className="mt-chart-pie h-full flex items-stretch gap-2 min-h-0">
        <div className="mt-chart-pie-plot flex-1 min-w-0 min-h-0">
          <EChart option={option} onPointClick={click} empty={empty ?? (shown.length === 0 ? '没有可显示的正数' : undefined)} />
        </div>
        {shown.length > 0 ? (
          <ul className="mt-chart-pie-legend w-[38%] max-w-[180px] shrink-0 flex flex-col gap-1 overflow-y-auto text-xs text-text-2">
            {shown.map((p, i) => (
              <li key={p.key ?? 'empty'} className="min-w-0 shrink-0" title={p.label == null ? '未填写' : String(p.label)}>
                <button type="button" disabled={!p.filter} onClick={() => click(points.indexOf(p))}
                  className="mt-chart-legend-item w-full flex items-center gap-1.5 min-w-0 text-left">
                  <span className="size-2 rounded-full shrink-0" style={{ background: colors[i] }} />
                  <span className="truncate">{p.label == null ? '未填写' : String(p.label)}</span>
                  <span className="ml-auto shrink-0 tabular-nums text-text-3">{total > 0 ? Math.round(((p.agg as number) / total) * 100) + '%' : ''}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : null}
      </div>
    );
  }

  const granularity = source.groupBy.granularity;
  const option = type === 'bar' || type === 'hbar'
    ? barOption(points, { theme, formatValue, display, horizontal: type === 'hbar', colorMode: source.colorMode, color: source.color })
    : lineOption(points, { theme, formatValue, display, area: type === 'area', granularity, additive: isAdditiveFn(aggregate?.fn ?? '') });
  return <EChart option={option} onPointClick={click} empty={empty} className={cn(type === 'hbar' && 'cursor-pointer')} />;
}
