import type { Table } from '@/api/types';
import type { SummaryFn } from '@/api/types-m2-views';
import { NUMERIC_SUMMARY_FNS, SUMMARY_FNS } from '@/shared/groupStats';
import { precisionOf } from '@/shared/fieldMeta';
import { formatDateTime, formatNumber } from '@/shared/format';
import { formatByDisplay, numberDisplayOf, statDisplayOf, type DisplayField } from '@/shared/numberFormat';

export const SUMMARY_FN_LABELS: Record<SummaryFn, string> = {
  count: '计数',
  empty: '空值数',
  distinct: '去重计数',
  sum: '求和',
  avg: '平均值',
  min: '最小值',
  max: '最大值',
  median: '中位数',
  std_dev: '标准差',
  range: '极差',
  checked: '已勾选',
  unchecked: '未勾选',
  earliest: '最早',
  latest: '最晚',
};

export const SUMMARY_FN_ORDER: SummaryFn[] = [...SUMMARY_FNS];

/** 结果按列的数值口径（货币 / 百分比 / 精度）显示的汇总函数 */
export const NUMERIC_STAT_FNS: ReadonlySet<SummaryFn> = new Set(NUMERIC_SUMMARY_FNS);

/**
 * sum / avg / min / max / median / std_dev / range 的数值文本（合同 F1）：继承列的显示单位——货币 ¥20.00、百分比 75.00%、
 * 进度 / 评分用文字（240%、7/5），计数类汇总列是整数；平均值至少保留 2 位小数（现状）。
 * 中位数 / 标准差在整数列上也会出小数，同样至少 2 位。
 * schema 是当前可见的表，汇总列继承来源格式时要靠它。
 */
export function formatStatNumber(value: number, fn: SummaryFn, field: DisplayField | undefined, schema?: Table[]): string {
  const display = field ? numberDisplayOf(field, schema) : null;
  if (display) return formatByDisplay(statDisplayOf(display, fn), value);
  const p = field ? precisionOf(field) : 2;
  return formatNumber(value, fn === 'avg' || fn === 'median' || fn === 'std_dev' ? Math.max(p, 2) : p);
}

/** 标准差是总体口径（除以 n）；选了就在界面上说一句 */
export function summaryFnHint(fn: SummaryFn | null | undefined): string | null {
  return fn === 'std_dev' ? '总体标准差：除以 n（不是样本的 n-1）' : null;
}

/** 把 stats 的结果（数字或 ISO 文本）按字段类型格式化成界面文本；null 显示为空 */
export function formatStatValue(value: number | string | null | undefined, fn: SummaryFn, field: DisplayField | undefined, timeZone: string, schema?: Table[]): string {
  if (value === null || value === undefined) return '';
  if (fn === 'earliest' || fn === 'latest') return formatDateTime(value, timeZone).slice(0, 10);
  if (typeof value === 'number') {
    if (NUMERIC_STAT_FNS.has(fn)) return formatStatNumber(value, fn, field, schema);
    return String(value);
  }
  return String(value);
}
