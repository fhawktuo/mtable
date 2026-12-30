import { useEffect, useMemo, useReducer, useRef, useState } from 'react';
import {
  DndContext, KeyboardSensor, PointerSensor, pointerWithin, rectIntersection, useDraggable, useDroppable, useSensor, useSensors,
  type CollisionDetection, type DragEndEvent, type KeyboardCoordinateGetter,
} from '@dnd-kit/core';
import { CSS } from '@dnd-kit/utilities';
import {
  AppstoreOutlined, CalculatorOutlined, CalendarOutlined, CheckSquareFilled, ClockCircleOutlined, DownOutlined,
  EyeInvisibleOutlined, GroupOutlined, PlusOutlined, ProfileOutlined,
} from '@ant-design/icons';
import { App, Select } from 'antd';
import type { CellValue, Field, KanbanStack, KanbanView, RecordItem, Table } from '@/api';
import type { SummaryFn } from '@/api/types-m2-views';
import { ApiError, errorMessage } from '@/api/client';
import { updateRecord } from '@/api/records';
import { getKanban } from '@/api/views';
import { LoadError, Loading } from '@/components/LoadState';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { SUMMARY_FN_LABELS, formatStatValue, summaryFnHint } from '@/features/view/statFormat';
import { useViewPatch, type SetTable } from '@/features/view/useViewPatch';
import { keyId } from '@/features/view/viewQuery';
import { ToolbarChecks, ToolbarPopup, ToolbarSelect, ToolbarSwitch, ViewToolbar } from '@/features/view/ViewToolbar';
import { applyStackMove, defaultStackFn, movedValue, presetForStack } from './kanbanModel';
import { cellValueOf, fieldValueType } from '@/shared/fieldMeta';
import { browserTimeZone, displayText, formatDateTime } from '@/shared/format';
import { LookupText, useLookupTables } from '@/shared/lookup';
import { NumberCell } from '@/features/grid/CellDisplay';
import { summaryFnsForField } from '@/shared/groupStats';
import { cn } from '@/shared/cn';
import { useElementWidth } from '@/shared/useElementWidth';
import { ExportMenu } from '@/features/export/ExportMenu';
import { ImportButton } from '@/features/import/ImportButton';
import { AttachmentChips } from '@/features/attachment/AttachmentChips';
import { LinkChips } from '@/features/link/LinkChips';
import { asFileRefs } from '@/features/attachment/attachmentModel';
import { chipVars, onSolidTextVar, solidVar } from '@/theme/palette';

/** 每列首页条数（合同上限 500） */
const PAGE = 100;
const MAX_PAGE = 500;

// 只支持换列。键盘没有指针坐标，左右键逐列移动，跳过折叠的列。
const stackCollision: CollisionDetection = (args) => args.pointerCoordinates ? pointerWithin(args) : rectIntersection(args);
const stackCoordinates: KeyboardCoordinateGetter = (event, { context }) => {
  const direction = event.code === 'ArrowRight' ? 1 : event.code === 'ArrowLeft' ? -1 : 0;
  if (!direction || !context.collisionRect) return;
  event.preventDefault();
  const columns = [...context.droppableRects].sort((a, b) => a[1].left - b[1].left);
  const index = columns.findIndex(([id]) => id === context.over?.id);
  const target = index >= 0 ? columns[index + direction]?.[1] : undefined;
  if (target) return { x: target.left + (target.width - context.collisionRect.width) / 2, y: target.top };
};

type BoardProps = { table: Table; view: KanbanView; setTable: SetTable; reloadTable: () => void; /** 别人改了这张表时 +1（实时） */ liveSeq?: number };

export function KanbanBoard({ table, view, setTable, reloadTable, liveSeq = 0 }: BoardProps) {
  const { ref: boardRef, width } = useElementWidth<HTMLDivElement>();
  const compact = width < 650;
  const { message } = App.useApp();
  const drawer = useRecordDrawer();
  const timeZone = browserTimeZone();
  const schema = useLookupTables();
  const { view: current, patchView } = useViewPatch(view, setTable);
  // 分组和列底汇总按服务端保存的视图取数，不能只改页面上的字段或拖动目标。
  const locked = view.lock?.mode === 'locked';
  const config = current.config;
  // 未设置卡片字段的看板可能省略此键，默认只显示主字段。
  const cardFieldIds = config.cardFieldIds ?? [];
  const groupField = table.fields.find((f) => f.id === config.groupFieldId) ?? null;
  const stackField = table.fields.find((f) => f.id === config.stackFieldId) ?? null;
  const primary = table.fields.find((f) => f.isPrimary) ?? table.fields[0];
  const cardFields = cardFieldIds
    .map((id) => table.fields.find((f) => f.id === id))
    .filter((f): f is Field => !!f);

  const [stacks, setStacks] = useState<KanbanStack[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState<string | null>(null);
  const [expandedEmpty, setExpandedEmpty] = useState<Set<string>>(new Set());
  const limitRef = useRef(PAGE);
  const [reloadSeq, bump] = useReducer((n: number) => n + 1, 0);
  // PATCH 与实时回读的对象属性顺序可能不同。只按键名规范化对象，保留多列排序等数组的顺序。
  const queryKey = useMemo(() => JSON.stringify([config.filter, config.sort], (_, value) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return value;
    return Object.fromEntries(Object.keys(value).sort().map((key) => [key, value[key]]));
  }), [config.filter, config.sort]);
  const request = useRef<AbortController | null>(null);

  useEffect(() => {
    setExpandedEmpty(new Set());
  }, [current.id, config.groupFieldId, config.hideEmptyStacks]);

  useEffect(() => {
    const ctrl = new AbortController();
    request.current = ctrl;
    setLoadingMore(null);
    setError(null);
    getKanban(current.id, { limit: limitRef.current, timeZone }, ctrl.signal)
      .then((res) => { if (!ctrl.signal.aborted) setStacks(res.stacks); })
      .catch((err: unknown) => {
        if (!ctrl.signal.aborted) setError(errorMessage(err));
      });
    return () => ctrl.abort();
  }, [current.id, config.groupFieldId, config.stackFieldId, config.stackFn, queryKey, reloadSeq, liveSeq, timeZone]);

  // 抽屉里保存 / 新建了记录：记录可能换了列，列底汇总也变了 → 重取
  useEffect(() => drawer.subscribe(() => bump()), [drawer, reloadTable]);

  const loadMore = async (stack: KanbanStack) => {
    const signal = request.current?.signal;
    if (!stack.nextCursor || !signal || signal.aborted) return;
    const id = keyId(stack.key);
    setLoadingMore(id);
    try {
      const res = await getKanban(current.id, {
        page: { key: stack.key, cursor: stack.nextCursor }, limit: PAGE, timeZone,
      }, signal);
      if (signal.aborted) return;
      const page = res.stacks.find((s) => s.key === stack.key);
      if (!page || page.count !== stack.count) { bump(); return; }
      limitRef.current = Math.min(MAX_PAGE, Math.max(limitRef.current, stack.records.length + page.records.length));
      setStacks((prev) => prev?.map((s) => s.key === stack.key && s.nextCursor === stack.nextCursor
        ? { ...page, records: [...s.records, ...page.records] } : s) ?? null);
    } catch (err) {
      if (signal.aborted) return;
      if (ApiError.is(err) && err.code === 'CURSOR_STALE') bump();
      else message.error(`加载更多失败：${errorMessage(err)}`);
    } finally {
      if (!signal.aborted) setLoadingMore((loading) => loading === id ? null : loading);
    }
  };

  const move = async (record: RecordItem, from: KanbanStack, to: KanbanStack) => {
    if (!groupField) return;
    const next = movedValue(groupField, record.data[groupField.id] ?? null, from, to);
    if (next === undefined) return;
    setStacks((prev) => prev && applyStackMove(prev, groupField, record, next, timeZone));
    try {
      await updateRecord(record.id, { [groupField.id]: next }, record.version, timeZone);
      bump();
    } catch (err) {
      message.error(ApiError.is(err) && err.code === 'WRITE_CONFLICT' ? '别人已改了这条记录，已重新载入' : `移动失败：${errorMessage(err)}`);
      bump();
    }
  };

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 6 } }),
    useSensor(KeyboardSensor, { coordinateGetter: stackCoordinates }),
  );
  const onDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || !stacks) return;
    const from = stacks.find((s) => s.key === active.data.current?.stackKey);
    const to = stacks.find((s) => s.key === over.data.current?.stackKey);
    if (!from || !to || from === to) return;
    const record = from.records.find((r) => r.id === active.data.current?.recordId);
    if (record) void move(record, from, to);
  };

  const groupable = table.fields.filter((f) => f.type === 'singleSelect' || f.type === 'multiSelect' || f.type === 'checkbox');
  const summaryFields = table.fields.filter((f) =>
    f.type !== 'singleLineText' && f.type !== 'longText' && !f.isPrimary && summaryFnsForField(f).length > 0,
  );
  const emptyHidden = (stacks ?? []).filter((s) => s.count === 0 && config.hideEmptyStacks && !expandedEmpty.has(keyId(s.key))).length;

  return (
    <div className="flex-1 min-h-0 flex flex-col">
      <ViewToolbar
        right={
          <>
          {table.allowImport !== false && <ImportButton baseId={table.baseId} tableId={table.id} />}
          {table.allowExport !== false && <ExportMenu source={{ baseId: table.baseId, viewId: current.id }} />}
          <button
            type="button"
            className="h-7 px-2 rounded-md flex items-center gap-1.5 text-sm text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
            onClick={() => drawer.openNew()}
            data-kanban-new
          >
            <PlusOutlined className="text-text-3" />
            新建记录
          </button>
          </>
        }
      >
        <ToolbarSelect
          icon={<GroupOutlined />}
          label="分组"
          text={groupField?.name ?? '未设置'}
          active={!groupField}
          options={groupable.map((f) => ({
            value: f.id as string | null, label: f.name, selected: f.id === config.groupFieldId,
            disabled: locked, title: locked ? '视图已锁定，解锁后可调整分组' : undefined,
          }))}
          onPick={(id) => void patchView({ config: { groupFieldId: id } })}
          emptyText="没有单选 / 多选 / 复选框字段，无法分列"
        />
        <ToolbarPopup
          icon={<CalculatorOutlined />}
          label={<>列底汇总：<span className="text-text">{stackField && config.stackFn ? `${stackField.name} · ${SUMMARY_FN_LABELS[config.stackFn]}` : '无'}</span></>}
          width={300}
          panel={
          <div className="px-3 py-2 flex flex-col gap-2 text-sm">
            {locked && <span className="text-xs text-text-3">视图已锁定，解锁后可调整分组和汇总</span>}
            <Select
              size="small"
              disabled={locked}
              allowClear
              showSearch
              optionFilterProp="label"
              placeholder="选择字段"
              className="w-full"
              value={config.stackFieldId ?? undefined}
              options={summaryFields.map((f) => ({ value: f.id, label: f.name }))}
              onChange={(id: string | undefined) => {
                const f = id ? table.fields.find((x) => x.id === id) : undefined;
                void patchView({ config: { stackFieldId: id ?? null, stackFn: f ? defaultStackFn(f) : null } });
              }}
            />
            <Select
              size="small"
              disabled={locked || !stackField}
              placeholder="函数"
              className="w-full"
              value={config.stackFn ?? undefined}
              options={stackField ? summaryFnsForField(stackField).map((fn) => ({ value: fn, label: SUMMARY_FN_LABELS[fn] })) : []}
              onChange={(fn: SummaryFn) => void patchView({ config: { stackFn: fn } })}
            />
            {summaryFnHint(config.stackFn) && <div className="text-xs text-text-4" data-stack-fn-hint>{summaryFnHint(config.stackFn)}</div>}
            <div className="text-xs text-text-4">字段和函数都设置后，列头才显示汇总</div>
          </div>
          }
        >
        </ToolbarPopup>
        <ToolbarChecks
          icon={<ProfileOutlined />}
          label="卡片字段"
          options={table.fields.filter((f) => f.id !== primary?.id).map((f) => ({ value: f.id, label: f.name, hint: f.type === 'longText' ? '只显示一行' : undefined }))}
          selected={cardFieldIds}
          max={10}
          onChange={(ids) => void patchView({ config: { cardFieldIds: ids } })}
        />
        <ToolbarSwitch
          icon={<EyeInvisibleOutlined />}
          label="隐藏空分组"
          checked={config.hideEmptyStacks}
          onChange={(v) => void patchView({ config: { hideEmptyStacks: v } })}
        />
        {emptyHidden > 0 && <span className="text-xs text-text-4">已折叠 {emptyHidden} 个空分组</span>}
      </ViewToolbar>
      <div ref={boardRef} className={cn('flex-1 min-h-0 overflow-auto bg-bg', compact && 'snap-x snap-proximity [&_[data-stack]]:snap-start')} data-kanban>
        {error ? (
          <LoadError message={error} onRetry={() => bump()} />
        ) : !stacks ? (
          <Loading />
        ) : !groupField ? (
          locked ? <div className="p-6 text-text-3">尚未设置分组，请先解锁看板。</div> :
            <NoGroupField onPick={(id) => void patchView({ config: { groupFieldId: id } })} fields={groupable} />
        ) : (
          <DndContext sensors={sensors} collisionDetection={stackCollision} onDragEnd={onDragEnd}>
            <div className="flex items-start gap-3 p-3 h-min min-w-max" data-stack-list style={{ '--stack-count': Math.max(stacks.length, 1) } as React.CSSProperties}>
              {stacks.map((stack) => {
                const collapsed = stack.count === 0 && config.hideEmptyStacks && !expandedEmpty.has(keyId(stack.key));
                return (
                  <Stack
                    key={keyId(stack.key)}
                    stack={stack}
                    collapsed={collapsed}
                    onExpand={() => setExpandedEmpty((prev) => new Set(prev).add(keyId(stack.key)))}
                    cardFields={cardFields}
                    primary={primary}
                    stackSummaryText={
                      stackField && config.stackFn
                        ? formatStatValue(stack.values?.['0'], config.stackFn, stackField, timeZone, schema)
                        : ''
                    }
                    loadingMore={loadingMore === keyId(stack.key)}
                    onLoadMore={() => void loadMore(stack)}
                    onOpen={drawer.open}
                    onNew={() => drawer.openNew(presetForStack(groupField, stack))}
                  />
                );
              })}
            </div>
          </DndContext>
        )}
      </div>
      <div className="h-8 shrink-0 flex items-center gap-3 px-4 text-xs text-text-3 border-t border-border bg-panel overflow-x-auto whitespace-nowrap" data-kanban-status>
        <span>按「{groupField?.name ?? '—'}」分 {stacks?.length ?? 0} 组</span>
        <span>拖拽卡片换列</span>
        {compact && <span>左右滑动查看分组</span>}
        {stackField && config.stackFn ? <span>列底汇总 = {stackField.name} · {SUMMARY_FN_LABELS[config.stackFn]}</span> : null}
      </div>
    </div>
  );
}

function NoGroupField({ fields, onPick }: { fields: Field[]; onPick: (id: string) => void }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 text-sm text-text-3">
      <AppstoreOutlined className="text-2xl text-text-4" />
      <div>这个看板还没有分组字段</div>
      <div className="flex gap-2">
        {fields.map((f) => (
          <button key={f.id} type="button" className="h-7 px-2.5 rounded-md border border-border text-text-2 hover:border-primary hover:text-primary cursor-pointer" onClick={() => onPick(f.id)}>
            按「{f.name}」分列
          </button>
        ))}
      </div>
      {fields.length === 0 && <div>表里没有单选 / 多选 / 复选框字段</div>}
    </div>
  );
}

interface StackProps {
  stack: KanbanStack;
  collapsed: boolean;
  onExpand: () => void;
  cardFields: Field[];
  primary: Field | undefined;
  stackSummaryText: string;
  loadingMore: boolean;
  onLoadMore: () => void;
  onOpen: (recordId: string) => void;
  onNew: () => void;
}

function Stack({ stack, collapsed, onExpand, cardFields, primary, stackSummaryText, loadingMore, onLoadMore, onOpen, onNew }: StackProps) {
  const { setNodeRef, isOver } = useDroppable({ id: keyId(stack.key), data: { stackKey: stack.key }, disabled: collapsed });
  if (collapsed) {
    return (
      <button
        type="button"
        onClick={onExpand}
        title="展开这个空分组"
        className="w-9 h-40 shrink-0 rounded-xl bg-panel hover:bg-panel-2 flex flex-col items-center py-2 gap-2 cursor-pointer border border-dashed border-border"
        data-stack={keyId(stack.key)}
        data-collapsed
      >
        {stack.color ? <span className="size-2 rounded-full" style={{ background: solidVar(stack.color) }} /> : null}
        <span className="text-xs text-text-3 mt-ellipsis [writing-mode:vertical-rl]">{String(stack.label ?? '未分组')}</span>
        <span className="m-auto text-xs text-text-4"><DownOutlined /></span>
      </button>
    );
  }
  return (
    <section className="w-72 shrink-0 rounded-xl bg-panel flex flex-col" data-stack={keyId(stack.key)}>
      <header className="h-10 px-3 flex items-center gap-2 text-sm">
        {stack.color ? <span className="size-2 rounded-full shrink-0" style={{ background: solidVar(stack.color) }} /> : <span className="size-2 rounded-full shrink-0 border border-border" />}
        <span className="font-medium mt-ellipsis">{stack.label === null ? '未分组' : String(stack.label)}</span>
        <span className="text-xs text-text-3 shrink-0">{stack.count}</span>
        {stackSummaryText ? <span className="ml-auto text-xs text-text-2 shrink-0" data-stack-summary>{stackSummaryText}</span> : null}
      </header>
      <div
        ref={setNodeRef}
        data-drop-target={isOver || undefined}
        className={cn('flex-1 min-h-24 px-2 pb-1 flex flex-col gap-2 rounded-xl transition-colors', isOver && 'bg-primary-weak/60')}
      >
        {stack.records.map((record) => (
          <Card key={record.id} record={record} stackKey={stack.key} fields={cardFields} primary={primary} onOpen={onOpen} />
        ))}
        {stack.records.length === 0 && (
          <div className="text-xs text-text-4 text-center py-6 border border-dashed border-border rounded-lg">{isOver ? '松手放到这里' : '拖卡片到这里'}</div>
        )}
      </div>
      {stack.nextCursor ? (
        <button
          type="button"
          disabled={loadingMore}
          onClick={onLoadMore}
          className="mx-2 mt-1 h-7 rounded-md text-xs text-text-2 hover:bg-panel-3 cursor-pointer disabled:opacity-60"
        >
          {loadingMore ? '加载中…' : `加载更多（还有 ${Math.max(0, stack.count - stack.records.length)} 条）`}
        </button>
      ) : null}
      <footer className="p-2">
        <button
          type="button"
          onClick={onNew}
          className="w-full h-8 rounded-md text-sm text-text-2 hover:bg-panel-3 hover:text-text flex items-center justify-center gap-1 cursor-pointer"
        >
          <PlusOutlined className="text-text-3" />
          新建
        </button>
      </footer>
    </section>
  );
}

function Card({ record, stackKey, fields, primary, onOpen }: { record: RecordItem; stackKey: string | null; fields: Field[]; primary: Field | undefined; onOpen: (recordId: string) => void }) {
  const { attributes, listeners, setNodeRef, transform, isDragging } = useDraggable({
    id: `card:${keyId(stackKey)}:${record.id}`, data: { stackKey, recordId: record.id },
  });
  return (
    <div
      ref={setNodeRef}
      style={{ transform: CSS.Translate.toString(transform) }}
      {...attributes}
      {...listeners}
      onClick={() => onOpen(record.id)}
      className={cn('bg-panel-2 rounded-lg border border-border p-3 cursor-grab active:cursor-grabbing select-none', isDragging && 'opacity-40 shadow-pop')}
      data-card={record.id}
      data-dragging={isDragging || undefined}
    >
      <CardBody record={record} fields={fields} primary={primary} />
    </div>
  );
}

/** 卡片内容：主字段 + 一行字段胶囊（单选带色、日期只显示月日） */
export function CardBody({ record, fields, primary, hideTitle }: { hideTitle?: boolean; record: RecordItem; fields: Field[]; primary?: Field }) {
  const timeZone = browserTimeZone();
  const schema = useLookupTables();
  return (
    <>
      {!hideTitle && <div className="text-sm font-medium text-text break-words">{primary ? displayText(primary, record.data[primary.id] ?? null, timeZone, schema) || '（空）' : '（空）'}</div>}
      {fields.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-x-2 gap-y-1">
          {fields.map((f) => (
            <CardChip key={f.id} field={f} value={cellValueOf(record, f)} timeZone={timeZone} />
          ))}
        </div>
      )}
    </>
  );
}

function CardChip({ field, value, timeZone }: { field: Field; value: CellValue; timeZone: string }) {
  if (value === null || value === '' || (Array.isArray(value) && value.length === 0)) {
    return <span className="text-xs text-text-4">{field.name} —</span>;
  }
  const nameOf = (id: string) => field.options?.choices?.find((c) => c.id === id);
  const pill = (c: { name: string; color: string | null } | undefined) => (
    <span key={c?.name} style={chipVars(c?.color)} className="h-5 px-1.5 rounded-full text-xs flex items-center gap-1">
      <span className="size-3.5 rounded-full flex items-center justify-center text-[10px] shrink-0" style={{ background: solidVar(c?.color), color: onSolidTextVar(c?.color) }}>{c?.name.slice(0, 1)}</span>
      <span className="mt-ellipsis">{c?.name}</span>
    </span>
  );
  switch (field.type) {
    case 'link':
      return <LinkChips field={field} value={value} />;
    case 'singleSelect':
      return pill(typeof value === 'string' ? nameOf(value) : undefined);
    case 'multiSelect':
      return <>{(Array.isArray(value) ? value : []).filter((id): id is string => typeof id === 'string').map((id) => pill(nameOf(id)))}</>;
    case 'checkbox':
      return <span className="text-xs text-text-2 flex items-center gap-1"><CheckSquareFilled className="text-primary" />{field.name}</span>;
    case 'date':
      return <span className="text-xs text-text-2 flex items-center gap-1"><CalendarOutlined className="text-text-4" />{String(value).slice(5)}</span>;
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt':
      return <span className="text-xs text-text-2 flex items-center gap-1"><ClockCircleOutlined className="text-text-4" />{formatDateTime(value, timeZone).slice(5)}</span>;
    case 'attachment':
      return <AttachmentChips items={asFileRefs(value)} size="sm" max={3} />;
    case 'number':
      // 数值与网格同一口径（合同 F1）：进度条 / 星星在卡片里照画，带无障碍名称
      return <NumberCell field={field} value={value} className="text-xs text-text-2" />;
    case 'autoNumber':
      return <span className="text-xs text-text-2 tabular-nums">{String(value)}</span>;
    case 'formula':
      if (fieldValueType(field) !== 'number') return <span className="text-xs text-text-2 max-w-56 mt-ellipsis">{String(value)}</span>;
      return <NumberCell field={field} value={value} className="text-xs text-text-2" />;
    case 'rollup':
    case 'conditionalRollup':
      if (Array.isArray(value)) return <span className="text-xs text-text-2 max-w-56"><LookupText field={field} value={value} timeZone={timeZone} /></span>;
      if (typeof value !== 'number') return <span className="text-xs text-text-2 max-w-56 mt-ellipsis">{String(value)}</span>;
      return <NumberCell field={field} value={value} className="text-xs text-text-2" />;
    default:
      return <span className="text-xs text-text-2 max-w-56 mt-ellipsis">{String(value)}</span>;
  }
}
