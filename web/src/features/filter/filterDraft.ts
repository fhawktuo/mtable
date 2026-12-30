import { currentUserToken } from '@/shared/filterEval';
import { fieldValueType } from '@/shared/fieldMeta';
import { operatorsForField } from '@/shared/fieldOperators';
import type { Field, FilterConj, FilterGroup, FilterOp, FilterRule } from '@/api/types';
import { ARRAY_VALUE_OPS, NO_VALUE_OPS, isWithinValue } from '@/shared/filterOps';

/** 下拉里的规则草稿：fieldId 为空表示还没选字段 */
export interface RuleDraft {
  fieldId: string;
  op: FilterOp;
  value: unknown;
  value2: unknown;
}

const DEFAULT_TEXT_OP: FilterOp = 'contains';

export function defaultOp(field: Field): FilterOp {
  const ops = operatorsForField(field);
  if (fieldValueType(field) === 'singleLineText' || fieldValueType(field) === 'longText') return DEFAULT_TEXT_OP;
  return ops[0] ?? 'eq';
}

/** 值编辑器的初值：复选框默认「是」，其余为空 */
export function initialValue(field: Field, op: FilterOp): unknown {
  if (NO_VALUE_OPS.has(op)) return undefined;
  if (fieldValueType(field) === 'checkbox') return true;
  if (field.type === 'collaborator' || field.type === 'link' || field.type === 'multiSelect') return [];
  if (ARRAY_VALUE_OPS.has(op)) return [];
  return '';
}

export function newRule(fields: Field[], fieldId?: string): RuleDraft {
  const field = fields.find((f) => f.id === fieldId && isFilterable(f)) ?? fields.find(isFilterable);
  if (!field) return { fieldId: '', op: 'eq', value: '', value2: undefined };
  const op = defaultOp(field);
  return { fieldId: field.id, op, value: initialValue(field, op), value2: undefined };
}

export function isFilterable(field: Field) {
  return !field.invalidated && operatorsForField(field).length > 0;
}

/** 换字段 / 换算子后修正草稿，保证算子在白名单内、值形状匹配 */
export function normalizeRule(rule: RuleDraft, fields: Field[]): RuleDraft {
  const field = fields.find((f) => f.id === rule.fieldId);
  if (!field) return { ...rule, value: '', value2: undefined };
  const ops = operatorsForField(field);
  const op = ops.includes(rule.op) ? rule.op : defaultOp(field);
  if (op !== rule.op) return { ...rule, op, value: initialValue(field, op), value2: undefined };
  if (NO_VALUE_OPS.has(op) && rule.value !== undefined) return { ...rule, value: undefined, value2: undefined };
  if (field.type === 'collaborator' && rule.op === 'contains' && currentUserToken(rule.value)) return rule;
  if ((field.type === 'collaborator' || field.type === 'link' || field.type === 'multiSelect') && !NO_VALUE_OPS.has(op)) {
    return Array.isArray(rule.value) ? rule : { ...rule, value: [] };
  }
  if (ARRAY_VALUE_OPS.has(op) && !Array.isArray(rule.value)) return { ...rule, value: [] };
  if (!ARRAY_VALUE_OPS.has(op) && !NO_VALUE_OPS.has(op) && Array.isArray(rule.value)) return { ...rule, value: '' };
  return rule;
}

export function isEmptyRuleValue(v: unknown): boolean {
  if (v === undefined || v === null || v === '') return true;
  if (Array.isArray(v)) return v.length === 0;
  return false;
}

export function isRuleComplete(rule: RuleDraft, fields: Field[]): boolean {
  const field = fields.find((f) => f.id === rule.fieldId);
  if (!field || !isFilterable(field)) return false;
  if (!operatorsForField(field).includes(rule.op)) return false;
  if (NO_VALUE_OPS.has(rule.op)) return true;
  // 未来 / 过去 N 天还没填 N（或 N 不合法）时不应用
  if (rule.op === 'is_within') return isWithinValue(rule.value);
  if (isEmptyRuleValue(rule.value)) return false;
  if (rule.op === 'is_between' && isEmptyRuleValue(rule.value2)) return false;
  return true;
}

/** 把已保存的筛选解析成草稿行（嵌套组在 M1 下拉里拍平成顶层规则） */
export function filterToDraft(filter: FilterGroup | null | undefined): { conj: FilterConj; rules: RuleDraft[] } {
  if (!filter) return { conj: 'and', rules: [] };
  const rules: RuleDraft[] = [];
  const walk = (group: FilterGroup) => {
    for (const node of group.children) {
      if ('children' in node) walk(node);
      else rules.push({ fieldId: node.fieldId, op: node.op, value: node.value, value2: node.value2 });
    }
  };
  walk(filter);
  return { conj: filter.conj ?? 'and', rules };
}

export function draftToFilter(conj: FilterConj, rules: RuleDraft[], fields: Field[]): FilterGroup | null {
  const children: FilterRule[] = [];
  for (const r of rules) {
    if (!isRuleComplete(r, fields)) continue;
    const rule: FilterRule = { fieldId: r.fieldId, op: r.op };
    if (!NO_VALUE_OPS.has(r.op)) rule.value = r.value;
    if (r.op === 'is_between') rule.value2 = r.value2;
    children.push(rule);
  }
  if (children.length === 0) return null;
  return { conj, children };
}

export function filterEquals(a: FilterGroup | null | undefined, b: FilterGroup | null | undefined): boolean {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
}

export function sortEquals(a: unknown, b: unknown): boolean {
  return JSON.stringify(a ?? []) === JSON.stringify(b ?? []);
}
