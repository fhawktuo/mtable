/**
 * M2 仪表盘合同（docs/API-M2.md §2.7）的 TypeScript 类型。形状以合同为准，这里不手改服务端的形状。
 * 分组 / 汇通用到的类型（粒度、汇总函数、组值）复用 types-m2-views.ts 的 §2.2 定义，不重复声明。
 */
import type { FilterGroup, FilterNode, PaletteColorKey, RecordItem, SortItem } from './types';
import type { DateGranularity, GroupValue, StatsAggregate } from './types-m2-views';

/* ---------- 仪表盘 ---------- */

export interface Dashboard {
  id: string;
  baseId: string;
  name: string;
  position: number;
  createdAt: string;
  updatedAt: string;
}

/** 名称 1–100 字，同一 Base 内唯一（重名 → 409 DUPLICATE_VALUE） */
export interface UpdateDashboardInput {
  name?: string;
}

/* ---------- 组件 ---------- */

export type WidgetType = 'funnel' | 'radar' | 'gauge' | 'scatter' | 'metric' | 'bar' | 'hbar' | 'pie' | 'line' | 'area' | 'table' | 'pivot' | 'text';

/** 12 栅格：x 0–11、w 1–12、x+w ≤ 12、y ≥ 0、h 1–40 */
export interface DashboardLayout {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Widget {
  id: string;
  dashboardId: string;
  /** 建好后不能改 */
  type: WidgetType;
  /** ≤ 200 字；没给时服务端按类型给默认标题 */
  title: string;
  source: WidgetSource;
  layout: DashboardLayout;
  createdAt: string;
  updatedAt: string;
}

/** 汇总值：数字或 ISO 时间文本；在空集上没有定义时为 null */
export type AggregateValue = number | string | null;

/** 图表与透视的分组：granularity 只对日期类字段有意义（缺省 day） */
export interface DashGroupBy {
  fieldId: string;
  granularity?: DateGranularity;
}

/** 柱 / 条 / 饼 / 折线 / 面积的排序；日期粒度下固定按桶键升序 */
export type ChartSort = 'value_desc' | 'value_asc' | 'label' | 'key';

/** 单系列图表的配色（合同 §2.7 colorMode）：single 整个系列一个色；category 分类轴每类一色；gradient 同色深浅按值；highlight 只给最大的一类上色 */
export type ChartColorMode = 'single' | 'category' | 'gradient' | 'highlight';

export interface MetricSource {
  min?: number; max?: number; thresholds?: number[];
  tableId: string;
  filter?: FilterGroup | null;
  aggregate: MetricAggregate;
}

/** 指标卡的聚合公式（合同 §2.7）：多个汇总项的四则运算，如 SUM({字段 ID}) / COUNT() * 100 */
export interface AggregateFormula {
  expr: string;
}

/** 指标卡的汇总：单个字段 {fieldId, fn}，或聚合公式 {expr} */
export type MetricAggregate = StatsAggregate | AggregateFormula;

export interface ChartSource {
  stageOrder?: string[];
  axisRanges?: ({ min: number; max: number } | null)[];
  tableId: string;
  filter?: FilterGroup | null;
  groupBy: DashGroupBy;
  /** 第二维度用于系列分组。旧组件也可包含两个系列字段。 */
  seriesBy?: DashGroupBy[];
  aggregate: StatsAggregate;
  /** 可选的其他汇总项，最多三个。 */
  additionalAggregates?: StatsAggregate[];
  /** 缺省 value_desc */
  sort?: ChartSort;
  /** 取前 N：默认 50，最大 200；日期粒度下忽略 */
  limit?: number;
  /** 仅单系列柱 / 条 / 饼；缺省 single（饼图缺省按分类配色） */
  colorMode?: ChartColorMode;
  /** single / gradient 的主色（调色板键），仅柱 / 条 */
  color?: PaletteColorKey | null;
}

/** 折线 / 面积的日期轴可指定桶范围。 */
export interface SeriesSource extends ChartSource {
  /** 折线和面积图按系列堆叠。 */
  stacked?: boolean;
  /** 起止桶键（闭区间）；省略时取数据里实际的桶范围 */
  from?: string | null;
  to?: string | null;
}

export interface TableSource {
  tableId: string;
  filter?: FilterGroup | null;
  /** 省略 = 全部字段 */
  fieldIds?: string[];
  scatterGroupFieldId?: string;
  sort?: SortItem[];
  /** 默认 10，最大 100 */
  limit?: number;
}

export interface PivotSource {
  tableId: string;
  filter?: FilterGroup | null;
  rowFieldId: string;
  colFieldId: string;
  /** 列字段是日期类时的分桶粒度 */
  colGranularity?: DateGranularity | null;
  aggregate: StatsAggregate;
}

/** markdown 源文本，≤ 20000 字 */
export interface TextSource {
  text: string;
}

export type WidgetSource = MetricSource | ChartSource | SeriesSource | TableSource | PivotSource | TextSource;

/* ---------- 组件数据（GET /dashboards/:id/data） ---------- */

/** 一个分组：前五项同 §2.2 的组，agg 是该组的汇总结果 */
export interface ChartPoint {
  key: string | null;
  label: GroupValue;
  color: PaletteColorKey | null;
  /** 选中这一组记录的规则；空值组是 is_empty */
  filter: FilterNode | null;
  count: number;
  agg: AggregateValue;
}

export interface MetricData {
  value: AggregateValue;
}

export interface PointsData {
  points: ChartPoint[];
  /** 分类轴或双层环图中，主指标按维度一独立汇总后的结果。 */
  axisTotals?: ChartPoint[];
  series?: ChartSeries[];
  seriesTotal?: number;
}

export interface ChartDimension {
  key: string | null;
  label: string | null;
  color: PaletteColorKey | null;
  filter: FilterNode | null;
}

export interface ChartSeries {
  dimensions: ChartDimension[];
  aggregateIndex: number;
  points: ChartPoint[];
}

export interface TableWidgetData {
  records: RecordItem[];
  /** 筛选后的总条数（不受 limit 影响） */
  total: number;
}

export interface PivotColumn {
  key: string | null;
  label: GroupValue;
  color: PaletteColorKey | null;
  count?: number;
  /** 这一列的记录的筛选规则（下钻用）；没有就按键现拼 */
  filter?: FilterNode | null;
  /** 恒为空对象：格子的值在 rows[].values 里 */
  values?: Record<string, never>;
}

export interface PivotRow {
  key: string | null;
  label: GroupValue;
  color: PaletteColorKey | null;
  count: number;
  filter: FilterNode | null;
  /** 键是 columns[].key */
  values: Record<string, AggregateValue>;
}

export interface PivotData {
  columns: PivotColumn[];
  rows: PivotRow[];
  /** 行 / 列 / 总计，按明细重算后与 rows / columns 一一对应；老数据没有，预览与真库都给 */
  totals?: PivotTotals | null;
}

export interface PivotTotals {
  /** 与 rows 同序；这一行没有任何可见记录时为 null */
  row: (AggregateValue | null)[];
  /** 与 columns 同序 */
  col: (AggregateValue | null)[];
  grand: AggregateValue | null;
}

/** text 组件的 data 为 null */
export type WidgetData = MetricData | PointsData | TableWidgetData | PivotData | null;

/** 每个组件一项：算得出来给 data，算不出来给 error，互不影响 */
export type WidgetDataItem =
  | { id: string; data: WidgetData; filter?: FilterGroup | null; notFiltered?: FilterNotice | null; grain?: DateGranularity | null }
  | { id: string; needsValue: { filterId: string; filterLabel: string } }
  | { id: string; error: { code: string; message: string } };

export interface DashboardData {
  widgets: WidgetDataItem[];
}

/* ---------- 请求 / 响应外壳 ---------- */

export interface DashboardDetail {
  dashboard: Dashboard;
  widgets: Widget[];
  filters: DashboardFilter[];
}

export interface CreateWidgetInput {
  type: WidgetType;
  title?: string;
  source: WidgetSource;
  /** 省略时服务端给默认位置 {x:0,y:0,w:6,h:8}（不查重叠） */
  layout?: DashboardLayout;
}

/** type 建好后不能改 */
export interface UpdateWidgetInput {
  title?: string;
  source?: WidgetSource;
  layout?: DashboardLayout;
}

export interface LayoutItemInput {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 必须带上仪表盘的全部组件 */
export interface SaveLayoutInput {
  layout: LayoutItemInput[];
}

export type DashboardFilterKind = 'date' | 'select' | 'timeGrain';
export type DatePreset = 'today' | 'yesterday' | 'tomorrow' | 'this_week' | 'last_week' | 'next_week'
  | 'this_month' | 'last_month' | 'next_month' | 'this_year' | 'last_year';
export type RelativeUnit = 'day' | 'week' | 'weekCalendar' | 'month' | 'monthCalendar' | 'year' | 'yearCalendar';
export type DashboardFilterValue =
  /** offset：按周期翻页的偏移量（本期 0、上期 -1），只用于查看态的会话值，保存的默认值不带。 */
  | { preset: DatePreset; offset?: number }
  | { from: string; to: string }
  | { direction: 'last' | 'next' | 'this'; count: number; unit: RelativeUnit; anchor: 'today' | 'lastDateInData' | 'firstDateInData'; includeToday: boolean; offset?: number }
  | { values: string[] }
  | { grain: DateGranularity };

export type FilterScope = { mode: 'all' } | { mode: 'some'; widgetIds: string[] };
export interface DashboardFilter {
  id: string;
  dashboardId: string;
  label: string;
  kind: DashboardFilterKind;
  bindings: Record<string, string>;
  value: DashboardFilterValue | null;
  /** 查看时可选择的值，省略或 null 时使用全部选项。 */
  options?: DashboardFilterValue[] | null;
  appliesTo: FilterScope;
  parentId: string | null;
  required: boolean;
  position: number;
  createdAt: string;
  updatedAt: string;
}
export type DashboardFilterInput = Pick<DashboardFilter, 'label' | 'kind' | 'bindings' | 'value' | 'options' | 'appliesTo' | 'required'> & { position?: number; parentId?: string | null };
export type DashboardFilterState = Record<string, DashboardFilterValue | null>;
export interface FilterNotice { filterId: string; filterLabel: string; reason: 'noDateField' | 'noGrain' | 'excluded' }
