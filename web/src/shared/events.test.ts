import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '../api/types.js';
import type { ViewEvent } from '../api/types-m2-views.js';
import { addDays, dailySummariesOf, diffDays, eventDays, eventOfRecord, eventInRange, eventsBounds, type EventFields } from './events.js';

const field = (id: string, type: Field['type'], isPrimary = false): Field => ({
  id, tableId: 't', name: id, type, options: null, isPrimary, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const rec = (id: string, data: Record<string, unknown>, version = 3): RecordItem => ({
  id, tableId: 't', version, data, createdAt: '', updatedAt: '', createdBy: 'u', updatedBy: 'u',
} as unknown as RecordItem);
const TZ = 'Asia/Shanghai';
const title = field('title', 'singleLineText', true);
const start = field('start', 'date');
const end = field('end', 'date');
const fields: EventFields = { startField: start, endField: end, displayField: null, primaryField: title };
const ev = (p: Partial<ViewEvent>): Pick<ViewEvent, 'start' | 'end' | 'allDay'> => ({ start: '2026-12-10', end: null, allDay: true, ...p });

describe('eventOfRecord', () => {
  it('date 字段：全天事件，起止都取日期部分', () => {
    const e = eventOfRecord(rec('1', { title: '大扫除', start: '2026-12-10', end: '2026-12-12T08:00:00Z' }), fields, TZ);
    expect(e).toEqual({ recordId: '1', version: 3, start: '2026-12-10', end: '2026-12-12', allDay: true, title: '大扫除',
      titleParts: [{ fieldId: 'title', value: '大扫除' }] });
  });

  it('结束为空就是单日；开始为空没有事件', () => {
    expect(eventOfRecord(rec('1', { title: 'A', start: '2026-12-10' }), fields, TZ)?.end).toBeNull();
    expect(eventOfRecord(rec('1', { title: 'A', start: null }), fields, TZ)).toBeNull();
    expect(eventOfRecord(rec('1', { title: 'A' }), fields, TZ)).toBeNull();
  });

  it('dateTime 字段：非全天，保留原始时间；标题字段优先于主字段', () => {
    const s = field('s', 'dateTime');
    const e = eventOfRecord(
      rec('1', { title: '主字段', s: '2026-12-10T09:00:00+08:00' }),
      { startField: s, endField: null, displayField: title, primaryField: field('p', 'singleLineText', true) },
      TZ,
    );
    expect(e).toMatchObject({ start: '2026-12-10T09:00:00+08:00', end: null, allDay: false, title: '主字段' });
  });

  it('组合标题按顺序读取普通字段与派生字段', () => {
    const amount = field('amount', 'number');
    const formula = { ...field('formula', 'formula'), options: { resultType: 'number' } } as Field;
    const record = { ...rec('1', { title: '甲', start: '2026-12-10', amount: 10 }), derived: { formula: 20 } };
    const event = eventOfRecord(record, { ...fields, titleFields: [title, formula, amount], titleSeparator: ' / ' }, TZ);
    expect(event?.titleParts).toEqual([
      { fieldId: 'title', value: '甲' }, { fieldId: 'formula', value: 20 }, { fieldId: 'amount', value: 10 },
    ]);
    expect(event?.title).toContain('甲 / 20');
  });
});

describe('dailySummariesOf', () => {
  it('按本地日历日统计跨日记录，忽略空值并限制范围', () => {
    const amount = field('amount', 'number');
    const rows = [
      { event: { recordId: 'a', version: 1, start: '2026-12-09T17:00:00Z', end: '2026-12-11T17:00:00Z', allDay: false, title: '' }, record: rec('a', { amount: 10 }) },
      { event: { recordId: 'b', version: 1, start: '2026-12-11', end: null, allDay: true, title: '' }, record: rec('b', { amount: 30 }) },
      { event: { recordId: 'c', version: 1, start: '2026-12-11', end: null, allDay: true, title: '' }, record: rec('c', { amount: null }) },
    ];
    expect(dailySummariesOf(rows, [amount], [{ fn: 'count' }, { fn: 'sum', fieldId: 'amount' }, { fn: 'avg', fieldId: 'amount' }],
      '2026-12-11', '2026-12-12', TZ)).toEqual({
      '2026-12-11': [3, 40, 20], '2026-12-12': [1, 10, 10],
    });
  });
});

describe('eventDays / eventInRange', () => {
  it('按天取闭区间；结束早于开始按同一天', () => {
    expect(eventDays(ev({ start: '2026-12-10', end: '2026-12-12' }), TZ)).toEqual({ startDay: '2026-12-10', endDay: '2026-12-12' });
    expect(eventDays(ev({ start: '2026-12-10' }), TZ)).toEqual({ startDay: '2026-12-10', endDay: '2026-12-10' });
    expect(eventDays(ev({ start: '2026-12-12', end: '2026-12-10' }), TZ)).toEqual({ startDay: '2026-12-12', endDay: '2026-12-12' });
  });

  it('dateTime 按时区划日界：UTC 23:30 在上海是第二天', () => {
    expect(eventDays(ev({ start: '2026-12-31T23:30:00Z', allDay: false }), TZ)).toEqual({ startDay: '2027-01-01', endDay: '2027-01-01' });
    expect(eventDays(ev({ start: '2026-12-31T23:30:00Z', allDay: false }), 'UTC')).toEqual({ startDay: '2026-12-31', endDay: '2026-12-31' });
  });

  it('与区间按天重叠就算在内，边界两端都算', () => {
    const range = eventInRange(ev({ start: '2026-12-10', end: '2026-12-14' }), '2026-12-01', '2026-12-10', TZ);
    expect(range).toBe(true);
    expect(eventInRange(ev({ start: '2026-12-10', end: '2026-12-14' }), '2026-12-14', '2026-12-31', TZ)).toBe(true);
    // 跨出区间两侧的长事件
    expect(eventInRange(ev({ start: '2026-11-30', end: '2027-01-05' }), '2026-12-01', '2026-12-31', TZ)).toBe(true);
    expect(eventInRange(ev({ start: '2026-12-01', end: '2026-12-09' }), '2026-12-10', '2026-12-31', TZ)).toBe(false);
    expect(eventInRange(ev({ start: '2027-01-01' }), '2026-12-01', '2026-12-31', TZ)).toBe(false);
  });
});

describe('日期工具', () => {
  it('addDays 跨月跨年，diffDays 是日历日差', () => {
    expect(addDays('2026-12-31', 1)).toBe('2027-01-01');
    expect(addDays('2028-02-28', 1)).toBe('2028-02-29');
    expect(addDays('2026-03-01', -1)).toBe('2026-02-28');
    expect(diffDays('2026-12-28', '2027-01-03')).toBe(6);
    expect(diffDays('2027-01-03', '2026-12-28')).toBe(-6);
  });

  it('eventsBounds 取最早开始 / 最晚结束；没有事件返回 null', () => {
    expect(eventsBounds([], TZ)).toBeNull();
    const events: ViewEvent[] = [
      { recordId: 'a', version: 1, start: '2026-12-20', end: '2027-01-02', allDay: true, title: 'a' },
      { recordId: 'b', version: 1, start: '2026-12-05', end: null, allDay: true, title: 'b' },
      { recordId: 'c', version: 1, start: '2026-12-31T23:30:00Z', end: null, allDay: false, title: 'c' },
    ];
    expect(eventsBounds(events, TZ)).toEqual({ min: '2026-12-05', max: '2027-01-02' });
  });
});
