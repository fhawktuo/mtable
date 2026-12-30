import type { Field, FilterGroup, FilterNode, FilterOp, RecordItem, Table } from '../api/types.js';
import type {
  AggregateValue, ChartColorMode, ChartPoint, ChartSort, ChartSource, DashboardLayout, MetricSource, PivotData, PivotSource, PointsData, SeriesSource,
  TableSource, WidgetData, WidgetSource, WidgetType,
} from '../api/types-m2-dash.js';
import type { DateGranularity, StatsAggregate } from '../api/types-m2-views.js';
import { isPaletteColorKey } from '../theme/palette.js';
import { computeAggFormula, isAggregateFormula, parseAggFormula, validateAggFormula } from './aggFormula.js';
import { OPERATOR_LABELS, withinValueLabel } from './filterOps.js';
import { matchesFilter, validateFilter } from './filterEval.js';
import { fieldValueType, isDateType } from './fieldMeta.js';
import { aggregateValues, allGroupDefs, bucketKeyOfParts, bucketRangeDates, groupKeysOf, isGranularity, isSummaryFn, summaryFnsForField } from './groupStats.js';
import { compareBySort, validateSort } from './sortEval.js';
import { formatDateTime } from './format.js';
import { formatByDisplay, groupedText, numberDisplayOf, NUMERIC_ROLLUP_AGGS, rollupSourceField, statDisplayOf, type NumberDisplay } from './numberFormat.js';

/**
 * 仪表盘（合同 §2.7）的纯逻辑：布局与数据源校验、图表点的排序 / 取前 N / 补空桶、
 * 各类组件的数据计算、数值与筛选的展示文本。mock 服务端与前端（配置抽屉里的预览、
 * 透视表合计、卡片标题）共用，没有任何 IO，方便单测。
 */

/* ---------- 布局 ---------- */

export const GRID_COLS = 12;
export const MAX_WIDGET_H = 40;
/** 合同 §2.7：建组件不带 layout 时的默认位置 */
export const DEFAULT_WIDGET_LAYOUT: DashboardLayout = { x: 0, y: 0, w: 6, h: 8 };

const isInt = (v: unknown): v is number => typeof v === 'number' && Number.isInteger(v);

/** 单个组件的位置是否合法；合法返回 null，否则返回给用户看的原因 */
export function validateLayoutItem(layout: unknown): string | null {
  if (typeof layout !== 'object' || layout === null) return 'layout 必须是 {x,y,w,h}';
  const l = layout as Record<string, unknown>;
  const { x, y, w, h } = l;
  if (![x, y, w, h].every(isInt)) return 'x / y / w / h 必须是整数';
  if ((x as number) < 0 || (x as number) > GRID_COLS - 1) return `x 必须在 0–${GRID_COLS - 1} 之间`;
  if ((w as number) < 1 || (w as number) > GRID_COLS) return `w 必须在 1–${GRID_COLS} 之间`;
  if ((x as number) + (w as number) > GRID_COLS) return `x + w 不能超过 ${GRID_COLS}`;
  if ((y as number) < 0) return 'y 不能是负数';
  if ((h as number) < 1 || (h as number) > MAX_WIDGET_H) return `h 必须在 1–${MAX_WIDGET_H} 之间`;
  return null;
}

export function rectsOverlap(a: DashboardLayout, b: DashboardLayout): boolean {
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

/**
 * 给新组件找一个不与现有组件重叠的位置：从上往下、每行从左往右找第一个能放下的格子。
 * 服务端不查重叠，所以前端口算好了再随请求带上。
 */
export function findFreeSpot(existing: DashboardLayout[], w: number, h: number): DashboardLayout {
  const width = Math.min(Math.max(1, w), GRID_COLS);
  for (let y = 0; y <= 4 * MAX_WIDGET_H; y += 1) {
    for (let x = 0; x + width <= GRID_COLS; x += 1) {
      const candidate = { x, y, w: width, h };
      if (!existing.some((e) => rectsOverlap(e, candidate))) return candidate;
    }
  }
  return { x: 0, y: (existing.reduce((m, e) => Math.max(m, e.y + e.h), 0)), w: width, h };
}

/* ---------- 数据源校验 ---------- */

export interface SourceIssue {
  /** 出错字段的路径，如 source.aggregate.fieldId */
  field: string;
  message: string;
}

/** 校验数据源时要看的东西：本数据空间里的表及其字段（不在本数据空间的表取不到） */
export interface SourceContext {
  fieldsOf: (tableId: string) => Field[] | undefined;
}

function objectOf(v: unknown): Record<string, unknown> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function checkAggregate(v: unknown, fields: Field[], path: string): SourceIssue | null {
  const agg = objectOf(v);
  if (!agg) return { field: path, message: 'aggregate 必须是 {fieldId, fn}' };
  if ('expr' in agg) return { field: path, message: '只有指标卡支持聚合公式 {expr}，图表请用 {fieldId, fn}' };
  const field = fields.find((f) => f.id === agg.fieldId);
  if (!field) return { field: `${path}.fieldId`, message: '汇总字段必须是这张表里已有的字段' };
  if (!isSummaryFn(agg.fn) || !summaryFnsForField(field).includes(agg.fn)) {
    return { field: `${path}.fn`, message: `字段「${field.name}」不支持汇总函数 ${String(agg.fn)}` };
  }
  return null;
}

/** 指标卡的聚合公式：先查语法，再查引用的字段；出错路径与服务端一致（source.aggregate.expr） */
function checkAggFormula(v: unknown, fields: Field[]): SourceIssue | null {
  const agg = objectOf(v);
  if (!agg || typeof agg.expr !== 'string') return { field: 'source.aggregate', message: 'aggregate 必须是 {fieldId, fn} 或 {expr}' };
  const parsed = parseAggFormula(agg.expr);
  if (!parsed.ok) return { field: 'source.aggregate.expr', message: parsed.error };
  const issue = validateAggFormula(parsed.formula, fields);
  return issue ? { field: 'source.aggregate.expr', message: issue } : null;
}

function checkFilter(v: unknown, fields: Field[]): SourceIssue | null {
  if (v === undefined || v === null) return null;
  const code = validateFilter(v as FilterGroup, fields);
  if (!code) return null;
  return { field: 'source.filter', message: code === 'FILTER_FIELD_UNKNOWN' ? '筛选引用了这张表没有的字段' : '筛选条件不合法' };
}

function checkLimit(v: unknown, max: number, path: string): SourceIssue | null {
  if (v === undefined || v === null) return null;
  if (!isInt(v) || v < 1 || v > max) return { field: path, message: `limit 必须是 1–${max} 的整数` };
  return null;
}

const CHART_COLOR_MODES: readonly ChartColorMode[] = ['single', 'category', 'gradient', 'highlight'];

/** 配色键（合同 §2.7 colorMode / color），与后端一致：多系列按系列配色；渐变只有柱 / 条；分类与高亮只有柱 / 条 / 饼 */
function checkChartColor(src: Record<string, unknown>, type: WidgetType): SourceIssue | null {
  const bars = type === 'bar' || type === 'hbar';
  if (src.color != null) {
    if (!bars) return { field: 'source.color', message: '只有柱状图 / 条形图支持指定 color' };
    if (!isPaletteColorKey(src.color as string)) return { field: 'source.color', message: '配色必须是调色板里的颜色' };
  }
  if (src.colorMode == null) return null;
  if (!CHART_COLOR_MODES.includes(src.colorMode as ChartColorMode)) {
    return { field: 'source.colorMode', message: 'colorMode 只能是 single / category / gradient / highlight' };
  }
  const mode = src.colorMode as ChartColorMode;
  if (mode === 'single') return null;
  const multi = (Array.isArray(src.seriesBy) && src.seriesBy.length > 0) || (Array.isArray(src.additionalAggregates) && src.additionalAggregates.length > 0);
  if (multi) return { field: 'source.colorMode', message: '多系列图表按系列配色，不能指定 colorMode' };
  if (mode === 'gradient' && !bars) return { field: 'source.colorMode', message: '只有柱状图 / 条形图支持渐变配色' };
  if (!bars && type !== 'pie') return { field: 'source.colorMode', message: '只有柱状图 / 条形图 / 饼图支持按分类或高亮配色' };
  return null;
}

function checkGroupBy(v: unknown, fields: Field[], path: string): { field: Field; granularity: DateGranularity } | SourceIssue {
  const gb = objectOf(v);
  if (!gb) return { field: path, message: 'groupBy 必须是 {fieldId, granularity}' };
  const field = fields.find((f) => f.id === gb.fieldId);
  if (!field) return { field: `${path}.fieldId`, message: '分组字段必须是这张表里已有的字段' };
  if (field.type === 'button' || field.type === 'attachment') return { field: `${path}.fieldId`, message: `字段「${field.name}」没有可分组的值` };
  const granularity = gb.granularity ?? 'day';
  if (!isGranularity(granularity)) return { field: `${path}.granularity`, message: 'granularity 只能是 day / week / month / quarter / year' };
  if (gb.granularity !== undefined && !isDateType(fieldValueType(field))) {
    return { field: `${path}.granularity`, message: `字段「${field.name}」不是日期类，不能指定粒度` };
  }
  return { field, granularity };
}

/** 周范围可以填任意一天。与分组和服务端一致，先换算为该周周一再比较和补桶。 */
function normalizeBucketKey(key: string, g: DateGranularity): string | null {
  const p = keyToDate(key, g);
  if (!p) return null;
  const date = new Date(0);
  date.setUTCFullYear(p.y, p.m - 1, p.d);
  if (date.getUTCMonth() !== p.m - 1 || date.getUTCDate() !== p.d) return null;
  return g === 'week' ? bucketKeyOfParts(p.y, p.m, p.d, g) : key;
}

/** 某个粒度下桶键的形状：day / week 是 YYYY-MM-DD（周用周一的日期），month 是 YYYY-MM，year 是 YYYY */
export function isBucketKey(key: string, g: DateGranularity): boolean {
  return normalizeBucketKey(key, g) !== null;
}

function checkBucketKey(v: unknown, g: DateGranularity, path: string): string | null | SourceIssue {
  if (v === undefined || v === null) return null;
  const key = typeof v === 'string' ? normalizeBucketKey(v, g) : null;
  return key ?? { field: path, message: '桶键的格式不对' };
}

/**
 * 按组件类型校验数据源：表必须属于本数据空间，字段必须存在，汇总函数必须适用于字段类型。
 * 通过返回 null；不通过返回出错路径（放进 400 的 details.field）与原因。
 */
export function validateWidgetSource(type: WidgetType, source: unknown, ctx: SourceContext): SourceIssue | null {
  const src = objectOf(source);
  if (!src) return { field: 'source', message: 'source 必须是对象' };

  if (type === 'text') {
    if (typeof src.text !== 'string') return { field: 'source.text', message: 'text 必须是字符串' };
    if (src.text.length > 20000) return { field: 'source.text', message: 'text 不能超过 20000 字' };
    return null;
  }

  if (typeof src.tableId !== 'string' || !src.tableId) return { field: 'source.tableId', message: '必须选择一张表' };
  const fields = ctx.fieldsOf(src.tableId);
  if (!fields) return { field: 'source.tableId', message: '表必须是本数据空间里已有的表' };
  const filterErr = checkFilter(src.filter, fields);
  if (filterErr) return filterErr;

  switch (type) {
    case 'gauge':
    case 'metric': {
      if (type === 'gauge') {
        const range = [src.min ?? 0, ...(Array.isArray(src.thresholds) ? src.thresholds : []), src.max ?? 100];
        if (range.length > 4 || range.some((n, i) => !Number.isFinite(n) || (i > 0 && n <= range[i-1])))
          return { field: 'source.thresholds', message: '量程和阈值需严格递增' };
      }
      if (isAggregateFormula(src.aggregate)) return checkAggFormula(src.aggregate, fields);
      const e = checkAggregate(src.aggregate, fields, 'source.aggregate');
      return e;
    }
    case 'bar':
    case 'hbar':
    case 'funnel':
    case 'radar':
    case 'pie':
    case 'line':
    case 'area': {
      if (src.stacked !== undefined && (typeof src.stacked !== 'boolean' || (src.stacked && type !== 'line' && type !== 'area'))) {
        return { field: 'source.stacked', message: '只有折线 / 面积图支持堆叠' };
      }
      if (type === 'radar' && (!Array.isArray(src.additionalAggregates) || src.additionalAggregates.length < 2)) return { field: 'source.additionalAggregates', message: '雷达图至少需要三个指标' };
      if (src.axisRanges !== undefined && (!Array.isArray(src.axisRanges) || (src.axisRanges.length > 0 && (
        type !== 'radar' || src.axisRanges.length !== 1 + (Array.isArray(src.additionalAggregates) ? src.additionalAggregates.length : 0) ||
        src.axisRanges.some((range) => range !== null && (!range || !Number.isFinite(range.min) || !Number.isFinite(range.max) || range.min >= range.max))
      )))) return { field: 'source.axisRanges', message: '雷达轴范围须与指标一一对应，最小值小于最大值' };
      const colorErr = checkChartColor(src, type);
      if (colorErr) return colorErr;
      const gb = checkGroupBy(src.groupBy, fields, 'source.groupBy');
      if ('message' in gb) return gb;
      if (src.seriesBy !== undefined && src.seriesBy !== null) {
        if (!Array.isArray(src.seriesBy) || src.seriesBy.length > 2) return { field: 'source.seriesBy', message: '最多选择两个系列分组字段' };
        const ids = new Set([gb.field.id]);
        for (const [i, dimension] of src.seriesBy.entries()) {
          const checked = checkGroupBy(dimension, fields, `source.seriesBy[${i}]`);
          if ('message' in checked) return checked;
          if (ids.has(checked.field.id)) return { field: 'source.seriesBy', message: '分组字段不能重复' };
          ids.add(checked.field.id);
        }
      }
      if ((type === 'line' || type === 'area') && objectOf(src.groupBy)?.granularity === undefined && (src.from != null || src.to != null)) {
        return { field: 'source.groupBy.granularity', message: '指定桶范围时必须选择日期粒度' };
      }
      const aggErr = checkAggregate(src.aggregate, fields, 'source.aggregate');
      if (aggErr) return aggErr;
      if (src.additionalAggregates !== undefined && src.additionalAggregates !== null) {
        if (!Array.isArray(src.additionalAggregates) || src.additionalAggregates.length > 3) return { field: 'source.additionalAggregates', message: '最多添加三个汇总项' };
        const key = (v: unknown) => { const a = objectOf(v); return JSON.stringify([a?.fieldId, a?.fn]); };
        const seen = new Set([key(src.aggregate)]);
        for (const [i, aggregate] of src.additionalAggregates.entries()) {
          const error = checkAggregate(aggregate, fields, `source.additionalAggregates[${i}]`);
          if (error) return error;
          if (seen.has(key(aggregate))) return { field: 'source.additionalAggregates', message: '汇总项不能重复' };
          seen.add(key(aggregate));
        }
      }
      if (src.sort !== undefined && src.sort !== null && !(['value_desc', 'value_asc', 'label', 'key'] as const).includes(src.sort as ChartSort)) {
        return { field: 'source.sort', message: 'sort 只能是 value_desc / value_asc / label / key' };
      }
      const limitErr = checkLimit(src.limit, 200, 'source.limit');
      if (limitErr) return limitErr;
      if (type === 'line' || type === 'area') {
        const g = gb.granularity;
        const from = checkBucketKey(src.from, g, 'source.from');
        if (from && typeof from !== 'string') return from;
        const to = checkBucketKey(src.to, g, 'source.to');
        if (to && typeof to !== 'string') return to;
        if (typeof from === 'string' && typeof to === 'string' && from > to) return { field: 'source.to', message: 'to 不能早于 from' };
      }
      return null;
    }
    case 'scatter':
    case 'table': {
      if (type === 'scatter' && (!Array.isArray(src.fieldIds) || src.fieldIds.length !== 2 || new Set(src.fieldIds).size !== 2 || src.fieldIds.some(id => !fields.some(f => f.id === id && summaryFnsForField(f).includes('sum'))))) return { field: 'source.fieldIds', message: '请选择两个不同的数值字段' };
      if (src.scatterGroupFieldId != null && (type !== 'scatter' || !fields.some((f) => f.id === src.scatterGroupFieldId && f.type !== 'button' && f.type !== 'attachment'))) {
        return { field: 'source.scatterGroupFieldId', message: '请选择有效的散点分组字段' };
      }
      if (src.fieldIds !== undefined && src.fieldIds !== null) {
        if (!Array.isArray(src.fieldIds) || !src.fieldIds.every((id) => typeof id === 'string')) {
          return { field: 'source.fieldIds', message: 'fieldIds 必须是字段 id 数组' };
        }
        const bad = (src.fieldIds as string[]).find((id) => !fields.some((f) => f.id === id));
        if (bad) return { field: 'source.fieldIds', message: '显示字段必须是这张表里已有的字段' };
      }
      if (src.sort !== undefined && src.sort !== null) {
        const code = validateSort(src.sort, fields);
        if (code) return { field: 'source.sort', message: code === 'SORT_FIELD_UNKNOWN' ? '排序引用了这张表没有的字段' : '排序不合法' };
      }
      return checkLimit(src.limit, 100, 'source.limit');
    }
    case 'pivot': {
      const rowField = fields.find((f) => f.id === src.rowFieldId);
      if (!rowField) return { field: 'source.rowFieldId', message: '行字段必须是这张表里已有的字段' };
      const colField = fields.find((f) => f.id === src.colFieldId);
      if (!colField) return { field: 'source.colFieldId', message: '列字段必须是这张表里已有的字段' };
      if (rowField.type === 'button' || rowField.type === 'attachment') return { field: 'source.rowFieldId', message: '行字段没有可分组的值' };
      if (colField.type === 'button' || colField.type === 'attachment') return { field: 'source.colFieldId', message: '列字段没有可分组的值' };
      if (src.colGranularity !== undefined && src.colGranularity !== null) {
        if (!isGranularity(src.colGranularity)) return { field: 'source.colGranularity', message: 'colGranularity 只能是 day / week / month / quarter / year' };
        if (!isDateType(fieldValueType(colField))) return { field: 'source.colGranularity', message: `字段「${colField.name}」不是日期类，不能指定粒度` };
      }
      return checkAggregate(src.aggregate, fields, 'source.aggregate');
    }
    default:
      return { field: 'source', message: `不支持的组件类型：${String(type)}` };
  }
}

/* ---------- 日期桶 ---------- */

const pad = (n: number): string => String(n).padStart(2, '0');

function keyToDate(key: string, g: DateGranularity): { y: number; m: number; d: number } | null {
  if (g === 'quarter') {
    const q = /^(\d{4})-Q([1-4])$/.exec(key);
    return q ? { y: Number(q[1]), m: (Number(q[2]) - 1) * 3 + 1, d: 1 } : null;
  }
  const m = g === 'year' ? /^(\d{4})$/.exec(key) : g === 'month' ? /^(\d{4})-(\d{2})$/.exec(key) : /^(\d{4})-(\d{2})-(\d{2})$/.exec(key);
  if (!m) return null;
  return { y: Number(m[1]), m: m[2] ? Number(m[2]) : 1, d: m[3] ? Number(m[3]) : 1 };
}

function toDateKey(y: number, m: number, d: number, g: DateGranularity): string {
  if (g === 'year') return String(y);
  if (g === 'month') return `${y}-${pad(m)}`;
  if (g === 'quarter') return `${y}-Q${Math.ceil(m / 3)}`;
  return `${y}-${pad(m)}-${pad(d)}`;
}

/** 下一个桶的键；键的形状不对时返回 null */
export function nextBucketKey(key: string, g: DateGranularity): string | null {
  const p = keyToDate(key, g);
  if (!p) return null;
  if (g === 'year') return toDateKey(p.y + 1, 1, 1, g);
  if (g === 'quarter') return toDateKey(p.m === 10 ? p.y + 1 : p.y, p.m === 10 ? 1 : p.m + 3, 1, g);
  if (g === 'month') return p.m === 12 ? toDateKey(p.y + 1, 1, 1, g) : toDateKey(p.y, p.m + 1, 1, g);
  const ms = Date.UTC(p.y, p.m - 1, p.d) + (g === 'week' ? 7 : 1) * 86400000;
  const dt = new Date(ms);
  return toDateKey(dt.getUTCFullYear(), dt.getUTCMonth() + 1, dt.getUTCDate(), g);
}

/** 桶键 → 选中这个桶内记录的规则（日期闭区间，桶边界与 §2.2 的分组一致） */
export function bucketFilter(fieldId: string, key: string, g: DateGranularity): FilterNode {
  const range = bucketRangeDates(key, g);
  return range ? { fieldId, op: 'is_between', value: range.start, value2: range.end } : { fieldId, op: 'eq', value: key };
}

/** 空集上的汇总结果：§2.2 规定 sum / count 类是 0，其余（平均 / 最值 / 中位数 / 标准差 / 极差）没有定义为 null */
export function aggregateOfEmpty(fn: string): AggregateValue {
  return fn === 'sum' || fn === 'count' || fn === 'empty' || fn === 'distinct' || fn === 'checked' || fn === 'unchecked' ? 0 : null;
}

/* ---------- 分组点 ---------- */

interface ResolvedAggregate extends StatsAggregate {
  field: Field;
}

function resolveAggregate(agg: StatsAggregate | undefined, fields: Field[]): ResolvedAggregate {
  const fieldId = agg?.fieldId ?? '';
  const fn = agg?.fn ?? 'count';
  return { fieldId, fn, field: fields.find((f) => f.id === fieldId) ?? fields[0]! };
}

/** 过滤出 source.filter 命中的记录（没有筛选就是全部） */
export function filterRows(rows: RecordItem[], filter: FilterGroup | null | undefined, fields: Field[], timeZone: string, nowMs = Date.now(), userId?: string): RecordItem[] {
  if (!filter || filter.children.length === 0) return rows;
  const ctx = { fields, timeZone, nowMs, userId };
  return rows.filter((row) => matchesFilter(row, filter, ctx));
}

/**
 * 分组 + 汇总 → 图表的点。组的顺序按 §2.2（选项按选项顺序、日期桶与文本升序、空值组最后），
 * 多选分组时一条记录在每个含它的组里各算一次。
 */
function computeAxis(
  rows: RecordItem[], fields: Field[], groupField: Field, s: ChartSource | SeriesSource, timeZone: string, dateKeyed: boolean,
) {
  const { groupBy, aggregate } = s;
  const spec = { fieldId: groupField.id, granularity: groupBy.granularity ?? 'day' };
  const { field: aggField, fn } = resolveAggregate(aggregate, fields);
  const defs = dedupeByKey(allGroupDefs(rows, groupField, spec, timeZone, false));
  const byKey = new Map<string | null, RecordItem[]>();
  for (const row of rows) {
    for (const key of new Set(groupKeysOf(row, groupField, spec, timeZone))) {
      const list = byKey.get(key);
      if (list) list.push(row);
      else byKey.set(key, [row]);
    }
  }
  const points = defs.map((def) => {
    const members = byKey.get(def.key) ?? [];
    return { key: def.key, label: def.label, color: def.color,
      filter: groupField.type === 'rollup' || groupField.type === 'conditionalRollup' ? null : def.filter,
      count: members.length, agg: aggregateValues(members, aggField, fn) };
  });
  return { points: limitPoints(sortPoints(points, s.sort, dateKeyed), s.limit, dateKeyed), byKey };
}

/** 横轴与系列字段按每条记录的所有取值组合分组。 */
function computeChartSeries(rows: RecordItem[], fields: Field[], s: ChartSource | SeriesSource, timeZone: string, type: WidgetType): PointsData {
  const specs = [s.groupBy, ...(s.seriesBy ?? [])];
  const dimensions = specs.map((spec) => fields.find((f) => f.id === spec.fieldId));
  if (dimensions.some((f) => !f)) return { points: [], series: [], seriesTotal: 0 };
  const resolved = dimensions as Field[];
  // 分类轴用主汇总项确定一次排名。系列拆分及附加汇总不能单独截断分类。
  const dateKeyed = isDateType(fieldValueType(resolved[0]!));
  const nestedPie = type === 'pie' && s.seriesBy?.length === 1 && !s.additionalAggregates?.length;
  const axisTotals = nestedPie || !dateKeyed
    ? computeAxis(rows, fields, resolved[0]!, s, timeZone, dateKeyed).points
    : undefined;
  const axisOrder = axisTotals && new Map(axisTotals.map((p, i) => [p.key, i]));
  const groupSpecs = specs.map((g) => ({ ...g, granularity: g.granularity ?? 'day' as DateGranularity }));
  const defs = resolved.map((f, i) => new Map(allGroupDefs(rows, f, groupSpecs[i]!, timeZone, false).map((d) => [d.key, d])));
  const groups = new Map<string, { keys: (string | null)[]; rows: RecordItem[]; points: Map<string | null, RecordItem[]> }>();
  for (const row of rows) {
    let combinations: (string | null)[][] = [[]];
    for (let i = 1; i < resolved.length; i++) {
      const keys = [...new Set(groupKeysOf(row, resolved[i]!, groupSpecs[i]!, timeZone))];
      combinations = combinations.flatMap((prefix) => keys.map((key) => [...prefix, key]));
    }
    const axisKeys = [...new Set(groupKeysOf(row, resolved[0]!, groupSpecs[0]!, timeZone))].filter((key) => !axisOrder || axisOrder.has(key));
    if (!axisKeys.length) continue;
    for (const keys of combinations) {
      const id = JSON.stringify(keys);
      let group = groups.get(id);
      if (!group) { group = { keys, rows: [], points: new Map() }; groups.set(id, group); }
      for (const key of axisKeys) {
        const members = group.points.get(key) ?? [];
        members.push(row); group.points.set(key, members); group.rows.push(row);
      }
    }
  }
  const aggregates = [s.aggregate, ...(s.additionalAggregates ?? [])].map((a) => resolveAggregate(a, fields));
  const sorted = [...groups.entries()].sort(([ak, a], [bk, b]) => b.rows.length - a.rows.length || (ak < bk ? -1 : ak > bk ? 1 : 0));
  const series = sorted.flatMap(([, group]) => aggregates.map((aggregate, aggregateIndex) => ({ group, aggregate, aggregateIndex })))
    .slice(0, 50).map(({ group, aggregate: { field: aggField, fn }, aggregateIndex }) => {
    const dimensions = group.keys.map((key, i) => {
      const def = defs[i + 1]!.get(key);
      const derived = resolved[i + 1]!.type === 'rollup' || resolved[i + 1]!.type === 'conditionalRollup';
      return { key, label: def?.label == null ? null : String(def.label), color: def?.color ?? null, filter: derived ? null : def?.filter ?? null };
    });
    let points: ChartPoint[] = [...group.points].map(([key, members]) => {
      const def = defs[0]!.get(key);
      const derived = resolved[0]!.type === 'rollup' || resolved[0]!.type === 'conditionalRollup';
      return { key, label: def?.label ?? key, color: def?.color ?? null, filter: derived ? null : def?.filter ?? null,
        count: members.length, agg: aggregateValues(members, aggField, fn) };
    });
    if (axisOrder) points.sort((a, b) => axisOrder.get(a.key)! - axisOrder.get(b.key)!);
    else points = sortPoints(points, s.sort, dateKeyed);
    return { dimensions, points, aggregateIndex };
  });
  if ((type === 'line' || type === 'area') && isDateType(fieldValueType(resolved[0]!))) {
    const keys = series.flatMap((g) => g.points.flatMap((p) => p.key ? [p.key] : [])).sort();
    const range = s as SeriesSource;
    const from = range.from ?? keys[0];
    const to = range.to ?? keys.at(-1);
    for (const group of series) group.points = fillBuckets(group.points.sort((a, b) => (a.key ?? '\uffff').localeCompare(b.key ?? '\uffff')),
      s.groupBy.granularity ?? 'day', { fieldId: s.groupBy.fieldId, fn: aggregates[group.aggregateIndex]!.fn }, from, to);
  }
  return { points: [], series, seriesTotal: sorted.length * aggregates.length, ...(axisTotals && (type !== 'pie' || nestedPie) ? { axisTotals } : {}) };
}

function dedupeByKey<T extends { key: string | null }>(items: T[]): T[] {
  const seen = new Set<string | null>();
  return items.filter((item) => (seen.has(item.key) ? false : (seen.add(item.key), true)));
}

/** 空值组（key 为 null）是否单独拿出来排最后 */
function splitEmpty(points: ChartPoint[]): { rest: ChartPoint[]; empty: ChartPoint[] } {
  return { rest: points.filter((p) => p.key !== null), empty: points.filter((p) => p.key === null) };
}

// 与服务端 UTF-8 字符串比较一致，按 Unicode 码点而非浏览器语言环境排序。
function compareText(a: string, b: string): number {
  for (let i = 0; i < a.length && i < b.length; i++) {
    const delta = a.codePointAt(i)! - b.codePointAt(i)!;
    if (delta) return delta;
  }
  return a.length - b.length;
}

/** 按 §2.7 排序：日期粒度固定按键升序；其余 value_desc（默认）/ value_asc（null 恒排最后）/ label / key；空值组恒在最后 */
export function sortPoints(points: ChartPoint[], sort: ChartSort | undefined, dateKeyed: boolean): ChartPoint[] {
  const { rest, empty } = splitEmpty(points);
  let sorted: ChartPoint[];
  if (dateKeyed) {
    sorted = [...rest].sort((a, b) => compareText(String(a.key), String(b.key)));
  } else {
    const byAgg = (dir: number) => [...rest].sort((a, b) => {
      if (a.agg === null && b.agg === null) return 0;
      if (a.agg === null) return 1;
      if (b.agg === null) return -1;
      const av = typeof a.agg === 'number' ? a.agg : Date.parse(a.agg);
      const bv = typeof b.agg === 'number' ? b.agg : Date.parse(b.agg);
      return ((av || 0) - (bv || 0)) * dir;
    });
    switch (sort ?? 'value_desc') {
      case 'value_asc':
        sorted = byAgg(1);
        break;
      case 'label':
        sorted = [...rest].sort((a, b) => compareText(String(a.label), String(b.label)));
        break;
      case 'key':
        sorted = [...rest].sort((a, b) => compareText(String(a.key), String(b.key)));
        break;
      default:
        sorted = byAgg(-1);
    }
  }
  return [...sorted, ...empty];
}

/** 取前 N（默认 50，最大 200）；日期粒度下不截断 */
export function limitPoints(points: ChartPoint[], limit: number | undefined, dateKeyed: boolean): ChartPoint[] {
  if (dateKeyed) return points;
  const n = Math.min(Math.max(1, Math.floor(limit ?? DEFAULT_CHART_LIMIT) || DEFAULT_CHART_LIMIT), 200);
  return points.length > n ? points.slice(0, n) : points;
}

/** 补桶最多补这么多格，避免起止桶键写错时死循环 */
export const MAX_FILLED_BUCKETS = 2000;

/**
 * 折线 / 面积：按桶键把中间缺的桶补上（count 为 0，汇总取空集的值）。
 * 范围优先用 from / to，否则取数据里实际的起止桶；空值组照旧排在最后。
 */
export function fillBuckets(
  points: ChartPoint[], g: DateGranularity, template: { fieldId: string; fn: string }, from?: string | null, to?: string | null,
): ChartPoint[] {
  const { rest, empty } = splitEmpty(points);
  const keys = rest.map((p) => p.key as string);
  const start = from ? normalizeBucketKey(from, g) : keys[0];
  const end = to ? normalizeBucketKey(to, g) : keys.at(-1);
  if (!start || !end || start > end) return empty;
  const byKey = new Map(rest.map((p) => [p.key, p]));
  const out: ChartPoint[] = [];
  let key: string | null = start;
  for (let i = 0; key !== null && i < MAX_FILLED_BUCKETS && key <= end; i += 1) {
    const existing = byKey.get(key);
    out.push(existing ?? { key, label: key, color: null, filter: bucketFilter(template.fieldId, key, g), count: 0, agg: aggregateOfEmpty(template.fn) });
    key = nextBucketKey(key, g);
  }
  return [...out, ...empty];
}

/* ---------- 组件数据计算 ---------- */

export interface ComputeInput {
  type: WidgetType;
  source: WidgetSource;
  /** 这张表筛选前的全部记录 */
  rows: RecordItem[];
  fields: Field[];
  timeZone: string;
  userId?: string;
  nowMs?: number;
}

const DEFAULT_CHART_LIMIT = 50;
const DEFAULT_TABLE_LIMIT = 10;

/** 算一个组件的数据；数据源已经过校验（字段缺失时按空处理，不会抛错） */
export function computeWidgetData(input: ComputeInput): WidgetData {
  const { type, fields, timeZone } = input;
  const src = input.source;
  if (type === 'text') return null;
  if (type === 'metric' || type === 'gauge') {
    const s = src as MetricSource;
    const rows = filterRows(input.rows, s.filter, fields, timeZone, input.nowMs, input.userId);
    if (isAggregateFormula(s.aggregate)) return { value: computeAggFormula(s.aggregate, rows, fields) };
    const { field, fn } = resolveAggregate(s.aggregate, fields);
    return { value: aggregateValues(rows, field, fn) };
  }
  if (type === 'table' || type === 'scatter') {
    return computeTable(input.rows, fields, src as TableSource, timeZone, input.nowMs, input.userId);
  }
  if (type === 'pivot') {
    return computePivot(input.rows, fields, src as PivotSource, timeZone, input.nowMs, input.userId);
  }
  const s = src as ChartSource | SeriesSource;
  const rows = filterRows(input.rows, s.filter, fields, timeZone, input.nowMs, input.userId);
  const groupField = fields.find((f) => f.id === s.groupBy?.fieldId);
  if (s.seriesBy?.length) return computeChartSeries(rows, fields, s, timeZone, type);
  if (!groupField) return { points: [] };
  const dateKeyed = isDateType(fieldValueType(groupField));
  const { points, byKey } = computeAxis(rows, fields, groupField, s, timeZone, dateKeyed);
  // 未拆系列时，附加指标复用主轴选中的相同分类，包括没有记录的选项。
  const project = (aggregate: StatsAggregate, index: number) => {
    const { field, fn } = resolveAggregate(aggregate, fields);
    const values = index === 0 ? points : points.map((p) => ({ ...p, agg: aggregateValues(byKey.get(p.key) ?? [], field, fn) }));
    if (!dateKeyed || (type !== 'line' && type !== 'area')) return values;
    const { from, to } = s as SeriesSource;
    return fillBuckets(values, s.groupBy.granularity ?? 'day', { fieldId: groupField.id, fn }, from, to);
  };
  if (!s.additionalAggregates?.length) return { points: project(s.aggregate, 0) };
  const series = [s.aggregate, ...s.additionalAggregates].map((aggregate, aggregateIndex) => ({
    dimensions: [], aggregateIndex, points: project(aggregate, aggregateIndex),
  }));
  return { points: [], series, seriesTotal: series.length, ...(!dateKeyed && type !== 'pie' ? { axisTotals: points } : {}) };
}

function computeTable(rows: RecordItem[], fields: Field[], s: TableSource, timeZone: string, nowMs?: number, userId?: string): WidgetData {
  const filtered = filterRows(rows, s.filter, fields, timeZone, nowMs, userId);
  const sort = s.sort ?? [];
  const indexed = filtered.map((row, i) => ({ row, i }));
  indexed.sort((a, b) => compareBySort(a.row, b.row, sort, { fields }) || a.i - b.i);
  const limit = Math.min(Math.max(1, Math.floor(s.limit ?? DEFAULT_TABLE_LIMIT) || DEFAULT_TABLE_LIMIT), 100);
  return { records: indexed.slice(0, limit).map((e) => e.row), total: filtered.length };
}

function computePivot(rows: RecordItem[], fields: Field[], s: PivotSource, timeZone: string, nowMs?: number, userId?: string): WidgetData {
  const filtered = filterRows(rows, s.filter, fields, timeZone, nowMs, userId);
  const rowField = fields.find((f) => f.id === s.rowFieldId);
  const colField = fields.find((f) => f.id === s.colFieldId);
  const { field: aggField, fn } = resolveAggregate(s.aggregate, fields);
  if (!rowField || !colField) return { columns: [], rows: [] };
  const rowSpec = { fieldId: rowField.id, granularity: 'day' as DateGranularity };
  const colGranularity = s.colGranularity ?? 'day';
  const colSpec = { fieldId: colField.id, granularity: isDateType(fieldValueType(colField)) ? colGranularity : ('day' as DateGranularity) };
  const rowDefs = dedupeByKey(allGroupDefs(filtered, rowField, rowSpec, timeZone, false));
  const colDefs = dedupeByKey(allGroupDefs(filtered, colField, colSpec, timeZone, false));
  const rowKeys = new Map<RecordItem, (string | null)[]>();
  const colKeys = new Map<RecordItem, (string | null)[]>();
  for (const row of filtered) {
    rowKeys.set(row, [...new Set(groupKeysOf(row, rowField, rowSpec, timeZone))]);
    colKeys.set(row, [...new Set(groupKeysOf(row, colField, colSpec, timeZone))]);
  }
  const columns = colDefs.map((d) => ({ key: d.key, label: d.label, color: d.color,
    filter: colField.type === 'rollup' || colField.type === 'conditionalRollup' ? null : d.filter }));
  // 合计按明细重算：行合计 = 这一行的全部记录，列合计 = 这一列的全部记录，总计 = 筛选后的全部记录
  const grand = aggregateValues(filtered, aggField, fn);
  // 只有选项、没有明细的整行或整列合计为 null。缺少的单元格仍按空组规则取值。
  const total = (members: RecordItem[]) => members.length ? aggregateValues(members, aggField, fn) : null;
  const colTotals = colDefs.map((cd) => total(filtered.filter((row) => colKeys.get(row)!.includes(cd.key))));
  const rowsOut = rowDefs.map((rd) => {
    const members = filtered.filter((row) => rowKeys.get(row)!.includes(rd.key));
    const values: Record<string, AggregateValue> = {};
    for (const cd of colDefs) {
      const cell = members.filter((row) => colKeys.get(row)!.includes(cd.key));
      values[cd.key ?? ''] = aggregateValues(cell, aggField, fn);
    }
    return { key: rd.key, label: rd.label, color: rd.color, count: members.length,
      filter: rowField.type === 'rollup' || rowField.type === 'conditionalRollup' ? null : rd.filter, values,
      total: total(members) };
  });
  return {
    columns,
    rows: rowsOut.map(({ total: _total, ...row }) => row),
    totals: { row: rowsOut.map((r) => r.total), col: colTotals, grand },
  };
}

/* ---------- 透视表合计（前端算） ---------- */

/** 可加的函数：求和 / 计数类。合计现在由服务端按明细重算（预览同规则，见 computePivot）；只在老数据没有 totals 时才用 pivotTotals 按格求和 */
export function isAdditiveFn(fn: string): boolean {
  return fn === 'sum' || fn === 'count' || fn === 'empty' || fn === 'distinct' || fn === 'checked' || fn === 'unchecked';
}

/** 各行 / 各列 / 总计的和；单元格里没有数字（null）按 0 计 */
export function pivotTotals(data: PivotData): { row: number[]; col: number[]; grand: number } {
  const col = data.columns.map(() => 0);
  const row = data.rows.map((r) => {
    let sum = 0;
    data.columns.forEach((c, i) => {
      const v = r.values[c.key ?? ''];
      if (typeof v === 'number') {
        sum += v;
        col[i] = (col[i] ?? 0) + v;
      }
    });
    return sum;
  });
  return { row, col, grand: col.reduce((a, b) => a + b, 0) };
}

/* ---------- 展示文本 ---------- */

const grouping = (n: number, digits: number): string => n.toLocaleString('zh-CN', { minimumFractionDigits: digits, maximumFractionDigits: digits });

/** 千分位；precision 为空时最多保留 2 位小数并去掉末尾的 0 */
export function formatNumberSep(n: number, precision?: number): string {
  if (!Number.isFinite(n)) return '-';
  if (precision !== undefined) return grouping(n, precision);
  return n.toLocaleString('zh-CN', { maximumFractionDigits: 2 });
}

/**
 * 坐标轴刻度的格式化函数：整条轴用同一个单位（万 / 亿），避免最大值刚好过万时出现「1万」和「8000」混排。
 * 门槛取 5 万 / 5 亿而不是 1 万 / 1 亿：刻度至少是最大值的 1/5，这样换算后不会出现「0.2万」这种比原数还难读的刻度。
 * 带显示格式时只换算刻度文字（合同 F1：百分比 / 进度 ×100，货币加符号），数据点仍是原值。
 */
export function axisTickFormatter(max: number, display?: NumberDisplay | null): (v: number) => string {
  const scaled = display ? axisScaleOf(display) : null;
  const prefix = display?.format === 'currency' ? display.symbol : '';
  const suffix = display && (display.format === 'percent' || display.format === 'progress') ? '%' : '';
  const top = scaled ? scaled(max) : max;
  const unit = top >= 5e8 ? 1e8 : top >= 5e4 ? 1e4 : 1;
  const unitSuffix = unit === 1e8 ? '亿' : unit === 1e4 ? '万' : '';
  return (v) => {
    const value = scaled ? scaled(v) : v;
    if (value === 0) return prefix ? prefix + '0' : '0';
    const n = value / unit;
    const text = unit === 1 ? formatNumberSep(n, Math.abs(n - Math.round(n)) < 1e-9 ? 0 : 2) : trimZero(n.toFixed(1)) + unitSuffix;
    return prefix + text + suffix;
  };
}

/** 显示格式对刻度的换算：百分比与进度把原值换成百分数，其余不动 */
function axisScaleOf(display: NumberDisplay): (v: number) => number {
  if (display.format === 'percent') return (v) => v * 100;
  if (display.format === 'progress') return (v) => (v / display.max) * 100;
  return (v) => v;
}

/** 坐标轴 / 图例用的短数字：1.2万、3.5亿 */
export function compactNumber(n: number): string {
  const abs = Math.abs(n);
  if (abs >= 1e8) return `${trimZero((n / 1e8).toFixed(1))}亿`;
  if (abs >= 1e4) return `${trimZero((n / 1e4).toFixed(1))}万`;
  return trimZero(n.toFixed(Math.abs(n - Math.round(n)) < 1e-9 ? 0 : 2));
}

function trimZero(s: string): string {
  return s.includes('.') ? s.replace(/\.?0+$/, '') : s;
}

export type AggregateNumberFormat = {
  format: NumberDisplay['format'] | 'formula';
  precision?: number;
  symbol?: string;
  max?: number;
};

/** 公开投影只需要这一小组显示参数，无需字段 ID、表达式、关联或筛选定义。 */
export function aggregateNumberFormat(field: Field | undefined, fn: string | undefined, schema?: Table[]): AggregateNumberFormat {
  if (!fn || ['count', 'empty', 'distinct', 'checked', 'unchecked'].includes(fn)) return { format: 'number', precision: 0 };
  const display = field && numberDisplayOf(field, schema);
  if (display && display.format !== 'number') {
    const { format, precision, symbol, max } = statDisplayOf(display, fn);
    return { format, precision, ...(format === 'currency' ? { symbol } : {}),
      ...(format === 'progress' || format === 'rating' ? { max } : {}) };
  }
  const source = field && (field.type === 'rollup' || field.type === 'conditionalRollup') &&
    field.options?.agg && NUMERIC_ROLLUP_AGGS.includes(field.options.agg)
    ? rollupSourceField(field, schema) : field;
  const precision = source?.type === 'number' ? source.options?.precision : undefined;
  return { format: 'number', precision: ['avg', 'median', 'std_dev'].includes(fn) ? Math.max(2, precision ?? 0) : precision };
}

export function formatAggregateNumber(value: number, display?: AggregateNumberFormat): string {
  if (!display || display.format === 'number') return formatNumberSep(value, display?.precision);
  if (display.format === 'formula') return formatFormulaValue(value);
  const numeric = numberDisplayOf({ type: 'number', options: { ...display, format: display.format } });
  return numeric ? formatByDisplay(numeric, value, groupedText) : formatNumberSep(value);
}

/**
 * 汇总值 → 文本：数字按千分位（计数类不带小数；求和 / 最值按字段精度；平均保留 2 位），时间给到分。
 * 列配了货币 / 百分比 / 进度 / 评分时按同一显示口径带千分位写（合同 F1）；schema 是当前可见的表，
 * 汇总列继承来源格式时要靠它。
 */
export function formatAggregate(value: AggregateValue, field: Field | undefined, fn: string | undefined, timeZone: string, schema?: Table[]): string {
  if (value === null || value === undefined) return '-';
  if (typeof value === 'number') {
    return formatAggregateNumber(value, aggregateNumberFormat(field, fn, schema));
  }
  if (!field) return value;
  return isDateType(fieldValueType(field)) && fieldValueType(field) !== 'date' ? formatDateTime(value, timeZone) : value.slice(0, 10);
}

/** 聚合公式的结果：按千分位，最多保留 4 位小数（商、比例这类没有字段精度可依） */
export function formatFormulaValue(value: AggregateValue): string {
  return typeof value === 'number' && Number.isFinite(value) ? value.toLocaleString('zh-CN', { maximumFractionDigits: 4 }) : '-';
}

/** 桶键在坐标轴上的短标签：月 → 11月，日 / 周 → 11/05，年 → 2026 */
export function bucketLabel(key: string, g: DateGranularity, withYear = false): string {
  if (g === 'year') return key;
  if (g === 'quarter') return withYear ? key.replace('-Q', '年Q') : (key.split('-')[1] ?? key);
  const m = /^(\d{4})-(\d{2})(?:-(\d{2}))?$/.exec(key);
  if (!m) return key;
  if (g === 'month') return withYear ? `${m[1]}年${Number(m[2])}月` : `${Number(m[2])}月`;
  return withYear ? `${m[1]}/${m[2]}/${m[3]}` : `${Number(m[2])}/${m[3]}`;
}

function valueText(v: unknown): string {
  if (v === undefined || v === null || v === '') return '';
  if (v === true) return '是';
  if (v === false) return '否';
  if (Array.isArray(v)) return v.map((x) => valueText(x)).join('/');
  return String(v);
}

/** 一条筛选规则 → 「字段 算子 值」的短文本（选项给名字，相对日期给中文） */
export function describeRule(rule: FilterNode, fields: Field[]): string {
  if ('children' in rule) {
    const inner = rule.children.map((c) => describeRule(c, fields)).filter(Boolean);
    return inner.length > 1 ? `（${inner.join(rule.conj === 'or' ? ' 或 ' : ' 且 ')}）` : inner.join('');
  }
  const field = fields.find((f) => f.id === rule.fieldId);
  const name = field?.name ?? '已删除的字段';
  const op = OPERATOR_LABELS[rule.op as FilterOp] ?? rule.op;
  if (rule.op === 'is_within') return `${name} ${withinValueLabel(rule.value)}`;
  if (rule.op === 'is_empty' || rule.op === 'is_not_empty' || rule.op === 'is_checked' || rule.op === 'is_not_checked') return `${name} ${op}`;
  let value = rule.value;
  if (field && (field.type === 'singleSelect' || field.type === 'multiSelect')) {
    const names = (Array.isArray(value) ? value : [value]).map((id) => field.options?.choices?.find((c) => c.id === id)?.name ?? String(id));
    value = names.join('/');
  }
  const text = rule.op === 'is_between' ? `${valueText(value)} 至 ${valueText(rule.value2)}` : valueText(value);
  return `${name} ${op} ${text}`;
}

/** 整个筛选 → 一行文本，如「日期 本月 且 类型 等于 支出」；没有筛选返回空串 */
export function describeFilter(filter: FilterGroup | null | undefined, fields: Field[]): string {
  if (!filter || filter.children.length === 0) return '';
  return filter.children.map((c) => describeRule(c, fields)).join(filter.conj === 'or' ? ' 或 ' : ' 且 ');
}

/** 卡片标题旁的数据源提示：「收支流水 · 筛选 日期 本月」；text 组件没有 */
export function describeSource(type: WidgetType, source: WidgetSource, tableName: (tableId: string) => string | undefined, fields: Field[]): string {
  if (type === 'text') return '';
  const s = source as { tableId?: string; filter?: FilterGroup | null };
  const parts = [tableName(s.tableId ?? '') ?? ''];
  const f = describeFilter(s.filter, fields);
  if (f) parts.push(`筛选 ${f}`);
  return parts.filter(Boolean).join(' · ');
}

/** 各类组件的默认标题与默认大小 */
export const WIDGET_DEFAULTS: Record<WidgetType, { title: string; w: number; h: number; minW: number; minH: number }> = {
  metric: { title: '指标卡', w: 3, h: 2, minW: 2, minH: 2 },
  funnel: { title: '漏斗图', w: 6, h: 5, minW: 3, minH: 3 },
  gauge: { title: '仪表图', w: 6, h: 5, minW: 3, minH: 3 },
  radar: { title: '雷达图', w: 6, h: 5, minW: 3, minH: 3 },
  scatter: { title: '散点图', w: 6, h: 5, minW: 3, minH: 3 },
  bar: { title: '柱状图', w: 6, h: 4, minW: 3, minH: 3 },
  hbar: { title: '条形图', w: 6, h: 4, minW: 3, minH: 3 },
  pie: { title: '饼图', w: 4, h: 4, minW: 3, minH: 3 },
  line: { title: '折线图', w: 6, h: 4, minW: 3, minH: 3 },
  area: { title: '面积图', w: 6, h: 4, minW: 3, minH: 3 },
  table: { title: '表格', w: 4, h: 5, minW: 3, minH: 3 },
  pivot: { title: '透视表', w: 6, h: 5, minW: 4, minH: 3 },
  text: { title: '文本', w: 6, h: 2, minW: 2, minH: 1 },
};
