/**
 * V3 复制视图（合同 API-M2 §2.1.1）：复制维度的白名单与适用范围，与服务端一致
 * （crates/mt-core/src/meta.rs 的 ViewCopyPart）。弹窗与 mock 共用，只放纯函数。
 */
import type { ViewCopyPart, ViewType } from '../api/types-m2-views';

export const VIEW_TYPE_LABELS: Record<ViewType, string> = {
  grid: '表格', kanban: '看板', gallery: '画册', calendar: '日历', gantt: '甘特', form: '表单',
};

/** 与服务端 ALL 同序：弹窗里按这个顺序列出 */
export const VIEW_COPY_PARTS: readonly ViewCopyPart[] = [
  'fieldVisibility', 'fieldOrder', 'columnWidth', 'rowHeight', 'filter', 'grouping', 'sort', 'summaries', 'typeSpecific',
];

export const VIEW_COPY_PART_LABELS: Record<ViewCopyPart, string> = {
  fieldVisibility: '字段显隐',
  fieldOrder: '字段顺序',
  columnWidth: '列宽',
  rowHeight: '行高',
  filter: '筛选',
  grouping: '分组',
  sort: '排序',
  summaries: '汇总',
  typeSpecific: '类型专属设置',
};

/** 某一维度对哪类视图有意义（与服务端 applies_to 一致） */
export function viewCopyPartAppliesTo(part: ViewCopyPart, type: ViewType): boolean {
  switch (part) {
    case 'filter':
    case 'sort':
      return true;
    case 'fieldVisibility':
    case 'fieldOrder':
    case 'columnWidth':
    case 'rowHeight':
      return type === 'grid';
    case 'grouping':
      return type === 'grid' || type === 'kanban';
    case 'summaries':
      return type === 'grid' || type === 'calendar';
    case 'typeSpecific':
      return type !== 'grid';
  }
}

/** 这类视图能勾选的维度，按 VIEW_COPY_PARTS 的顺序 */
export function viewCopyPartsFor(type: ViewType): ViewCopyPart[] {
  return VIEW_COPY_PARTS.filter((part) => viewCopyPartAppliesTo(part, type));
}

/** 「类型专属设置」在各类型里具体指什么；其它维度名字已足够清楚 */
export function describeCopyPart(part: ViewCopyPart, type: ViewType): string | null {
  if (part !== 'typeSpecific') return null;
  switch (type) {
    case 'kanban':
      return '卡片字段';
    case 'gallery':
      return '封面与卡片字段';
    case 'calendar':
      return '起止与标题字段、每日统计';
    case 'gantt':
      return '起止与标题字段、周末列、前置字段';
    case 'form':
      return '表单文案与字段布局，不含跳转、回执与通知';
    default:
      return null;
  }
}

/** 默认副本名「xxx 副本」，总长不超过 100 */
export function defaultCopyName(name: string): string {
  const suffix = ' 副本';
  const base = (name.trim() || '视图').slice(0, 100 - suffix.length).trimEnd();
  return base + suffix;
}
