import { MemberPicker } from '@/features/members/MemberPicker';
import type { ReactNode } from 'react';
import type { CellValue, Field, RecordItem } from '@/api/types';
import { DerivedError } from '@/components/DerivedError';
import { cellValueOf, isFileType, isReadOnlyType } from '@/shared/fieldMeta';
import { cn } from '@/shared/cn';
import { useEditingBy } from '@/features/live/presence';
import { LinkPickerEditor } from '@/features/link/LinkPicker';
import { selfLinkExcludeId } from '@/features/link/linkModel';
import { useLookupTables } from '@/shared/lookup';
import { CellDisplay } from './CellDisplay';
import { ButtonCell } from './ButtonCell';
import { CommentBadge } from './CommentBadge';
import { DateEditor, LongTextEditor, NumberEditor, SelectEditor, TextEditor } from './cellEditors';
import type { Advance } from './gridKeys';

export function isEditableField(field: Field): boolean {
  // 附件在格子里只展示（点缩略图看大图），上传在记录抽屉里；失效字段值恒空、不可写（合同 API-M7 D14）
  return field.options?.format !== 'ai' && !field.readOnly && !isReadOnlyType(field.type) && field.type !== 'autoNumber' && !isFileType(field.type) && field.invalidated !== true;
}

export interface CellProps {
  record: RecordItem;
  field: Field;
  width: number;
  selected: boolean;
  inRange?: boolean;
  editing: boolean;
  seed?: string;
  timeZone: string;
  onSelect: (extend?: boolean) => void;
  onStartEdit: () => void;
  onCommit: (value: CellValue, advance: Advance) => void;
  onCancel: () => void;
  /** 正在提交给服务端 */
  pending?: boolean;
  /** 自定义只读内容（默认是 CellDisplay；行高 56 / 88 时主字段用它带上次要字段） */
  render?: (value: CellValue) => ReactNode;
}

export function Cell({ record, field, width, selected, inRange, editing, seed, timeZone, onSelect, onStartEdit, onCommit, onCancel, pending, render }: CellProps) {
  // rollup 的值在响应顶层 derived 里（合同 API-M7 D8），不在 data；其他类型仍是 data[field.id]
  const value: CellValue = cellValueOf(record, field);
  const error = record.formulaErrors?.[field.id];
  const editingBy = useEditingBy(record.tableId, record.id, field.id);
  const tables = useLookupTables();
  // 与记录抽屉同一口径：只有甘特前置字段禁选自己（服务端只对这些字段拒自环）
  const table = tables.find((t) => t.id === record.tableId);
  const excludeId = table ? selfLinkExcludeId(table, field, record.id) : undefined;
  const editable = isEditableField(field);
  const isCheckbox = field.type === 'checkbox';

  const handleMouseDown = (e: React.MouseEvent) => {
    if (editing) return;
    if (e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      onSelect(true);
      return;
    }
    if (selected && editable && !isCheckbox) {
      // 已选中的单元格再点一次进入编辑；阻止默认行为，否则浏览器会把焦点交给外层可聚焦的网格容器，导致刚挂载的编辑器立刻失焦
      e.preventDefault();
      onStartEdit();
      return;
    }
    if (isCheckbox && selected) return; // 复选框在 click 里切换，避免双触发
    e.stopPropagation();
    onSelect();
  };

  const handleDoubleClick = () => {
    if (editable && !isCheckbox) onStartEdit();
  };

  const handleClick = () => {
    if (isCheckbox && editable && selected && !editing) onCommit(value === true ? false : true, 'stay');
  };

  const editor = editing && editable ? (
    <div className="absolute inset-0 z-20 flex items-center bg-panel">
      <EditorFor field={field} value={value} values={record.data} seed={seed} excludeId={excludeId} onCommit={onCommit} onCancel={onCancel} />
    </div>
  ) : null;

  return (
    <div
      data-cell={`${record.id}:${field.id}`}
      data-primary-column={field.isPrimary || undefined}
      data-cell-selected={selected || undefined}
      className={cn(
        'relative shrink-0 h-full flex items-center px-2.5 border-r border-line cursor-default select-none',
        isCheckbox && 'justify-center',
        !editable && 'text-text-2',
        selected && !editing && 'bg-primary-weak/40',
        inRange && 'bg-primary-weak/60',
        editable && 'cursor-cell',
      )}
      style={{ width }}
      onMouseDown={handleMouseDown}
      onDoubleClick={handleDoubleClick}
      onClick={handleClick}
    >
      {selected && <div className="pointer-events-none absolute inset-0 ring-2 ring-inset ring-primary z-10" />}
      {/* 整条记录的讨论挂在主字段那一格上；字段级的挂在自己那格 */}
      {!editing && <CommentBadge tableId={record.tableId} recordId={record.id} fieldId={field.isPrimary ? null : field.id} />}
      {!editing && editingBy && (
        <>
          <div className="pointer-events-none absolute inset-0 ring-2 ring-inset ring-warning z-10" />
          <span
            className="pointer-events-none absolute right-0.5 top-0.5 max-w-[70%] px-1 rounded bg-warning text-white text-[10px] leading-4 truncate z-10"
            data-editing-by
          >
            {editingBy.userName ?? '有人'}
          </span>
        </>
      )}
      {!editing && (
        <div className={cn('w-full min-w-0 flex items-center', isCheckbox && 'justify-center')}>
          {error ? <DerivedError field={field} error={error} /> : field.type === 'button' ? <ButtonCell record={record} field={field} /> : render ? render(value) : <CellDisplay field={field} value={value} timeZone={timeZone} />}
          {pending && <span className="ml-1 size-1.5 rounded-full bg-warning shrink-0" title="保存中…" />}
        </div>
      )}
      {editor}
    </div>
  );
}

function EditorFor({ field, value, values, seed, excludeId, onCommit, onCancel }: { field: Field; value: CellValue; values: Record<string, CellValue>; seed?: string; excludeId?: string; onCommit: CellProps['onCommit']; onCancel: () => void }) {
  if (field.type === 'singleLineText' && field.options?.format === 'markdown') {
    return <LongTextEditor field={field} value={value} seed={seed} onCommit={onCommit} onCancel={onCancel} />;
  }
  switch (field.type) {
    case 'number':
      return <NumberEditor field={field} value={value} seed={seed} onCommit={onCommit} onCancel={onCancel} />;
    case 'singleSelect':
    case 'multiSelect':
      return <SelectEditor field={field} value={value} onCommit={onCommit} onCancel={onCancel} />;
    case 'date':
    case 'dateTime':
      return <DateEditor field={field} value={value} onCommit={onCommit} onCancel={onCancel} />;
    case 'longText':
      return <LongTextEditor field={field} value={value} seed={seed} onCommit={onCommit} onCancel={onCancel} />;
    case 'collaborator':
      return <MemberPicker value={value} multiple={field.options?.multiple} onClose={onCancel} onChange={(v) => onCommit(v, 'stay')} />;
    case 'link':
      // 关联使用可搜索下拉框，失效字段由 isEditableField 拦截。
      return <LinkPickerEditor field={field} value={value} values={values} excludeId={excludeId} onCommit={(v) => onCommit(v, 'stay')} onCancel={onCancel} />;
    case 'rollup':
    case 'conditionalRollup':
    case 'formula':
      // 防御：rollup 值由系统现算，isEditableField 已拦住，进不了编辑态；万一进来也不给编辑器
      return null;
    default:
      return <TextEditor field={field} value={value} seed={seed} onCommit={onCommit} onCancel={onCancel} />;
  }
}
