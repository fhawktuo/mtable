import type { CellValue, Field, RecordData, RecordItem } from '@/api/types';
import type { KanbanStack, SummaryFn } from '@/api/types-m2-views';
import { cellEquals } from '@/shared/fieldMeta';
import { groupKeysOf, summaryFnsForField } from '@/shared/groupStats';

/**
 * 看板的纯逻辑：列底汇总的默认函数、拖卡片换列后分组字段的新值、列内新建的预填值。
 * 从组件里拆出来是为了能单测（多选 / 复选框的值形状最容易出错）。
 */

/** 默认汇总函数：数值求和、复选框计勾选、日期取最晚，其余计数 */
export function defaultStackFn(field: Field): SummaryFn {
  const allowed = summaryFnsForField(field);
  if (allowed.includes('sum')) return 'sum';
  if (allowed.includes('checked')) return 'checked';
  if (allowed.includes('latest')) return 'latest';
  return 'count';
}

/** 拖卡片换列后分组字段的新值；返回 undefined 表示不用改（例如空列里拖到空列） */
export function movedValue(field: Field, current: CellValue, from: Pick<KanbanStack, 'key' | 'value'>, to: Pick<KanbanStack, 'key' | 'value'>): CellValue | undefined {
  if (field.type === 'multiSelect') {
    const cur: string[] = Array.isArray(current) ? current.filter((x): x is string => typeof x === 'string') : [];
    // 多选：从源列的选项里去掉一项、给目标列的选项加一项，其余选项不动
    const rest = from.key === null ? [...cur] : cur.filter((id) => id !== from.value);
    if (to.key !== null && !rest.includes(to.value as string)) rest.push(to.value as string);
    return cellEquals(rest, cur) ? undefined : rest;
  }
  // 复选框的组：key 是 'true' / 'false'，value 是布尔值
  if (field.type === 'checkbox') return to.key === null ? current : to.key === 'true';
  const next = to.key === null ? null : to.value;
  return cellEquals(next, current) ? undefined : next;
}

/** 多选记录可能还留在别的列，也可能已属于尚未加载到它的目标列。以字段值判断归属，不用已加载的卡片数推断。 */
export function applyStackMove(stacks: KanbanStack[], field: Field, record: RecordItem, next: CellValue, timeZone: string): KanbanStack[] {
  const patched = { ...record, data: { ...record.data, [field.id]: next } };
  const spec = { fieldId: field.id, granularity: 'day' as const };
  const before = new Set(groupKeysOf(record, field, spec, timeZone));
  const after = new Set(groupKeysOf(patched, field, spec, timeZone));
  return stacks.map((stack) => {
    const wasMember = before.has(stack.key);
    const isMember = after.has(stack.key);
    if (!wasMember && !isMember) return stack;
    if (!isMember) {
      return { ...stack, records: stack.records.filter((r) => r.id !== record.id), count: Math.max(0, stack.count - 1) };
    }
    if (wasMember) return { ...stack, records: stack.records.map((r) => r.id === record.id ? patched : r) };
    return { ...stack, records: [patched, ...stack.records], count: stack.count + 1 };
  });
}

/** 列内「新建」时分组字段的预填值 */
export function presetForStack(field: Field, stack: Pick<KanbanStack, 'key' | 'value'>): RecordData {
  if (stack.key === null) return {};
  if (field.type === 'multiSelect') return { [field.id]: [stack.value as string] };
  if (field.type === 'checkbox') return { [field.id]: stack.key === 'true' };
  return { [field.id]: stack.value as CellValue };
}
