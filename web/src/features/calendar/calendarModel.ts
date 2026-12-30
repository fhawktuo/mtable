import type { ViewEvent } from '@/api/types-m2-views';
import { addDays, eventDays } from '@/shared/events';
import { parseDateValue, ymdInZone, zonedParts } from '@/shared/time';

/**
 * 日历视图的纯日历计算（说明书 §2.2 规则 8、交互稿 p03 日历 tab）：
 * 月视图周一开始、固定 6 周；周视图 7 天。日期一律用 YYYY-MM-DD 的「日历日」字符串比较，
 * 时区只在「今天」与定时事件的时刻两处用到，便于单测且不受运行机器时区影响。
 */

export interface DayCell {
  /** YYYY-MM-DD */
  day: string;
  /** 是否属于当前展示的月份（月视图首尾用相邻月补齐） */
  inMonth: boolean;
  /** 0 = 周一 … 6 = 周日 */
  weekday: number;
}

export const WEEKDAY_LABELS = ['一', '二', '三', '四', '五', '六', '日'];

/** 月视图固定 6 周：日期最少 4 周、最多 6 周，固定行数可避免翻月时高度跳动 */
export const MONTH_WEEKS = 6;

const pad = (n: number, width = 2) => String(n).padStart(width, '0');

export const ymdOf = (year: number, month: number, day: number) => `${pad(year, 4)}-${pad(month)}-${pad(day)}`;

/** 某日历日是周几（0 = 周一）；非法日期按周一处理 */
export function weekdayOf(day: string): number {
  const ms = parseDateValue(`${day}T00:00:00Z`);
  return ms === null ? 0 : (new Date(ms).getUTCDay() + 6) % 7;
}

/** 月视图网格：从 1 号所在周的周一开始，共 42 格 */
export function monthGrid(year: number, month: number): DayCell[] {
  const start = addDays(ymdOf(year, month, 1), -weekdayOf(ymdOf(year, month, 1)));
  const prefix = `${pad(year, 4)}-${pad(month)}-`;
  const cells: DayCell[] = [];
  for (let i = 0; i < MONTH_WEEKS * 7; i++) {
    const day = addDays(start, i);
    cells.push({ day, inMonth: day.startsWith(prefix), weekday: i % 7 });
  }
  return cells;
}

/** 周视图：anchor 所在周的周一到周日 */
export function weekDays(anchor: string): string[] {
  const start = addDays(anchor, -weekdayOf(anchor));
  return Array.from({ length: 7 }, (_, i) => addDays(start, i));
}

export function todayIn(timeZone: string): string {
  return ymdInZone(Date.now(), timeZone);
}

export function monthLabel(year: number, month: number): string {
  return `${year}年${month}月`;
}

/** 月份加减（跨年） */
export function shiftMonth(year: number, month: number, delta: number): { year: number; month: number } {
  const idx = year * 12 + (month - 1) + delta;
  return { year: Math.floor(idx / 12), month: (idx % 12) + 1 };
}

export interface PlacedEvent {
  index: number;
  event: ViewEvent;
  /** 是否是事件的第一天（后面几天是延续） */
  isStart: boolean;
}

/** 事件按天归类：day → 当天要显示的事件（按开始时间排序，全天事件在前）；只保留落在 days 里的日子 */
export function placeEvents(events: ViewEvent[], days: readonly string[], timeZone: string): Map<string, PlacedEvent[]> {
  // 全天事件排在前面，其次按开始时间（同一时刻按输入顺序）
  const order = events
    .map((event, index) => ({ event, index, days: eventDays(event, timeZone) }))
    .sort((a, b) => (Number(b.event.allDay) - Number(a.event.allDay)) || (a.event.start < b.event.start ? -1 : a.event.start > b.event.start ? 1 : a.index - b.index));
  const byDay = new Map<string, PlacedEvent[]>();
  for (const day of days) byDay.set(day, []);
  const first = days[0];
  const last = days[days.length - 1];
  if (first === undefined || last === undefined) return byDay;
  for (const { event, index, days: span } of order) {
    // 跨度很长的事件逐日遍历成本可控（月视图最多 42 天）；只遍历与网格有交集的部分
    const from = span.startDay < first ? first : span.startDay;
    const to = span.endDay > last ? last : span.endDay;
    for (let day = from; day <= to; day = addDays(day, 1)) {
      byDay.get(day)?.push({ index, event, isStart: day === span.startDay });
    }
  }
  return byDay;
}

/** 定时事件的开始时刻 HH:mm（给定时区）；全天事件或无法解析返回 null */
export function eventTime(ev: Pick<ViewEvent, 'start' | 'allDay'>, timeZone: string): string | null {
  if (ev.allDay) return null;
  const ms = parseDateValue(ev.start);
  if (ms === null) return null;
  const p = zonedParts(ms, timeZone);
  return `${pad(p.hour)}:${pad(p.minute)}`;
}
