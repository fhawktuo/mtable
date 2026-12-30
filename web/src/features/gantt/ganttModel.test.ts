import { describe, expect, it } from 'vitest';
import type { ViewEvent } from '@/api/types-m2-views';
import { arrowPoints, barSpan, dependencyLines, ganttRange, linePath, monthSpans, visibleDays } from './ganttModel';
import type { LineGeometry } from './ganttModel';
import type { DependencyEdge } from '@/api/types-m2-views';

const ev = (id: string, start: string, end: string | null = null): ViewEvent => ({ recordId: id, version: 1, start, end, allDay: true, title: id });

describe('ganttModel', () => {
  it('ganttRange：最早开始 ~ 最晚结束各扩 7 天', () => {
    expect(ganttRange([ev('a', '2026-12-05', '2026-12-08'), ev('b', '2026-12-20')], 'UTC', '2026-12-10')).toEqual({ from: '2026-11-28', to: '2026-12-27' });
    // 跨年
    expect(ganttRange([ev('a', '2026-12-30', '2027-01-02')], 'UTC', '2026-12-10')).toEqual({ from: '2026-12-23', to: '2027-01-09' });
  });

  it('ganttRange：没有事件时以今天为中心前后各 14 天（再各扩 7 天）', () => {
    expect(ganttRange([], 'UTC', '2026-12-10')).toEqual({ from: '2026-11-19', to: '2026-12-31' });
  });

  it('ganttRange：定时事件按时区换算到日历日', () => {
    // 2027-01-01 02:00 上海时间 = 2026-12-31 18:00Z：上海已是 1 月 1 日，洛杉矶还是 12 月 31 日
    const late = { ...ev('x', '2027-01-01T02:00:00+08:00'), allDay: false };
    expect(ganttRange([late], 'Asia/Shanghai', '2026-12-10').to).toBe('2027-01-08');
    expect(ganttRange([late], 'America/Los_Angeles', '2026-12-10').to).toBe('2027-01-07');
  });

  it('visibleDays：不含周末时跳过周六周日', () => {
    const withWeekend = visibleDays('2026-12-07', '2026-12-13', true);
    expect(withWeekend).toHaveLength(7);
    const weekdays = visibleDays('2026-12-07', '2026-12-20', false);
    expect(weekdays).toEqual(['2026-12-07', '2026-12-08', '2026-12-09', '2026-12-10', '2026-12-11', '2026-12-14', '2026-12-15', '2026-12-16', '2026-12-17', '2026-12-18']);
  });

  it('monthSpans：按月合并成长度不等的格', () => {
    expect(monthSpans(['2026-12-30', '2026-12-31', '2027-01-01', '2027-01-04'])).toEqual([
      { month: '2026-12', label: '2026年12月', count: 2 },
      { month: '2027-01', label: '2027年1月', count: 2 },
    ]);
    expect(monthSpans([])).toEqual([]);
  });

  it('barSpan：条的起止换成可见天下标，范围外与全被隐藏的返回 null', () => {
    const days = visibleDays('2026-12-07', '2026-12-20', false); // 12-07 … 12-11, 12-14 … 12-18
    expect(barSpan(days, '2026-12-08', '2026-12-10')).toEqual({ start: 1, end: 3 });
    // 单日
    expect(barSpan(days, '2026-12-16', '2026-12-16')).toEqual({ start: 7, end: 7 });
    // 开始落在隐藏的周六 → 从下一个可见天（周一）开始
    expect(barSpan(days, '2026-12-12', '2026-12-15')).toEqual({ start: 5, end: 6 });
    // 早于范围开始 / 晚于范围结束 → 截到边界
    expect(barSpan(days, '2026-12-01', '2026-12-09')).toEqual({ start: 0, end: 2 });
    expect(barSpan(days, '2026-12-17', '2027-01-01')).toEqual({ start: 8, end: 9 });
    // 完全在范围外
    expect(barSpan(days, '2026-11-01', '2026-11-02')).toBeNull();
    expect(barSpan(days, '2027-01-01', '2027-01-02')).toBeNull();
    // 整段都在隐藏的周末里
    expect(barSpan(days, '2026-12-12', '2026-12-13')).toBeNull();
    expect(barSpan([], '2026-12-08', '2026-12-09')).toBeNull();
  });
});

describe('ganttModel 依赖连线', () => {
  const edge = (from: string, to: string, truncated?: 'from' | 'to'): DependencyEdge => ({ fieldId: 'f', fromRecordId: from, toRecordId: to, kind: 'FS', lagDays: 0, truncated });
  // 三行：a 第 1 行 10–50，b 第 2 行 100–140，c 第 3 行 100–140
  const g: LineGeometry = {
    leftEdge: 220,
    rowY: (id) => ({ a: 18, b: 54, c: 90 })[id] ?? null,
    barStart: (id) => ({ a: 222, b: 320, c: 320 })[id] ?? null,
    barEnd: (id) => ({ a: 260, b: 360, c: 360 })[id] ?? null,
  };

  it('从前置右缘出发，折到后继行，箭头贴后继左缘', () => {
    const line = dependencyLines([edge('a', 'b')], g)[0]!;
    expect(line.points).toEqual([[260, 18], [268, 18], [268, 54], [314, 54]]);
    expect(line.arrow).toEqual({ x: 320, y: 54, dir: 1 });
    expect(line.truncated).toBe(false);
    expect(line.mid).toEqual([268, 36]);
    expect(linePath(line.points)).toBe('M260 18 L268 18 L268 54 L314 54');
    expect(arrowPoints(line.arrow)).toBe('320,54 314,49.8 314,58.2');
  });

  it('前置结束得比后继开始还晚：折点退到后继条形左边', () => {
    // c 在 a 右边结束（360 > 320），a→b 时折点按 xFrom+8 = 268 算，没超过 312，照常；用 b→a 看回折：b 结束 360 > a 开始 222
    const line = dependencyLines([edge('b', 'a')], g)[0]!;
    expect(line.points).toEqual([[360, 54], [214, 54], [214, 18], [216, 18]]);
    expect(line.arrow).toEqual({ x: 222, y: 18, dir: 1 });
  });

  it('前置不在行里（截断）：从条区左边缘画直线到后继；后继不在行里不画', () => {
    const line = dependencyLines([edge('z', 'b')], g)[0]!;
    expect(line.truncated).toBe(true);
    expect(line.points).toEqual([[220, 54], [314, 54]]);
    expect(dependencyLines([edge('a', 'z')], g)).toEqual([]);
    // 服务端标了截断但前置恰好有行：也按截断画（以服务端为准）
    expect(dependencyLines([edge('a', 'b', 'from')], g)[0]!.truncated).toBe(true);
  });
});
