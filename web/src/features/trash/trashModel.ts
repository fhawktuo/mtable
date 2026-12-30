import type { TrashItem, TrashKind } from '@/api/trash';

/** 五种东西的中文名（合同 API-M5 §4.0） */
export const TRASH_KIND_LABEL: Record<TrashKind, string> = {
  base: '数据空间',
  table: '表',
  field: '字段',
  view: '视图',
  record: '记录',
};

/** 类型徽标的配色 */
export const TRASH_KIND_TONE: Record<TrashKind, string> = {
  base: 'bg-primary-weak text-primary',
  table: 'bg-primary-weak text-primary',
  field: 'bg-panel-3 text-text-2',
  view: 'bg-panel-3 text-text-2',
  record: 'bg-panel-3 text-text-2',
};

/** 还剩几天（不足一天按 1 天算，界面上「剩 N 天」） */
export function daysLeft(expiresAt: string, now: number = Date.now()): number {
  return Math.max(1, Math.ceil((Date.parse(expiresAt) - now) / 86400000));
}

/** 表 / 数据空间的孩子数那句话：「3 条记录 · 2 个字段 · 1 个视图」 */
export function childrenLine(item: TrashItem): string | null {
  if (!item.children) return null;
  const parts: string[] = [];
  if (item.children.tables) parts.push(`${item.children.tables} 张表`);
  if (item.children.records) parts.push(`${item.children.records} 条记录`);
  if (item.children.fields) parts.push(`${item.children.fields} 个字段`);
  if (item.children.views) parts.push(`${item.children.views} 个视图`);
  return parts.length ? parts.join(' · ') : null;
}

/** 谁删的说法；老数据没有记人 →「—」 */
export function deletedByLine(item: TrashItem): string {
  return item.deletedBy?.name || '—';
}

/** 恢复出来的名字是不是被改过（重名） */
export const wasRenamed = (original: string, restored: string): boolean => original !== restored;
