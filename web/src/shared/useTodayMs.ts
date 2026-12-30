import { useEffect, useState } from 'react';
import { zonedDayShift } from './time';

/**
 * 「现在」：平时不动，跨过本地午夜（按给定时区）或页面从后台回到前台时刷新一次。
 * 相对时间的筛选（今天、未来 / 过去 N 天…）过了午夜结果就变了：依赖这个值的条件菜单会重算起止日期，
 * 列表会重新取数（Q1）。
 */
export function useTodayMs(timeZone: string): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = () => {
      const nextMidnight = zonedDayShift(Date.now(), 1, timeZone);
      timer = setTimeout(() => {
        setNow(Date.now());
        schedule();
      }, Math.max(1000, nextMidnight - Date.now() + 50));
    };
    const onWake = () => {
      if (document.visibilityState !== 'visible') return;
      clearTimeout(timer);
      setNow(Date.now());
      schedule();
    };
    schedule();
    document.addEventListener('visibilitychange', onWake);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onWake);
    };
  }, [timeZone]);
  return now;
}
