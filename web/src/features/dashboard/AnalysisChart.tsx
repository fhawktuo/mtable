import type { Table } from '@/api/types';
import type { ChartPoint, ChartSource, MetricData, MetricSource, PointsData, TableSource, TableWidgetData, WidgetData, WidgetSource } from '@/api/types-m2-dash';
import { cellValueOf } from '@/shared/fieldMeta';
import { allGroupDefs, groupKeysOf } from '@/shared/groupStats';
import { EChart } from './EChart';
import { readChartTheme } from './chartTheme';
import { useGroupLabel } from './useGroupLabel';
import { SUMMARY_FN_LABELS } from '@/features/view/statFormat';

export function stagePoints(points: ChartPoint[], order: string[]): ChartPoint[] {
  const lookup = new Map(points.map(p => [p.key, p]));
  return [...order.map(key => lookup.get(key) ?? { key, label: key, agg: 0, count: 0, filter: null, color: null }),
    ...points.filter(p => p.key === null || !order.includes(p.key))];
}

function ScatterChart({ source, data, table, timeZone }: {
  source: TableSource; data: TableWidgetData; table?: Table; timeZone: string;
}) {
  const theme = readChartTheme();
  const [x, y] = source.fieldIds?.map((id) => table?.fields.find((field) => field.id === id)) ?? [];
  const field = table?.fields.find((item) => item.id === source.scatterGroupFieldId);
  const spec = { fieldId: field?.id ?? '', granularity: 'day' as const };
  const definitions = field ? allGroupDefs(data.records, field, spec, timeZone) : [];
  const byKey = new Map(definitions.map((entry) => [entry.key, entry]));
  const label = useGroupLabel(field, definitions.map((entry) => entry.key));
  if (!x || !y) return null;
  const groups = new Map<string, { name: string; data: { value: number[]; id: string; pointIndex: number }[] }>();
  const ids: string[] = [];
  for (const row of data.records) {
    const a = cellValueOf(row, x);
    const b = cellValueOf(row, y);
    if (typeof a !== 'number' || typeof b !== 'number') continue;
    const keys = field ? groupKeysOf(row, field, spec, timeZone).sort() : [];
    const key = JSON.stringify(keys);
    const group = groups.get(key) ?? { name: keys.map((part) => {
      const fallback = byKey.get(part)?.label ?? part;
      return field?.options?.choices?.find((choice) => choice.id === part)?.name ?? label(part, fallback);
    }).join('、'), data: [] };
    group.data.push({ value: [a, b], id: row.id, pointIndex: ids.length });
    ids.push(row.id);
    groups.set(key, group);
  }
  const series = [...groups].map(([id, group], index) => ({
    type: 'scatter' as const, id, ...group, itemStyle: { color: theme.palette[index % theme.palette.length] },
  }));
  const view = table?.views[0];
  return <div className="flex h-full flex-col">
    {data.total > data.records.length && <div className="text-xs text-text-3">仅展示前 {data.records.length} 条记录中的有效坐标，共 {data.total} 条</div>}
    <EChart className="flex-1 min-h-0" empty={!ids.length && '暂无有效坐标'} onPointClick={(index) => {
      if (table && view && ids[index]) window.location.assign('/bases/' + table.baseId + '/' + table.id + '/' + view.id + '?record=' + ids[index]);
    }} option={{
      textStyle: { color: theme.text }, tooltip: { renderMode: 'richText' },
      grid: { left: 45, right: 40, bottom: 35, top: 35 },
      xAxis: { type: 'value', name: x.name, scale: true }, yAxis: { type: 'value', name: y.name, scale: true }, series,
    }} />
    {field && series.length > 0 && <ul className="flex max-h-12 flex-wrap gap-x-3 overflow-auto text-xs text-text-2" aria-label="散点分组图例">
      {series.map((group) => <li key={group.id} className="flex items-center gap-1">
        <span aria-hidden className="size-2 rounded-full" style={{ background: group.itemStyle.color }} />{group.name}
      </li>)}
    </ul>}
  </div>;
}

export function AnalysisChart({type, source, data, table, timeZone, onDrill, onGauge}: {
  type: 'funnel' | 'gauge' | 'scatter' | 'radar'; source: WidgetSource; data: WidgetData; table?: Table;
  timeZone: string;
  onDrill: (p: ChartPoint) => void; onGauge: () => void;
}) {
  const theme = readChartTheme();
  const chart = source as ChartSource;
  const groups = data as PointsData;
  const points = groups?.series?.[0]?.points ?? groups?.points ?? [];
  const field = table?.fields.find(f => f.id === chart.groupBy?.fieldId);
  const label = useGroupLabel(field, points.map(p => p.key));
  const name = (p: ChartPoint) => field?.options?.choices?.find(c => c.id === p.key)?.name ?? label(p.key, p.label);
  const common = { color: theme.palette, textStyle: { color: theme.text }, tooltip: { renderMode: 'richText' as const } };
  const drill = (p?: ChartPoint) => { if (p?.filter) onDrill(p); };
  if (!data) return null;
  if (type === 'gauge') {
    const { min = 0, max = 100, thresholds = [] } = source as MetricSource;
    const value = (data as MetricData).value;
    if (typeof value !== 'number') return <div>暂无数值</div>;
    const item = { value, pointIndex: 0 };
    const stops: [number,string][] = [...thresholds,max].map((n,i) => [(n-min)/(max-min), i === 0 ? theme.primary : i === thresholds.length ? theme.danger : theme.palette[2]!]);
    return <EChart onPointClick={onGauge} option={{...common,series: [{type:'gauge',min,max,radius:'86%',
      axisLine:{lineStyle:{width:10,color:stops}},axisLabel:{color:theme.textMuted},pointer:{width:4},
      detail:{color:theme.text,fontSize:18},data:[item]}]}} />;
  }
  if (type === 'scatter') {
    return <ScatterChart source={source as TableSource} data={data as TableWidgetData} table={table} timeZone={timeZone} />;
  }
  if (type === 'funnel') {
    const stages = stagePoints(points,chart.stageOrder ?? []);
    return <EChart empty={!stages.length && '暂无数据'} onPointClick={i=>drill(stages[i])} option={{ ...common,
      series:[{type:'funnel',sort:'none',top:8,bottom:8,left:'5%',width:'90%',minSize:'4%',label:{position:'inside'},
        data:stages.map((p,pointIndex)=>({value:Math.abs(Number(p.agg)),name:name(p)+'  '+String(p.agg ?? '—'),pointIndex}))}] }} />;
  }
  const metrics = [chart.aggregate,...(chart.additionalAggregates ?? [])];
  const series = metrics.map((_,i)=>new Map(groups.series?.find(s=>s.aggregateIndex===i)?.points.map(p=>[p.key,Number(p.agg)])));
  const indicator = metrics.map((m,i)=>{
    const values = [...series[i]!.values()].filter(Number.isFinite);
    return { name: (table?.fields.find(f=>f.id===m.fieldId)?.name ?? '')+' · '+SUMMARY_FN_LABELS[m.fn],
      ...(chart.axisRanges?.[i] ?? { min: Math.min(0, ...values), max: Math.max(1, ...values) }) };
  });
  return <EChart empty={!points.length && '暂无数据'} onPointClick={i=>drill(points[i])} option={{ ...common,
    radar:{indicator,radius:'58%',axisName:{color:theme.text}},series:[{type:'radar',data:points.map((p,pointIndex)=>({
      name:name(p),pointIndex,value:series.map(axis=>axis.get(p.key) ?? 0)
    }))}] }} />;
}
