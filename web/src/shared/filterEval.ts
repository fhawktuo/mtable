import { cellValueOf, fieldValueType } from './fieldMeta.js';
import { operatorsForField } from '../shared/fieldOperators.js';
import type { Field, FilterGroup, FilterNode, FilterRule, RecordItem, FilterOp } from '../api/types.js';
import { isDaysValue, isFilterGroup, isWithinValue } from './filterOps.js';
import { bucketRange, dateOnly, daysRange, parseDateValue, UTC, ymdInZone, zonedDayShift, zonedYmdToMs } from './time.js';

/** 筛选语义（合同 §3）的 JS 实现：mock 服务端与前端（判断新记录是否被筛选隐藏）共用。 */
export interface EvalContext {
  userId?: string;
  fields: Field[];
  timeZone: string;
  nowMs: number;
}

export function isEmptyValue(v: unknown): boolean {
  return v === null || v === undefined || v === '' || (Array.isArray(v) && v.length === 0);
}

export function matchesFilter(record: RecordItem, filter: FilterGroup | null | undefined, ctx: EvalContext): boolean {
  if (!filter) return true;
  return evalGroup(record, filter, ctx);
}

function evalGroup(record: RecordItem, group: FilterGroup, ctx: EvalContext): boolean {
  if (group.children.length === 0) return true; // 空组视为恒真
  if (group.conj === 'or') return group.children.some((c) => evalNode(record, c, ctx));
  return group.children.every((c) => evalNode(record, c, ctx));
}

function evalNode(record: RecordItem, node: FilterNode, ctx: EvalContext): boolean {
  return isFilterGroup(node) ? evalGroup(record, node, ctx) : evalRule(record, node, ctx);
}

/* ---------- 取值 ---------- */

function asText(v: unknown): string | null {
  return typeof v === 'string' ? v : null;
}
function asNumber(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}
function asIdArray(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
}

export interface DateBounds {
  lower: number;
  upper: number;
}

function fromRange(r: { startMs: number; endMs: number } | null): DateBounds | null {
  return r ? { lower: r.startMs, upper: r.endMs } : null;
}

/**
 * 把规则值或字段值换成 [lower, upper]：带时间的值 lower = upper；只有日期的值是一整天。
 * date 字段一律按日期（UTC）处理；dateTime 类字段按请求时区划分日界。
 */
function dateBounds(value: unknown, field: Field, ctx: EvalContext): DateBounds | null {
  if (typeof value !== 'string' || !value) return null;
  const isDateOnly = value.length <= 10;
  if (fieldValueType(field) === 'date') {
    if (isDateOnly) {
      const ms = parseDateValue(value);
      return ms === null ? null : { lower: ms, upper: ms };
    }
    // 带了时间：取它在请求时区所在的那个日，再按纯日期比
    const instant = parseDateValue(value);
    if (instant === null) return null;
    const day = zonedYmdToMs(ymdInZone(instant, ctx.timeZone), UTC);
    return day === null ? null : { lower: day, upper: day };
  }
  if (isDateOnly) {
    // 只有日期的值 = 请求时区里的那一整天：[本地零点, 次日零点 − 1 毫秒]
    const start = zonedYmdToMs(dateOnly(value), ctx.timeZone);
    return start === null ? null : { lower: start, upper: zonedDayShift(start, 1, ctx.timeZone) - 1 };
  }
  const ms = parseDateValue(value);
  return ms === null ? null : { lower: ms, upper: ms };
}

function within(v: DateBounds, b: DateBounds): boolean {
  return v.lower >= b.lower && v.upper <= b.upper;
}

/* ---------- 规则求值 ---------- */

export function currentUserToken(v: unknown): boolean {
  return !!v && typeof v === 'object' && Object.keys(v).length === 1 && 'token' in v && v.token === 'currentUser';
}

function evalRule(record: RecordItem, rule: FilterRule, ctx: EvalContext): boolean {
  const field = ctx.fields.find((f) => f.id === rule.fieldId);
  if (!field) return false;
  if (currentUserToken(rule.value)) {
    if (!ctx.userId || checkValue(rule.value, field, rule.op)) return false;
    rule = { ...rule, value: field.type === 'collaborator' ? [ctx.userId] : ctx.userId };
  }
  const v = cellValueOf(record, field);
  const op = rule.op;

  if (op === 'is_empty') return isEmptyValue(v);
  if (op === 'is_not_empty') return !isEmptyValue(v);

  switch (fieldValueType(field)) {
    case 'singleLineText':
    case 'longText': {
      const text = asText(v);
      const val = typeof rule.value === 'string' ? rule.value : '';
      const empty = text === null;
      const lower = (s: string) => s.toLowerCase();
      switch (op) {
        case 'eq': return !empty && text === val;
        case 'neq': return !empty && text !== val;
        case 'ieq': return !empty && lower(text) === lower(val);
        case 'nieq': return !empty && lower(text) !== lower(val);
        case 'contains': return text !== null && lower(text).includes(lower(val));
        case 'not_contains': return text === null || !lower(text).includes(lower(val));
        case 'starts_with': return text !== null && lower(text).startsWith(lower(val));
        case 'ends_with': return text !== null && lower(text).endsWith(lower(val));
        default: return false;
      }
    }
    case 'number':
    case 'autoNumber': {
      const num = asNumber(v);
      if (op === 'in') return num !== null && Array.isArray(rule.value) && rule.value.includes(num);
      if (op === 'not_in') return num === null || !(Array.isArray(rule.value) && rule.value.includes(num));
      if (num === null) return false;
      if (op === 'is_between') {
        const lo = asNumber(rule.value);
        const hi = asNumber(rule.value2);
        return lo !== null && hi !== null && num >= lo && num <= hi;
      }
      const val = asNumber(rule.value);
      if (val === null) return false;
      switch (op) {
        case 'eq': return num === val;
        case 'neq': return num !== val;
        case 'gt': return num > val;
        case 'gte': return num >= val;
        case 'lt': return num < val;
        case 'lte': return num <= val;
        default: return false;
      }
    }
    case 'createdBy':
    case 'updatedBy':
    case 'singleSelect': {
      const id = asText(v);
      if (op === 'in') return id !== null && asIdArray(rule.value).includes(id);
      if (op === 'not_in') return id === null || !asIdArray(rule.value).includes(id);
      if (op === 'eq') return id !== null && id === rule.value;
      if (op === 'neq') return id !== null && id !== rule.value;
      return false;
    }
    case 'multiSelect':
    case 'collaborator':
    case 'link': {
      const ids = asIdArray(v);
      const wanted = asIdArray(rule.value);
      if (op === 'contains') return ids.some((x) => wanted.includes(x));
      if (op === 'not_contains_all') return wanted.some((x) => !ids.includes(x));
      if (op === 'contains_all') return wanted.length > 0 && wanted.every((x) => ids.includes(x));
      if (op === 'not_contains') return !ids.some((x) => wanted.includes(x));
      return false;
    }
    case 'checkbox': {
      const checked = v === true;
      if (op === 'is_checked') return checked;
      if (op === 'is_not_checked') return !checked;
      if (op === 'eq') return rule.value === true ? checked : !checked;
      return false;
    }
    case 'date':
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt': {
      if (op === 'is_within') {
        const b = withinBounds(rule.value, field, ctx);
        if (!b) return false;
        const vb = dateBounds(v, field, ctx);
        return vb !== null && within(vb, b);
      }
      const vb = dateBounds(v, field, ctx);
      if (!vb) return false;
      if (op === 'is_between') {
        const lo = dateBounds(rule.value, field, ctx);
        const hi = dateBounds(rule.value2, field, ctx);
        return lo !== null && hi !== null && vb.lower >= lo.lower && vb.upper <= hi.upper;
      }
      const rb = dateBounds(rule.value, field, ctx);
      if (!rb) return false;
      switch (op) {
        case 'eq': return within(vb, rb);
        case 'neq': return !within(vb, rb);
        case 'gt': return vb.lower > rb.upper;
        case 'gte': return vb.lower >= rb.lower;
        case 'lt': return vb.upper < rb.lower;
        case 'lte': return vb.upper <= rb.upper;
        default: return false;
      }
    }
    default:
      return false;
  }
}

/**
 * is_within 的规则值 → 区间：旧的时间桶名，或 { kind, n }（未来 / 过去 N 天）。
 * date 字段没有时间：以请求时区「今天」的日期为准，按纯日期（UTC）计算区间。
 */
export function withinBounds(value: unknown, field: Field, ctx: EvalContext): DateBounds | null {
  if (typeof value === 'string') return bucketFor(value, field, ctx);
  if (!isDaysValue(value)) return null;
  if (fieldValueType(field) === 'date') {
    const today = parseDateValue(ymdInZone(ctx.nowMs, ctx.timeZone));
    return today === null ? null : fromRange(daysRange(value.kind, value.n, today, UTC));
  }
  return fromRange(daysRange(value.kind, value.n, ctx.nowMs, ctx.timeZone));
}

/** 筛选里是否有相对时间的条件（时间桶或未来 / 过去 N 天）：跨过午夜结果会变，要重新取数 */
export function filterUsesRelativeDates(filter: FilterGroup | null | undefined): boolean {
  if (!filter) return false;
  return filter.children.some((c) => (isFilterGroup(c) ? filterUsesRelativeDates(c) : c.op === 'is_within'));
}

function bucketFor(bucket: string, field: Field, ctx: EvalContext): DateBounds | null {
  if (typeof bucket !== 'string' || !isWithinValue(bucket)) return null;
  if (fieldValueType(field) === 'date') {
    // date 字段没有时间：以请求时区「今天」的日期为准，按纯日期（UTC）计算区间
    const today = parseDateValue(ymdInZone(ctx.nowMs, ctx.timeZone));
    return today === null ? null : fromRange(bucketRange(bucket, today, UTC));
  }
  return fromRange(bucketRange(bucket, ctx.nowMs, ctx.timeZone));
}

/* ---------- 校验（mock 服务端用：返回合同错误码或 null） ---------- */

export type FilterValidationError = 'FILTER_FIELD_UNKNOWN' | 'VALIDATION_FAILED';

/** 最多 5 层嵌套、合计 ≤ 50 条规则；算子按类型白名单；值格式按类型。 */
export function validateFilter(filter: FilterGroup | null | undefined, fields: Field[]): FilterValidationError | null {
  if (!filter) return null;
  let count = 0;
  const walk = (node: FilterNode, depth: number): FilterValidationError | null => {
    if (isFilterGroup(node)) {
      if (depth > 5) return 'VALIDATION_FAILED';
      if (node.conj !== 'and' && node.conj !== 'or') return 'VALIDATION_FAILED';
      for (const child of node.children) {
        const err = walk(child, depth + 1);
        if (err) return err;
      }
      return null;
    }
    count += 1;
    if (count > 50) return 'VALIDATION_FAILED';
    return validateRule(node, fields);
  };
  return walk(filter, 1);
}

function validateRule(rule: FilterRule, fields: Field[]): FilterValidationError | null {
  const field = fields.find((f) => f.id === rule.fieldId);
  if (!field) return 'FILTER_FIELD_UNKNOWN';
  if (!operatorsForField(field).includes(rule.op)) return 'VALIDATION_FAILED';
  const op = rule.op;
  if (currentUserToken(rule.value)) return checkValue(rule.value, field, op);
  if (op === 'is_empty' || op === 'is_not_empty' || op === 'is_checked' || op === 'is_not_checked') return null;
  if (op === 'is_within') {
    return isWithinValue(rule.value) ? null : 'VALIDATION_FAILED';
  }
  if (op === 'is_between') {
    return checkValue(rule.value, field, op) ?? checkValue(rule.value2, field, op);
  }
  return checkValue(rule.value, field, op);
}

function checkValue(value: unknown, field: Field, op: FilterOp): FilterValidationError | null {
  if (currentUserToken(value)) {
    return (field.type === 'collaborator' && op === 'contains') ||
      (['createdBy', 'updatedBy'].includes(field.type) && ['eq', 'neq'].includes(op)) ? null : 'VALIDATION_FAILED';
  }
  const arrayOk = (v: unknown, ok: (x: unknown) => boolean) => Array.isArray(v) && v.every(ok);
  switch (fieldValueType(field)) {
    case 'number':
    case 'autoNumber':
      if (op === 'in' || op === 'not_in') return arrayOk(value, (x) => typeof x === 'number') ? null : 'VALIDATION_FAILED';
      return typeof value === 'number' ? null : 'VALIDATION_FAILED';
    case 'singleLineText':
    case 'longText':
      return typeof value === 'string' ? null : 'VALIDATION_FAILED';
    case 'createdBy':
    case 'updatedBy':
    case 'singleSelect':
      if (op === 'in' || op === 'not_in') return arrayOk(value, (x) => typeof x === 'string') ? null : 'VALIDATION_FAILED';
      return typeof value === 'string' ? null : 'VALIDATION_FAILED';
    case 'multiSelect':
    case 'collaborator':
    case 'link':
      if (!Array.isArray(value) || !value.length) return 'VALIDATION_FAILED';
      return arrayOk(value, (x) => typeof x === 'string') ? null : 'VALIDATION_FAILED';
    case 'checkbox':
      return typeof value === 'boolean' ? null : 'VALIDATION_FAILED';
    default:
      return typeof value === 'string' && parseDateValue(dateOnly(String(value))) !== null ? null : 'VALIDATION_FAILED';
  }
}
