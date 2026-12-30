import type { FieldType, FilterGroup, FilterNode, FilterOp } from '../api/types';

/** 算子白名单（合同 §3），按字段类型开放；其余一律 400。 */
export const OPERATORS_BY_TYPE: Record<FieldType, FilterOp[]> = {
  singleLineText: ['eq', 'neq', 'ieq', 'nieq', 'contains', 'not_contains', 'starts_with', 'ends_with', 'is_empty', 'is_not_empty'],
  longText: ['eq', 'neq', 'ieq', 'nieq', 'contains', 'not_contains', 'starts_with', 'ends_with', 'is_empty', 'is_not_empty'],
  number: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'in', 'not_in', 'is_between', 'is_empty', 'is_not_empty'],
  autoNumber: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'in', 'not_in', 'is_between', 'is_empty', 'is_not_empty'],
  singleSelect: ['eq', 'neq', 'in', 'not_in', 'is_empty', 'is_not_empty'],
  multiSelect: ['contains', 'contains_all', 'not_contains_all', 'not_contains', 'is_empty', 'is_not_empty'],
  checkbox: ['eq', 'is_checked', 'is_not_checked'],
  date: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'is_between', 'is_within', 'is_empty', 'is_not_empty'],
  dateTime: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'is_between', 'is_within', 'is_empty', 'is_not_empty'],
  createdAt: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'is_between', 'is_within', 'is_empty', 'is_not_empty'],
  updatedAt: ['eq', 'neq', 'gt', 'gte', 'lt', 'lte', 'is_between', 'is_within', 'is_empty', 'is_not_empty'],
  /* 按钮没有值：不可筛选 */
  button: [],
  /* 附件不可筛选 / 排序 / 分组 */
  attachment: [],
  /* 关联不可筛选（合同 API-M7 §0.2 D9：link 筛选算子随 M7-B 落地） */
  collaborator: ['contains', 'not_contains', 'is_empty', 'is_not_empty'],
  createdBy: ['eq', 'neq', 'is_empty', 'is_not_empty'],
  updatedBy: ['eq', 'neq', 'is_empty', 'is_not_empty'],
  link: ['contains', 'not_contains', 'is_empty', 'is_not_empty'],
  /* 汇总 / 条件汇总不可筛选 */
  rollup: [],
  conditionalRollup: [],
  formula: [],
};

export const OPERATOR_LABELS: Record<FilterOp, string> = {
  eq: '等于',
  neq: '不等于',
  ieq: '等于（忽略大小写）',
  nieq: '不等于（忽略大小写）',
  contains: '包含',
  contains_all: '全部包含',
  not_contains_all: '至少缺一项',
  not_contains: '不包含',
  starts_with: '开头是',
  ends_with: '结尾是',
  is_empty: '为空',
  is_not_empty: '不为空',
  gt: '大于',
  gte: '大于等于',
  lt: '小于',
  lte: '小于等于',
  in: '属于其中之一',
  not_in: '不属于其中之一',
  is_between: '介于',
  is_within: '在范围内',
  is_checked: '已勾选',
  is_not_checked: '未勾选',
};

export const DATE_BUCKETS = [
  'today', 'yesterday', 'tomorrow', 'this_week', 'last_week', 'next_week',
  'this_month', 'last_month', 'next_month', 'this_year', 'last_year',
] as const;
export type DateBucket = (typeof DATE_BUCKETS)[number];

export const DATE_BUCKET_LABELS: Record<DateBucket, string> = {
  today: '今天',
  yesterday: '昨天',
  tomorrow: '明天',
  this_week: '本周',
  last_week: '上周',
  next_week: '下周',
  this_month: '本月',
  last_month: '上个月',
  next_month: '下个月',
  this_year: '今年',
  last_year: '去年',
};

/* ---------- 未来 / 过去 N 天（Q1，docs/实施方案/09-筛选与分组.md#q1） ---------- */

export const DAYS_KINDS = ['next_days', 'past_days'] as const;
export type DaysKind = (typeof DAYS_KINDS)[number];

/** is_within 的对象值：{ kind, n }。n 为 1–1000 的整数，默认不含今天。 */
export interface DaysValue {
  kind: DaysKind;
  n: number;
}

export const MAX_DAYS = 1000;

export const DAYS_KIND_LABELS: Record<DaysKind, string> = {
  next_days: '未来 N 天',
  past_days: '过去 N 天',
};

/** is_within 的合法取值：旧的时间桶名，或 { kind, n } 对象 */
export type WithinValue = DateBucket | DaysValue;

export function isDaysKind(kind: unknown): kind is DaysKind {
  return (DAYS_KINDS as readonly string[]).includes(String(kind));
}

/** { kind, n } 是否合法（整数 1–1000）；返回 null 表示合法，否则给出原因 */
export function daysValueError(value: unknown): string | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return '值应为时间桶名或 { kind, n } 对象';
  const v = value as Record<string, unknown>;
  if (!('kind' in v) || v.kind === null || v.kind === undefined) return '缺少 kind；kind 应为 next_days（未来 N 天）或 past_days（过去 N 天）';
  if (!isDaysKind(v.kind)) return 'kind 应为 next_days（未来 N 天）或 past_days（过去 N 天）';
  if (!('n' in v) || v.n === null || v.n === undefined) return '缺少 n；n 应为 1–1000 的整数（天数）';
  if (typeof v.n !== 'number' || !Number.isInteger(v.n)) return 'n 应为 1–1000 的整数（天数）';
  if (v.n < 1) return 'n 至少为 1：未来/过去 N 天 不含今天，n 为 0 就是空区间';
  if (v.n > MAX_DAYS) return `n 不能超过 ${MAX_DAYS}`;
  return null;
}

export function isDaysValue(value: unknown): value is DaysValue {
  return daysValueError(value) === null;
}

export function isWithinValue(value: unknown): value is WithinValue {
  if (typeof value === 'string') return (DATE_BUCKETS as readonly string[]).includes(value);
  return isDaysValue(value);
}

/** 一行文字：桶名，或「未来 3 天」 */
export function withinValueLabel(value: unknown): string {
  if (typeof value === 'string') return DATE_BUCKET_LABELS[value as DateBucket] ?? value;
  if (isDaysValue(value)) return DAYS_KIND_LABELS[value.kind].replace('N', String(value.n));
  return String(value);
}

/** 不需要值输入的算子 */
export const NO_VALUE_OPS: ReadonlySet<FilterOp> = new Set<FilterOp>([
  'is_empty', 'is_not_empty', 'is_checked', 'is_not_checked',
]);

/** 值为数组的算子（in / not_in；multiSelect 的 contains 等按字段类型单独处理） */
export const ARRAY_VALUE_OPS: ReadonlySet<FilterOp> = new Set<FilterOp>(['in', 'not_in']);

export function isFilterGroup(node: FilterNode): node is FilterGroup {
  return 'conj' in node;
}

/** 规则条数（递归） */
export function countRules(filter: FilterGroup | null | undefined): number {
  if (!filter) return 0;
  return filter.children.reduce((n, child) => n + (isFilterGroup(child) ? countRules(child) : 1), 0);
}

/** 展平出所有叶子规则（嵌套组会按 M1 不支持处理，但读取时不丢） */
export function flattenRules(filter: FilterGroup | null | undefined): FilterNode[] {
  if (!filter) return [];
  return filter.children;
}

export function operatorLabel(type: string | undefined, op: FilterOp) {
  return type === 'multiSelect' && op === 'not_contains' ? '均不含' : OPERATOR_LABELS[op];
}
