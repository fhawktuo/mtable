import type { Base } from '@/api/types';

export interface WorkspacePreferences {
  favorites: string[];
  recent: string[];
  visitedAt?: Record<string, string>;
}

export const emptyPreferences = (): WorkspacePreferences => ({ favorites: [], recent: [] });

export function preferencesKey(userId: string, workspaceId: string): string {
  return 'mtable:workspace:' + encodeURIComponent(workspaceId) + ':' + encodeURIComponent(userId);
}

export function parsePreferences(raw: string | null): WorkspacePreferences {
  if (!raw) return emptyPreferences();
  try {
    const data: unknown = JSON.parse(raw);
    if (!data || typeof data !== 'object') return emptyPreferences();
    const strings = (value: unknown): string[] => Array.isArray(value)
      ? [...new Set(value.filter((id): id is string => typeof id === 'string' && !!id))]
      : [];
    const prefs = data as Partial<WorkspacePreferences>;
    const recent = strings(prefs.recent).slice(0, 50);
    const visitedAt = Object.fromEntries(recent.flatMap((id) => {
      const value = prefs.visitedAt?.[id];
      return typeof value === 'string' && Number.isFinite(Date.parse(value)) ? [[id, value]] : [];
    }));
    return { favorites: strings(prefs.favorites), recent, ...(Object.keys(visitedAt).length ? { visitedAt } : {}) };
  } catch {
    return emptyPreferences();
  }
}

export function visitBase(prefs: WorkspacePreferences, id: string, at = new Date().toISOString()): WorkspacePreferences {
  if (prefs.recent[0] === id && prefs.visitedAt?.[id] === at) return prefs;
  const recent = [id, ...prefs.recent.filter((item) => item !== id)].slice(0, 50);
  const visitedAt = Object.fromEntries(recent.flatMap((key) => {
    const value = key === id ? at : prefs.visitedAt?.[key];
    return value ? [[key, value]] : [];
  }));
  return { ...prefs, recent, visitedAt };
}

export function toggleFavorite(prefs: WorkspacePreferences, id: string): WorkspacePreferences {
  return { ...prefs, favorites: prefs.favorites.includes(id)
    ? prefs.favorites.filter((item) => item !== id) : [...prefs.favorites, id] };
}

export type BaseSort = 'recent' | 'updated' | 'name';

export function visibleBases(bases: Base[], prefs: WorkspacePreferences, query: string, favoritesOnly: boolean, sort: BaseSort): Base[] {
  const term = query.trim().toLocaleLowerCase();
  const recent = new Map(prefs.recent.map((id, index) => [id, index]));
  return bases.filter((base) => (!favoritesOnly || prefs.favorites.includes(base.id)) &&
    (!term || base.name.toLocaleLowerCase().includes(term)))
    .sort((a, b) => {
      if (sort === 'name') return a.name.localeCompare(b.name, 'zh-CN');
      if (sort === 'recent') {
        const diff = (recent.get(a.id) ?? Infinity) - (recent.get(b.id) ?? Infinity);
        if (Number.isFinite(diff) && diff !== 0) return diff;
        if (recent.has(a.id) !== recent.has(b.id)) return recent.has(a.id) ? -1 : 1;
      }
      return b.updatedAt.localeCompare(a.updatedAt) || a.name.localeCompare(b.name, 'zh-CN');
    });
}
