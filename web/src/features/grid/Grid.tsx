import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject, type UIEvent } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { App, Checkbox, Spin } from 'antd';
import { cascadeChange } from '@/features/link/linkCascade';
import { DeleteOutlined, ExpandOutlined, PlusOutlined } from '@ant-design/icons';
import type { BulkInput, CellValue, Field, RecordData, RecordItem } from '@/api/types';
import type { RowHeight } from '@/api/types-m2-views';
import { useUiStore, type CellSelection } from '@/store/ui';
import { cn } from '@/shared/cn';
import { useUnsavedChanges } from '@/app/useUnsavedChanges';
import { LoadError } from '@/components/LoadState';
import type { GridColumn } from './columnModel';
import { HeaderRow, ROWNUM_W, useColumnResize } from './HeaderRow';
import { Cell, isEditableField } from './Cell';
import { CellDisplay } from './CellDisplay';
import { cellEquals, cellValueOf, linkIdsOf, linkTargetTableId } from '@/shared/fieldMeta';
import { cachedLinkLabel, useLinkLabels } from '@/features/link/linkLabels';
import { useLookupTables } from '@/shared/lookup';
import { useGridKeyboard } from './useGridKeyboard';
import { useVirtualRows } from './useVirtualRows';
import { sizeOfRow, type DisplayRow, type SummaryEntry } from './rowModel';
import { GroupHeaderLabel } from './GroupHeaderLabel';
import { GroupHeaderRow, SummaryFooter } from './GridRows';
import { nextPosition, type Advance } from './gridKeys';
import { chipVars } from '@/theme/palette';
import { GridDraft, initialDraft, missingDraftFields } from './GridDraft';
import { BulkActions } from './BulkActions';
import { copyCells, parseTsv, pasteRows } from './clipboard';

/** 表头高度（与 --mt-thead-h 一致） */
const THEAD_H = 32;
type RecordRow = Extract<DisplayRow, { kind: 'record' }>;

// 与 Tailwind 的 md 断点保持一致。只订阅断点变化，拖动窗口时不按像素重渲染。
const narrowGrid = typeof window !== 'undefined' ? window.matchMedia?.('(width < 48rem)') : undefined;
function subscribeGridWidth(notify: () => void) {
  narrowGrid?.addEventListener('change', notify);
  return () => narrowGrid?.removeEventListener('change', notify);
}
const isNarrowGrid = () => narrowGrid?.matches ?? false;

function CopyLinkLabels({ tableId, ids }: { tableId: string; ids: string[] }) {
  useLinkLabels(tableId, ids);
  return null;
}

export interface GridFooter {
  summaries: SummaryEntry[];
  /** 不分组时 stats 返回的唯一一组（key 为 null）的 values */
  values: Record<string, number | string | null>;
  loading: boolean;
}

export interface GridProps {
  columns: GridColumn[];
  /** 要渲染的行：记录行 + 组标题行（行模型见 rowModel.ts） */
  rows: DisplayRow[];
  groupField?: Field | null;
  rowHeight: RowHeight;
  /** 行高大于 36 时主字段下方附带的次要字段 */
  secondary?: GridColumn[];
  /** 列底汇总；没有配置汇总时为 null / undefined */
  footer?: GridFooter | null;
  loading: boolean;
  loadingMore: boolean;
  error: string | null;
  timeZone: string;
  /** 正在保存的 记录:字段 组合 */
  pendingKeys: Set<string>;
  onMoveRow?: (row: RecordItem, target: RecordItem, after: boolean) => void;
  onRetry: () => void;
  onLoadMore: () => void;
  /** baseVersion：编辑器打开时那条记录的版本（提交带上它，别人在编辑期间改过就会 409） */
  onCommit: (record: RecordItem, fieldId: string, value: CellValue, baseVersion?: number) => void;
  fields: Field[];
  tableId: string;
  onCreate: (data: RecordData) => Promise<boolean>;
  onBulk: (input: BulkInput) => Promise<boolean>;
  hasMore?: boolean;
  onDelete: (record: RecordItem) => void;
  /** 打开记录详情（双击行号 / 行号上的展开按钮） */
  onOpenRecord: (record: RecordItem) => void;
  onEditField: (fieldId: string) => void;
  onHideField: (fieldId: string) => void;
  onDeleteField: (fieldId: string) => void;
  onResizeColumn: (fieldId: string, width: number) => void;
  onReorderColumn: (fromId: string, toIndex: number) => void;
  /** 让父组件能把焦点交回网格（例如新增记录后直接输入） */
  focusRef?: RefObject<{ focus: () => void } | null>;
}

/** 自研网格：固定列表头 + 虚拟滚动行 + 键盘导航 + 内联编辑；支持组标题行、可调行高与列底汇总 */
export function Grid(props: GridProps) {
  const { message } = App.useApp();
  const { columns, rows, rowHeight, secondary = [], footer, loading, loadingMore, error, pendingKeys, onRetry, onLoadMore, onCommit, fields, tableId, onCreate, onDelete, onOpenRecord, onEditField, onHideField, onDeleteField, onResizeColumn, onReorderColumn } = props;
  const timeZone = props.timeZone;
  const lookupTables = useLookupTables();
  // focusRef 通过 props.focusRef 读取（不解构，保证每次渲染都是最新引用）
  const selection = useUiStore((s) => s.selection);
  const editing = useUiStore((s) => s.editing);
  const editSeed = useUiStore((s) => s.editSeed);
  const select = useUiStore((s) => s.select);
  const setEditing = useUiStore((s) => s.setEditing);

  // 单元格内有尚未提交的编辑器时，等用户保存或取消后再切到卡片，避免卸载丢字。
  const mobile = useSyncExternalStore(subscribeGridWidth, isNarrowGrid) && !editing;
  const scrollRef = useRef<HTMLDivElement>(null);
  const mobileScrollRef = useRef<HTMLDivElement>(null);
  const draftRef = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState<RecordData | null>(null);
  const draftDefaults = useRef<RecordData>({});
  const [uploads, setUploads] = useState<Set<string>>(() => new Set());
  const uploading = uploads.size > 0;
  useUnsavedChanges(uploading || (!!draft && Object.keys(draft).some((id) => !cellEquals(draft[id], draftDefaults.current[id]))));
  const reportUpload = useCallback((fieldId: string, active: boolean) => {
    setUploads((current) => {
      if (current.has(fieldId) === active) return current;
      const next = new Set(current);
      if (active) next.add(fieldId);
      else next.delete(fieldId);
      return next;
    });
  }, []);
  const [attempted, setAttempted] = useState(false);
  const [savingDraft, setSavingDraft] = useState(false);
  const [checkedIds, setCheckedIds] = useState<Set<string>>(() => new Set());
  const [rangeAnchor, setRangeAnchor] = useState<CellSelection | null>(null);
  const [bulkSaving, setBulkSaving] = useState(false);
  const draggingRow = useRef<RecordItem | null>(null);
  const bulkBusy = useRef(false);
  const onBulk = async (input: BulkInput) => {
    if (bulkBusy.current) return false;
    bulkBusy.current = true;
    setBulkSaving(true);
    try { return await props.onBulk(input); }
    finally { bulkBusy.current = false; setBulkSaving(false); }
  };
  const savingDraftRef = useRef(false);
  const draftOpen = draft !== null;
  const missing = new Set(attempted && draft ? missingDraftFields(fields, draft).map((field) => field.id) : []);
  const openDraft = () => {
    setEditing(false);
    setAttempted(false);
    draftDefaults.current = initialDraft(fields);
    setDraft(draftDefaults.current);
  };
  const cancelDraft = () => {
    if (savingDraftRef.current || uploading) return;
    setDraft(null);
    setAttempted(false);
  };
  const submitDraft = async () => {
    if (!draft || savingDraftRef.current || uploading) return;
    setAttempted(true);
    const required = missingDraftFields(fields, draft);
    if (required.length) {
      const root = draftRef.current;
      const cell = root?.querySelector<HTMLElement>(`[data-draft-field="${CSS.escape(required[0]!.id)}"]`);
      cell?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      cell?.querySelector<HTMLElement>('input, textarea, button, [tabindex="0"]')?.focus();
      return;
    }
    savingDraftRef.current = true;
    setSavingDraft(true);
    try {
      if (await onCreate(draft)) {
        setDraft(null);
        setAttempted(false);
      }
    } finally {
      savingDraftRef.current = false;
      setSavingDraft(false);
    }
  };
  useEffect(() => {
    if (!draftOpen) return;
    const frame = requestAnimationFrame(() => {
      const root = draftRef.current;
      root?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      root?.querySelector<HTMLElement>('input:not([type="hidden"]), textarea, button, [tabindex="0"]')?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [draftOpen, mobile]);
  // 编辑器是基于哪一版打开的：提交时带上这个版本号。实时推送会把行刷成最新的，不能用刷完的版本，
  // 否则别人在编辑期间改了这一格也会被悄悄盖掉（丢失更新）；用打开时的版本才会撞出 409 → 让用户选
  const editBase = useRef<{ recordId: string; fieldId: string; version: number } | null>(null);
  // 光标和框选定位到显示行。新增后仅提供记录 id 时，回退到首次出现的位置。
  const rowIndex = useMemo(() => {
    const map = new Map<string, number>();
    rows.forEach((row, i) => {
      if (row.kind !== 'record') return;
      map.set(row.rowKey, i);
      if (!map.has(row.record.id)) map.set(row.record.id, i);
    });
    return (cell: CellSelection) => (cell.rowKey ? map.get(cell.rowKey) : undefined) ?? map.get(cell.recordId);
  }, [rows]);
  // 尺寸 / 标识函数依赖 rows 的引用：数据一变就让虚拟化器重新量一遍（见 useVirtualRows）
  const sizeOf = useCallback((index: number) => sizeOfRow(rows[index], rowHeight), [rows, rowHeight]);
  const itemKey = useCallback((index: number) => rows[index]?.rowKey ?? 'add', [rows]);
  const { virtualizer, onScroll, scrollToRow, scrollTop } = useVirtualRows({
    editingRow: editing && selection ? rowIndex(selection) : undefined,
    scrollRef, rowCount: mobile ? 0 : rows.length, rowHeight: sizeOf, getItemKey: itemKey, onLoadMore, showAddRow: !mobile && !draftOpen,
  });
  const cards = useVirtualizer({
    enabled: mobile,
    count: rows.length,
    getScrollElement: () => mobileScrollRef.current,
    getItemKey: itemKey,
    estimateSize: (index) => rows[index]?.kind === 'group' ? 44 : 124,
    overscan: 5,
  });
  // 两个布局行高相差很大，用第一条可见行恢复位置。
  const firstVisible = useRef(0);
  const desktopLeft = useRef(0);
  const wasMobile = useRef(mobile);
  useLayoutEffect(() => {
    if (mobile === wasMobile.current) return;
    wasMobile.current = mobile;
    if (rows.length && !draftOpen) {
      (mobile ? cards : virtualizer).scrollToIndex(firstVisible.current, { align: 'start' });
      if (scrollRef.current) scrollRef.current.scrollLeft = desktopLeft.current;
    }
  }, [mobile, cards, virtualizer, rows.length, draftOpen]);
  const resize = useColumnResize(onResizeColumn);
  const live = resize.live;
  const liveColumns = useMemo(() => (live ? columns.map((c) => (c.field.id === live.id ? { ...c, width: live.width } : c)) : columns), [columns, live]);
  const liveRef = useRef(liveColumns);
  liveRef.current = liveColumns;
  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  const totalWidth = liveColumns.reduce((sum, c) => sum + c.width, 0);

  const colById = useMemo(() => new Map(liveColumns.map((c, i) => [c.field.id, i] as const)), [liveColumns]);
  const recordsById = useMemo(() => new Map(rows.flatMap((r) => r.kind === 'record' ? [[r.record.id, r.record] as const] : [])), [rows]);
  const checkedRecords = [...checkedIds].flatMap((id) => recordsById.get(id) ? [recordsById.get(id)!] : []);
  useEffect(() => {
    setCheckedIds((old) => {
      const next = new Set([...old].filter((id) => recordsById.has(id)));
      return next.size === old.size ? old : next;
    });
  }, [recordsById]);
  const toggleChecked = (id: string) => {
    if (!checkedIds.has(id) && checkedIds.size >= 1000) { void message.warning('一次最多选择 1000 条'); return; }
    setCheckedIds((old) => {
      const next = new Set(old);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  };
  const anchorRow = rangeAnchor ? rowIndex(rangeAnchor) : undefined;
  const anchorCol = rangeAnchor ? colById.get(rangeAnchor.fieldId) : undefined;
  const selectedPos = selection ? { row: rowIndex(selection) ?? -1, col: colById.get(selection.fieldId) ?? -1 } : null;
  const selectedValid = selectedPos && selectedPos.row >= 0 && selectedPos.col >= 0 ? selectedPos : null;
  const selectedRow = selectedValid ? rows[selectedValid.row] : undefined;
  const selectedRecord = selectedRow && selectedRow.kind === 'record' ? selectedRow.record : undefined;
  const range = selectedValid && anchorRow !== undefined && anchorCol !== undefined
    ? { top: Math.min(anchorRow, selectedValid.row), bottom: Math.max(anchorRow, selectedValid.row),
      left: Math.min(anchorCol, selectedValid.col), right: Math.max(anchorCol, selectedValid.col) } : null;

  const copyTop = range?.top, copyBottom = range?.bottom, copyLeft = range?.left, copyRight = range?.right;
  const copyLinkTargets = useMemo(() => {
    const targets = new Map<string, Set<string>>();
    if (copyTop === undefined || copyBottom === undefined || copyLeft === undefined || copyRight === undefined) return [];
    for (const column of liveColumns.slice(copyLeft, copyRight + 1)) {
      const field = column.field;
      const target = field.invalidated ? null : linkTargetTableId(field);
      if (!target) continue;
      const ids = targets.get(target) ?? new Set<string>();
      for (const row of rows.slice(copyTop, copyBottom + 1)) {
        if (row.kind === 'record') for (const id of linkIdsOf(cellValueOf(row.record, field))) ids.add(id);
      }
      if (ids.size) targets.set(target, ids);
    }
    return [...targets].map(([tableId, ids]) => ({ tableId, ids: [...ids] }));
  }, [rows, liveColumns, copyTop, copyBottom, copyLeft, copyRight]);

  const selectCell = (row: RecordRow, fieldId: string, extend = false) => {
    if (extend && selection) setRangeAnchor((old) => old ?? selection);
    else setRangeAnchor(null);
    select({ recordId: row.record.id, fieldId, rowKey: row.rowKey });
    scrollRef.current?.focus({ preventScroll: true });
  };
  const onPaste = (event: React.ClipboardEvent<HTMLDivElement>) => {
    if (editing || !selectedValid || !selectedRecord || (event.target as HTMLElement).closest('input, textarea, [contenteditable="true"]')) return;
    const text = event.clipboardData.getData('text/plain');
    if (!text) return;
    event.preventDefault();
    try {
      const cells = parseTsv(text);
      if (props.groupField && cells.length > 1) throw new Error('请先取消分组，再粘贴多行');
      const data = pasteRows(cells, liveColumns.map((c) => c.field), selectedValid.col);
      if (data.length > 1000) throw new Error('一次最多粘贴 1000 行');
      const targets = rows.slice(selectedValid.row).flatMap((r) => r.kind === 'record' ? [r.record] : []);
      if (data.length > targets.length && props.hasMore) throw new Error('请先加载更多记录，避免重复新增');
      const updates = data.slice(0, targets.length).map((d, i) => ({ id: targets[i]!.id, expectedVersion: targets[i]!.version, data: d }));
      const inserts = data.slice(targets.length).map((d) => ({ data: d }));
      void onBulk({ updates, inserts }).then((ok) => { if (ok) setRangeAnchor(null); });
    } catch (err) { void message.warning((err as Error).message); }
  };
  const onCopy = (event: React.ClipboardEvent<HTMLDivElement>) => {
    if (editing || !selectedValid || (event.target as HTMLElement).closest('input, textarea, [contenteditable="true"]')) return;
    const box = range ?? { top: selectedValid.row, bottom: selectedValid.row, left: selectedValid.col, right: selectedValid.col };
    const records = rows.slice(box.top, box.bottom + 1).flatMap((r) => r.kind === 'record' ? [r.record] : []);
    event.preventDefault();
    let pending = false;
    const text = copyCells(records, liveColumns.slice(box.left, box.right + 1).map((c) => c.field), (field, id) => {
      const target = field.invalidated ? null : linkTargetTableId(field);
      if (!target) return null;
      const label = cachedLinkLabel(target, id);
      if (label === undefined) pending = true;
      return label ?? null;
    }, { tables: lookupTables, timeZone });
    if (pending) { void message.info('关联名称正在加载，请稍后复制'); return; }
    event.clipboardData.setData('text/plain', text);
  };

  const focusGrid = () => scrollRef.current?.focus({ preventScroll: true });
  useEffect(() => {
    if (props.focusRef) props.focusRef.current = { focus: focusGrid };
  });
  const endEdit = () => {
    editBase.current = null;
    setEditing(false);
    focusGrid();
  };

  // 选中行滚到可视区（仅切换记录时）
  useEffect(() => {
    if (selectedValid && !editing && !mobile) scrollToRow(selectedValid.row);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selection?.recordId, selection?.rowKey, editing]);

  // 水平方向把选中单元格滚到可视区
  useEffect(() => {
    if (!selection) return;
    // 只在改变选择时定位，窗口增减行不应把用户滚回原来的选中格。
    const frame = requestAnimationFrame(() => {
      scrollRef.current?.querySelector('[data-cell-selected]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    });
    return () => cancelAnimationFrame(frame);
  }, [selection]);

  /** 从 from 行顺着 dir 找最近的一条记录行（跳过组标题行）；找不到返回 null */
  const recordAt = useCallback((from: number, dir: 1 | - 1): RecordRow | null => {
    const list = rowsRef.current;
    for (let i = from; i >= 0 && i < list.length; i += dir) {
      const row = list[i];
      if (row && row.kind === 'record') return row;
    }
    return null;
  }, []);

  const fieldAt = useCallback((row: number, col: number) => {
    const c = liveRef.current[col];
    const r = rowsRef.current[row];
    if (!r || r.kind !== 'record' || !c) return null;
    return { type: c.field.type, editable: isEditableField(c.field) };
  }, []);

  const editSelected = (seed?: string) => {
    if (selectedValid && !editing && selectedRecord) {
      editBase.current = { recordId: selectedRecord.id, fieldId: selection!.fieldId, version: selectedRecord.version };
      setEditing(true, seed);
    }
  };

  /** 把键盘移到的位置换成记录：落在组标题行上时顺着来的方向找最近的一条记录 */
  const selectAt = (row: number, col: number) => {
    const c = liveRef.current[col];
    if (!c) return;
    const target = recordAt(row, selectedValid ? dirOf(row - selectedValid.row) : 1);
    if (target) selectCell(target, c.field.id);
  };

  const commitValue = (source: RecordRow, fieldId: string, value: CellValue, advance: Advance) => {
    const { record } = source;
    const cleared = cascadeChange(fields, record.data, fieldId, value);
    if (Object.keys(cleared).some((id) => id !== fieldId && cleared[id] === null && Array.isArray(record.data[id]) && (record.data[id] as unknown[]).length > 0)) {
      void message.warning('上级关联已变更，请检查下级关联字段');
    }
    const base = editBase.current;
    onCommit(record, fieldId, value, base && base.recordId === record.id && base.fieldId === fieldId ? base.version : record.version);
    const row = selectedValid?.row ?? -1;
    const col = colById.get(fieldId) ?? -1;
    const next = advance === 'stay' ? null : nextPosition(row, col, advance, rowsRef.current.length, liveRef.current.length);
    if (next) {
      const c = liveRef.current[next.col];
      if (c) {
        // 目标行是组标题行（或已越界被夹住）时：找得到就跳过去，找不到停在原记录上继续编辑
        const rec = recordAt(next.row, dirOf(next.row - row)) ?? source;
        selectCell(rec, c.field.id);
        return;
      }
    }
    endEdit();
  };

  const onKeyDown = useGridKeyboard({
    rowCount: rows.length,
    colCount: liveColumns.length,
    selected: selectedValid,
    editing,
    fieldAt,
    onSelect: selectAt,
    onStartEdit: editSelected,
    onToggle: () => {
      if (selection && selectedRecord) onCommit(selectedRecord, selection.fieldId, selectedRecord.data[selection.fieldId] !== true, selectedRecord.version);
    },
    onClear: () => {
      if (!selection || !selectedRecord) return;
      const c = liveRef.current.find((x) => x.field.id === selection.fieldId);
      if (c) onCommit(selectedRecord, selection.fieldId, c.field.type === 'checkbox' ? false : null, selectedRecord.version);
    },
    onCancelEdit: endEdit,
  });
  const onGridKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!editing && event.shiftKey && !event.ctrlKey && !event.metaKey && selectedValid &&
      ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.key)) {
      event.preventDefault();
      const dr = event.key === 'ArrowUp' ? -1 : event.key === 'ArrowDown' ? 1 : 0;
      const dc = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
      const col = liveColumns[Math.max(0, Math.min(liveColumns.length - 1, selectedValid.col + dc))];
      const target = recordAt(selectedValid.row + dr, dr < 0 ? -1 : 1);
      if (col && target) selectCell(target, col.field.id, true);
      return;
    }
    onKeyDown(event);
  };

  const virtualItems = virtualizer.getVirtualItems();
  const empty = rows.length === 0 && !loading && !error;
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const footerSummaries = footer?.summaries ?? [];
  const mobileColumns = liveColumns.filter((column) => !column.field.isPrimary).slice(0, 3);
  const primary = liveColumns.find((column) => column.field.isPrimary)?.field ?? liveColumns[0]?.field;
  const onMobileScroll = (event: UIEvent<HTMLDivElement>) => {
    const element = event.currentTarget;
    firstVisible.current = cards.getVirtualItemForOffset(element.scrollTop)?.index ?? 0;
    if (element.scrollTop + element.clientHeight >= element.scrollHeight - 240 && !loadingMore) onLoadMore();
  };

  return (
    <div className="flex-1 min-h-0 flex flex-col relative bg-panel">
      {copyLinkTargets.map(({ tableId: target, ids }) => <CopyLinkLabels key={target} tableId={target} ids={ids} />)}
      {checkedRecords.length > 0 && <BulkActions records={checkedRecords} fields={fields} onClear={() => setCheckedIds(new Set())} onBulk={onBulk} />}
      {!mobile ? <div className="flex flex-1 min-h-0">
        {/* 行号列：独立于横向滚动容器，纵向靠 translateY 与行对齐 */}
        <div className="shrink-0 relative border-r border-border bg-panel" style={{ width: ROWNUM_W }}>
          <div className="bg-panel-2 border-b border-border-2 flex items-center justify-center" style={{ height: THEAD_H }}>
            <Checkbox aria-label="选择已加载的所有记录" checked={recordsById.size > 0 && checkedRecords.length === recordsById.size}
              indeterminate={checkedRecords.length > 0 && checkedRecords.length < recordsById.size}
              onChange={(e) => {
                if (e.target.checked && recordsById.size > 1000) { void message.warning('一次最多选择 1000 条，请先筛选记录'); return; }
                setCheckedIds(e.target.checked ? new Set(recordsById.keys()) : new Set());
              }} />
          </div>
          <div className="absolute left-0 right-0 overflow-hidden" style={{ top: THEAD_H, bottom: footer ? FOOTER_H : 0 }}>
            <div style={{ height: virtualizer.getTotalSize(), transform: `translateY(${-scrollTop}px)` }}>
              {virtualItems.map((vi) => {
                const row = rows[vi.index];
                if (!row || row.kind !== 'record') return null;
                const record = row.record;
                const hovered = hoveredId === record.id;
                const selectedRow = selectedValid?.row === vi.index;
                return (
                  <div
                    key={vi.key}
                    data-rownum
                    draggable={!!props.onMoveRow}
                    title={props.onMoveRow ? '拖动行号或按 Alt + ↑ / ↓ 调整本表默认顺序' : '仅可在无排序、分组或筛选且有完整编辑权限时移动行'}
                    tabIndex={props.onMoveRow ? 0 : undefined}
                    onKeyDown={event => {
                      if (!event.altKey || !['ArrowDown', 'ArrowUp'].includes(event.key)) return;
                      const after = event.key === 'ArrowDown';
                      const target = rows[vi.index + (after ? 1 : -1)];
                      if (target?.kind === 'record') { event.preventDefault(); props.onMoveRow?.(record, target.record, after); }
                    }}
                    onDragStart={event => {
                      draggingRow.current = record;
                      event.dataTransfer.effectAllowed = 'move';
                      event.dataTransfer.setData('text/plain', record.id);
                    }}
                    onDragEnd={() => { draggingRow.current = null; }}
                    onDragOver={event => {
                      if (!draggingRow.current) return;
                      event.preventDefault();
                      const bounds = event.currentTarget.getBoundingClientRect();
                      event.currentTarget.style.boxShadow = 'inset 0 ' + (event.clientY < bounds.top + bounds.height / 2 ? 2 : -2) + 'px var(--color-primary)';
                      const area = scrollRef.current?.getBoundingClientRect();
                      if (area && scrollRef.current) scrollRef.current.scrollTop += event.clientY < area.top + 65 ? -10 : event.clientY > area.bottom - 48 ? 10 : 0;
                    }}
                    onDragLeave={event => { event.currentTarget.style.boxShadow = ''; }}
                    onDrop={event => {
                      event.preventDefault();
                      event.currentTarget.style.boxShadow = '';
                      const moving = draggingRow.current;
                      draggingRow.current = null;
                      if (!moving || record.id === moving.id) return;
                      const bounds = event.currentTarget.getBoundingClientRect();
                      props.onMoveRow?.(moving, record, event.clientY >= bounds.top + bounds.height / 2);
                    }}
                    onDoubleClick={() => onOpenRecord(record)}
                    className={cn(
                      'group/num absolute left-0 right-0 flex items-center justify-center border-b border-line text-xs text-text-3 tabular-nums select-none',
                      selectedRow ? 'bg-primary-weak' : 'bg-panel',
                      hovered && !selectedRow && 'bg-panel-2',
                    )}
                    style={{ top: vi.start, height: vi.size }}
                    onMouseEnter={() => setHoveredId(record.id)}
                    onMouseLeave={() => setHoveredId((id) => (id === record.id ? null : id))}
                  >
                    <span className={cn(hovered || checkedIds.has(record.id) || checkedRecords.length > 0 ? 'hidden' : '')}>{row.ordinal}</span>
                    {(hovered || checkedIds.has(record.id) || checkedRecords.length > 0) && <Checkbox aria-label={`选择记录 ${row.ordinal}`}
                      checked={checkedIds.has(record.id)} onChange={() => toggleChecked(record.id)} />}
                    <span className={cn('items-center gap-0.5', hovered && checkedRecords.length === 0 ? 'flex' : 'hidden')}>
                      <button
                        type="button"
                        aria-label="展开记录"
                        title="展开记录"
                        data-open-record
                        className="size-5 rounded flex items-center justify-center hover:text-primary hover:bg-primary-weak cursor-pointer"
                        onClick={() => onOpenRecord(record)}
                      >
                        <ExpandOutlined />
                      </button>
                      <button
                        type="button"
                        aria-label="删除记录"
                        title="删除记录"
                        className="size-5 rounded flex items-center justify-center hover:text-danger hover:bg-danger-weak cursor-pointer"
                        onClick={() => onDelete(record)}
                      >
                        <DeleteOutlined />
                      </button>
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
          {footer && (
            <div className="absolute bottom-0 left-0 right-0 flex items-center justify-center border-t border-border-2 bg-panel-2 text-xs text-text-3" style={{ height: FOOTER_H }}>
              汇总
            </div>
          )}
        </div>
        <div
          ref={scrollRef}
          data-grid-scroll
          tabIndex={0}
          className="flex-1 min-w-0 overflow-auto relative outline-none select-none bg-panel"
          onKeyDown={onGridKeyDown}
          onPaste={onPaste}
          onCopy={onCopy}
          onScroll={(event) => {
            desktopLeft.current = event.currentTarget.scrollLeft;
            firstVisible.current = virtualizer.getVirtualItemForOffset(event.currentTarget.scrollTop)?.index ?? 0;
            onScroll(event);
          }}
        >
          <div className="flex flex-col" style={{ width: totalWidth, minWidth: '100%', minHeight: '100%' }}>
            <HeaderRow columns={liveColumns} onResizeStart={resize.start} onReorder={onReorderColumn} onEditField={onEditField} onHideField={onHideField} onDeleteField={onDeleteField} />
            <div style={{ height: virtualizer.getTotalSize(), position: 'relative' }} className="shrink-0">
              {virtualItems.map((vi) => {
                const row = rows[vi.index];
                const style = { position: 'absolute' as const, top: vi.start, left: 0, width: '100%', height: vi.size };
                if (!row) {
                  return (
                    <div key={vi.key} style={style}>
                      <AddRecordRow empty={empty} onClick={openDraft} />
                    </div>
                  );
                }
                if (row.kind === 'group') {
                  return <GroupHeaderRow key={vi.key} style={style} header={row.group} field={props.groupField} summaries={footerSummaries} timeZone={timeZone} />;
                }
                const record = row.record;
                return (
                  <div key={vi.key} style={style}>
                    <GridRow
                      record={record}
                      columns={liveColumns}
                      height={vi.size}
                      secondary={secondary}
                      selected={selectedValid?.row === vi.index}
                      selectedFieldId={selectedValid?.row === vi.index ? selection?.fieldId ?? null : null}
                      editingFieldId={editing && selectedValid?.row === vi.index ? selection?.fieldId ?? null : null}
                      seed={editSeed}
                      pendingKeys={pendingKeys}
                      timeZone={timeZone}
                      rowIndex={vi.index}
                      range={range}
                      onSelect={(fieldId, extend) => selectCell(row, fieldId, extend)}
                      onStartEdit={() => editSelected()}
                      onCommit={(fieldId, value, advance) => commitValue(row, fieldId, value, advance)}
                      onCancel={endEdit}
                      onHover={(hovering) => setHoveredId(hovering ? record.id : null)}
                    />
                  </div>
                );
              })}
            </div>
            {draft && (
              <div ref={draftRef} className="shrink-0">
                <GridDraft columns={liveColumns} fields={fields} tableId={tableId} values={draft} missing={missing} saving={savingDraft} uploading={uploading} reportUpload={reportUpload}
                  onChange={(id, value) => setDraft((old) => old && cascadeChange(fields, old, id, value))}
                  onSubmit={() => void submitDraft()} onCancel={cancelDraft} />
              </div>
            )}
            {footer && <SummaryFooter columns={liveColumns} summaries={footer.summaries} values={footer.values} loading={footer.loading} timeZone={timeZone} />}
          </div>
        </div>
      </div> : <div
        ref={mobileScrollRef}
        data-mobile-grid
        className="flex-1 min-h-0 overflow-auto bg-bg"
        onScroll={onMobileScroll}
      >
        <div className="p-3 flex flex-col gap-2 pb-20">
          <div className="relative" style={{ height: cards.getTotalSize() }}>
            {cards.getVirtualItems().map((item) => {
              const row = rows[item.index];
              if (!row) return null;
              const position = {
                ref: cards.measureElement,
                'data-index': item.index,
                className: 'absolute left-0 top-0 w-full pb-2',
                style: { transform: `translateY(${item.start}px)` },
              };
              if (row.kind === 'group') {
                const groupColor = row.group.color ? chipVars(row.group.color).color : undefined;
                return (
                  <div key={row.rowKey} {...position}>
                    <div className="flex items-center gap-2 px-1 pt-3 pb-1 text-sm text-text-2" data-mobile-group>
                      <span
                        className={cn('size-2 rounded-full shrink-0', !groupColor && 'border border-border')}
                        style={groupColor ? { background: groupColor } : undefined}
                      />
                      <span className="font-medium"><GroupHeaderLabel header={row.group} field={props.groupField} /></span>
                      {row.group.count !== null && <span className="text-xs text-text-3">{row.group.count} 条</span>}
                    </div>
                  </div>
                );
              }
              const record = row.record;
              return (
                <div key={row.rowKey} {...position}>
                  <div
                    data-mobile-record-card
                    role="button"
                    tabIndex={0}
                    aria-label={`打开记录 ${row.ordinal}`}
                    onClick={() => onOpenRecord(record)}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' || event.key === ' ') {
                        event.preventDefault();
                        onOpenRecord(record);
                      }
                    }}
                    className="w-full min-h-11 rounded-lg border border-border bg-panel px-3 py-3 text-left shadow-sm active:bg-panel-2"
                  >
                    {primary && (
                      <div className="text-sm font-medium text-text truncate">
                        <CellDisplay field={primary} value={cellValueOf(record, primary)} timeZone={timeZone} />
                      </div>
                    )}
                    {mobileColumns.length > 0 && (
                      <div className="mt-2 flex flex-col gap-1.5">
                        {mobileColumns.map(({ field }) => (
                          <div key={field.id} className="flex min-w-0 items-start gap-2 text-xs">
                            <span className="w-20 shrink-0 truncate text-text-3">{field.name}</span>
                            <span className="min-w-0 flex-1 text-text-2">
                              <CellDisplay field={field} value={cellValueOf(record, field)} timeZone={timeZone} />
                            </span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                  <span className="absolute right-2 top-2" onClick={(e) => e.stopPropagation()}>
                    <Checkbox aria-label={`选择记录 ${row.ordinal}`} checked={checkedIds.has(record.id)} onChange={() => toggleChecked(record.id)} />
                  </span>
                </div>
              );
            })}
          </div>
          {rows.length === 0 && !loading && !error && (
            <div className="py-8 text-center text-sm text-text-3">还没有记录，点击下方按钮新增。</div>
          )}
          {draft ? (
            <div ref={draftRef}>
              <GridDraft columns={liveColumns} fields={fields} tableId={tableId} values={draft} missing={missing} saving={savingDraft} uploading={uploading} reportUpload={reportUpload} mobile
                onChange={(id, value) => setDraft((old) => old && cascadeChange(fields, old, id, value))}
                onSubmit={() => void submitDraft()} onCancel={cancelDraft} />
            </div>
          ) : <button
            type="button"
            onClick={openDraft}
            className="sticky bottom-2 z-20 min-h-11 flex items-center justify-center gap-2 rounded-lg border border-primary/30 bg-panel text-sm text-primary shadow-pop active:bg-primary-weak"
            style={{ marginBottom: 'env(safe-area-inset-bottom)' }}
          >
            <PlusOutlined /> 新增记录
          </button>}
        </div>
      </div>}
      {loading && (
        <div className="absolute inset-0 z-40 bg-panel/70 flex items-center justify-center">
          <Spin />
        </div>
      )}
      {error && (
        <div className="absolute inset-0 z-40 bg-panel flex items-center justify-center">
          <LoadError message={error} onRetry={onRetry} />
        </div>
      )}
      {loadingMore && (
        <div className="absolute bottom-3 left-1/2 -translate-x-1/2 z-40 bg-panel border border-border rounded-full shadow-pop px-3 h-7 flex items-center gap-2 text-xs text-text-3">
          <Spin size="small" /> 加载更多…
        </div>
      )}
      {bulkSaving && <div className="absolute inset-0 z-40 bg-panel/50 flex items-center justify-center"><Spin /></div>}
    </div>
  );
}

/** 列底汇总行的高度（GridRows 的 SummaryFooter 与行号列底部的占位共用） */
const FOOTER_H = 36;

/** 行间的方向：0 也算向下 */
function dirOf(delta: number): 1 | -1 {
  return delta < 0 ? -1 : 1;
}

function AddRecordRow({ empty, onClick }: { empty: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="w-full h-full flex items-center gap-1.5 px-3 text-sm text-text-3 hover:text-primary hover:bg-primary-weak/40 cursor-pointer bg-panel text-left"
    >
      <PlusOutlined /> 新增记录
      {empty && <span className="text-text-4 ml-2">这张表还没有记录</span>}
    </button>
  );
}

function GridRow({
  record, columns, height, secondary, selected, selectedFieldId, editingFieldId, seed, pendingKeys, timeZone, rowIndex, range, onSelect, onStartEdit, onCommit, onCancel, onHover,
}: {
  record: RecordItem;
  columns: GridColumn[];
  height: number;
  secondary: GridColumn[];
  selected: boolean;
  selectedFieldId: string | null;
  editingFieldId: string | null;
  seed?: string;
  pendingKeys: Set<string>;
  timeZone: string;
  rowIndex: number;
  range: { top: number; bottom: number; left: number; right: number } | null;
  onSelect: (fieldId: string, extend?: boolean) => void;
  onStartEdit: () => void;
  onCommit: (fieldId: string, value: CellValue, advance: Advance) => void;
  onCancel: () => void;
  onHover: (hovering: boolean) => void;
}) {
  return (
    <div
      data-grid-row={rowIndex % 2 ? 'alternate' : 'regular'}
      data-row-selected={selected || undefined}
      className={cn('flex w-full border-b border-line bg-panel', selected ? 'bg-primary-weak' : 'hover:bg-panel-2')}
      style={{ height }}
      onMouseEnter={() => onHover(true)}
      onMouseLeave={() => onHover(false)}
    >
      {columns.map(({ field, width }, index) => {
        const isEditing = editingFieldId === field.id;
        return (
          <Cell
            key={field.id}
            record={record}
            field={field}
            width={width}
            selected={selected && selectedFieldId === field.id}
            inRange={!!range && rowIndex >= range.top && rowIndex <= range.bottom && index >= range.left && index <= range.right}
            editing={isEditing}
            seed={seed}
            timeZone={timeZone}
            pending={pendingKeys.has(`${record.id}:${field.id}`)}
            onSelect={(extend) => onSelect(field.id, extend)}
            onStartEdit={onStartEdit}
            onCommit={(value, advance) => onCommit(field.id, value, advance)}
            onCancel={onCancel}
            render={field.isPrimary && secondary.length ? (value) => <PrimaryCellContent record={record} field={field} value={value} secondary={secondary} timeZone={timeZone} /> : undefined}
          />
        );
      })}
    </div>
  );
}

/** 行高 56 / 88 的主字段：第一行是主字段，下面带 1–2 行「字段名 值」的次要字段 */
function PrimaryCellContent({ record, field, value, secondary, timeZone }: { record: RecordItem; field: GridColumn['field']; value: CellValue; secondary: GridColumn[]; timeZone: string }) {
  return (
    <div className="w-full min-w-0 flex flex-col gap-1">
      <CellDisplay field={field} value={value} timeZone={timeZone} />
      {secondary.map((c) => (
        <div key={c.field.id} data-secondary-field={c.field.id} className="flex items-center gap-1.5 min-w-0 text-xs text-text-3 leading-5">
          <span className="shrink-0 max-w-[8em] truncate">{c.field.name}</span>
          <span className="min-w-0 truncate">
            <CellDisplay field={c.field} value={cellValueOf(record, c.field)} timeZone={timeZone} />
          </span>
        </div>
      ))}
    </div>
  );
}
