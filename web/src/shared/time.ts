/** 时区与日期区间工具（无第三方依赖，mock 与前端共用）。 */

export const UTC = 'UTC';

interface ZonedParts {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
  /** 0 = 周日 … 6 = 周六 */
  weekday: number;
}

const WEEKDAYS: Record<string, number> = { Sun: 0, Mon: 1, Tue: 2, Wed: 3, Thu: 4, Fri: 5, Sat: 6 };

const fmtCache = new Map<string, Intl.DateTimeFormat>();

function formatter(timeZone: string): Intl.DateTimeFormat {
  let f = fmtCache.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-US', {
      timeZone,
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      second: 'numeric',
      hourCycle: 'h23',
      weekday: 'short',
    });
    fmtCache.set(timeZone, f);
  }
  return f;
}

/** 某一时刻在给定时区的日历分量 */
export function zonedParts(ms: number, timeZone: string): ZonedParts {
  const parts = formatter(timeZone).formatToParts(new Date(ms));
  const get = (type: string) => Number(parts.find((p) => p.type === type)?.value ?? '0');
  const weekday = parts.find((p) => p.type === 'weekday')?.value ?? 'Sun';
  return {
    year: get('year'),
    month: get('month'),
    day: get('day'),
    hour: get('hour'),
    minute: get('minute'),
    second: get('second'),
    weekday: WEEKDAYS[weekday] ?? 0,
  };
}

/** 某时区里「当天 0 点」对应的时刻（毫秒） */
export function zonedDayStart(ms: number, timeZone: string): number {
  const p = zonedParts(ms, timeZone);
  return zonedWallClockToMs(p.year, p.month, p.day, 0, 0, 0, timeZone);
}

/** 夏令时的步长（大多数 1 小时，Lord Howe 30 分钟，历史上有 45 分钟的，Antarctica/Troll 2 小时） */
const DST_STEPS = [3_600_000, 2_700_000, 1_800_000, 7_200_000];

/**
 * 把某时区里的墙上时间换算成时刻（精确到秒）。先用两个偏移各算一个候选，再按墙上时间核对：
 * - 两个候选都对 → 墙上时间出现了两次（夏令时回拨，如 America/Havana 11 月第一个周日 00:00），取早的一次；
 * - 只有一个对 → 就它；
 * - 都不对 → 墙上时间不存在（夏令时在零点拨快，如 America/Santiago 9 月第一个周日 00:00 → 01:00），按切换前的偏移解释，落在切换瞬间；
 * - 候选相同还要往前探各步长，排除「两遍换算恰好落在第二次」的情况（特罗尔站回拨 2 小时，只探 1 小时会取到晚的）。
 * 与服务端 query.rs 的 local_midnight（chrono earliest()，不存在的按切换前偏移）一致。
 */
export function zonedWallClockToMs(
  year: number, month: number, day: number, hour: number, minute: number, second: number, timeZone: string,
): number {
  const asUtc = Date.UTC(year, month - 1, day, hour, minute, second);
  if (timeZone === UTC) return asUtc;
  // 某一时刻的偏移（本地 − UTC，毫秒）
  const offsetAt = (ms: number) => {
    const p = zonedParts(ms, timeZone);
    return Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute, p.second) - ms;
  };
  const sameWall = (ms: number) => {
    const q = zonedParts(ms, timeZone);
    return q.year === year && q.month === month && q.day === day && q.hour === hour && q.minute === minute && q.second === second;
  };
  const first = asUtc - offsetAt(asUtc);
  let t = first;
  const secondOffset = offsetAt(first);
  if (secondOffset !== offsetAt(asUtc)) {
    const second = asUtc - secondOffset;
    const okFirst = sameWall(first);
    const okSecond = sameWall(second);
    if (okFirst && okSecond) t = Math.min(first, second);
    else if (okFirst) t = first;
    else if (okSecond) t = second;
    else t = asUtc - offsetAt(Math.min(first, second));
  }
  // 出现两次的取早的一次：往前探一个步长看是否仍是同一墙上时间
  for (const step of DST_STEPS) {
    const earlier = t - step;
    if (earlier >= 0 && sameWall(earlier)) return earlier;
  }
  return t;
}

export function ymdInZone(ms: number, timeZone: string): string {
  const p = zonedParts(ms, timeZone);
  return `${String(p.year).padStart(4, '0')}-${String(p.month).padStart(2, '0')}-${String(p.day).padStart(2, '0')}`;
}

export const DAY_MS = 24 * 60 * 60 * 1000;

/** 解析 date（YYYY-MM-DD）或 RFC3339 值；无效返回 null */
export function parseDateValue(value: unknown): number | null {
  if (typeof value !== 'string' || !value) return null;
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? null : ms;
}

/** date 字段只取日期部分 */
export function dateOnly(value: string): string {
  return value.length > 10 ? value.slice(0, 10) : value;
}

/** 一周从周一开始：返回该时刻所在周的周一 0 点（按日历倒数，夏令时切换周不是 7 × 24 小时） */
export function weekStart(ms: number, timeZone: string): number {
  const dayStart = zonedDayStart(ms, timeZone);
  const p = zonedParts(dayStart, timeZone);
  const daysSinceMonday = (p.weekday + 6) % 7;
  return zonedDayShift(dayStart, -daysSinceMonday, timeZone);
}

export interface BucketRange {
  /** 闭区间起点 */
  startMs: number;
  /** 终点（含）：右端零点的前一毫秒，最后一天的 23:59:59.999 也命中 */
  endMs: number;
}


// 月 / 年的边界取给定时区的墙上日历（对 date 字段调用时 timeZone = 'UTC'，就是纯日期的月初 / 年初）
function monthRange(year: number, month: number, offset: number, timeZone: string): BucketRange {
  const total = year * 12 + (month - 1) + offset;
  const y = Math.floor(total / 12);
  const m = total - y * 12 + 1;
  const start = zonedWallClockToMs(y, m, 1, 0, 0, 0, timeZone);
  const end = zonedWallClockToMs(y, m + 1, 1, 0, 0, 0, timeZone) - 1;
  return { startMs: start, endMs: end };
}

/** 某时区一个自然日的闭区间：[当天 0 点, 第二天 0 点 − 1 毫秒]；夏令时切换日是 23 或 25 小时 */
function daySpan(dayStart: number, timeZone: string): BucketRange {
  return { startMs: dayStart, endMs: zonedDayShift(dayStart, 1, timeZone) - 1 };
}

/**
 * is_within 的时间桶。nowMs 是「今天」的任意时刻，timeZone 决定日界。
 * 日 / 周 / 月 / 年的边界都取给定时区的日历（本地午夜），夏令时切换日不是 24 小时——与服务端一致。
 * 对 date 字段调用时传 timeZone = 'UTC' 且 nowMs 取当天日期的 UTC 0 点。
 */
export function bucketRange(
  bucket: string, nowMs: number, timeZone: string,
): BucketRange | null {
  const dayStart = zonedDayStart(nowMs, timeZone);
  const p = zonedParts(dayStart, timeZone);
  switch (bucket) {
    case 'today': return daySpan(dayStart, timeZone);
    case 'yesterday': return daySpan(zonedDayShift(dayStart, -1, timeZone), timeZone);
    case 'tomorrow': return daySpan(zonedDayShift(dayStart, 1, timeZone), timeZone);
    case 'this_week': {
      const s = weekStart(dayStart, timeZone);
      return { startMs: s, endMs: zonedDayShift(s, 7, timeZone) - 1 };
    }
    case 'last_week': {
      const s = zonedDayShift(weekStart(dayStart, timeZone), -7, timeZone);
      return { startMs: s, endMs: zonedDayShift(s, 7, timeZone) - 1 };
    }
    case 'next_week': {
      const s = zonedDayShift(weekStart(dayStart, timeZone), 7, timeZone);
      return { startMs: s, endMs: zonedDayShift(s, 7, timeZone) - 1 };
    }
    case 'this_month': return monthRange(p.year, p.month, 0, timeZone);
    case 'last_month': return monthRange(p.year, p.month, -1, timeZone);
    case 'next_month': return monthRange(p.year, p.month, 1, timeZone);
    case 'this_year': return { startMs: zonedWallClockToMs(p.year, 1, 1, 0, 0, 0, timeZone), endMs: zonedWallClockToMs(p.year + 1, 1, 1, 0, 0, 0, timeZone) - 1 };
    case 'last_year': return { startMs: zonedWallClockToMs(p.year - 1, 1, 1, 0, 0, 0, timeZone), endMs: zonedWallClockToMs(p.year, 1, 1, 0, 0, 0, timeZone) - 1 };
    default: return null;
  }
}

/* ---------- 未来 / 过去 N 天（Q1，docs/实施方案/09-筛选与分组.md#q1） ---------- */

/** 某个日历日（YYYY-MM-DD）在给定时区的零点；日期格式不对返回 null */
export function zonedYmdToMs(ymd: string, timeZone: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(ymd);
  if (!m) return null;
  return zonedWallClockToMs(Number(m[1]), Number(m[2]), Number(m[3]), 0, 0, 0, timeZone);
}

/**
 * 某时区「今天」往前 / 往后数 days 天那一天的本地零点。按日历算而不是加 days × 24 小时：
 * 夏令时切换的日子只有 23 或 25 小时。
 */
export function zonedDayShift(nowMs: number, days: number, timeZone: string): number {
  const p = zonedParts(nowMs, timeZone);
  const t = new Date(Date.UTC(p.year, p.month - 1, p.day + days));
  return zonedWallClockToMs(t.getUTCFullYear(), t.getUTCMonth() + 1, t.getUTCDate(), 0, 0, 0, timeZone);
}

/**
 * 未来 / 过去 N 天：next_days = [明天零点, 今天 + n + 1 天零点)，past_days = [今天 − n 天零点, 今天零点)，都不含今天。
 * 边界取本地午夜，返回闭区间（endMs = 右端零点 − 1 毫秒）。
 * 对 date 字段调用时传 timeZone = 'UTC'、nowMs 取当天日期的 UTC 0 点（同 bucketRange 的约定）。
 */
export function daysRange(kind: 'next_days' | 'past_days', n: number, nowMs: number, timeZone: string): BucketRange {
  const first = zonedDayShift(nowMs, kind === 'next_days' ? 1 : -n, timeZone);
  const end = zonedDayShift(nowMs, kind === 'next_days' ? n + 1 : 0, timeZone);
  return { startMs: first, endMs: end - 1 };
}

/** 未来 / 过去 N 天对应的起止本地日（含两端），给人看的 */
export function daysDateRange(kind: 'next_days' | 'past_days', n: number, nowMs: number, timeZone: string): { startDate: string; endDate: string } {
  const r = daysRange(kind, n, nowMs, timeZone);
  return { startDate: ymdInZone(r.startMs, timeZone), endDate: ymdInZone(r.endMs, timeZone) };
}