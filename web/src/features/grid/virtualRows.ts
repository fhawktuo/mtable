export interface ScrollInfo {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

/** 滚到离底部 threshold 以内就该取下一页 */
export function shouldLoadMore(info: ScrollInfo, threshold = 240): boolean {
  if (info.scrollHeight <= 0) return false;
  return info.scrollTop + info.clientHeight >= info.scrollHeight - threshold;
}

/** 固定行高时的可视窗口（纯函数，用于自检与单测） */
export function rowWindow(scrollTop: number, clientHeight: number, rowHeight: number, count: number, overscan = 8): { start: number; end: number } {
  if (count <= 0 || rowHeight <= 0) return { start: 0, end: 0 };
  const first = Math.floor(scrollTop / rowHeight);
  const last = Math.ceil((scrollTop + clientHeight) / rowHeight);
  return { start: Math.max(0, first - overscan), end: Math.min(count, last + overscan) };
}
