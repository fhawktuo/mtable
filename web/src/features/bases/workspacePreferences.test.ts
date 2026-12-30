import { describe, expect, it } from 'vitest';
import type { Base } from '@/api/types';
import { emptyPreferences, parsePreferences, preferencesKey, toggleFavorite, visibleBases, visitBase } from './workspacePreferences';

const base = (id: string, name: string, updatedAt: string): Base => ({
  id, name, updatedAt, createdAt: updatedAt, icon: '', color: 'blue',
});

describe('工作台偏好', () => {
  it('按空间和用户隔离，并安全处理损坏的存储', () => {
    expect(preferencesKey('u1', 'w1')).not.toBe(preferencesKey('u2', 'w1'));
    expect(preferencesKey('u1', 'w1')).not.toBe(preferencesKey('u1', 'w2'));
    expect(parsePreferences('{')).toEqual(emptyPreferences());
    expect(parsePreferences('{"favorites":["a","a",null],"recent":["b",1]}')).toEqual({ favorites: ['a'], recent: ['b'] });
  });

  it('收藏可切换，访问记录去重并按时间排列', () => {
    const at = '2026-12-21T00:00:00.000Z';
    const prefs = visitBase(visitBase(toggleFavorite(emptyPreferences(), 'a'), 'a', at), 'b', at);
    expect(visitBase(prefs, 'a', at)).toEqual({ favorites: ['a'], recent: ['a', 'b'], visitedAt: { a: at, b: at } });
    expect(toggleFavorite(prefs, 'a').favorites).toEqual([]);
    expect(visitBase(prefs, 'b', at)).toBe(prefs);
    expect(parsePreferences(JSON.stringify(prefs))).toEqual(prefs);
  });

  it('支持搜索、收藏和三种排序，未访问项按更新时间排列', () => {
    const bases = [base('a', 'Alpha', '2026-01-01'), base('b', 'Beta', '2026-03-01'), base('c', 'Gamma', '2026-02-01')];
    const prefs = { favorites: ['a', 'c'], recent: ['a'] };
    const ids = (items: Base[]) => items.map((b) => b.id);
    expect(ids(visibleBases(bases, prefs, '', false, 'recent'))).toEqual(['a', 'b', 'c']);
    expect(ids(visibleBases(bases, prefs, '', false, 'updated'))).toEqual(['b', 'c', 'a']);
    expect(ids(visibleBases(bases, prefs, '', false, 'name'))).toEqual(['a', 'b', 'c']);
    expect(ids(visibleBases(bases, prefs, '  ALP ', true, 'recent'))).toEqual(['a']);
    expect(ids(visibleBases(bases, prefs, 'beta', true, 'recent'))).toEqual([]);
    expect(ids(bases)).toEqual(['a', 'b', 'c']);
  });
});
