import { describe, expect, it } from 'vitest';
import { childrenLine, daysLeft, deletedByLine, TRASH_KIND_LABEL, wasRenamed } from './trashModel';
import type { TrashItem } from '@/api/trash';

const item = (over: Partial<TrashItem>): TrashItem => ({
  kind: 'table',
  id: 't1',
  name: '流水',
  baseId: 'b1',
  deletedAt: '2026-12-01T00:00:00.000Z',
  deletedBy: { id: 'u1', kind: 'user', name: '阿明' },
  expiresAt: '2026-12-31T00:00:00.000Z',
  children: null,
  ...over,
});

describe('trashModel', () => {
  it('labels every kind', () => {
    expect(TRASH_KIND_LABEL.record).toBe('记录');
    expect(TRASH_KIND_LABEL.base).toBe('数据空间');
  });

  it('counts days left, at least one', () => {
    expect(daysLeft('2026-12-11T00:00:00.000Z', Date.parse('2026-12-10T12:00:00.000Z'))).toBe(1);
    expect(daysLeft('2026-12-31T00:00:00.000Z', Date.parse('2026-12-10T00:00:00.000Z'))).toBe(21);
  });

  it('joins children counts, skips zeros, null for plain kinds', () => {
    expect(childrenLine(item({ children: { records: 3, fields: 2, views: 1 } }))).toBe('3 条记录 · 2 个字段 · 1 个视图');
    expect(childrenLine(item({ children: { tables: 2, records: 0, fields: 0, views: 0 } }))).toBe('2 张表');
    expect(childrenLine(item({ children: null }))).toBeNull();
  });

  it('says who deleted and spots renames', () => {
    expect(deletedByLine(item({}))).toBe('阿明');
    expect(deletedByLine(item({ deletedBy: null }))).toBe('—');
    expect(wasRenamed('流水', '流水 (恢复)')).toBe(true);
    expect(wasRenamed('流水', '流水')).toBe(false);
  });
});
