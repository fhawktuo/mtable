import { describe, expect, it } from 'vitest';
import { renderHook } from '@testing-library/react';
import { shouldLoadMore, rowWindow } from './virtualRows';
import { useVirtualRows } from './useVirtualRows';

describe('shouldLoadMore', () => {
  it('离底部不足阈值时需要加载', () => {
    expect(shouldLoadMore({ scrollTop: 0, scrollHeight: 3600, clientHeight: 600 })).toBe(false);
    expect(shouldLoadMore({ scrollTop: 2800, scrollHeight: 3600, clientHeight: 600 })).toBe(true);
    expect(shouldLoadMore({ scrollTop: 2800, scrollHeight: 3600, clientHeight: 600 }, 100)).toBe(false);
    expect(shouldLoadMore({ scrollTop: 0, scrollHeight: 0, clientHeight: 0 })).toBe(false);
  });
});

describe('rowWindow', () => {
  it('固定行高的可视窗口带 overscan 并裁剪到范围内', () => {
    expect(rowWindow(0, 360, 36, 1000, 8)).toEqual({ start: 0, end: 18 });
    expect(rowWindow(3600, 360, 36, 100, 8)).toEqual({ start: 92, end: 100 });
    expect(rowWindow(0, 360, 36, 0)).toEqual({ start: 0, end: 0 });
  });
});

describe('useVirtualRows', () => {
  it('1000 行只渲染可视窗口附近的行，末尾多一行新增记录', () => {
    const ref = { current: document.createElement('div') };
    Object.defineProperty(ref.current, 'clientHeight', { value: 360, configurable: true });
    Object.defineProperty(ref.current, 'scrollHeight', { value: 36036, configurable: true });
    const { result } = renderHook(() => useVirtualRows({ scrollRef: ref, rowCount: 1000, rowHeight: 36, overscan: 4 }));
    expect(result.current.virtualizer.options.count).toBe(1001);
    const items = result.current.virtualizer.getVirtualItems();
    expect(items.length).toBeGreaterThan(0);
    expect(items.length).toBeLessThan(40);
  });
});
