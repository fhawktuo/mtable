import { useCallback, useEffect, useState } from 'react';
import { useAuthStore } from '@/store/auth';
import { emptyPreferences, parsePreferences, preferencesKey, type WorkspacePreferences } from './workspacePreferences';

function read(key: string | null): WorkspacePreferences {
  try { return key ? parsePreferences(localStorage.getItem(key)) : emptyPreferences(); }
  catch { return emptyPreferences(); }
}

/** 收藏和访问记录保存在当前浏览器，并按用户与空间隔离。 */
export function useWorkspacePreferences() {
  const userId = useAuthStore((s) => s.me?.user.id);
  const workspaceId = useAuthStore((s) => s.me?.workspace?.id);
  const key = userId && workspaceId ? preferencesKey(userId, workspaceId) : null;
  const [state, setState] = useState(() => ({ key, prefs: read(key) }));
  const prefs = state.key === key ? state.prefs : read(key);

  useEffect(() => {
    setState({ key, prefs: read(key) });
    const sync = (event: StorageEvent) => {
      if (event.key === key || event.key === null) setState({ key, prefs: read(key) });
    };
    window.addEventListener('storage', sync);
    return () => window.removeEventListener('storage', sync);
  }, [key]);

  const update = useCallback((change: (previous: WorkspacePreferences) => WorkspacePreferences) => {
    setState((previous) => {
      const next = change(previous.key === key ? previous.prefs : read(key));
      try { if (key) localStorage.setItem(key, JSON.stringify(next)); } catch { /* 存储不可用时保留本次会话 */ }
      return { key, prefs: next };
    });
  }, [key]);
  return { prefs, update };
}
