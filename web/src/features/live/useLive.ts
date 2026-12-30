import { useCallback, useEffect, useMemo, useRef } from 'react';
import type { LiveEvent } from '@/api/live';
import { subscribeLive } from './liveBus';
import { createLiveRefreshQueue } from './liveRefresh';

/** 订阅总线；回调每次渲染取最新的，不用进依赖。 */
export function useLiveEvent(onEvent: (ev: LiveEvent) => void): void {
  const ref = useRef(onEvent);
  ref.current = onEvent;
  useEffect(() => subscribeLive((ev) => ref.current(ev)), []);
}

/** 按页面筛选事件，合并各自需要刷新的目标。切换页面时取消尚未执行的刷新。 */
export function useLiveRefresh<Key extends string>(
  select: (ev: LiveEvent) => readonly Key[],
  refresh: (keys: ReadonlySet<Key>) => void,
  waitMs: number,
  scope: string,
): void {
  const handlers = useRef({ select, refresh });
  handlers.current = { select, refresh };
  const queue = useMemo(
    () => createLiveRefreshQueue<Key>((keys) => handlers.current.refresh(keys), waitMs),
    // 页面变化时丢弃上一页的待刷新目标。
    [waitMs, scope],
  );
  useEffect(() => {
    const unsubscribe = subscribeLive((ev) => queue.add(handlers.current.select(ev)));
    return () => {
      unsubscribe();
      queue.cancel();
    };
  }, [queue]);
}

/** 先立即执行，窗口内的后续调用合并成窗口结束时的一次（150 毫秒合并 + 300 毫秒去抖 = 别人的改动最迟半秒出现）。 */
export function useDebouncedCallback<A extends unknown[]>(fn: (...args: A) => void, waitMs: number): (...args: A) => void {
  const ref = useRef(fn);
  ref.current = fn;
  const timer = useRef<number | undefined>(undefined);
  const last = useRef(0);
  const cb = useCallback(
    (...args: A) => {
      const remaining = waitMs - (Date.now() - last.current);
      if (remaining <= 0) {
        last.current = Date.now();
        ref.current(...args);
        return;
      }
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        last.current = Date.now();
        ref.current(...args);
      }, remaining);
    },
    [waitMs],
  );
  useEffect(() => () => window.clearTimeout(timer.current), [cb]);
  return cb;
}

/** 这张表的记录变了（别人改了、自动化跑了、按钮触发了）→ 软重取；重连后的 ready 也算。 */
export function useTableLive(tableId: string | null | undefined, onRecords: () => void): void {
  const fire = useDebouncedCallback(onRecords, 300);
  useLiveEvent(
    useCallback(
      (ev) => {
        if (ev.type === 'ready') {
          if (tableId) fire();
          return;
        }
        if ((ev.type === 'records.changed' || ev.type === 'records.reordered') && ev.tableId === tableId) fire();
      },
      [tableId, fire],
    ),
  );
}
