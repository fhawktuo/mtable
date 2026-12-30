import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import { dependencyConflict, describeConflict, usableAsPredecessor } from './dependencies';

const link = (tableId: string, multiple = true, bidirectional = false): Field => ({
  id: 'p', tableId, name: '前置', type: 'link',
  options: { tableId, multiple, bidirectional },
} as unknown as Field);

describe('dependencies', () => {
  it('usableAsPredecessor：本表、多条、单向 link 才行', () => {
    expect(usableAsPredecessor(link('t'), 't')).toBe(true);
    expect(usableAsPredecessor(link('t', false), 't'), '单值').toBe(false);
    expect(usableAsPredecessor(link('t', true, true), 't'), '双向').toBe(false);
    expect(usableAsPredecessor(link('other'), 't'), '外表').toBe(false);
    expect(usableAsPredecessor({ ...link('t'), type: 'date' } as unknown as Field, 't')).toBe(false);
    expect(usableAsPredecessor({ ...link('t'), invalidated: true } as unknown as Field, 't'), '失效').toBe(false);
  });

  it('FS：锚点 = 前置结束日 + 缓冲，含当日；第 6 / 7 日边界', () => {
    const a = { startDay: '2026-01-01', endDay: '2026-01-05' };
    const fs = (lagDays: number) => dependencyConflict({ kind: 'FS', lagDays }, a, { startDay: '2026-01-06', endDay: '2026-01-06' });
    expect(fs(0), 'FS 0 允许在前置结束当天开始').toBeNull();
    expect(fs(1)).toBeNull();
    expect(fs(2)).toEqual({ earliest: '2026-01-07', actual: '2026-01-06' });
    expect(dependencyConflict({ kind: 'FS', lagDays: 2 }, a, { startDay: '2026-01-07', endDay: '2026-01-07' }), '第 7 日刚好').toBeNull();
    // 负缓冲 = 允许重叠：最早开始日 = 结束日 + 缓冲；后继 1/3 开始，与前置（1/5 结束）重叠
    const overlap = { startDay: '2026-01-03', endDay: '2026-01-08' };
    expect(dependencyConflict({ kind: 'FS', lagDays: 0 }, a, overlap)).toEqual({ earliest: '2026-01-05', actual: '2026-01-03' });
    expect(dependencyConflict({ kind: 'FS', lagDays: -1 }, a, overlap)).toEqual({ earliest: '2026-01-04', actual: '2026-01-03' });
    expect(dependencyConflict({ kind: 'FS', lagDays: -2 }, a, overlap), '最早 1/3：刚好').toBeNull();
    expect(dependencyConflict({ kind: 'FS', lagDays: -3 }, a, overlap)).toBeNull();
  });

  it('四种关系各看各的端点；周末照常计入', () => {
    const pred = { startDay: '2026-01-02', endDay: '2026-01-09' }; // 周五开始，下周五结束
    const succ = { startDay: '2026-01-12', endDay: '2026-01-16' }; // 周一开始
    expect(dependencyConflict({ kind: 'FS', lagDays: 0 }, pred, succ)).toBeNull();
    // 周五 + 3 天 = 下周一：周末照常计入，刚好不冲突；再多半周就冲突
    expect(dependencyConflict({ kind: 'FS', lagDays: 3 }, pred, succ)).toBeNull();
    expect(dependencyConflict({ kind: 'FS', lagDays: 4 }, pred, succ)).toEqual({ earliest: '2026-01-13', actual: '2026-01-12' });
    // SS 看前置开始 1/2 + 2 = 1/4，后继开始 1/12 → 不冲突
    expect(dependencyConflict({ kind: 'SS', lagDays: 2 }, pred, succ)).toBeNull();
    // FF 看前置结束 1/9 + 2 = 1/11，后继结束 1/16 → 不冲突；lag 8 → 1/17 > 1/16 冲突
    expect(dependencyConflict({ kind: 'FF', lagDays: 2 }, pred, succ)).toBeNull();
    expect(dependencyConflict({ kind: 'FF', lagDays: 8 }, pred, succ)).toEqual({ earliest: '2026-01-17', actual: '2026-01-16' });
    // SF 看前置开始 1/2 + 14 = 1/16，后继结束 1/16 → 刚好
    expect(dependencyConflict({ kind: 'SF', lagDays: 14 }, pred, succ)).toBeNull();
    expect(dependencyConflict({ kind: 'SF', lagDays: 15 }, pred, succ)).toEqual({ earliest: '2026-01-17', actual: '2026-01-16' });
  });

  it('缺日期不参与比较；说明文字带关系、缓冲与两端日期', () => {
    expect(dependencyConflict({ kind: 'FS', lagDays: 1 }, null, { startDay: '2026-01-01', endDay: '2026-01-01' })).toBeNull();
    expect(dependencyConflict({ kind: 'FF', lagDays: 1 }, { startDay: '2026-01-01', endDay: null }, { startDay: '2026-01-02', endDay: '2026-01-02' })).toBeNull();
    expect(dependencyConflict({ kind: 'SS', lagDays: 1 }, { startDay: '2026-01-01', endDay: '2026-01-01' }, { startDay: null, endDay: '2026-01-02' })).toBeNull();
    expect(describeConflict({ kind: 'FS', lagDays: 2, earliest: '2026-01-07', actual: '2026-01-06' })).toBe('完成 → 开始 +2 天：最早 2026-01-07，实际 2026-01-06（只提示，不会自动改期）');
    expect(describeConflict({ kind: 'SS', lagDays: -1, earliest: '2026-01-06', actual: '2026-01-05' })).toBe('开始 → 开始 -1 天：最早 2026-01-06，实际 2026-01-05（只提示，不会自动改期）');
  });
});
