import type { FieldType } from '@/api/types';
import { isReadOnlyType, isFileType } from '@/shared/fieldMeta';

/** 编辑提交后光标去向 */
export type Advance = 'down' | 'up' | 'right' | 'left' | 'stay';

export type GridAction =
  | { type: 'move'; row: number; col: number }
  | { type: 'start-edit'; seed?: string }
  | { type: 'toggle' }
  | { type: 'clear' }
  | { type: 'none' };

export interface KeyContext {
  rowCount: number;
  colCount: number;
  row: number;
  col: number;
  fieldType: FieldType;
  /** 只读字段为 false */
  editable: boolean;
}

export interface KeyMods {
  shift: boolean;
  ctrl: boolean;
  meta: boolean;
  alt: boolean;
}

const TEXT_LIKE: ReadonlySet<FieldType> = new Set<FieldType>(['singleLineText', 'longText']);

/** 选中的单元格能否通过「直接输入」进入编辑，返回预填字符（不能则 null） */
export function typeSeed(key: string, mods: KeyMods, fieldType: FieldType, editable: boolean): string | null {
  if (!editable || key.length !== 1 || mods.ctrl || mods.meta || mods.alt) return null;
  if (TEXT_LIKE.has(fieldType)) return key;
  if (fieldType === 'number' && /^[0-9+\-.]$/.test(key)) return key;
  return null;
}

function clamp(n: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, n));
}

/** 网格键盘逻辑（纯函数，便于单测）。调用方保证 selected 不为空。 */
export function resolveGridKey(key: string, mods: KeyMods, ctx: KeyContext): GridAction {
  const { rowCount, colCount, row, col } = ctx;
  if (rowCount === 0 || colCount === 0) return { type: 'none' };
  const move = (r: number, c: number): GridAction => ({ type: 'move', row: clamp(r, 0, rowCount - 1), col: clamp(c, 0, colCount - 1) });

  switch (key) {
    case 'ArrowUp': return move(row - 1, col);
    case 'ArrowDown': return move(row + 1, col);
    case 'ArrowLeft': return move(row, col - 1);
    case 'ArrowRight': return move(row, col + 1);
    case 'Tab': {
      if (mods.shift) {
        if (col > 0) return move(row, col - 1);
        return row > 0 ? move(row - 1, colCount - 1) : { type: 'none' };
      }
      if (col < colCount - 1) return move(row, col + 1);
      return row < rowCount - 1 ? move(row + 1, 0) : { type: 'none' };
    }
    case 'Enter':
      if (!ctx.editable) return { type: 'none' };
      return ctx.fieldType === 'checkbox' ? { type: 'toggle' } : { type: 'start-edit' };
    case ' ':
      return ctx.fieldType === 'checkbox' && ctx.editable ? { type: 'toggle' } : { type: 'none' };
    case 'Delete':
    case 'Backspace':
      return ctx.editable ? { type: 'clear' } : { type: 'none' };
    case 'Escape':
    case 'Home':
    case 'End':
    case 'PageUp':
    case 'PageDown':
    case 'Shift':
    case 'Control':
    case 'Meta':
    case 'Alt':
    case 'CapsLock':
    case 'Unidentified':
      return { type: 'none' };
    default: {
      if (isReadOnlyType(ctx.fieldType) || isFileType(ctx.fieldType)) return { type: 'none' };
      const seed = typeSeed(key, mods, ctx.fieldType, ctx.editable);
      return seed !== null ? { type: 'start-edit', seed } : { type: 'none' };
    }
  }
}

/** 从 advance 推导下一次选中的位置（Tab 到行尾折到下一行；Enter 到末行停在原地） */
export function nextPosition(row: number, col: number, advance: Advance, rowCount: number, colCount: number): { row: number; col: number } | null {
  if (advance === 'stay' || rowCount === 0 || colCount === 0) return null;
  if (advance === 'down') return { row: clamp(row + 1, 0, rowCount - 1), col };
  if (advance === 'up') return { row: clamp(row - 1, 0, rowCount - 1), col };
  if (advance === 'right') {
    if (col < colCount - 1) return { row, col: col + 1 };
    return row < rowCount - 1 ? { row: row + 1, col: 0 } : null;
  }
  if (col > 0) return { row, col: col - 1 };
  return row > 0 ? { row: row - 1, col: colCount - 1 } : null;
}
