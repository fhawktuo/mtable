import { useRef, useState } from 'react';
import { Dropdown } from 'antd';
import { DeleteOutlined, EditOutlined, EyeInvisibleOutlined, MoreOutlined } from '@ant-design/icons';
import type { FieldType } from '@/api/types';
import { TypeIcon } from '@/components/TypeIcon';
import { cn } from '@/shared/cn';
import { COL_W_MIN, type GridColumn } from './columnModel';

export const ROWNUM_W = 56;

/** 列宽拖拽：按下右边缘把手后跟随指针，松开时回调最终宽度 */
export function useColumnResize(onDone: (fieldId: string, width: number) => void) {
  const [live, setLive] = useState<{ id: string; width: number } | null>(null);
  const widthRef = useRef(0);

  const start = (e: React.PointerEvent, fieldId: string, width: number) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    widthRef.current = width;
    setLive({ id: fieldId, width });
    const onMove = (ev: PointerEvent) => {
      widthRef.current = Math.max(COL_W_MIN, Math.min(1200, Math.round(width + ev.clientX - startX)));
      setLive({ id: fieldId, width: widthRef.current });
    };
    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      setLive(null);
      if (widthRef.current !== width) onDone(fieldId, widthRef.current);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };
  return { live, start };
}

export interface HeaderRowProps {
  columns: GridColumn[];
  onResizeStart: (e: React.PointerEvent, fieldId: string, width: number) => void;
  onReorder: (fromId: string, toIndex: number) => void;
  onEditField: (fieldId: string) => void;
  onHideField: (fieldId: string) => void;
  onDeleteField: (fieldId: string) => void;
}

/** 表头 32px：类型图标 + 名称 + hover 菜单；列边缘拖宽；拖动换列顺序 */
export function HeaderRow({ columns, onResizeStart, onReorder, onEditField, onHideField, onDeleteField }: HeaderRowProps) {
  const [dragFrom, setDragFrom] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ id: string; before: boolean } | null>(null);
  const ids = columns.map((c) => c.field.id);

  const handleDragOver = (e: React.DragEvent, id: string) => {
    if (!dragFrom || dragFrom === id) return;
    e.preventDefault();
    const rect = e.currentTarget.getBoundingClientRect();
    const before = e.clientX < rect.left + rect.width / 2;
    if (!drop || drop.id !== id || drop.before !== before) setDrop({ id, before });
  };

  const handleDrop = (e: React.DragEvent, id: string) => {
    e.preventDefault();
    if (!dragFrom || dragFrom === id) {
      setDragFrom(null);
      setDrop(null);
      return;
    }
    const targetIndex = ids.indexOf(id) + (drop && !drop.before ? 1 : 0);
    onReorder(dragFrom, targetIndex);
    setDragFrom(null);
    setDrop(null);
  };

  return (
    <div className="sticky top-0 z-30 flex h-8 bg-panel-2 border-b border-border-2 select-none">
      {columns.map(({ field, width }) => {
        const isDrop = drop?.id === field.id;
        return (
          <div
            key={field.id}
            data-col={field.id}
            data-primary-column={field.isPrimary || undefined}
            className={cn('group relative shrink-0 flex items-center gap-1.5 px-2 border-r border-border bg-panel-2 text-text-2 text-sm cursor-grab active:cursor-grabbing', dragFrom === field.id && 'opacity-50')}
            style={{ width }}
            draggable
            onDragStart={(e) => {
              if ((e.target as HTMLElement).closest('button, [data-resize]')) {
                e.preventDefault();
                return;
              }
              e.dataTransfer.setData('text/plain', field.id);
              e.dataTransfer.effectAllowed = 'move';
              setDragFrom(field.id);
            }}
            onDragOver={(e) => handleDragOver(e, field.id)}
            onDragLeave={() => setDrop((d) => (d?.id === field.id ? null : d))}
            onDrop={(e) => handleDrop(e, field.id)}
            onDragEnd={() => { setDragFrom(null); setDrop(null); }}
            title={`${field.name}（${field.type}）`}
          >
            <TypeIcon type={field.type as FieldType} />
            <span className="truncate">{field.name}</span>
            {field.isRequired && <span className="text-danger text-xs leading-none">*</span>}
            {field.invalidated && (
              <span
                className="shrink-0 text-[10px] leading-4 px-1 rounded bg-danger-weak text-danger"
                title="引用的表或字段已失效，当前值为空，不能写入"
                data-field-invalidated
              >
                已失效
              </span>
            )}
            <Dropdown
              trigger={['click']}
              menu={{
                items: [
                  { key: 'edit', icon: <EditOutlined />, label: '编辑字段' },
                  { key: 'hide', icon: <EyeInvisibleOutlined />, label: '隐藏字段', disabled: field.isPrimary },
                  { type: 'divider' },
                  { key: 'delete', icon: <DeleteOutlined />, label: '删除字段', danger: true, disabled: field.isPrimary },
                ],
                onClick: ({ key }) => {
                  if (key === 'edit') onEditField(field.id);
                  if (key === 'hide') onHideField(field.id);
                  if (key === 'delete') onDeleteField(field.id);
                },
              }}
            >
              <button
                type="button"
                aria-label={`${field.name} 菜单`}
                className="ml-auto size-5 rounded flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text opacity-0 group-hover:opacity-100 focus:opacity-100 cursor-pointer shrink-0"
              >
                <MoreOutlined />
              </button>
            </Dropdown>
            <div
              data-resize
              className="absolute right-0 top-0 h-full w-1.5 cursor-col-resize hover:bg-primary-bd group-hover:bg-primary-bd/60"
              onPointerDown={(e) => onResizeStart(e, field.id, width)}
            />
            {isDrop && <div className={cn('absolute top-0 bottom-0 w-0.5 bg-primary z-10', drop?.before ? 'left-0' : 'right-0')} />}
          </div>
        );
      })}
    </div>
  );
}
