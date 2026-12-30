import type { Field, RecordItem } from '../api/types.js';
import type { DailySummary, ViewEvent } from '../api/types-m2-views.js';
import { displayText } from './format.js';
import { cellValueOf, isRollupType } from './fieldMeta.js';
import { dateOnly, parseDateValue, ymdInZone } from './time.js';

/**
 * 日历与甘特共用的「日期区间」模型（合同 §2.5、说明书 §2.2 规则 8）：
 * 由记录的 start / end 字段推出事件，以及事件与日期区间的重叠判断。纯逻辑，mock 与前端共用。
 */

export interface EventFields {
  startField: Field;
  endField: Field | null;
  /** 事件标题字段；null = 主字段 */
  displayField: Field | null;
  primaryField: Field | null;
  titleFields?: Field[];
  titleSeparator?: string;
}

/** 由一条记录推事件；开始日期为空的记录没有事件（返回 null） */
export function eventOfRecord(record: RecordItem, fields: EventFields, timeZone: string): ViewEvent | null {
  const { startField, endField } = fields;
  const sv = record.data[startField.id];
  if (typeof sv !== 'string' || !sv) return null;
  const allDay = startField.type === 'date';
  const start = allDay ? dateOnly(sv) : sv;
  let end: string | null = null;
  if (endField) {
    const ev = record.data[endField.id];
    if (typeof ev === 'string' && ev) end = endField.type === 'date' ? dateOnly(ev) : ev;
  }
  const fallback = fields.displayField ?? fields.primaryField;
  const titleFields = fields.titleFields?.length ? fields.titleFields : fallback ? [fallback] : [];
  const titleParts = titleFields.map((field) => ({ fieldId: field.id, value: cellValueOf(record, field) }));
  const title = titleFields.map((field, i) => {
    const value = titleParts[i]?.value;
    if (Array.isArray(value) && value.length) {
      if (field.type === 'link') return '关联记录';
      if (isRollupType(field.type)) return '查找引用';
    }
    return displayText(field, value ?? null, timeZone);
  }).filter(Boolean).join(fields.titleSeparator ?? ' · ');
  return { recordId: record.id, version: record.version, start, end, allDay, title, titleParts };
}

const DAY = /^\d{4}-\d{2}-\d{2}$/;

/** 事件在给定时区下的起止日（YYYY-MM-DD）；结束早于开始时按同一天处理 */
export function eventDays(ev: Pick<ViewEvent, 'start' | 'end' | 'allDay'>, timeZone: string): { startDay: string; endDay: string } {
  const dayOf = (value: string): string => {
    if (ev.allDay || DAY.test(value)) return dateOnly(value);
    const ms = parseDateValue(value);
    return ms === null ? dateOnly(value) : ymdInZone(ms, timeZone);
  };
  const startDay = dayOf(ev.start);
  const endDay = ev.end ? dayOf(ev.end) : startDay;
  return endDay < startDay ? { startDay, endDay: startDay } : { startDay, endDay };
}

/** 事件是否落进闭区间 [from, to]（按天判断重叠） */
export function eventInRange(ev: Pick<ViewEvent, 'start' | 'end' | 'allDay'>, from: string, to: string, timeZone: string): boolean {
  const { startDay, endDay } = eventDays(ev, timeZone);
  return startDay <= to && endDay >= from;
}

/** 每条记录在覆盖的每个本地日期计一次，数值统计忽略空值。 */
export function dailySummariesOf(
  rows: { event: ViewEvent; record: RecordItem }[], fields: Field[], summaries: DailySummary[],
  from: string, to: string, timeZone: string,
): Record<string, (number | null)[]> {
  if (!summaries.length) return {};
  const buckets = new Map<string, { sum: number; count: number }[]>();
  for (const { event, record } of rows) {
    const { startDay, endDay } = eventDays(event, timeZone);
    let day = startDay < from ? from : startDay;
    const end = endDay > to ? to : endDay;
    while (day <= end) {
      const bucket = buckets.get(day) ?? summaries.map(() => ({ sum: 0, count: 0 }));
      summaries.forEach((summary, index) => {
        const acc = bucket[index]!;
        if (summary.fn === 'count') { acc.count++; return; }
        const field = fields.find((f) => f.id === summary.fieldId);
        const value = field ? cellValueOf(record, field) : null;
        if (typeof value === 'number' && Number.isFinite(value)) { acc.sum += value; acc.count++; }
      });
      buckets.set(day, bucket);
      if (day === end) break;
      day = addDays(day, 1);
    }
  }
  return Object.fromEntries([...buckets].map(([day, bucket]) => [day, bucket.map(({ sum, count }, i) => {
    switch (summaries[i]!.fn) {
      case 'count': return count;
      case 'sum': return sum;
      case 'avg': return count ? sum / count : null;
    }
  })]));
}

export function addDays(ymd: string, days: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(ymd);
  if (!m) return ymd;
  const ms = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) + days * 86400000;
  const dt = new Date(ms);
  return `${String(dt.getUTCFullYear()).padStart(4, '0')}-${String(dt.getUTCMonth() + 1).padStart(2, '0')}-${String(dt.getUTCDate()).padStart(2, '0')}`;
}

/** b - a 的天数（都按 YYYY-MM-DD 的日历日算） */
export function diffDays(a: string, b: string): number {
  const ms = (s: string): number => {
    const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(s);
    return m ? Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) : Number.NaN;
  };
  return Math.round((ms(b) - ms(a)) / 86400000);
}

/** 一批事件的最早开始日 / 最晚结束日；没有事件返回 null */
export function eventsBounds(events: ViewEvent[], timeZone: string): { min: string; max: string } | null {
  let min: string | null = null;
  let max: string | null = null;
  for (const ev of events) {
    const { startDay, endDay } = eventDays(ev, timeZone);
    if (min === null || startDay < min) min = startDay;
    if (max === null || endDay > max) max = endDay;
  }
  return min === null || max === null ? null : { min, max };
}
