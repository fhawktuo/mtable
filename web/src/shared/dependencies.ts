import type { Field } from '../api/types.js';
import type { DependencyConflict, DependencyEdge, DependencyKind } from '../api/types-m2-views.js';
import { addDays } from './events.js';

/**
 * V2 甘特依赖的纯逻辑（合同 API-M7 §1.7）：哪种字段能当前置字段、按关系与缓冲判断冲突。
 * 与服务端 mt-core::dependency 同口径；mock 用它算冲突，前端只拿结果展示。
 */

/** 能当甘特前置字段的只有本表、多条、单向的关联字段（失效的不算）。 */
export function usableAsPredecessor(field: Field, tableId: string): boolean {
  if (field.type !== 'link' || (field as { invalidated?: boolean }).invalidated) return false;
  const options = field.options;
  return !!options && options.tableId === tableId && options.multiple !== false && !options.bidirectional && !options.reverseFieldId;
}

export const DEPENDENCY_KINDS: ReadonlyArray<{ value: DependencyKind; label: string }> = [
  { value: 'FS', label: '完成 → 开始' },
  { value: 'SS', label: '开始 → 开始' },
  { value: 'FF', label: '完成 → 完成' },
  { value: 'SF', label: '开始 → 完成' },
];

export function dependencyKindLabel(kind: DependencyKind): string {
  return DEPENDENCY_KINDS.find((k) => k.value === kind)?.label ?? kind;
}

export const MAX_LAG_DAYS = 365;

/** 一条任务在比较时用到的日历日（YYYY-MM-DD）；结束日含当日。缺日期的任务不参与比较。 */
export interface TaskDays {
  startDay: string | null;
  endDay: string | null;
}

/** 前置这一端要比较的锚点：FS / FF 看结束日，SS / SF 看开始日 */
function predecessorAnchor(kind: DependencyKind, pred: TaskDays): string | null {
  return kind === 'FS' || kind === 'FF' ? pred.endDay : pred.startDay;
}

/** 后继这一端要比较的锚点：FF / SF 看结束日，FS / SS 看开始日 */
function successorAnchor(kind: DependencyKind, succ: TaskDays): string | null {
  return kind === 'FF' || kind === 'SF' ? succ.endDay : succ.startDay;
}

/**
 * 冲突判断：后继锚点早于「前置锚点 + 缓冲天数」即为冲突。按日历日算（周末照常计入），
 * 负缓冲 = 允许重叠 N 天，FS 0 允许后继在前置结束当天开始；任一端缺日期 → 不比较（null）。
 */
export function dependencyConflict(
  edge: Pick<DependencyEdge, 'kind' | 'lagDays'>,
  pred: TaskDays | null,
  succ: TaskDays | null,
): { earliest: string; actual: string } | null {
  if (!pred || !succ) return null;
  const anchor = predecessorAnchor(edge.kind, pred);
  const actual = successorAnchor(edge.kind, succ);
  if (!anchor || !actual) return null;
  const earliest = addDays(anchor, edge.lagDays);
  return actual < earliest ? { earliest, actual } : null;
}

/** 给冲突配上说明文字（抽屉 / 甘特悬浮用） */
export function describeConflict(conflict: Pick<DependencyConflict, 'kind' | 'lagDays' | 'earliest' | 'actual'>): string {
  const lag = conflict.lagDays === 0 ? '' : conflict.lagDays > 0 ? ` +${conflict.lagDays} 天` : ` ${conflict.lagDays} 天`;
  return `${dependencyKindLabel(conflict.kind)}${lag}：最早 ${conflict.earliest}，实际 ${conflict.actual}（只提示，不会自动改期）`;
}
