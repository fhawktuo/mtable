import type { FilterGroup, FilterNode, RecordItem, Table } from '../api/types.js';
import type {
  DashboardFilter, DashboardFilterKind, DashboardFilterState, DashboardFilterValue, DatePreset, FilterNotice,
  RelativeUnit, Widget, WidgetSource, WidgetType,
} from '../api/types-m2-dash.js';
import type { DateGranularity } from '../api/types-m2-views.js';
import { fieldValueType, cellValueOf, isDateType } from './fieldMeta.js';
import { DAY_MS, ymdInZone, zonedWallClockToMs } from './time.js';

export const PRESET_LABELS: Record<DatePreset, string> = {
  today: '今天', yesterday: '昨天', tomorrow: '明天', this_week: '本周', last_week: '上周',
  next_week: '下周', this_month: '本月', last_month: '上月', next_month: '下月',
  this_year: '本年', last_year: '去年',
};
export const GRAIN_LABELS: Record<DateGranularity, string> = { day: '日', week: '周', month: '月', quarter: '季', year: '年' };
export const UNIT_LABELS: Record<RelativeUnit, string> = {
  day: '天', week: '自然周', weekCalendar: '7 天', month: '月', monthCalendar: '自然月', year: '年', yearCalendar: '自然年',
};

export function filterOptionKey(value: DashboardFilterValue): string {
  if ('preset' in value) return JSON.stringify(['preset', value.preset]);
  if ('from' in value) return JSON.stringify(['range', value.from, value.to]);
  if ('direction' in value) return JSON.stringify(['relative', value.direction, value.count, value.unit, value.anchor, value.includeToday]);
  if ('grain' in value) return JSON.stringify(['grain', value.grain]);
  return JSON.stringify(['values', ...value.values]);
}

export function defaultFilterOptions(kind: DashboardFilterKind, bindings: Record<string, string>, tables: Table[]): DashboardFilterValue[] {
  if (kind === 'timeGrain') return (Object.keys(GRAIN_LABELS) as DateGranularity[]).map((grain) => ({ grain }));
  if (kind === 'select') {
    const names = new Set<string>();
    return tables.flatMap((t) => t.fields.filter((f) => f.id === bindings[t.id]).flatMap((f) => f.options?.choices ?? []))
      .filter((c) => { if (names.has(c.name)) return false; names.add(c.name); return true; })
      .map((c) => ({ values: [c.id] }));
  }
  const recent = (count: number, unit: 'day' | 'month'): DashboardFilterValue =>
    ({ direction: 'last', count, unit, anchor: 'today', includeToday: true });
  return [recent(7, 'day'), recent(30, 'day'), recent(1, 'month'),
    ...Object.keys(PRESET_LABELS).map((preset) => ({ preset: preset as DatePreset }))];
}

export function filterValueAllowed(kind: DashboardFilterKind, options: DashboardFilterValue[] | null | undefined, value: DashboardFilterValue | null): boolean {
  if (value == null) return true;
  if (typeof value !== 'object') return false;
  if ('offset' in value && value.offset !== undefined && !(Number.isInteger(value.offset) && Math.abs(value.offset) <= MAX_PERIOD_OFFSET)) return false;
  if (kind === 'select' && (!('values' in value) || !Array.isArray(value.values))) return false;
  if (kind === 'timeGrain' && (!('grain' in value) || !(value.grain in GRAIN_LABELS))) return false;
  if (kind === 'date' && !(('preset' in value && value.preset in PRESET_LABELS)
    || ('from' in value && typeof value.from === 'string' && typeof value.to === 'string')
    || ('direction' in value && ['last', 'next', 'this'].includes(value.direction) && typeof value.count === 'number' && value.unit in UNIT_LABELS))) return false;
  if (!options) return true;
  if (kind === 'select' && 'values' in value) {
    const ids = new Set(options.flatMap((o) => 'values' in o ? o.values : []));
    return value.values.every((id) => ids.has(id));
  }
  return options.some((o) => filterOptionKey(o) === filterOptionKey(value));
}

function dateAt(s: string): Date { return new Date(s + 'T00:00:00Z'); }
function iso(d: Date): string { return d.toISOString().slice(0, 10); }
function days(d: Date, n: number): Date { return new Date(d.getTime() + n * DAY_MS); }
function months(d: Date, n: number): Date {
  const first = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + n, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
  first.setUTCDate(Math.min(d.getUTCDate(), last));
  return first;
}
function floor(d: Date, unit: RelativeUnit): Date {
  if (unit === 'week') return days(d, -((d.getUTCDay() + 6) % 7));
  if (unit === 'month' || unit === 'monthCalendar') return new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1));
  if (unit === 'year' || unit === 'yearCalendar') return new Date(Date.UTC(d.getUTCFullYear(), 0, 1));
  return d;
}
function shift(d: Date, n: number, unit: RelativeUnit): Date {
  if (unit === 'day') return days(d, n);
  if (unit === 'week' || unit === 'weekCalendar') return days(d, n * 7);
  return months(d, n * (unit === 'year' || unit === 'yearCalendar' ? 12 : 1));
}

/** 周期翻页：可翻页的日期值（预设 / 自定义区间 / 相对时间）。 */
export type DateFilterValue = Extract<DashboardFilterValue, { preset: DatePreset } | { from: string } | { direction: string }>;
/** 一个自然周期；offset 是相对本期的偏移（本期 0、上期 -1）。 */
export interface Period { unit: 'week' | 'month' | 'year'; offset: number }
export const MAX_PERIOD_OFFSET = 120;
const PRESET_PERIOD: Partial<Record<DatePreset, [Period['unit'], number]>> = {
  this_week: ['week', 0], last_week: ['week', -1], next_week: ['week', 1],
  this_month: ['month', 0], last_month: ['month', -1], next_month: ['month', 1],
  this_year: ['year', 0], last_year: ['year', -1],
};
/** 周期值自带的基准偏移（上月 = -1）；不可翻页的值返回 null。 */
function periodBase(value: DashboardFilterValue): [Period['unit'], number] | null {
  if ('preset' in value) return PRESET_PERIOD[value.preset] ?? null;
  if ('direction' in value && value.direction === 'this' && (value.unit === 'week' || value.unit === 'month' || value.unit === 'year')) return [value.unit, 0];
  return null;
}
const valueOffset = (value: DashboardFilterValue): number => 'offset' in value ? value.offset ?? 0 : 0;

/** 是否翻过页（带非零 offset）。 */
export function periodShifted(value: DashboardFilterValue | null): boolean {
  return !!value && valueOffset(value) !== 0;
}

/** 当前落在哪个周期；今天 / 最近 N 天 / 自定义区间 / 滚动周月年不可翻页，返回 null。 */
export function periodOf(value: DashboardFilterValue): Period | null {
  const base = periodBase(value);
  return base ? { unit: base[0], offset: base[1] + valueOffset(value) } : null;
}

/** 去掉翻页偏移：默认值、自定义选项落库前都不带 offset。 */
export function stripPeriodOffset<T extends DashboardFilterValue>(value: T): T {
  if (!('offset' in value) || value.offset === undefined) return value;
  const copy: Record<string, unknown> = { ...value };
  delete copy.offset;
  return copy as T;
}

/** 往前 / 往后翻 n 个周期（delta 负数往前），超出 ±120 时停在边界；不可翻页的值原样返回。 */
export function shiftPeriod(value: DashboardFilterValue, delta: number): DashboardFilterValue {
  const base = periodBase(value);
  const period = periodOf(value);
  if (!base || !period) return value;
  const offset = Math.max(-MAX_PERIOD_OFFSET, Math.min(MAX_PERIOD_OFFSET, period.offset + delta)) - base[1];
  const plain = stripPeriodOffset(value);
  return offset === 0 ? plain : ({ ...plain, offset } as DashboardFilterValue);
}

/** 周期对应的闭区间（周一到周日 / 1 日到月末 / 1 月 1 日到 12 月 31 日）。 */
export function periodRange(period: Period, today: string): [string, string] {
  return dateWindow({ direction: 'this', count: 1, unit: period.unit, anchor: 'today', includeToday: false, offset: period.offset }, today);
}

/** 周期的显示名：月 2026年10月 / 周 2026年第45周 / 年 2025年。 */
export function periodLabel(period: Period, today: string): string {
  const start = dateAt(periodRange(period, today)[0]);
  if (period.unit === 'month') return start.getUTCFullYear() + '年' + (start.getUTCMonth() + 1) + '月';
  if (period.unit === 'year') return start.getUTCFullYear() + '年';
  // ISO 周数：以本周四所在的年份和第几周为准
  const thursday = days(start, 3);
  const week = 1 + Math.round((thursday.getTime() - Date.UTC(thursday.getUTCFullYear(), 0, 4)) / (7 * DAY_MS));
  return thursday.getUTCFullYear() + '年第' + week + '周';
}

/** 使用日历日运算，避免夏令时改变日期边界。 */
export function dateWindow(value: Extract<DashboardFilterValue, { preset: DatePreset } | { from: string } | { direction: string }>, today: string): [string, string] {
  const d = dateAt(today);
  if ('from' in value) return [value.from, value.to];
  if ('preset' in value) {
    const p = value.preset;
    if (p === 'today' || p === 'yesterday' || p === 'tomorrow') {
      const s = iso(days(d, p === 'yesterday' ? -1 : p === 'tomorrow' ? 1 : 0));
      return [s, s];
    }
    const unit: RelativeUnit = p.endsWith('week') ? 'week' : p.endsWith('month') ? 'month' : 'year';
    const start = shift(floor(d, unit), (p.startsWith('last') ? -1 : p.startsWith('next') ? 1 : 0) + valueOffset(value), unit);
    return [iso(start), iso(days(shift(start, 1, unit), -1))];
  }
  if (value.direction === 'this') {
    const start = shift(floor(d, value.unit), valueOffset(value), value.unit);
    return [iso(start), iso(days(shift(start, 1, value.unit), -1))];
  }
  if (value.direction === 'last') return [iso(shift(d, -value.count, value.unit)), iso(value.includeToday ? d : days(d, -1))];
  return [iso(d), iso(days(shift(d, value.count, value.unit), -1))];
}

export function localToday(): string { return ymdInZone(Date.now(), Intl.DateTimeFormat().resolvedOptions().timeZone); }

/** 值的显示文字。翻页后的周期值显示解析出的具体周期（2026年10月），today 为浏览器时区的今天。 */
export function filterSummary(value: DashboardFilterValue | null, filter: Pick<DashboardFilter, 'kind' | 'bindings'>, tables: Table[], today: string = localToday()): string {
  if (!value) return filter.kind === 'date' ? '全部时间' : '未选择';
  const period = filter.kind === 'date' && valueOffset(value) !== 0 ? periodOf(value) : null;
  if (period) return periodLabel(period, today);
  if ('preset' in value) return PRESET_LABELS[value.preset] ?? '日期范围';
  if ('from' in value) return value.from + ' ~ ' + value.to;
  if ('direction' in value) {
    const range = value.direction === 'this' ? '本' + UNIT_LABELS[value.unit] : (value.direction === 'last' ? '最近 ' : '未来 ') + value.count + ' ' + UNIT_LABELS[value.unit];
    return range + (value.anchor === 'lastDateInData' ? '（数据最后一天）' : value.anchor === 'firstDateInData' ? '（数据第一天）' : '') + (!value.includeToday && value.direction === 'last' ? '（不含当天）' : '');
  }
  if ('grain' in value) return '按' + GRAIN_LABELS[value.grain];
  const choices = tables.flatMap((t) => t.fields.filter((f) => Object.values(filter.bindings).includes(f.id)).flatMap((f) => f.options?.choices ?? []));
  return value.values.map((id) => choices.find((c) => c.id === id)?.name ?? id).join('、') || '未选择';
}

export interface EffectiveFilter {
  filter: FilterGroup | null;
  grain: DateGranularity | null;
  notFiltered: FilterNotice | null;
  needsValue: { filterId: string; filterLabel: string } | null;
}

export function effectiveDashboardFilter(input: {
  filters: DashboardFilter[]; state: DashboardFilterState; widget: Widget; tableId: string;
  tables: Table[]; rows: RecordItem[]; timeZone: string; nowMs?: number; anchors?: Record<string, string | null>;
}): EffectiveFilter {
  const { filters, state, widget, tableId, tables, rows, timeZone } = input;
  const children: FilterNode[] = [];
  const out: EffectiveFilter = { filter: null, grain: null, notFiltered: null, needsValue: null };
  const now = input.nowMs ?? Date.now();
  for (const f of filters) {
    const requested = Object.hasOwn(state, f.id) ? state[f.id] ?? null : f.value;
    const value = filterValueAllowed(f.kind, f.options, requested) ? requested : f.value;
    if ((!value || ('values' in value && !value.values.length)) && !f.required) continue;
    const notice = (reason: FilterNotice['reason']): FilterNotice => ({ reason, filterId: f.id, filterLabel: f.label });
    if (f.appliesTo.mode === 'some' && !f.appliesTo.widgetIds.includes(widget.id)) {
      out.notFiltered ??= notice('excluded');
      continue;
    }
    if (f.kind === 'timeGrain') {
      const source = widget.source as { colFieldId?: string; groupBy?: { fieldId: string } };
      const fieldId = widget.type === 'pivot' ? source.colFieldId : source.groupBy?.fieldId;
      const field = tables.find((t) => t.id === tableId)?.fields.find((x) => x.id === fieldId);
      const eligible = !!field && isDateType(fieldValueType(field)) && (widget.type === 'line' || widget.type === 'area' || widget.type === 'pivot');
      if (!eligible) { out.notFiltered = notice('noGrain'); continue; }
      if (value && 'grain' in value) out.grain = value.grain;
      else if (f.required) out.needsValue ??= { filterId: f.id, filterLabel: f.label };
      continue;
    }
    const field = tables.find((t) => t.id === tableId)?.fields.find((x) => x.id === f.bindings[tableId]);
    if (!field) {
      if (!out.notFiltered || out.notFiltered.reason === 'excluded') out.notFiltered = notice('noDateField');
      continue;
    }
    if (!value || ('values' in value && !value.values.length)) {
      if (f.required) out.needsValue ??= { filterId: f.id, filterLabel: f.label };
      continue;
    }
    if (f.kind === 'date' && ('preset' in value || 'from' in value || 'direction' in value)) {
      let anchor = ymdInZone(now, timeZone);
      if ('direction' in value && value.anchor !== 'today') {
        if (input.anchors && Object.hasOwn(input.anchors, f.id)) {
          const resolved = input.anchors[f.id];
          if (!resolved) {
            children.push({ conj: 'and', children: [{ fieldId: field.id, op: 'is_empty' }, { fieldId: field.id, op: 'is_not_empty' }] });
            continue;
          }
          anchor = resolved;
        } else {
        const dates = rows.map((r) => cellValueOf(r, field)).filter((v): v is string => typeof v === 'string' && !!v)
          .map((v) => fieldValueType(field) === 'date' ? v.slice(0, 10) : ymdInZone(Date.parse(v), timeZone)).sort();
        if (!dates.length) {
          children.push({ conj: 'and', children: [{ fieldId: field.id, op: 'is_empty' }, { fieldId: field.id, op: 'is_not_empty' }] });
          continue;
        }
        anchor = value.anchor === 'lastDateInData' ? dates[dates.length - 1]! : dates[0]!;
        }
      }
      const [from, to] = dateWindow(value, anchor);
      if (fieldValueType(field) === 'date') children.push({ fieldId: field.id, op: 'is_between', value: from, value2: to });
      else {
        const toDay = days(dateAt(to), 1);
        const start = dateAt(from);
        const midnight = (d: Date) => zonedWallClockToMs(d.getUTCFullYear(), d.getUTCMonth() + 1, d.getUTCDate(), 0, 0, 0, timeZone);
        children.push({ fieldId: field.id, op: 'is_between', value: new Date(midnight(start)).toISOString(), value2: new Date(midnight(toDay) - 1).toISOString() });
      }
    } else if (f.kind === 'select' && 'values' in value) {
      const all = tables.flatMap((t) => t.fields.filter((x) => Object.values(f.bindings).includes(x.id)).flatMap((x) => x.options?.choices ?? []));
      const names = value.values.map((id) => all.find((c) => c.id === id)?.name);
      const ids = (field.options?.choices ?? []).filter((c) => value.values.includes(c.id) || names.includes(c.name)).map((c) => c.id);
      children.push(ids.length ? { fieldId: field.id, op: field.type === 'singleSelect' ? 'in' : 'contains', value: ids }
        : { conj: 'and', children: [{ fieldId: field.id, op: 'is_empty' }, { fieldId: field.id, op: 'is_not_empty' }] });
    }
  }
  if (children.length) out.filter = { conj: 'and', children };
  return out;
}

export function filteredWidgetSource(source: WidgetSource, type: WidgetType, effective: EffectiveFilter): WidgetSource {
  if (type === 'text') return source;
  const s = source as Exclude<WidgetSource, { text: string }>;
  const filter = effective.filter && s.filter?.children.length ? { conj: 'and' as const, children: [s.filter, effective.filter] } : effective.filter ?? s.filter;
  let result = { ...s, ...(filter ? { filter } : {}) };
  if (effective.grain && (type === 'line' || type === 'area') && 'groupBy' in result) {
    result = { ...result, groupBy: { ...result.groupBy, granularity: effective.grain }, from: null, to: null } as typeof result;
  } else if (effective.grain && type === 'pivot' && 'colFieldId' in result) {
    result = { ...result, colGranularity: effective.grain };
  }
  return result;
}
