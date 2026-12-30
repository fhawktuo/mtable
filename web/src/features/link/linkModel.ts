/** 关联字段（合同 API-M7 §1）的纯逻辑：值归一、标签解析缓存。没有 React。 */
import type { Field, LinkCandidate, Table } from '@/api/types';
import { LINK_MAX_ITEMS, linkIdsOf, normalizeLinkIds } from '@/shared/fieldMeta';

export { LINK_MAX_ITEMS, linkIdsOf, normalizeLinkIds };

/** 主字段文本尚未读取或记录不可见时，给出明确的展示状态。 */
export function linkLabelOf(labels: ReadonlyMap<string, string | null | undefined>, id: string): string {
  if (!labels.has(id)) return '加载中…';
  const label = labels.get(id);
  return label === undefined ? '名称加载失败，正在重试…' : label ?? '记录不可用';
}

/** 从 picker 响应里挑出已选中的候选（保持候选顺序），给「已选列表」展示用 */
export function pickedCandidates(items: LinkCandidate[], ids: string[]): LinkCandidate[] {
  const want = new Set(ids);
  return items.filter((c) => want.has(c.id));
}

/** link 字段指向的目标表（Field → Table）；编辑已有字段时用于显示反向字段信息 */
export function targetTableOf(field: Field, tables: Table[]): Table | null {
  const id = field.type === 'link' && typeof field.options?.tableId === 'string' ? field.options.tableId : null;
  return id ? tables.find((t) => t.id === id) ?? null : null;
}

/** 这个 link 字段有没有被某个甘特视图配成前置字段（合同 API-M7 §1.7）：只有这类字段服务端才拒绝
 *  自环（任务不能以自己为前置），所以也只有它们在选择器里禁选自己——抽屉与网格单元格同一口径。 */
export function isPredecessorField(table: Pick<Table, 'views'>, field: Field): boolean {
  return table.views.some((v) => v.type === 'gantt' && (v.config.predecessorFieldId ?? null) === field.id);
}

/** 同表 link 选择器要禁选的记录：当前记录自己，且仅当字段是甘特前置字段；其它同表 link 不禁。 */
export function selfLinkExcludeId(table: Pick<Table, 'id' | 'views'>, field: Field, recordId: string | null | undefined): string | undefined {
  if (!recordId || field.type !== 'link' || field.options?.tableId !== table.id) return undefined;
  return isPredecessorField(table, field) ? recordId : undefined;
}
