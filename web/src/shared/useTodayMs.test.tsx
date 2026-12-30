import { afterEach, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { fireEvent } from '@testing-library/react';
import { useTodayMs } from './useTodayMs';
import { ymdInZone } from './time';

afterEach(() => vi.useRealTimers());

it('平时不动；跨过本地午夜刷新一次，页面回到前台也刷新（Q1 跨午夜重新取数）', () => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(new Date('2026-12-30T15:59:00.000Z')); // 上海 12-30 23:59
  const { result } = renderHook(() => useTodayMs('Asia/Shanghai'));
  expect(ymdInZone(result.current, 'Asia/Shanghai')).toBe('2026-12-30');
  act(() => { vi.advanceTimersByTime(30_000); });
  expect(result.current).toBe(Date.parse('2026-12-30T15:59:00.000Z'));
  // 午夜定时器：到 12-31 00:00:00.050 触发
  act(() => { vi.advanceTimersByTime(31_000); });
  expect(ymdInZone(result.current, 'Asia/Shanghai')).toBe('2026-12-31');
  const atMidnight = result.current;
  // 之后一小时没有变化；页面回到前台 → 刷新到当前时刻
  act(() => { vi.advanceTimersByTime(3_600_000); });
  expect(result.current).toBe(atMidnight);
  Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
  act(() => { fireEvent(document, new Event('visibilitychange')); });
  expect(result.current).toBeGreaterThanOrEqual(Date.parse('2026-12-30T17:00:00.000Z'));
});
