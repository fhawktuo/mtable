import type { Field, RecordItem, SortItem } from '../api/types.js';
import { parseDateValue } from './time.js';
import { cellValueOf, fieldValueType } from './fieldMeta.js';

/** 排序语义（合同 §3）：多列按顺序生效；单选 / 多选按选项顺序；空值一律排最后。 */
export type SortKey = number | string | null;

export interface SortContext {
  fields: Field[];
}

/** 把某字段的单元格值换成可比较的键；null 表示空（排最后）。 */
export function sortKey(record: RecordItem, field: Field): SortKey {
  const v = cellValueOf(record, field);
  switch (fieldValueType(field)) {
    case 'number':
    case 'autoNumber':
      return typeof v === 'number' ? v : null;
    case 'checkbox':
      return v === true ? 1 : 0;
    case 'singleSelect': {
      if (typeof v !== 'string') return null;
      const idx = (field.options?.choices ?? []).findIndex((c) => c.id === v);
      return idx < 0 ? null : idx;
    }
    case 'multiSelect': {
      if (!Array.isArray(v)) return null;
      const choices = field.options?.choices ?? [];
      let min: number | null = null;
      for (const id of v) {
        if (typeof id !== 'string') continue;
        const idx = choices.findIndex((c) => c.id === id);
        if (idx >= 0 && (min === null || idx < min)) min = idx;
      }
      return min;
    }
    case 'date':
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt':
      return typeof v === 'string' ? parseDateValue(v) : null;
    default:
      return typeof v === 'string' ? v : null;
  }
}

export function compareSortKeys(a: SortKey, b: SortKey, direction: 'asc' | 'desc'): number {
  if (a === null && b === null) return 0;
  if (a === null) return 1; // 空值一律排最后（升序、降序都是）
  if (b === null) return -1;
  const c = typeof a === 'string' && typeof b === 'string'
    ? (a < b ? -1 : a > b ? 1 : 0)
    : (a as number) - (b as number);
  return direction === 'desc' ? -c : c;
}

export function sortKeys(record: RecordItem, sort: SortItem[], ctx: SortContext): SortKey[] {
  return sort.map((item) => {
    const field = ctx.fields.find((f) => f.id === item.fieldId);
    return field ? sortKey(record, field) : null;
  });
}

/** 按 sort 比较，完全相同时返回 0（调用方再按 id 决胜）。 */
export function compareBySort(a: RecordItem, b: RecordItem, sort: SortItem[], ctx: SortContext): number {
  for (const item of sort) {
    const field = ctx.fields.find((f) => f.id === item.fieldId);
    if (!field) return 0;
    const c = compareSortKeys(sortKey(a, field), sortKey(b, field), item.direction);
    if (c !== 0) return c;
  }
  return 0;
}

export function validateSort(sort: unknown, fields: Field[]): 'SORT_FIELD_UNKNOWN' | 'VALIDATION_FAILED' | null {
  if (!Array.isArray(sort)) return 'VALIDATION_FAILED';
  for (const item of sort) {
    if (typeof item !== 'object' || item === null || typeof (item as SortItem).fieldId !== 'string') return 'VALIDATION_FAILED';
    const s = item as SortItem;
    if (s.direction !== 'asc' && s.direction !== 'desc') return 'VALIDATION_FAILED';
    if (!fields.some((f) => f.id === s.fieldId)) return 'SORT_FIELD_UNKNOWN';
  }
  return null;
}
