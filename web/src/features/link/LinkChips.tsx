import type { CellValue } from '@/api/types';
import { cn } from '@/shared/cn';
import { linkIdsOf, linkLabelOf } from './linkModel';
import { useLinkLabels } from './linkLabels';

/** 关联编辑器看到的字段形状（Field 与 FieldLike 都满足） */
interface ChipsField {
  options: { tableId?: string } | null;
  invalidated?: boolean;
}

/**
 * 关联格子的展示（合同 API-M7 §1，picker 语义：优先显示目标记录主字段文本）。
 * 文本按关联记录读取，失效字段显示「已失效」。
 */
export function LinkChips({ field, value, className, labels: suppliedLabels }: { field: ChipsField; value: CellValue; className?: string; labels?: ReadonlyMap<string, string> }) {
  const ids = linkIdsOf(value);
  const targetTableId = typeof field.options?.tableId === 'string' ? field.options.tableId : null;
  const loadedLabels = useLinkLabels(suppliedLabels || field.invalidated ? null : targetTableId, ids);

  if (field.invalidated === true) {
    return (
      <span className={cn('text-text-4', className)} title="目标表已删除，该字段已失效" data-link-invalidated-cell>
        已失效
      </span>
    );
  }
  if (ids.length === 0) return <span className={cn('mt-ellipsis', className)} />;
  const labels = suppliedLabels ?? loadedLabels;
  const labelOf = (id: string) => targetTableId || suppliedLabels ? linkLabelOf(labels, id) : '关联不可用';
  return (
    <span className="flex items-center gap-1 overflow-hidden" data-link-chips>
      {ids.map((id) => (
        <span
          key={id}
          title={labelOf(id)}
          className="shrink-0 max-w-[10em] px-1.5 h-5 rounded-md bg-panel-3 text-text-2 text-xs leading-5 inline-flex items-center mt-ellipsis"
        >
          {labelOf(id)}
        </span>
      ))}
    </span>
  );
}
