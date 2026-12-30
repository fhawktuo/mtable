import type { ChartPoint, TextSource, WidgetData, WidgetSource, WidgetType } from '@/api/types-m2-dash';
import type { FilterNode, Table } from '@/api/types';
import { AnalysisChart } from './AnalysisChart';
import { ChartWidget } from './ChartWidget';
import { MetricWidget } from './MetricWidget';
import { PivotWidget } from './PivotWidget';
import { TableWidget } from './TableWidget';
import { TextWidget } from './TextWidget';

/** 按组件类型分派到对应的正文组件；卡片与配置抽屉里的预览共用 */
export function WidgetBody({ type, source, data, table, timeZone, onDrill, onDrillFilter }: {
  type: WidgetType;
  source: WidgetSource;
  data: WidgetData;
  table?: Table;
  timeZone: string;
  onDrill: (point: ChartPoint) => void;
  onDrillFilter: (filter: FilterNode | null, label: string) => void;
}) {
  switch (type) {
    case 'gauge': case 'funnel': case 'radar': case 'scatter':
      return <AnalysisChart {...{ type, source, data, table, timeZone, onDrill }} onGauge={() => onDrillFilter(null, '全部明细')} />;
    case 'metric':
      return <MetricWidget data={data as never} source={source as never} table={table} timeZone={timeZone} />;
    case 'bar': case 'hbar': case 'pie': case 'line': case 'area':
      return <ChartWidget type={type} data={data as never} source={source as never} table={table} timeZone={timeZone} onDrill={onDrill} />;
    case 'table':
      return <TableWidget data={data as never} source={source as never} table={table} timeZone={timeZone} />;
    case 'pivot':
      return <PivotWidget data={data as never} source={source as never} table={table} timeZone={timeZone} onDrill={onDrillFilter} />;
    case 'text':
      return <TextWidget source={source as TextSource} />;
  }
}
