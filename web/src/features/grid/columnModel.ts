import type { Field, ViewConfig } from '@/api/types';

export interface GridColumn {
  field: Field;
  width: number;
}

export const COL_W_DEFAULT = 180;
export const COL_W_MIN = 60;

function clampWidth(w: number | undefined): number {
  if (typeof w !== 'number' || !Number.isFinite(w)) return COL_W_DEFAULT;
  return Math.max(COL_W_MIN, Math.min(1200, Math.round(w)));
}

/** 按 view.config 算出可见列：fieldOrder 里的在前，未列出的按 position 排在最后；隐藏的去掉；主字段永远可见 */
export type ConfigLike = Partial<Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds' | 'columnWidth'>>;

export function visibleColumns(fields: Field[], config: ConfigLike, widthOverride?: Record<string, number>): GridColumn[] {
  const byId = new Map(fields.map((f) => [f.id, f]));
  const hidden = new Set(config.hiddenFieldIds ?? []);
  const listed: GridColumn[] = [];
  const seen = new Set<string>();
  for (const id of config.fieldOrder ?? []) {
    const field = byId.get(id);
    if (!field || seen.has(id)) continue;
    seen.add(id);
    if (hidden.has(id) && !field.isPrimary) continue;
    listed.push({ field, width: clampWidth(widthOverride?.[id] ?? config.columnWidth?.[id]) });
  }
  const rest = [...fields].sort((a, b) => a.position - b.position).filter((f) => !seen.has(f.id) && (!hidden.has(f.id) || f.isPrimary));
  return [...listed, ...rest.map((field) => ({ field, width: clampWidth(widthOverride?.[field.id] ?? config.columnWidth?.[field.id]) }))];
}

/** 打开 / 关闭某列的可见性，返回需要 PATCH 的 config 片段 */
export function toggleFieldVisible(fields: Field[], config: ConfigLike, fieldId: string, visible: boolean): Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds'> {
  const field = fields.find((f) => f.id === fieldId);
  if (!field || field.isPrimary) return { fieldOrder: config.fieldOrder ?? [], hiddenFieldIds: (config.hiddenFieldIds ?? []).filter((id) => id !== fieldId) };
  const currentOrder = visibleColumns(fields, config).map((c) => c.field.id);
  const hidden = new Set(config.hiddenFieldIds ?? []);
  if (visible) {
    hidden.delete(fieldId);
    if (!currentOrder.includes(fieldId)) {
      // 按字段原本的位置插回（排在它后面的第一个可见列之前），避免重新显示时跑到最后
      const byPos = [...fields].sort((a, b) => a.position - b.position);
      const later = new Set(byPos.slice(byPos.findIndex((f) => f.id === fieldId) + 1).map((f) => f.id));
      const at = currentOrder.findIndex((id) => later.has(id));
      if (at === -1) currentOrder.push(fieldId);
      else currentOrder.splice(at, 0, fieldId);
    }
  } else {
    hidden.add(fieldId);
  }
  const hiddenList = [...hidden].filter((id) => !fields.find((f) => f.id === id)?.isPrimary);
  // 合同：fieldOrder 只列可见字段
  return { fieldOrder: currentOrder.filter((id) => !hiddenList.includes(id)), hiddenFieldIds: hiddenList };
}

export function setAllFieldsVisible(fields: Field[], visible: boolean): Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds'> {
  const ordered = [...fields].sort((a, b) => a.position - b.position);
  if (visible) return { fieldOrder: ordered.map((f) => f.id), hiddenFieldIds: [] };
  return { fieldOrder: ordered.filter((f) => f.isPrimary).map((f) => f.id), hiddenFieldIds: ordered.filter((f) => !f.isPrimary).map((f) => f.id) };
}

/** 把 visibleIds（当前列顺序）中的 fromId 移到 toId 的位置（toIndex 为插入位置，基于去掉 from 之后的顺序） */
export function reorderFieldOrder(visibleIds: string[], fromId: string, toIndex: number): string[] {
  const rest = visibleIds.filter((id) => id !== fromId);
  const idx = Math.max(0, Math.min(rest.length, toIndex));
  return [...rest.slice(0, idx), fromId, ...rest.slice(idx)];
}

/** 完整的 fieldOrder：可见列顺序 + 不可见字段保持原相对顺序（服务端只看可见的，但保持列表完整便于下次切换） */
export function fullFieldOrder(fields: Field[], visibleIds: string[]): string[] {
  const seen = new Set(visibleIds);
  const rest = [...fields].sort((a, b) => a.position - b.position).map((f) => f.id).filter((id) => !seen.has(id));
  return [...visibleIds, ...rest];
}
