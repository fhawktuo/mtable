import { useCallback, useEffect, useState, type RefObject } from 'react';
import { defaultRangeExtractor, useVirtualizer, type Range } from '@tanstack/react-virtual';
import { shouldLoadMore } from './virtualRows.js';

export const ROW_HEIGHT = 36;

export interface VirtualRowsOptions {
  scrollRef: RefObject<HTMLDivElement | null>;
  rowCount: number;
  /** 行高：固定值，或按下标取（组标题行与记录行高度不同、行高可切换） */
  rowHeight: number | ((index: number) => number);
  /** 行的稳定标识：组标题行、多选分组里重复出现的记录都靠它区分 */
  getItemKey?: (index: number) => number | string;
  overscan?: number;
  onLoadMore?: () => void;
  showAddRow?: boolean;
  /** 活动编辑器保存前不能随虚拟滚动卸载。 */
  editingRow?: number;
}

/**
 * 行虚拟化：只渲染可视行；末尾多出一行「新增记录」。滚近底部触发取下一页。
 * scrollTop 随滚动同步（行号列在滚动容器外，靠它平移对齐）。
 */
export function useVirtualRows({ scrollRef, rowCount, rowHeight, getItemKey, overscan = 8, onLoadMore, showAddRow = true, editingRow }: VirtualRowsOptions) {
  const [scrollTop, setScrollTop] = useState(0);
  const rangeExtractor = useCallback((range: Range) => {
    const indices = defaultRangeExtractor(range);
    if (editingRow !== undefined && editingRow >= 0 && editingRow < rowCount) {
      if (editingRow < indices[0]!) indices.unshift(editingRow);
      else if (editingRow > indices[indices.length - 1]!) indices.push(editingRow);
    }
    return indices;
  }, [editingRow, rowCount]);
  const virtualizer = useVirtualizer({
    count: rowCount + (showAddRow ? 1 : 0),
    getScrollElement: () => scrollRef.current,
    estimateSize: typeof rowHeight === 'function' ? (index) => rowHeight(index) : () => rowHeight,
    getItemKey: (index) => (getItemKey ? getItemKey(index) : index),
    overscan,
    rangeExtractor,
    onChange: (instance) => setScrollOffsetSafe(instance, setScrollTop),
  });

  // 行高规则变了（切换行高、插入组标题行）要让虚拟化器丢掉旧的尺寸缓存，否则总高度与偏移都对不上
  useEffect(() => {
    virtualizer.measure();
  }, [virtualizer, rowHeight, getItemKey]);

  const onScroll = useCallback((e: React.UIEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    if (shouldLoadMore({ scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight })) {
      onLoadMore?.();
    }
  }, [onLoadMore]);

  const scrollToRow = useCallback((row: number) => {
    virtualizer.scrollToIndex(row, { align: 'auto' });
  }, [virtualizer]);

  return { virtualizer, onScroll, scrollToRow, scrollTop };
}

function setScrollOffsetSafe(instance: { scrollOffset: number | null }, set: (v: number) => void) {
  set(instance.scrollOffset ?? 0);
}
