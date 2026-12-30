import { create } from 'zustand';
import type { FieldType } from '@/api/types';

/** 单元格选中位置（按记录 id 与字段 id，而不是行号，便于重取后保持） */
export interface CellSelection {
  recordId: string;
  fieldId: string;
  /** 多选分组中同一记录的不同显示行。外部定位记录时可省略。 */
  rowKey?: string;
}

export interface FieldDrawerState {
  open: boolean;
  mode: 'create' | 'edit';
  /** 编辑态的字段 id */
  fieldId: string | null;
  /** 新建时的默认类型 */
  presetType: FieldType;
}

interface UiState {
  selection: CellSelection | null;
  editing: boolean;
  /** 开始编辑时预填的字符（直接输入进入编辑） */
  editSeed: string | undefined;
  fieldDrawer: FieldDrawerState;
  select: (sel: CellSelection | null) => void;
  setEditing: (editing: boolean, seed?: string) => void;
  openFieldDrawer: (mode: 'create' | 'edit', fieldId?: string, presetType?: FieldType) => void;
  closeFieldDrawer: () => void;
}

export const useUiStore = create<UiState>()((set) => ({
  selection: null,
  editing: false,
  editSeed: undefined,
  fieldDrawer: { open: false, mode: 'create', fieldId: null, presetType: 'singleLineText' },
  select: (selection) => set({ selection, editing: false, editSeed: undefined }),
  setEditing: (editing, seed = undefined) => set({ editing, editSeed: seed }),
  openFieldDrawer: (mode, fieldId = undefined, presetType = 'singleLineText') =>
    set({ fieldDrawer: { open: true, mode, fieldId: fieldId ?? null, presetType } }),
  closeFieldDrawer: () => set({ fieldDrawer: { open: false, mode: 'create', fieldId: null, presetType: 'singleLineText' } }),
}));
