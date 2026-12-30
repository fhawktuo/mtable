import type { FilterGroup, FilterNode } from '@/api/types';

/** 与 mt-db 的 kanban_in 保持相同树形。游标绑定了完整筛选树，不能给 AND 再套一层。 */
export function andFilter(base: FilterGroup | null | undefined, extra: FilterNode | null | undefined): FilterGroup | null {
  if (!extra) return base ?? null;
  if (!base) return { conj: 'and', children: [extra] };
  return { conj: 'and', children: base.conj === 'or' ? [base, extra] : [...base.children, extra] };
}

/** 组键 → 可做 DOM id / Map 键的字符串（空值组的 key 是 null） */
export function keyId(key: string | number | boolean | null): string {
  return key === null ? '∅' : `${typeof key}:${String(key)}`;
}
