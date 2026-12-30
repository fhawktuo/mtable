import { createContext, useCallback, useContext, useLayoutEffect, useRef } from 'react';
import type { BlockerFunction } from 'react-router';

export const DraftGuards = createContext<Set<BlockerFunction> | null>(null);

/** 只阻止会卸载草稿的导航。返回的函数供已经确认关闭或删除的编辑器放行本次跳转。 */
export function useUnsavedChanges(dirty: boolean, scope?: 'settings' | 'record') {
  const guards = useContext(DraftGuards);
  const skip = useRef(false);
  useLayoutEffect(() => {
    if (!dirty) return;
    const guard: BlockerFunction = ({ currentLocation, nextLocation }) => {
      if (skip.current) return false;
      if (scope === 'settings' && /^\/settings(?:\/[^/]+)?\/?$/.test(nextLocation.pathname)) return false;
      if (currentLocation.pathname !== nextLocation.pathname) return true;
      return scope === 'record' && new URLSearchParams(currentLocation.search).get('record')
        !== new URLSearchParams(nextLocation.search).get('record');
    };
    const warn = (event: BeforeUnloadEvent) => {
      if (skip.current) return;
      event.preventDefault();
      event.returnValue = true;
    };
    guards?.add(guard);
    window.addEventListener('beforeunload', warn);
    return () => {
      guards?.delete(guard);
      window.removeEventListener('beforeunload', warn);
    };
  }, [guards, dirty, scope]);
  return useCallback(() => {
    skip.current = true;
    queueMicrotask(() => { skip.current = false; });
  }, []);
}
