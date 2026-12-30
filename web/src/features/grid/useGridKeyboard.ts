import { useCallback } from 'react';
import type { FieldType } from '@/api/types';
import { resolveGridKey, type KeyContext } from './gridKeys';

export interface GridKeyBindings {
  rowCount: number;
  colCount: number;
  selected: { row: number; col: number } | null;
  /** 编辑中时网格不处理按键（由编辑器自己处理，Esc 由容器统一取消） */
  editing: boolean;
  fieldAt: (row: number, col: number) => { type: FieldType; editable: boolean } | null;
  onSelect: (row: number, col: number) => void;
  onStartEdit: (seed?: string) => void;
  onToggle: () => void;
  onClear: () => void;
  onCancelEdit: () => void;
}

function isFormControl(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return Boolean(target.closest('button, input, textarea, select, a, [role="combobox"], [role="menuitem"]'));
}

/** 网格容器的键盘导航：方向键移动、Enter/直接输入进入编辑、Esc 取消、Delete 清空 */
export function useGridKeyboard(b: GridKeyBindings) {
  return useCallback((e: React.KeyboardEvent<HTMLElement>) => {
    if (b.editing) {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        b.onCancelEdit();
      }
      return;
    }
    if (isFormControl(e.target)) return;
    if (e.key === 'Escape') return;
    const mods = { shift: e.shiftKey, ctrl: e.ctrlKey, meta: e.metaKey, alt: e.altKey };
    const selected = b.selected;
    if (!selected) {
      // 没有选中时按方向键 / Enter / Tab 选中左上角
      if (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Enter', 'Tab'].includes(e.key) && b.rowCount > 0 && b.colCount > 0) {
        e.preventDefault();
        b.onSelect(0, 0);
      }
      return;
    }
    const info = b.fieldAt(selected.row, selected.col);
    if (!info) return;
    const ctx: KeyContext = { rowCount: b.rowCount, colCount: b.colCount, row: selected.row, col: selected.col, fieldType: info.type, editable: info.editable };
    const action = resolveGridKey(e.key, mods, ctx);
    switch (action.type) {
      case 'move':
        e.preventDefault();
        if (action.row !== selected.row || action.col !== selected.col) b.onSelect(action.row, action.col);
        break;
      case 'start-edit':
        e.preventDefault();
        b.onStartEdit(action.seed);
        break;
      case 'toggle':
        e.preventDefault();
        b.onToggle();
        break;
      case 'clear':
        e.preventDefault();
        b.onClear();
        break;
      default:
        break;
    }
  }, [b]);
}
