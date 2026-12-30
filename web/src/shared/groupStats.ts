import type { Field, FieldType, FilterNode, RecordItem } from '../api/types.js';
import type { DateGranularity, GroupSpec, GroupValue, StatsAggregate, StatsGroup, SummaryFn } from '../api/types-m2-views.js';
import type { PaletteColorKey } from '../theme/palette.js';
import { isEmptyValue } from './filterEval.js';
import { cellValueOf, fieldValueType } from './fieldMeta.js';
import { DAY_MS, parseDateValue, zonedParts } from './time.js';

/**
 * 分组与汇总（合同 §2.2）的纯逻辑：mock 服务端算 /stats、/kanban、分组列表，
 * 前端只用其中的 key 规则对齐 recordGroups。没有任何 IO，方便单测。
 */

export const SUMMARY_FNS: readonly SummaryFn[] = [
  'count', 'empty', 'distinct', 'sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range', 'checked', 'unchecked', 'earliest', 'latest',
];

/** 数字字段（含按结果类型开放的数字公式、数字汇总）可用的数值函数；median / std_dev / range 是 P4 新增，总体口径 */
export const NUMERIC_SUMMARY_FNS: readonly SummaryFn[] = ['sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range'];

const GRANULARITIES: readonly DateGranularity[] = ['day', 'week', 'month', 'quarter', 'year'];

export function isSummaryFn(v: unknown): v is SummaryFn {
  return typeof v === 'string' && (SUMMARY_FNS as readonly string[]).includes(v);
}

export function isGranularity(v: unknown): v is DateGranularity {
  return typeof v === 'string' && (GRANULARITIES as readonly string[]).includes(v);
}

const DATE_TYPES: readonly FieldType[] = ['date', 'dateTime', 'createdAt', 'updatedAt'];

/** 某字段类型可用的汇总函数（白名单）；关联 / 汇总类不参与统计（合同 API-M7，与后端口径一致） */
export function summaryFnsForType(type: FieldType): SummaryFn[] {
  if (type === 'link' || type === 'rollup' || type === 'conditionalRollup') return [];
  const out: SummaryFn[] = ['count', 'empty', 'distinct'];
  if (type === 'number' || type === 'autoNumber') out.push(...NUMERIC_SUMMARY_FNS);
  if (type === 'checkbox') out.push('checked', 'unchecked');
  if (DATE_TYPES.includes(type)) out.push('earliest', 'latest');
  return out;
}

export function isSummaryFnAllowed(fn: SummaryFn, type: FieldType): boolean {
  return summaryFnsForType(type).includes(fn);
}

/** 图表和统计可汇总关联值与派生值，数值型汇总还支持数值函数。 */
export function summaryFnsForField(field: Field): SummaryFn[] {
  if (field.type === 'button' || field.type === 'attachment') return [];
  if (field.type !== 'link' && field.type !== 'rollup' && field.type !== 'conditionalRollup') return summaryFnsForType(fieldValueType(field));
  const fns: SummaryFn[] = ['count', 'empty', 'distinct'];
  const agg = field.options?.agg;
  if (field.type !== 'link' && agg && ['count', 'countFilled', 'countEmpty', 'countUnique', 'sum', 'avg'].includes(agg)) {
    fns.push(...NUMERIC_SUMMARY_FNS);
  }
  return fns;
}

/** 中位数：偶数个取中间两个的平均。排的是副本，不动调用方的数组。 */
export function medianOf(nums: readonly number[]): number {
  const sorted = [...nums].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  return sorted.length % 2 ? (sorted[mid] as number) : ((sorted[mid - 1] as number) + (sorted[mid] as number)) / 2;
}

/** 总体标准差（除以 n，不是样本的 n-1）：先减均值再平方求和，大数带小数时不像 E[x²] − E[x]² 那样丢精度 */
export function stdDevOf(nums: readonly number[]): number {
  const mean = nums.reduce((a, b) => a + b, 0) / nums.length;
  return Math.sqrt(nums.reduce((a, b) => a + (b - mean) ** 2, 0) / nums.length);
}

/* ---------- 分组参数 ---------- */

export interface ParsedGroupBy {
  /** null = 不分组 */
  spec: GroupSpec | null;
  error?: string;
}

/** 请求里的 groupBy：一个字段 id 或对象或长度 ≤ 1 的数组；省略 / [] / null = 不分组 */
export function parseGroupBy(input: unknown): ParsedGroupBy {
  if (input === undefined || input === null) return { spec: null };
  let raw: unknown = input;
  if (Array.isArray(input)) {
    if (input.length === 0) return { spec: null };
    if (input.length > 1) return { spec: null, error: 'M2 只支持一层分组（groupBy 最多一项）' };
    raw = input[0];
  }
  if (typeof raw === 'string') return raw ? { spec: { fieldId: raw, granularity: 'day' } } : { spec: null, error: 'groupBy 不能是空字符串' };
  if (typeof raw !== 'object' || raw === null) return { spec: null, error: 'groupBy 必须是字段 id 或 { fieldId, granularity }' };
  const obj = raw as Record<string, unknown>;
  if (typeof obj.fieldId !== 'string' || !obj.fieldId) return { spec: null, error: 'groupBy.fieldId 必须是非空字符串' };
  const granularity = obj.granularity ?? 'day';
  if (!isGranularity(granularity)) return { spec: null, error: 'groupBy.granularity 只能是 day / week / month / quarter / year' };
  const order = obj.order;
  if (order !== undefined && order !== 'default' && order !== 'count_asc' && order !== 'count_desc') return { spec: null, error: '分组顺序无效' };
  return { spec: { fieldId: obj.fieldId, granularity, ...(order ? {order} : {}) } };
}

/* ---------- 日期桶 ---------- */

const pad = (n: number, w = 2): string => String(n).padStart(w, '0');

function utcParts(ms: number): { y: number; m: number; d: number } {
  const dt = new Date(ms);
  return { y: dt.getUTCFullYear(), m: dt.getUTCMonth() + 1, d: dt.getUTCDate() };
}

const ymd = (y: number, m: number, d: number): string => `${pad(y, 4)}-${pad(m)}-${pad(d)}`;

/** 某个日历日（y/m/d）在粒度 g 下的桶键 */
export function bucketKeyOfParts(y: number, m: number, d: number, g: DateGranularity): string {
  if (g === 'quarter') return `${pad(y, 4)}-Q${Math.ceil(m / 3)}`;
  if (g === 'month') return `${pad(y, 4)}-${pad(m)}`;
  if (g === 'year') return pad(y, 4);
  if (g === 'day') return ymd(y, m, d);
  // 周：周一的日期
  const ms = Date.UTC(y, m - 1, d);
  const dow = new Date(ms).getUTCDay();
  return ymdOfMs(ms - ((dow + 6) % 7) * DAY_MS);
}

function ymdOfMs(ms: number): string {
  const p = utcParts(ms);
  return ymd(p.y, p.m, p.d);
}

/**
 * 某个值落在哪个日期桶；空值或解析不了返回 null。
 * date 字段按日期本身的年月日（不看时区）；dateTime / createdAt / updatedAt 按请求的时区划日界。
 */
export function bucketKeyOfValue(field: Field, value: unknown, g: DateGranularity, timeZone: string): string | null {
  if (typeof value !== 'string' || !value) return null;
  if (fieldValueType(field) === 'date') {
    const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(value);
    if (!m) return null;
    return bucketKeyOfParts(Number(m[1]), Number(m[2]), Number(m[3]), g);
  }
  const ms = parseDateValue(value);
  if (ms === null) return null;
  const p = zonedParts(ms, timeZone);
  return bucketKeyOfParts(p.year, p.month, p.day, g);
}

/** 桶键对应的闭区间 [起, 止]（YYYY-MM-DD），给 is_between 当 value / value2 */
export function bucketRangeDates(key: string, g: DateGranularity): { start: string; end: string } | null {
  if (g === 'day') return /^\d{4}-\d{2}-\d{2}$/.test(key) ? { start: key, end: key } : null;
  if (g === 'week') {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(key)) return null;
    const ms = Date.parse(`${key}T00:00:00Z`);
    return Number.isNaN(ms) ? null : { start: key, end: ymdOfMs(ms + 6 * DAY_MS) };
  }
  if (g === 'quarter') {
    const m = /^(\d{4})-Q([1-4])$/.exec(key);
    if (!m) return null;
    const y = Number(m[1]);
    const q = Number(m[2]);
    return { start: ymd(y, (q - 1) * 3 + 1, 1), end: ymdOfMs(Date.UTC(y, q * 3, 0)) };
  }
  if (g === 'month') {
    const m = /^(\d{4})-(\d{2})$/.exec(key);
    if (!m) return null;
    const y = Number(m[1]);
    const mo = Number(m[2]);
    const last = new Date(Date.UTC(y, mo, 0)).getUTCDate();
    return { start: `${key}-01`, end: ymd(y, mo, last) };
  }
  if (!/^\d{4}$/.test(key)) return null;
  return { start: `${key}-01-01`, end: `${key}-12-31` };
}

/* ---------- 分组定义 ---------- */

export interface GroupDef {
  key: string | null;
  value: GroupValue;
  label: GroupValue;
  color: PaletteColorKey | null;
  filter: FilterNode;
}

export function emptyGroupDef(fieldId: string): GroupDef {
  return { key: null, value: null, label: null, color: null, filter: { fieldId, op: 'is_empty' } };
}

/** 复选框的空值算未勾选，多选每列至多计一次。公开看板也使用此规则。 */
export function kanbanGroupKeys(type: FieldType, value: unknown): (string | null)[] {
  if (type === 'checkbox') return [value === true ? 'true' : 'false'];
  if (type === 'multiSelect' && Array.isArray(value)) {
    const ids = value.filter((x): x is string => typeof x === 'string' && x !== '');
    return ids.length ? [...new Set(ids)] : [null];
  }
  return [typeof value === 'string' && value !== '' ? value : null];
}

/** 一条记录所属的各个组的 key（多选可能多个；空值组为 null） */
export function groupKeysOf(record: RecordItem, field: Field, spec: GroupSpec, timeZone: string): (string | null)[] {
  const v = cellValueOf(record, field);
  if (field.type === 'formula') field = { ...field, type: fieldValueType(field) };
  if (field.type === 'checkbox' || field.type === 'singleSelect' || field.type === 'multiSelect') {
    return kanbanGroupKeys(field.type, v);
  }
  if (isEmptyValue(v)) return [null];
  switch (field.type) {
    case 'collaborator':
    case 'link':
    case 'rollup':
    case 'conditionalRollup': {
      if (!Array.isArray(v)) return [String(v)];
      const ids = Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
      const keys = field.type === 'rollup' || field.type === 'conditionalRollup'
        ? v.filter((x) => x !== null).map((x) => typeof x === 'object' ? JSON.stringify(x) : String(x))
        : ids;
      return keys.length ? [...new Set(keys)] : [null];
    }
    case 'date':
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt': {
      const key = bucketKeyOfValue(field, v, spec.granularity, timeZone);
      return key === null ? [null] : [key];
    }
    default:
      return [String(v)];
  }
}

function valueKey(v: string | number): string {
  return String(v);
}

/** 按公开列定义就能得到单选、多选和复选框的列顺序、标题。 */
export function kanbanGroupDefs(field: Pick<Field, 'id' | 'type' | 'options'>): GroupDef[] {
  const fieldId = field.id;
  if (field.type === 'singleSelect' || field.type === 'multiSelect') {
    return (field.options?.choices ?? []).map((c) => ({
      key: c.id,
      value: c.id,
      label: c.name,
      color: c.color,
      filter: field.type === 'singleSelect'
        ? { fieldId, op: 'eq', value: c.id }
        : { fieldId, op: 'contains', value: [c.id] },
    }));
  }
  if (fieldValueType(field) === 'checkbox') {
    return [
      { key: 'true', value: true, label: '已勾选', color: null, filter: { fieldId, op: 'is_checked' } },
      { key: 'false', value: false, label: '未勾选', color: null, filter: { fieldId, op: 'is_not_checked' } },
    ];
  }
  return [];
}

/** 选项和复选框按固定顺序，日期桶、文本、数字由记录决定。不含空值组。 */
export function groupDefs(rows: RecordItem[], field: Field, spec: GroupSpec, timeZone: string): GroupDef[] {
  const fieldId = field.id;
  const type = fieldValueType(field);
  if (field.type === 'singleSelect' || field.type === 'multiSelect' || type === 'checkbox') return kanbanGroupDefs(field);
  if (field.type === 'collaborator' || field.type === 'link' || field.type === 'rollup' || field.type === 'conditionalRollup') {
    const keys = new Set(rows.flatMap((row) => groupKeysOf(row, field, spec, timeZone)));
    const numeric = field.type !== 'link' && summaryFnsForField(field).includes('sum');
    return [...keys].filter((key): key is string => key !== null).sort((a, b) => numeric ? Number(a) - Number(b) : a.localeCompare(b)).map((key) => ({
      key, value: key, label: key, color: null,
      filter: field.type === 'collaborator' || field.type === 'link' ? { fieldId, op: 'contains', value: [key] } : { fieldId, op: 'eq', value: key },
    }));
  }
  if (DATE_TYPES.includes(type)) {
    const keys = new Set<string>();
    for (const row of rows) {
      const key = bucketKeyOfValue(field, cellValueOf(row, field), spec.granularity, timeZone);
      if (key !== null) keys.add(key);
    }
    return [...keys].sort().map((key) => {
      const range = bucketRangeDates(key, spec.granularity);
      return {
        key,
        value: key,
        label: key,
        color: null,
        filter: range
          ? { fieldId, op: 'is_between' as const, value: range.start, value2: range.end }
          : { fieldId, op: 'eq' as const, value: key },
      };
    });
  }
  const values = new Set<string | number>();
  for (const row of rows) {
    const v = cellValueOf(row, field);
    if (isEmptyValue(v)) continue;
    if (typeof v === 'string' || typeof v === 'number') values.add(v);
  }
  const sorted = [...values].sort((a, b) => (typeof a === 'number' && typeof b === 'number'
    ? a - b
    : String(a) < String(b) ? -1 : String(a) > String(b) ? 1 : 0));
  return sorted.map((v) => ({ key: valueKey(v), value: v, label: v, color: null, filter: { fieldId, op: 'eq', value: v } }));
}

/* ---------- 汇总 ---------- */

function serializeCell(v: unknown): string {
  if (Array.isArray(v)) return JSON.stringify([...v].sort());
  return `${typeof v}:${String(v)}`;
}

/** 对一组记录的某个字段求汇总函数；对空集无定义时为 null */
export function aggregateValues(rows: RecordItem[], field: Field, fn: SummaryFn): number | string | null {
  const values = rows.map((r) => cellValueOf(r, field));
  switch (fn) {
    case 'count':
      return values.filter((v) => !isEmptyValue(v)).length;
    case 'empty':
      return values.filter((v) => isEmptyValue(v)).length;
    case 'distinct':
      return new Set(values.filter((v) => !isEmptyValue(v)).map(serializeCell)).size;
    case 'checked':
      return values.filter((v) => v === true).length;
    case 'unchecked':
      return values.filter((v) => v !== true).length;
    case 'sum':
    case 'avg':
    case 'min':
    case 'max':
    case 'median':
    case 'std_dev':
    case 'range': {
      const nums = values.filter((v): v is number => typeof v === 'number' && Number.isFinite(v));
      if (fn === 'sum') return nums.reduce((a, b) => a + b, 0);
      if (!nums.length) return null;
      if (fn === 'min') return Math.min(...nums);
      if (fn === 'max') return Math.max(...nums);
      if (fn === 'range') return (Math.max(...nums) as number) - (Math.min(...nums) as number);
      if (fn === 'median') return medianOf(nums);
      if (fn === 'std_dev') return stdDevOf(nums);
      return nums.reduce((a, b) => a + b, 0) / nums.length;
    }
    case 'earliest':
    case 'latest': {
      const times = values
        .map((v) => (typeof v === 'string' ? parseDateValue(v) : null))
        .filter((ms): ms is number => ms !== null);
      if (!times.length) return null;
      return new Date(fn === 'earliest' ? Math.min(...times) : Math.max(...times)).toISOString();
    }
    default:
      return null;
  }
}

export function aggregateAll(rows: RecordItem[], fields: Field[], aggregates: StatsAggregate[]): Record<string, number | string | null> {
  const out: Record<string, number | string | null> = {};
  aggregates.forEach((agg, i) => {
    const field = fields.find((f) => f.id === agg.fieldId);
    out[String(i)] = field && isSummaryFn(agg.fn) ? aggregateValues(rows, field, agg.fn) : null;
  });
  return out;
}

/* ---------- 分组定义全集 ---------- */

/**
 * 这次查询会用到的全部分组定义：groupDefs 的静态 / 动态定义 + 数据里出现但定义里没有的 key（已下线的选项 id 等，按 key 升序）
 * + 末尾的空值组（实际有空值记录，或 alwaysIncludeEmpty 为真时）。
 */
export function allGroupDefs(rows: RecordItem[], field: Field, spec: GroupSpec, timeZone: string, alwaysIncludeEmpty = false): GroupDef[] {
  const defs = groupDefs(rows, field, spec, timeZone);
  const known = new Set(defs.map((d) => d.key));
  const unknown = new Set<string>();
  let hasEmpty = false;
  for (const row of rows) {
    for (const key of groupKeysOf(row, field, spec, timeZone)) {
      if (key === null) hasEmpty = true;
      else if (!known.has(key)) unknown.add(key);
    }
  }
  for (const key of [...unknown].sort()) {
    const filter: FilterNode = field.type === 'multiSelect' || field.type === 'collaborator' || field.type === 'link'
      ? { fieldId: field.id, op: 'contains', value: [key] }
      : { fieldId: field.id, op: 'eq', value: key };
    defs.push({ key, value: key, label: key, color: null, filter });
  }
  if (hasEmpty || (alwaysIncludeEmpty && fieldValueType(field) !== 'checkbox')) defs.push(emptyGroupDef(field.id));
  return defs;
}

/* ---------- 整体 ---------- */

export interface StatsInput {
  rows: RecordItem[];
  fields: Field[];
  /** 分组字段；null = 不分组 */
  groupField: Field | null;
  spec: GroupSpec | null;
  aggregates: StatsAggregate[];
  timeZone: string;
  /** 是否始终返回空值组。看板和网格默认仅在有空值记录时显示。 */
  alwaysIncludeEmpty?: boolean;
}

/**
 * 分组 + 汇总。不分组的总计返回恰好一个组（key 为 null，filter 是恒真的空 AND 组）。
 * 多选分组时一条记录在每个含它的组里各计一次。
 */
export function computeStats(input: StatsInput): StatsGroup[] {
  const { rows, fields, groupField, spec, aggregates, timeZone } = input;
  if (!groupField || !spec) {
    return [{
      key: null, value: null, label: null, color: null, count: rows.length,
      filter: { conj: 'and', children: [] },
      values: aggregateAll(rows, fields, aggregates),
    }];
  }
  const defs = allGroupDefs(rows, groupField, spec, timeZone, input.alwaysIncludeEmpty === true);
  const byKey = new Map<string | null, RecordItem[]>();
  for (const row of rows) {
    const keys = new Set(groupKeysOf(row, groupField, spec, timeZone));
    for (const key of keys) {
      const list = byKey.get(key);
      if (list) list.push(row);
      else byKey.set(key, [row]);
    }
  }
  if (spec.order && spec.order !== 'default') {
    const dir = spec.order === 'count_asc' ? 1 : -1;
    defs.sort((a,b)=>dir*((byKey.get(a.key)?.length ?? 0)-(byKey.get(b.key)?.length ?? 0)));
  }
  return defs.map((def) => {
    const members = byKey.get(def.key) ?? [];
    return { ...def, filter: groupField.type === 'rollup' || groupField.type === 'conditionalRollup' ? null : def.filter,
      count: members.length, values: aggregateAll(members, fields, aggregates) };
  });
}
