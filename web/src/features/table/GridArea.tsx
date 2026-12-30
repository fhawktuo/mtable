import { useAuthStore } from '@/store/auth';
import { useCallback, useEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { App as AntdApp } from 'antd';
import type { BulkInput, CellValue, Field, GridView, RecordData, RecordItem, Table, UpdateViewInput } from '@/api/types';
import { roleAtLeast } from '@/features/members/membersModel';
import { ApiError, errorMessage, http } from '@/api/client';
import { bulkRecords, createRecord, deleteField, deleteRecord, getRecord, updateRecord, updateView } from '@/api';
import { useUiStore } from '@/store/ui';
import { browserTimeZone } from '@/shared/format';
import { cellEquals, isFileType, isReadOnlyType } from '@/shared/fieldMeta';
import { matchesFilter, type EvalContext } from '@/shared/filterEval';
import { groupKeysOf } from '@/shared/groupStats';
import { useTodayMs } from '@/shared/useTodayMs';
import { fullFieldOrder, reorderFieldOrder, toggleFieldVisible, visibleColumns } from '@/features/grid/columnModel';
import { Grid } from '@/features/grid/Grid';
import { createGridWriteQueue } from '@/features/grid/writeQueue';
import { ConflictModal, type ConflictState } from '@/features/grid/ConflictModal';
import { GridDisplayControls } from '@/features/grid/GridDisplayControls';
import { useRecords } from '@/features/grid/useRecords';
import { useViewStats } from '@/features/grid/useViewStats';
import { aggregatesOf, buildRows, secondaryFields, summaryEntries } from '@/features/grid/rowModel';
import { FieldDrawer } from '@/features/field/FieldDrawer';
import { RECORDS_CHANGED_EVENT } from '@/features/grid/ButtonCell';
import { LiveIndicator, PresenceAvatars } from '@/features/live/PresenceAvatars';
import { UndoButton } from '@/features/undo/UndoButton';
import { useUndo } from '@/features/undo/useUndo';
import { ExportMenu } from '@/features/export/ExportMenu';
import { ImportButton } from '@/features/import/ImportButton';
import { useReportCellEditing } from '@/features/live/presence';
import { useCommentMarks } from '@/features/grid/commentMarks';
import { useTableLive } from '@/features/live/useLive';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { isStaleViewError } from '@/features/view/useViewPatch';
import { Toolbar, type AdhocQuery } from './Toolbar';
import { ViewTabs } from './ViewTabs';
import { StatusBar } from './StatusBar';

function pendingData(pending: Map<string, { value: CellValue }>): RecordData {
  return Object.fromEntries([...pending].map(([id, change]) => [id, change.value]));
}

/** 一个网格视图的完整区域：视图条 + 工具栏 + 网格（分组 / 行高 / 汇总）+ 状态栏 + 字段抽屉 */
export function GridArea({ table, setTable, reloadTable, viewId }: {
  table: Table;
  setTable: Dispatch<SetStateAction<Table | null>>;
  reloadTable: () => Promise<void>;
  viewId: string;
}) {
  const { message, modal } = AntdApp.useApp();
  const drawer = useRecordDrawer();
  const tz = useMemo(() => browserTimeZone(), []);
  const fields = table.fields;
  const serverView = table.views.find((v) => v.id === viewId) ?? null;
  const [localView, setLocalView] = useState<GridView | null>(null);
  // V4：锁着的视图把配置改动留在页面状态（按 configVersion 记），不发请求；锁一变（版本也变）就回服务端配置
  const locked = serverView?.lock?.mode === 'locked';
  const [pageOverride, setPageOverride] = useState<{ version: number | undefined; view: GridView } | null>(null);
  const pageView = locked && pageOverride && pageOverride.version === serverView?.configVersion ? pageOverride.view : null;
  useEffect(() => {
    if (!pageView) return;
    drawer.setPageView(pageView);
    return () => drawer.setPageView(null);
  }, [drawer, pageView]);
  const current = pageView ?? (localView && serverView && localView.id === viewId && localView.updatedAt >= serverView.updatedAt ? localView : serverView);
  const view = current && current.type === 'grid' ? current : null;
  const config = view?.config;

  const [adhoc, setAdhoc] = useState<AdhocQuery>(() => ({ filter: config?.filter ?? null, sort: config?.sort ?? [] }));
  const adhocRef = useRef(adhoc);
  adhocRef.current = adhoc;

  /* ---------- 行分组：查询带 groupBy，响应多一个与 records 等长的 recordGroups ---------- */
  const groupField = useMemo(() => (config?.groupFieldId ? fields.find((f) => f.id === config.groupFieldId) ?? null : null), [config?.groupFieldId, fields]);
  const grouped = groupField !== null;
  const groupBy = useMemo(() => (groupField ? [{ fieldId: groupField.id, order: config?.groupOrder }] : []), [groupField, config?.groupOrder]);
  const groupKeyOf = useCallback(
    // 网格的分组不分日期粒度（视图配置只存字段），与服务端对裸字段 id 的默认一致：按天
    (record: RecordItem) => (groupField ? groupKeysOf(record, groupField, { fieldId: groupField.id, granularity: 'day' }, tz)[0] ?? null : null),
    [groupField, tz],
  );
  const records = useRecords(viewId, adhoc.filter, adhoc.sort, view !== null, { groupBy, groupKeyOf });
  const recordsRef = useRef(records);
  recordsRef.current = records;

  /* ---------- 计数与汇总：组标题取分组 stats，列底取不分组 stats ---------- */
  const aggregates = useMemo(() => aggregatesOf(config?.summaries ?? {}), [config?.summaries]);
  const summaries = useMemo(() => summaryEntries(aggregates, fields), [aggregates, fields]);
  const [statsVersion, setStatsVersion] = useState(0);
  const bumpStats = useCallback(() => setStatsVersion((v) => v + 1), []);
  const groupStats = useViewStats(viewId, { filter: adhoc.filter, groupBy, aggregates }, view !== null && grouped, statsVersion);
  const totalStats = useViewStats(viewId, { filter: adhoc.filter, groupBy: [], aggregates }, view !== null && summaries.length > 0, statsVersion);
  const rows = useMemo(() => buildRows(records.records, records.groups ?? undefined, groupStats.groups), [records.records, records.groups, groupStats.groups]);
  const footer = summaries.length ? { summaries, values: totalStats.groups[0]?.values ?? {}, loading: totalStats.loading } : null;

  const [savingView, setSavingView] = useState(false);
  const [conflict, setConflict] = useState<ConflictState | null>(null);
  const [overwriting, setOverwriting] = useState(false);
  const pendingRef = useRef(new Map<string, Map<string, { value: CellValue }>>());
  const [enqueue] = useState(createGridWriteQueue);
  const [pendingKeys, setPendingKeys] = useState<Set<string>>(() => new Set());

  const canEdit = useAuthStore(s => roleAtLeast(s.me?.workspace?.role,'editor'));
  const moveExplained = useRef(false);
  const userId = useAuthStore((s) => s.me?.user.id);
  // 「现在」跟着本地午夜 / 回到前台走：筛选含相对时间时，跨午夜后抽屉保存等内存判定用的是新的一天
  const todayMs = useTodayMs(tz);
  const ctx: EvalContext = useMemo(() => ({ fields, userId, timeZone: tz, nowMs: todayMs }), [fields, tz, userId, todayMs]);
  const ctxRef = useRef(ctx);
  ctxRef.current = ctx;

  useEffect(() => {
    setAdhoc({ filter: config?.filter ?? null, sort: config?.sort ?? [] });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [viewId]);

  /** 记录详情抽屉里保存 / 新建之后：同步列表与汇总（抽屉在 GridArea 外，只能订阅） */
  const applySaved = (saved: RecordItem) => {
    const rec = recordsRef.current;
    const q = adhocRef.current;
    const inList = rec.records.some((r) => r.id === saved.id);
    const visible = !q.filter || matchesFilter(saved, q.filter, ctxRef.current);
    // 分组时要整体重排；被筛选藏起来或原本不在列表里的，重取才能出现在正确位置
    if (grouped || !inList || !visible) void rec.reloadKeeping();
    else rec.replace(saved);
    bumpStats();
  };
  const applySavedRef = useRef(applySaved);
  applySavedRef.current = applySaved;
  useEffect(() => drawer.subscribe((record) => applySavedRef.current(record)), [drawer]);

  /** 网格里的按钮触发了自动化：运行大概率跑完后重取一遍（同步列表与汇总） */
  useEffect(() => {
    const handler = (ev: Event) => {
      if ((ev as CustomEvent<{ tableId?: string }>).detail?.tableId !== table.id) return;
      void recordsRef.current.reloadKeeping();
      bumpStats();
    };
    window.addEventListener(RECORDS_CHANGED_EVENT, handler);
    return () => window.removeEventListener(RECORDS_CHANGED_EVENT, handler);
  }, [table.id, bumpStats]);

  /** 别人改了这张表（实时）：软重取，保住滚动位置和已加载条数 */
  useReportCellEditing(table.id);
  // 单元格角上的评论角标（合同 API-M4 §5）：打开表时取一次，评论变了重取
  useCommentMarks(table.id);
  useTableLive(table.id, () => {
    void recordsRef.current.reloadKeeping().then(() => {
      // 还没提交完的乐观值要盖回去，不能闪回旧值
      for (const [rid, pending] of pendingRef.current) {
        const r = recordsRef.current.records.find((x) => x.id === rid);
        if (r) recordsRef.current.replace({ ...r, data: { ...r.data, ...pendingData(pending) } });
      }
    });
    bumpStats();
  });

  /* ---------- C1 撤销：Ctrl/Cmd+Z 撤栈顶的一次写入，撤完软重取 ---------- */
  const undo = useUndo(() => {
    void recordsRef.current.reloadKeeping();
    bumpStats();
  });

  if (!view) {
    return <div className="flex-1 flex items-center justify-center text-text-3 text-sm">视图不存在</div>;
  }

  /* ---------- 视图配置 ---------- */
  const patchView = async (input: UpdateViewInput): Promise<GridView | null> => {
    if (locked && serverView && serverView.type === 'grid') {
      const next = { ...view!, ...input, config: input.config ? { ...view!.config, ...input.config } : view!.config };
      setPageOverride({ version: serverView.configVersion, view: next });
      return next;
    }
    setSavingView(true);
    try {
      // 合同：视图类型建好后不能改，所以返回的一定还是网格视图
      const updated = (await updateView(view.id, { ...input, configVersion: view.configVersion })) as GridView;
      setLocalView(updated);
      setTable((t) => (t ? { ...t, views: t.views.map((v) => (v.id === updated.id ? updated : v)) } : t));
      return updated;
    } catch (err) {
      message.error(`视图保存失败：${errorMessage(err)}`);
      if (isStaleViewError(err)) setLocalView(null);
      return null;
    } finally {
      setSavingView(false);
    }
  };

  const saveDefaults = async () => {
    const v = await patchView({ config: { filter: adhoc.filter, sort: adhoc.sort } });
    if (v) message.success('已保存为视图默认');
  };

  const hideField = (fieldId: string) => void patchView({ config: toggleFieldVisible(fields, view.config, fieldId, false) });
  const resizeColumn = (fieldId: string, width: number) => void patchView({ config: { columnWidth: { ...view.config.columnWidth, [fieldId]: width } } });
  const reorderColumn = (fromId: string, toIndex: number) => {
    const visible = visibleColumns(fields, view.config).map((c) => c.field.id);
    void patchView({ config: { fieldOrder: fullFieldOrder(fields, reorderFieldOrder(visible, fromId, toIndex)) } });
  };

  const deleteFieldConfirm = (field: Field) => {
    modal.confirm({
      title: '删除字段',
      autoFocusButton: 'cancel',
      content: `确定将「${field.name}」移入回收站？该字段会从当前表中隐藏，可在保留期内从数据空间菜单恢复。`,
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      async onOk() {
        try {
          await deleteField(field.id);
          if (useUiStore.getState().selection?.fieldId === field.id) useUiStore.getState().select(null);
          await reloadTable();
          bumpStats();
          message.success('字段已删除');
        } catch (err) {
          message.error(`删除失败：${errorMessage(err)}`);
        }
      },
    });
  };

  /* ---------- 记录编辑（乐观更新 + 串行提交） ---------- */
  const refreshPending = () => setPendingKeys(new Set(
    [...pendingRef.current].flatMap(([rid, pending]) => [...pending.keys()].map((fid) => `${rid}:${fid}`)),
  ));

  const saveError = (err: unknown, record: RecordItem, field: Field, value: CellValue) => {
    if (ApiError.is(err) && err.code === 'WRITE_CONFLICT') {
      const d = err.conflictDetails();
      const current = d?.current as RecordItem | undefined;
      if (current) {
        setConflict({ record, field, value, current, currentVersion: d?.currentVersion ?? current.version });
        return;
      }
    }
    if (ApiError.is(err) && err.code === 'REQUIRED_NULL_VALUES') {
      const ids = ((err.details as { fieldIds?: string[] } | undefined)?.fieldIds ?? []);
      message.error(`必填字段不能为空：${ids.map((id) => fields.find((f) => f.id === id)?.name ?? id).join('、')}`);
      return;
    }
    message.error(`保存失败：${errorMessage(err)}`);
  };

  /** baseVersion：网格编辑器打开时的版本（见 Grid 的 editBase）；没有就用当前行的版本 */
  const commit = (record: RecordItem, fieldId: string, value: CellValue, baseVersion?: number) => {
    const field = fields.find((f) => f.id === fieldId);
    if (!field || cellEquals(record.data[fieldId] ?? null, value)) return;
    const pending = pendingRef.current.get(record.id) ?? new Map<string, { value: CellValue }>();
    const entry = { value };
    pending.set(fieldId, entry);
    pendingRef.current.set(record.id, pending);
    refreshPending();
    records.replace({ ...record, data: { ...record.data, ...pendingData(pending) } });

    const settle = () => {
      // 同一格也可能连续编辑多次，旧响应不能清掉新一笔的乐观值。
      if (pending.get(fieldId) === entry) pending.delete(fieldId);
      if (!pending.size && pendingRef.current.get(record.id) === pending) pendingRef.current.delete(record.id);
      refreshPending();
      return pendingData(pending);
    };
    const write = async () => {
      try {
        const updated = await enqueue(record.id, baseVersion ?? record.version,
          (expected) => updateRecord(record.id, { [fieldId]: value }, expected, tz));
        const rest = settle();
        if (grouped) {
          // 分组字段或别的字段变了，记录该去的组可能变了：整体重取（保住已加载的条数）
          void recordsRef.current.reloadKeeping();
          bumpStats();
          return;
        }
        recordsRef.current.replace({ ...updated, data: { ...updated.data, ...rest } });
        const filter = adhocRef.current.filter;
        if (filter && !matchesFilter(updated, filter, ctxRef.current)) {
          recordsRef.current.remove(updated.id);
          bumpStats();
          message.info('已保存，但该记录不再符合当前筛选条件，已从当前视图隐藏');
        }
      } catch (err) {
        const rest = settle();
        const now = recordsRef.current.records.find((r) => r.id === record.id);
        if (now) recordsRef.current.replace({ ...now, data: { ...now.data, [fieldId]: record.data[fieldId] ?? null, ...rest } });
        if (grouped) {
          void recordsRef.current.reloadKeeping();
          bumpStats();
        }
        saveError(err, record, field, value);
      }
    };
    void write();
  };

  const overwrite = async () => {
    if (!conflict) return;
    setOverwriting(true);
    try {
      const updated = await updateRecord(conflict.record.id, { [conflict.field.id]: conflict.value }, conflict.currentVersion, tz);
      pendingRef.current.delete(conflict.record.id);
      refreshPending();
      if (grouped) void records.reloadKeeping();
      else records.replace(updated);
      bumpStats();
      setConflict(null);
    } catch (err) {
      message.error(`覆盖失败：${errorMessage(err)}`);
      const c = ApiError.is(err) ? err.conflictDetails()?.current as RecordItem | undefined : undefined;
      if (c) setConflict({ ...conflict, current: c, currentVersion: c.version });
    } finally {
      setOverwriting(false);
    }
  };

  const applyBulk = async (input: BulkInput): Promise<boolean> => {
    try {
      const result = await bulkRecords(table.id, input, tz);
      await recordsRef.current.reloadKeeping();
      bumpStats();
      message.success(`已处理 ${result.inserted.length + result.updated.length + result.deleted.length} 条记录`);
      return true;
    } catch (err) {
      message.error(`批量操作失败：${errorMessage(err)}`);
      return false;
    }
  };

  const reloadConflict = () => {
    if (conflict) {
      pendingRef.current.delete(conflict.record.id);
      refreshPending();
      records.replace(conflict.current);
    }
    setConflict(null);
  };

  /* ---------- 新增 / 删除记录 ---------- */
  const gridFocusRef = useRef<{ focus: () => void } | null>(null);
  const afterCreate = (created: RecordItem) => {
    const q = adhocRef.current;
    if (q.filter && !matchesFilter(created, q.filter, ctxRef.current)) message.info('已新增，但被当前视图的筛选条件隐藏');
    bumpStats();
    const selectNew = () => {
      const primary = fields.find((f) => f.isPrimary) ?? fields[0];
      const focusField = (primary && !primary.readOnly && !isReadOnlyType(primary.type) && !isFileType(primary.type) ? primary : null)
        ?? fields.find((f) => !f.readOnly && !isReadOnlyType(f.type) && !isFileType(f.type))
        ?? primary;
      if (focusField) useUiStore.getState().select({ recordId: created.id, fieldId: focusField.id });
      // 焦点交回网格：新增后可以直接打字录入
      requestAnimationFrame(() => gridFocusRef.current?.focus());
    };
    if (grouped || q.sort.length > 0) {
      void records.reloadKeeping().then(() => {
        if (recordsRef.current.records.some((r) => r.id === created.id)) selectNew();
      });
    } else {
      records.append(created);
      selectNew();
    }
  };

  const addRecord = async (data: RecordData): Promise<boolean> => {
    try {
      const created = await createRecord(table.id, data, tz);
      afterCreate(created);
      return true;
    } catch (err) {
      message.error(`新增失败：${errorMessage(err)}`);
      return false;
    }
  };

  const deleteRecordConfirm = (record: RecordItem) => {
    modal.confirm({
      title: '删除记录',
      autoFocusButton: 'cancel',
      content: '确定将这条记录移入回收站？可在保留期内从数据空间菜单恢复。',
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      async onOk() {
        try {
          await deleteRecord(record.id, record.version);
          records.remove(record.id);
          bumpStats();
          if (useUiStore.getState().selection?.recordId === record.id) useUiStore.getState().select(null);
        } catch (err) {
          if (ApiError.is(err) && err.code === 'WRITE_CONFLICT') {
            message.warning('该记录已被他人修改，已为你重新载入');
            try {
              records.replace(await getRecord(record.id, tz));
            } catch { /* ignore */ }
          } else {
            message.error(`删除失败：${errorMessage(err)}`);
          }
        }
      },
    });
  };

  const columns = visibleColumns(fields, view.config);
  const secondary = secondaryFields(columns, view.config.rowHeight);
  const total = records.total;
  const hasFilter = adhoc.filter !== null;

  return (
    <>
      <ViewTabs table={table} view={view} setTable={setTable} />
      <Toolbar
        fields={fields}
        view={view}
        adhoc={adhoc}
        onAdhoc={setAdhoc}
        onFieldsChange={(patch) => void patchView({ config: patch })}
        onSaveDefaults={() => void saveDefaults()}
        locked={locked}
        savingView={savingView}
        onNewField={() => useUiStore.getState().openFieldDrawer('create')}
        right={
          <>
            <LiveIndicator />
            <UndoButton top={undo.top} onUndo={() => void undo.undoTop()} />
            <PresenceAvatars tableId={table.id} />
            {table.allowImport !== false && <ImportButton baseId={table.baseId} tableId={table.id} />}
              {table.allowExport !== false && <ExportMenu source={{ baseId: table.baseId, viewId: view.id, filter: adhoc.filter, sort: adhoc.sort }} />}
          </>
        }
        displaySettings={
          <GridDisplayControls
            fields={fields}
            columns={columns}
            config={view.config}
            onChange={(patch) => void patchView({ config: patch })}
          />
        }
      />
      <Grid
        columns={columns}
        fields={fields}
        tableId={table.id}
        rows={rows}
        groupField={groupField}
        rowHeight={view.config.rowHeight}
        secondary={secondary}
        footer={footer}
        loading={records.loading}
        loadingMore={records.loadingMore}
        hasMore={records.hasMore}
        error={records.error}
        pendingKeys={pendingKeys}
        timeZone={tz}
        onMoveRow={canEdit && !hasFilter && !adhoc.sort.length && !grouped && !table.restricted && !serverView?.config.filter && !serverView?.config.sort.length && serverView?.type === 'grid' && !serverView.config.groupFieldId ? async (row, target, after) => {
          if (!moveExplained.current) {
            message.info('移动会同步改变本表所有未排序视图的默认行序');
            moveExplained.current = true;
          }
          try {
            await http.post('/views/' + view.id + '/move-record', {recordId:row.id, targetId:target.id, after, expectedVersion:row.version, orderVersion:records.orderVersion ?? 0});
          } catch (error) { message.error(errorMessage(error)); }
          await records.reloadKeeping();
        } : undefined}
        onRetry={() => {
          void records.reload();
          bumpStats();
        }}
        onLoadMore={records.loadMore}
        onCommit={commit}
        onCreate={addRecord}
        onBulk={applyBulk}
        onDelete={deleteRecordConfirm}
        onOpenRecord={(record) => drawer.open(record.id)}
        onEditField={(id) => useUiStore.getState().openFieldDrawer('edit', id)}
        onHideField={hideField}
        onDeleteField={(id) => {
          const f = fields.find((x) => x.id === id);
          if (f) deleteFieldConfirm(f);
        }}
        onResizeColumn={resizeColumn}
        onReorderColumn={reorderColumn}
        focusRef={gridFocusRef}
      />
      <StatusBar
        left={
          <>
            <span>共 {total ?? '—'} 条记录{hasFilter && <span className="text-primary">（筛选后）</span>}</span>
            {groupField && <span>按「{groupField.name}」分组</span>}
            {/* 分组时一条记录可能在多个组里各占一行，行数 ≠ 记录数，所以不写「/ 总数」 */}
            <span>
              {records.groups
                ? `已加载 ${records.records.length} 行${records.hasMore ? '…' : ''}`
                : `已加载 ${records.records.length}${records.hasMore ? '…' : total !== null ? ` / ${total}` : ''}`}
            </span>
            {records.loading && <span>加载中…</span>}
            {records.error && <span className="text-danger">{records.error}</span>}
            {(groupStats.error || totalStats.error) && <span className="text-danger">{groupStats.error || totalStats.error}</span>}
          </>
        }
        right={<span className="hidden md:inline">双击或 Enter 编辑 · Tab 右移 · Esc 取消 · Delete 清空 · 双击行号展开记录</span>}
      />
      <FieldDrawer table={table} onSaved={async () => { await reloadTable(); }} />
      <ConflictModal state={conflict} timeZone={tz} onReload={reloadConflict} onOverwrite={() => void overwrite()} overwriting={overwriting} />
    </>
  );
}
