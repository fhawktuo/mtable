import { useEffect, useState } from 'react';
import type { DashboardFilterState, DashboardFilterValue } from '@/api/types-m2-dash';

function encode(state: DashboardFilterState): string {
  if (!Object.keys(state).length) return '';
  const bytes = new TextEncoder().encode(JSON.stringify(state));
  return btoa(Array.from(bytes, (b) => String.fromCharCode(b)).join('')).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function decode(raw: string): DashboardFilterState {
  try {
    if (raw.length > 32768) return {};
    const bytes = Uint8Array.from(atob(raw.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
    const v: unknown = JSON.parse(new TextDecoder().decode(bytes));
    if (!v || typeof v !== 'object' || Array.isArray(v)) return {};
    return v as DashboardFilterState;
  } catch { return {}; }
}

function read(id: string): DashboardFilterState {
  const url = new URL(window.location.href);
  const fromUrl = url.searchParams.get('f');
  if (fromUrl !== null) return decode(fromUrl);
  try { return decode(sessionStorage.getItem('dashboard-filters:' + id) ?? ''); } catch { return {}; }
}

export function useDashboardFilters(id: string) {
  const [session, setSession] = useState(() => ({ id, state: read(id) }));
  const state = session.id === id ? session.state : read(id);
  const encoded = encode(state);
  const [request, setRequest] = useState(() => ({ id, encoded }));
  useEffect(() => {
    const timer = window.setTimeout(() => setRequest({ id, encoded }), 300);
    return () => window.clearTimeout(timer);
  }, [id, encoded]);
  useEffect(() => {
    const restore = () => setSession({ id, state: read(id) });
    window.addEventListener('popstate', restore);
    return () => window.removeEventListener('popstate', restore);
  }, [id]);
  const save = (next: DashboardFilterState) => {
    setSession({ id, state: next });
    const value = encode(next);
    const url = new URL(window.location.href);
    if (value) url.searchParams.set('f', value); else url.searchParams.delete('f');
    window.history.replaceState(window.history.state, '', url);
    try {
      if (value) sessionStorage.setItem('dashboard-filters:' + id, value);
      else sessionStorage.removeItem('dashboard-filters:' + id);
    } catch { /* 会话存储可能不可用 */ }
  };
  return {
    state, encoded: request.id === id ? request.encoded : encoded,
    setValue: (filterId: string, value: DashboardFilterValue | null) => save({ ...state, [filterId]: value }),
    reset: (filterId: string) => { const next = { ...state }; delete next[filterId]; save(next); },
  };
}
