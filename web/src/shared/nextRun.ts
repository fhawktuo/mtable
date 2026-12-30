import dayjs from 'dayjs';
import type { Trigger } from '@/api';

/**
 * 定时 / 临近日期触发器从 now 起的下一次时间（本地日历运算）。
 * 真后端的 nextRunAt 按服务端时区算，这里只给 mock 用；每月的「几号」只允许 1–28，所以一定找得到。
 * 放在 shared 里、不依赖别的业务模块：mock 在构建时要原样引入它。
 */
export function nextRunHint(trigger: Trigger, now: dayjs.Dayjs): dayjs.Dayjs | null {
  const c = trigger.config as unknown as Record<string, unknown>;
  const time = typeof c.time === 'string' && /^\d{2}:\d{2}$/.test(c.time) ? c.time : '09:00';
  const at = (d: dayjs.Dayjs) => d.hour(Number(time.slice(0, 2))).minute(Number(time.slice(3))).second(0).millisecond(0);
  const today = at(now);
  const daily = () => (today.isAfter(now) ? today : today.add(1, 'day'));
  if (trigger.type === 'relative_date') return daily();
  if (trigger.type !== 'schedule') return null;
  if (c.every === 'day') return daily();
  for (let i = 0; i <= 400; i += 1) {
    const d = now.startOf('day').add(i, 'day');
    // weekday：1 = 周一 … 7 = 周日；dayjs 的 day()：0 = 周日
    if (c.every === 'week' && d.day() !== Number(c.weekday) % 7) continue;
    if (c.every === 'month' && d.date() !== Number(c.monthDay)) continue;
    const t = at(d);
    if (t.isAfter(now)) return t;
  }
  return null;
}
