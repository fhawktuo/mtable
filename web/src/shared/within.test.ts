import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { Field, FilterGroup, RecordItem } from '../api/types.js';
import { daysValueError, isWithinValue, withinValueLabel } from './filterOps.js';
import { filterUsesRelativeDates, matchesFilter, validateFilter, withinBounds, type EvalContext } from './filterEval.js';
import { DAY_MS, bucketRange, daysDateRange, daysRange, zonedParts, zonedYmdToMs, zonedWallClockToMs } from './time.js';

/**
 * Q1-1 / Q1-2：与 Rust 单测（crates/mt-core/src/within.rs）读同一份样本，两侧对 is_within 的区间计算必须让同一组样本同时通过。
 * ranges：按 now 与 timeZone 算 [start, end)，startDate / endDate 是起止本地日（含两端）；hits / misses 里的
 * YYYY-MM-DD 是日期列的值或本地日，带偏移的是时间列的值，null 是空值（任何相对区间都不命中）。
 */
interface RangeCase {
  name: string; now: string; timeZone: string; value: string | { kind: string; n: number };
  start: string; end: string; startDate: string; endDate: string;
  hits: (string | null)[]; misses: (string | null)[];
}
interface InvalidCase { name: string; value: unknown; field: string }
interface Samples { ranges: RangeCase[]; invalid: InvalidCase[] }
const SAMPLES_PATH = ['../crates/mt-core/src/within_samples.json', 'crates/mt-core/src/within_samples.json']
  .map((rel) => resolve(process.cwd(), rel))
  .find((abs) => existsSync(abs));
const samples = JSON.parse(readFileSync(SAMPLES_PATH!, 'utf8')) as Samples;

const mk = (type: Field['type']): Field => ({ id: type, tableId: 't', name: type, type, options: null, isPrimary: false, isRequired: false, isUnique: false, position: 0, defaultValue: null, description: null, createdAt: '', updatedAt: '' });
const dateField = mk('date');
const dateTimeField = mk('dateTime');
const fields = [dateField, dateTimeField];

function ctx(c: RangeCase): EvalContext {
  return { fields, timeZone: c.timeZone, nowMs: Date.parse(c.now) };
}

function record(field: Field, value: string | null): RecordItem {
  return { id: 'r', tableId: 't', version: 1, createdAt: '', updatedAt: '', data: value === null ? {} : { [field.id]: value } } as RecordItem;
}

function group(field: Field, value: unknown): FilterGroup {
  return { conj: 'and', children: [{ fieldId: field.id, op: 'is_within', value }] };
}

describe('Q1 未来 / 过去 N 天：共享样本（与服务端同源）', () => {
  it('Q1-1 两个本地午夜做边界：区间端点、起止本地日与样本一致（含上海跨年、纽约夏令时）', () => {
    for (const c of samples.ranges) {
      const start = Date.parse(c.start);
      const end = Date.parse(c.end);
      // 时间列：区间是两个本地午夜；日期列：按纯日期（UTC 0 点）比，左端 = 起始日、右端在结束日之内
      const dayLo = Date.parse(c.startDate);
      const dayHi = Date.parse(c.endDate);
      for (const field of fields) {
        const isDate = field.type === 'date';
        const b = withinBounds(c.value, field, ctx(c));
        expect(b, `${c.name} / ${field.type}：有区间`).not.toBeNull();
        expect(b!.lower, `${c.name} / ${field.type}：左端`).toBe(isDate ? dayLo : start);
        // 旧时间桶的右端按秒取（−1000），N 天按毫秒取（−1）；都在右端之前
        expect(b!.upper, `${c.name} / ${field.type}：右端不早于结束日 / 次日零点前 1 秒`).toBeGreaterThanOrEqual(isDate ? dayHi : end - 1000);
        expect(b!.upper, `${c.name} / ${field.type}：右端`).toBeLessThan(isDate ? dayHi + DAY_MS : end);
      }
      if (typeof c.value === 'object') {
        const kind = c.value.kind as 'next_days' | 'past_days';
        expect(daysDateRange(kind, c.value.n, Date.parse(c.now), c.timeZone), c.name).toEqual({ startDate: c.startDate, endDate: c.endDate });
        // 右端 = 右端零点 − 1 毫秒：最后一天的 23:59:59.999 也命中
        expect(daysRange(kind, c.value.n, Date.parse(c.now), c.timeZone), c.name).toEqual({ startMs: start, endMs: end - 1 });
      }
    }
  });

  it('Q1-1 日期列按日比、时间列按时刻比：hits 全命中、misses 全不命中（null 不命中）', () => {
    for (const c of samples.ranges) {
      const context = ctx(c);
      for (const field of fields) {
        const filter = group(field, c.value);
        for (const h of c.hits) {
          expect(matchesFilter(record(field, h), filter, context), `${c.name} / ${field.type}：${h} 应命中`).toBe(true);
        }
        for (const m of c.misses) {
          expect(matchesFilter(record(field, m), filter, context), `${c.name} / ${field.type}：${m} 不应命中`).toBe(false);
        }
      }
    }
  });

  it('Q1-2 非法取值被拒：n 为 0 / 负 / 小数 / 超 1000 / 缺失 / 字符串，kind 不对，值不是对象或桶名', () => {
    expect(samples.invalid.length).toBeGreaterThanOrEqual(16);
    for (const c of samples.invalid) {
      expect(isWithinValue(c.value), c.name).toBe(false);
      expect(daysValueError(c.value), c.name).not.toBeNull();
      if (c.field !== 'value') expect(daysValueError(c.value), `${c.name}：原因要带落点`).toContain(c.field.replace('value.', ''));
      expect(validateFilter(group(dateField, c.value), fields), c.name).toBe('VALIDATION_FAILED');
      // 原因里不回显原值（字符串值）
      if (typeof c.value === 'string') expect(daysValueError(c.value), c.name).not.toContain(c.value);
      expect(withinBounds(c.value, dateTimeField, { fields, timeZone: 'Asia/Shanghai', nowMs: 0 }), c.name).toBeNull();
    }
  });

  it('零点不存在 / 出现两次 / 恰在切换点上的时区，本地零点与服务端同一口径（圣地亚哥、哈瓦那、特罗尔站）', () => {
    expect(zonedYmdToMs('2026-09-06', 'America/Santiago')).toBe(Date.parse('2026-09-06T04:00:00.000Z'));
    expect(zonedYmdToMs('2026-04-05', 'America/Santiago')).toBe(Date.parse('2026-04-05T04:00:00.000Z'));
    expect(zonedYmdToMs('2026-04-06', 'America/Santiago')).toBe(Date.parse('2026-04-06T04:00:00.000Z'));
    // 哈瓦那 2026-11-01 00:00 真的出现两次（04:00Z -04 与 05:00Z -05 都是墙上 00:00），取早的一次
    const wall = (ms: number) => { const p = zonedParts(ms, 'America/Havana'); return `${p.month}-${p.day} ${p.hour}:${p.minute}`; };
    expect(wall(Date.parse('2026-11-01T04:00:00.000Z'))).toBe('11-1 0:0');
    expect(wall(Date.parse('2026-11-01T05:00:00.000Z'))).toBe('11-1 0:0');
    expect(zonedYmdToMs('2026-11-01', 'America/Havana')).toBe(Date.parse('2026-11-01T04:00:00.000Z'));
    expect(zonedYmdToMs('2026-11-02', 'America/Havana')).toBe(Date.parse('2026-11-02T05:00:00.000Z'));
    // 特罗尔站 2026-10-25 回拨 2 小时（03:00 +02 → 01:00 +00）：折叠中的 01:30 取早的那次（23:30Z），零点本身在前一天 22:00Z
    expect(zonedWallClockToMs(2026, 10, 25, 1, 30, 0, 'Antarctica/Troll')).toBe(Date.parse('2026-10-24T23:30:00.000Z'));
    expect(zonedYmdToMs('2026-10-25', 'Antarctica/Troll')).toBe(Date.parse('2026-10-24T22:00:00.000Z'));
    // 固定桶也按日历边界：纽约春令时周的 this_week 是 167 小时，tomorrow 那天只有 23 小时
    expect(bucketRange('this_week', Date.parse('2026-03-06T17:00:00.000Z'), 'America/New_York')).toEqual({ startMs: Date.parse('2026-03-02T05:00:00.000Z'), endMs: Date.parse('2026-03-09T04:00:00.000Z') - 1 });
    expect(bucketRange('tomorrow', Date.parse('2026-03-07T17:00:00.000Z'), 'America/New_York')).toEqual({ startMs: Date.parse('2026-03-08T05:00:00.000Z'), endMs: Date.parse('2026-03-09T04:00:00.000Z') - 1 });
  });

  it('展示文字与「是否含相对时间」', () => {
    expect(withinValueLabel({ kind: 'next_days', n: 3 })).toBe('未来 3 天');
    expect(withinValueLabel({ kind: 'past_days', n: 14 })).toBe('过去 14 天');
    expect(withinValueLabel('this_month')).toBe('本月');
    expect(filterUsesRelativeDates(null)).toBe(false);
    expect(filterUsesRelativeDates(group(dateField, 'today'))).toBe(true);
    expect(filterUsesRelativeDates({ conj: 'or', children: [{ conj: 'and', children: [{ fieldId: dateField.id, op: 'is_within', value: { kind: 'past_days', n: 1 } }] }] })).toBe(true);
    expect(filterUsesRelativeDates({ conj: 'and', children: [{ fieldId: dateField.id, op: 'eq', value: '2026-12-31' }] })).toBe(false);
  });
});
