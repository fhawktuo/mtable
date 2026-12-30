import type { CellValue, FieldOptions } from '@/api/types';

export function linkSourceId(options: FieldOptions | null | undefined): string | null {
  const filter = options?.filter;
  return filter && 'sourceFieldId' in filter ? filter.sourceFieldId : null;
}

/** 表单中改动上级时清空依赖它的字段及后续层级。 */
export function cascadeChange<T extends { id: string; type: string; options: FieldOptions | null }>(
  fields: T[], values: Record<string, CellValue>, id: string, value: CellValue,
): Record<string, CellValue> {
  const next = { ...values, [id]: value };
  if (JSON.stringify(values[id] ?? null) === JSON.stringify(value)) return next;
  const pending = [id];
  const seen = new Set(pending);
  while (pending.length) {
    const parent = pending.shift()!;
    for (const field of fields) {
      if (field.type !== 'link' || linkSourceId(field.options) !== parent || seen.has(field.id)) continue;
      seen.add(field.id);
      next[field.id] = null;
      pending.push(field.id);
    }
  }
  return next;
}
