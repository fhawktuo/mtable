import type { ViewEvent } from '@/api/types-m2-views';
import type { DependencyEdge } from '@/api/types-m2-views';
import { addDays, eventDays } from '@/shared/events';
import { weekdayOf } from '@/features/calendar/calendarModel';

/**
 * 甘特图的纯布局计算（交互稿 p03 甘特 tab）：时间范围取事件的最早开始 ~ 最晚结束再各扩几天；
 * 不含周末时「天列」里没有周六周日，条的位置一律按「可见天」的下标算。
 */

/** 没有任何事件时，以今天为中心前后各显示这么多天 */
export const EMPTY_RANGE_DAYS = 14;

/** 时间范围：事件最早开始 ~ 最晚结束，各向外扩 pad 天；没有事件 = 今天 ± EMPTY_RANGE_DAYS */
export function ganttRange(events: ViewEvent[], timeZone: string, today: string, pad = 7): { from: string; to: string } {
  let min: string | null = null;
  let max: string | null = null;
  for (const ev of events) {
    const { startDay, endDay } = eventDays(ev, timeZone);
    if (min === null || startDay < min) min = startDay;
    if (max === null || endDay > max) max = endDay;
  }
  if (min === null || max === null) {
    min = addDays(today, -EMPTY_RANGE_DAYS);
    max = addDays(today, EMPTY_RANGE_DAYS);
  }
  return { from: addDays(min, -pad), to: addDays(max, pad) };
}

/** 范围内的可见天（不含周末时跳过周六、周日） */
export function visibleDays(from: string, to: string, includeWeekends: boolean): string[] {
  const days: string[] = [];
  for (let day = from; day <= to; day = addDays(day, 1)) {
    if (!includeWeekends && weekdayOf(day) >= 5) continue;
    days.push(day);
  }
  return days;
}

export interface MonthSpan {
  /** YYYY-MM */
  month: string;
  label: string;
  /** 这个月占几个可见天列 */
  count: number;
}

/** 表头月份行：把连续的可见天按月合并成长度不等的格 */
export function monthSpans(days: readonly string[]): MonthSpan[] {
  const spans: MonthSpan[] = [];
  for (const day of days) {
    const month = day.slice(0, 7);
    const last = spans[spans.length - 1];
    if (last && last.month === month) last.count += 1;
    else spans.push({ month, label: `${Number(month.slice(0, 4))}年${Number(month.slice(5, 7))}月`, count: 1 });
  }
  return spans;
}

/** 条的起止落在哪些可见天列上（闭区间下标）；与可见天没有交集返回 null */
export function barSpan(days: readonly string[], startDay: string, endDay: string): { start: number; end: number } | null {
  const first = days[0];
  const last = days[days.length - 1];
  if (first === undefined || last === undefined) return null;
  if (endDay < first || startDay > last) return null;
  const start = days.findIndex((d) => d >= startDay);
  // 开始日早于范围或落在被隐藏的周末时，findIndex 给出的是第一个可见天
  const endIdx = days.lastIndexOf(days.filter((d) => d <= endDay).pop() ?? '');
  if (start < 0 || endIdx < 0 || start > endIdx) return null;
  return { start, end: endIdx };
}

/* ---------- V2 依赖连线（合同 API-M2 §2.5；设计 08 #v2 步骤 3） ---------- */

/** 连线离开 / 进入条形时留的空隙与箭头长度（px） */
export const LINE_GAP = 8;
export const ARROW = 6;

/** 画线需要的条形几何：都是内容坐标（随滚动容器一起动，滚动不用重算） */
export interface LineGeometry {
  /** 条区左边缘（标题列宽）：截断线从这里画进来 */
  leftEdge: number;
  /** 一条记录的条形左 / 右边缘；没有条形（无日期 / 不在行里）为 null */
  barStart: (recordId: string) => number | null;
  barEnd: (recordId: string) => number | null;
  /** 一条记录所在行的中心 y；不在行里为 null */
  rowY: (recordId: string) => number | null;
}

export interface GanttLine {
  key: string;
  edge: DependencyEdge;
  /** 折线拐点（含起点与终点；终点停在箭头根部） */
  points: [number, number][];
  /** 箭头尖：贴在后继条形左边缘，朝向 dir（1 向右） */
  arrow: { x: number; y: number; dir: 1 | -1 };
  /** 前置不在行里（被筛掉 / 没有日期）：从条区左边缘画进来的截断线 */
  truncated: boolean;
  /** 线的中点：放就地编辑面板用 */
  mid: [number, number];
}

/**
 * 把依赖边画成甘特连线：从前置条形右缘出发，向右 LINE_GAP，折到后继那一行，再进入后继条形左缘
 * （箭头）。前置结束得比后继开始还晚时，折点改落在后继条形左边 LINE_GAP 处（线往回折）。
 * 前置没有条形 → 从条区左边缘画一条到后继的截断线；后继没有条形 → 不画。
 */
export function dependencyLines(edges: readonly DependencyEdge[], g: LineGeometry): GanttLine[] {
  const out: GanttLine[] = [];
  for (const edge of edges) {
    const yTo = g.rowY(edge.toRecordId);
    const xTo = g.barStart(edge.toRecordId);
    if (yTo === null || xTo === null) continue;
    const key = `${edge.fromRecordId}>${edge.toRecordId}`;
    const yFrom = g.rowY(edge.fromRecordId);
    const xFrom = g.barEnd(edge.fromRecordId);
    if (edge.truncated === 'from' || yFrom === null || xFrom === null) {
      const tip = { x: xTo, y: yTo, dir: 1 as const };
      out.push({ key, edge, points: [[g.leftEdge, yTo], [xTo - ARROW, yTo]], arrow: tip, truncated: true, mid: [(g.leftEdge + xTo) / 2, yTo] });
      continue;
    }
    const midX = xFrom + LINE_GAP <= xTo - LINE_GAP ? xFrom + LINE_GAP : xTo - LINE_GAP;
    out.push({
      key,
      edge,
      points: [[xFrom, yFrom], [midX, yFrom], [midX, yTo], [xTo - ARROW, yTo]],
      arrow: { x: xTo, y: yTo, dir: 1 },
      truncated: false,
      mid: [midX, (yFrom + yTo) / 2],
    });
  }
  return out;
}

/** 折线的 SVG path 文本 */
export function linePath(points: ReadonlyArray<readonly [number, number]>): string {
  return points.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x} ${y}`).join(' ');
}

/** 箭头三角形（尖在 (x, y)，朝 dir 方向） */
export function arrowPoints(arrow: { x: number; y: number; dir: 1 | -1 }, size = ARROW): string {
  const back = arrow.x - arrow.dir * size;
  return `${arrow.x},${arrow.y} ${back},${arrow.y - size * 0.7} ${back},${arrow.y + size * 0.7}`;
}
