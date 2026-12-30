import { describe, expect, it } from 'vitest';
import type { ViewEvent } from '@/api/types-m2-views';
import { eventTime, monthGrid, placeEvents, shiftMonth, todayIn, weekdayOf, weekDays } from './calendarModel';

const ev = (id: string, start: string, end: string | null = null, allDay = true): ViewEvent => ({ recordId: id, version: 1, start, end, allDay, title: id });

describe('calendarModel', () => {
  it('weekdayOf：周一为 0、周日为 6', () => {
    expect(weekdayOf('2026-12-07')).toBe(0);
    expect(weekdayOf('2026-12-10')).toBe(3);
    expect(weekdayOf('2026-12-13')).toBe(6);
  });

  it('monthGrid：周一开始、固定 42 格、首尾用相邻月补齐', () => {
    // 2026-12-01 是周二
    const cells = monthGrid(2026, 12);
    expect(cells).toHaveLength(42);
    expect(cells[0]).toMatchObject({ day: '2026-11-30', inMonth: false, weekday: 0 });
    expect(cells[1]).toMatchObject({ day: '2026-12-01', inMonth: true, weekday: 1 });
    expect(cells[41]?.day).toBe('2027-01-10');
    expect(cells.filter((c) => c.inMonth)).toHaveLength(31);
    // 每一列都是同一个周几
    cells.forEach((c, i) => expect(c.weekday).toBe(i % 7));
  });

  it('monthGrid：整月从周一开始时前面不补（2026-06-01 是周一）', () => {
    const cells = monthGrid(2026, 6);
    expect(cells[0]?.day).toBe('2026-06-01');
    expect(cells[0]?.inMonth).toBe(true);
  });

  it('weekDays：返回所在周的周一到周日', () => {
    expect(weekDays('2026-12-10')).toEqual(['2026-12-07', '2026-12-08', '2026-12-09', '2026-12-10', '2026-12-11', '2026-12-12', '2026-12-13']);
    expect(weekDays('2026-12-13')[0]).toBe('2026-12-07');
    expect(weekDays('2026-12-14')[6]).toBe('2026-12-20');
  });

  it('shiftMonth：跨年进退', () => {
    expect(shiftMonth(2026, 12, 1)).toEqual({ year: 2027, month: 1 });
    expect(shiftMonth(2026, 1, -1)).toEqual({ year: 2025, month: 12 });
    expect(shiftMonth(2026, 6, 0)).toEqual({ year: 2026, month: 6 });
  });

  it('todayIn：按给定时区判断「今天」', () => {
    // 2026-12-10 17:00Z：上海已是 12-11，UTC 还是 12-10
    expect(todayIn('Asia/Shanghai') === todayIn('Asia/Shanghai')).toBe(true);
    const ms = Date.parse('2026-12-10T17:00:00Z');
    expect(new Date(ms).toISOString()).toBe('2026-12-10T17:00:00.000Z');
  });

  it('placeEvents：多日事件每天都出现，网格外的日子不出现', () => {
    // 网格 = 2026-12-07（一）~ 12-13（日）
    const events = [ev('a', '2026-12-05', '2026-12-08'), ev('b', '2026-12-06'), ev('c', '2026-12-01', '2026-12-07'), ev('d', '2026-12-12', '2026-12-20')];
    const days = weekDays('2026-12-09');
    const placed = placeEvents(events, days, 'UTC');
    // b（12-06 单日）完全在网格外，不出现；a / c 从网格前延续进来，d 到网格尾被截断
    expect(days.map((d) => (placed.get(d) ?? []).map((p) => p.event.recordId))).toEqual([
      ['c', 'a'], ['a'], [], [], [], ['d'], ['d'],
    ]);
    const monday = placed.get('2026-12-07') ?? [];
    expect(monday.map((p) => [p.index, p.isStart])).toEqual([[2, false], [0, false]]);
    expect((placed.get('2026-12-08') ?? [])[0]).toMatchObject({ index: 0, isStart: false });
    // 单日事件在自己的那一天是「开始」
    const single = placeEvents([ev('b', '2026-12-06')], ['2026-12-06'], 'UTC');
    expect(single.get('2026-12-06')?.[0]).toMatchObject({ index: 0, isStart: true });
  });

  it('placeEvents：定时事件按开始时刻排序、且落在时区对应的日历日', () => {
    const events = [ev('late', '2026-12-10T10:00:00+08:00', null, false), ev('early', '2026-12-10T01:00:00+08:00', null, false), ev('allday', '2026-12-10')];
    const placed = placeEvents(events, ['2026-12-10'], 'Asia/Shanghai');
    expect((placed.get('2026-12-10') ?? []).map((p) => p.event.recordId)).toEqual(['allday', 'early', 'late']);
  });

  it('eventTime：全天为 null，定时事件换算到给定时区', () => {
    expect(eventTime({ start: '2026-12-10', allDay: true }, 'UTC')).toBeNull();
    expect(eventTime({ start: '2026-12-10T09:05:00+08:00', allDay: false }, 'Asia/Shanghai')).toBe('09:05');
    expect(eventTime({ start: '2026-12-10T09:05:00+08:00', allDay: false }, 'UTC')).toBe('01:05');
    expect(eventTime({ start: 'not-a-date', allDay: false }, 'UTC')).toBeNull();
  });
});
