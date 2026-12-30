import { useEffect, useMemo, useReducer, useRef, useState, type CSSProperties } from 'react';
import { App } from 'antd';
import { ApartmentOutlined, CalendarOutlined, FieldTimeOutlined, FlagOutlined } from '@ant-design/icons';
import type { GanttView, RecordItem, Table, ViewEvent } from '@/api';
import type { DependenciesResponse } from '@/api/types-m2-views';
import { errorMessage } from '@/api/client';
import { getDependencies } from '@/api/views';
import { LoadError, Loading } from '@/components/LoadState';
import { todayIn, weekdayOf } from '@/features/calendar/calendarModel';
import { EventTitle, hasDynamicTitle } from '@/features/calendar/EventTitle';
import { EventTitleSettings } from '@/features/calendar/EventSettings';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { useRecords } from '@/features/grid/useRecords';
import { andFilter } from '@/features/view/viewQuery';
import { type SetTable, useViewPatch } from '@/features/view/useViewPatch';
import { ToolbarSelect, ToolbarSwitch, ViewToolbar } from '@/features/view/ViewToolbar';
import { cn } from '@/shared/cn';
import { ExportMenu } from '@/features/export/ExportMenu';
import { ImportButton } from '@/features/import/ImportButton';
import { eventDays, eventOfRecord } from '@/shared/events';
import { describeConflict, usableAsPredecessor } from '@/shared/dependencies';
import { isDateType } from '@/shared/fieldMeta';
import { validateFilter } from '@/shared/filterEval';
import { browserTimeZone } from '@/shared/format';
import { useElementWidth } from '@/shared/useElementWidth';
import { barSpan, dependencyLines, ganttRange, linePath, monthSpans, visibleDays, arrowPoints, type LineGeometry } from './ganttModel';
import { DependencyEditor } from './DependencyEditor';

type BoardProps = { table: Table; view: GanttView; setTable: SetTable; reloadTable: () => void; /** 别人改了这张表时 +1（实时） */ liveSeq?: number };

/** 一天一列的宽度 / 左侧标题列宽 / 行高 */
export const COL_W = 32;
export const LABEL_W = 220;
export const ROW_H = 36;
/** 依赖接口最多覆盖 5000 条，条形按每页 1000 自动取到同一范围，之后由用户继续加载。 */
const DEPENDENCY_LIMIT = 5000;

const gridColumns = (dayCount: number, labelWidth: number) => `${labelWidth}px repeat(${dayCount}, ${COL_W}px)`;
const edgeKey = (from: string, to: string) => `${from}>${to}`;

export function GanttBoard({ table, view, setTable, reloadTable, liveSeq = 0 }: BoardProps) {
  const { ref: layoutRef, width: layoutWidth } = useElementWidth<HTMLDivElement>();
  const [fullLabels, setFullLabels] = useState(false);
  const compact = layoutWidth < 650;
  const labelWidth = compact && !fullLabels ? 100 : LABEL_W;
  const { message } = App.useApp();
  const drawer = useRecordDrawer();
  const timeZone = browserTimeZone();
  const { view: current, patchView } = useViewPatch(view, setTable);
  const config = current.config;

  const dateFields = table.fields.filter((f) => isDateType(f.type));
  const startField = table.fields.find((f) => f.id === config.startFieldId) ?? null;
  const endField = table.fields.find((f) => f.id === config.endFieldId) ?? null;
  const titleField = table.fields.find((f) => f.id === config.displayFieldId) ?? null;
  const primary = table.fields.find((f) => f.isPrimary) ?? null;
  const today = todayIn(timeZone);
  // V2：前置字段只能是本表、多条、单向 link；配了但已不合规的当作没配（服务端 normalize 也会摘掉）
  const predecessorFields = table.fields.filter((f) => usableAsPredecessor(f, table.id));
  const predField = predecessorFields.find((f) => f.id === config.predecessorFieldId) ?? null;
  const predFieldId = predField?.id ?? null;

  const [deps, setDeps] = useState<DependenciesResponse | null>(null);
  const [depSeq, bumpDeps] = useReducer((n: number) => n + 1, 0);
  const [editing, setEditing] = useState<string | null>(null);
  const startFieldId = startField?.id ?? null;
  const endFieldId = endField?.id ?? null;
  const titleFieldId = titleField?.id ?? null;
  const titleConfigKey = JSON.stringify([config.titleFieldIds, config.titleSeparator]);

  const filter = useMemo(() => {
    if (!startFieldId) return config.filter;
    const combined = andFilter(config.filter, { fieldId: startFieldId, op: 'is_not_empty' });
    // 已经用满 50 条或 5 层时沿用保存的条件，翻页后再由 eventOfRecord 判断是否有日期。
    return validateFilter(combined, table.fields) ? config.filter : combined;
  }, [config.filter, startFieldId, table.fields]);
  const data = useRecords(current.id, filter, config.sort, !!startFieldId, { pageSize: 1000, timeZone });
  const { reloadKeeping, loadMore, error, hasMore, loadingMore } = data;
  const autoPage = !!startFieldId && hasMore && !error && data.records.length < DEPENDENCY_LIMIT;
  useEffect(() => {
    if (autoPage && !loadingMore) loadMore();
  }, [autoPage, loadingMore, loadMore]);
  const records = autoPage || (data.total === null && !error) ? null : data.records;
  useEffect(() => {
    if (liveSeq > 0 && startFieldId) void reloadKeeping();
  }, [liveSeq, startFieldId, reloadKeeping]);

  // V2：连线与冲突来自整表依赖端点（与条形同一集合、同一筛选），不走 92 天窗口的 events
  useEffect(() => {
    setDeps(null);
    if (!predFieldId || !startFieldId) return;
    const ctrl = new AbortController();
    getDependencies(current.id, { limit: DEPENDENCY_LIMIT, filter, timeZone }, ctrl.signal)
      .then((result) => { if (!ctrl.signal.aborted) setDeps(result); })
      .catch((err: unknown) => {
        if (!ctrl.signal.aborted) message.error(`依赖关系加载失败：${errorMessage(err)}`);
      });
    return () => ctrl.abort();
    // message 来自 antd App，引用稳定
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current.id, predFieldId, startFieldId, endFieldId, filter, liveSeq, depSeq, timeZone]);

  // 抽屉里改了日期 / 新建 / 删除 → 条的位置会变，整段重取
  useEffect(() => drawer.subscribe(() => {
    if (startFieldId) void reloadKeeping();
    bumpDeps();
  }), [drawer, reloadTable, startFieldId, reloadKeeping]);

  const rows = useMemo(() => {
    const out: { record: RecordItem; event: ViewEvent }[] = [];
    if (!startField) return out;
    const titleFields = (config.titleFieldIds ?? []).flatMap((id) => {
      const field = table.fields.find((f) => f.id === id);
      return field ? [field] : [];
    });
    for (const record of records ?? []) {
      const event = eventOfRecord(record, { startField, endField, displayField: titleField, primaryField: primary, titleFields, titleSeparator: config.titleSeparator ?? undefined }, timeZone);
      if (event) out.push({ record, event });
    }
    return out;
    // startField / endField / titleField / primary 由各自的 id 决定，用 id 做依赖即可
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [records, startFieldId, endFieldId, titleFieldId, titleConfigKey, table.id, table.fields, timeZone]);

  const range = useMemo(() => ganttRange(rows.map((r) => r.event), timeZone, today), [rows, timeZone, today]);
  const days = useMemo(() => visibleDays(range.from, range.to, config.includeWeekends), [range, config.includeWeekends]);
  const spans = useMemo(() => monthSpans(days), [days]);
  const todayIdx = days.indexOf(today);

  // 初始滚动到「今天」附近
  const scrollRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || todayIdx < 0 || records === null) return;
    el.scrollLeft = Math.max(0, labelWidth + todayIdx * COL_W - el.clientWidth / 2);
    // 只在换了视图或数据首次到达时定位，翻页 / 改配置不重置用户的滚动位置
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [records === null, current.id, labelWidth]);

  // 背景网格线 + 周末底纹（周末按周对齐：用首日的周几做背景偏移）
  const barAreaStyle = useMemo<CSSProperties>(() => {
    const images = [`repeating-linear-gradient(to right, var(--mt-line) 0 1px, transparent 1px ${COL_W}px)`];
    if (config.includeWeekends && days[0]) {
      images.unshift(`repeating-linear-gradient(to right, transparent 0 ${COL_W * 5}px, var(--mt-panel-3) ${COL_W * 5}px ${COL_W * 7}px)`);
    }
    return {
      backgroundImage: images.join(', '),
      backgroundPositionX: `0px, ${-weekdayOf(days[0] ?? today) * COL_W}px`,
    };
  }, [config.includeWeekends, days, today]);

  // 月份分隔线所在列（去掉第一个，它在最左边）
  const monthEdges = useMemo(() => {
    const edges: number[] = [];
    let col = 0;
    for (const span of spans) {
      if (col > 0) edges.push(col);
      col += span.count;
    }
    return edges;
  }, [spans]);

  // V2：每行的条形几何（内容坐标：x 从条区左边缘起算要加上标题列宽，y 是行中心）
  const geometry = useMemo<LineGeometry>(() => {
    const bars = new Map<string, { y: number; start: number; end: number } | null>();
    rows.forEach((row, i) => {
      const { startDay, endDay } = eventDays(row.event, timeZone);
      const span = barSpan(days, startDay, endDay);
      bars.set(row.record.id, span ? { y: i * ROW_H + ROW_H / 2, start: span.start, end: span.end } : null);
    });
    return {
      leftEdge: labelWidth,
      rowY: (id) => bars.get(id)?.y ?? null,
      barStart: (id) => {
        const b = bars.get(id);
        return b ? labelWidth + b.start * COL_W + 2 : null;
      },
      barEnd: (id) => {
        const b = bars.get(id);
        return b ? labelWidth + (b.end + 1) * COL_W - 2 : null;
      },
    };
  }, [rows, days, labelWidth, timeZone]);
  const lines = useMemo(() => dependencyLines(deps?.dependencies ?? [], geometry), [deps, geometry]);
  const conflicts = useMemo(() => new Map((deps?.conflicts ?? []).map((c) => [edgeKey(c.fromRecordId, c.toRecordId), c])), [deps]);
  const conflictByRecord = useMemo(() => {
    const result = new Map<string, DependenciesResponse['conflicts'][number]>();
    for (const c of conflicts.values()) if (!result.has(c.toRecordId)) result.set(c.toRecordId, c);
    return result;
  }, [conflicts]);

  const columns = gridColumns(days.length, labelWidth);
  const titleOf = (row: { event: ViewEvent }) => row.event.title || '（无标题）';
  const totalWidth = labelWidth + days.length * COL_W;
  const rowsHeight = rows.length * ROW_H;
  const editingLine = lines.find((l) => l.key === editing) ?? null;
  const titleById = (id: string) => rows.find((r) => r.record.id === id)?.event.title ?? '';

  return (
    <div ref={layoutRef} className="flex-1 min-h-0 flex flex-col" data-gantt>
      <ViewToolbar
        right={
          <>
          {table.allowImport !== false && <ImportButton baseId={table.baseId} tableId={table.id} />}
          {table.allowExport !== false && <ExportMenu source={{ baseId: table.baseId, viewId: current.id }} />}
          <button type="button" className="h-7 px-2 rounded-md border border-border text-sm text-text-2 hover:bg-primary-weak hover:text-primary"
            disabled={todayIdx < 0} onClick={() => {
              const el = scrollRef.current;
              if (el) el.scrollLeft = Math.max(0, labelWidth + todayIdx * COL_W - el.clientWidth / 2);
            }}>定位今天</button>
          <ToolbarSwitch
            icon={<FieldTimeOutlined />}
            label="显示周末"
            checked={config.includeWeekends}
            onChange={(next) => void patchView({ config: { includeWeekends: next } })}
          />
          </>
        }
      >
        <ToolbarSelect
          icon={<CalendarOutlined />}
          label="开始"
          text={startField?.name ?? '未设置'}
          active={!startField}
          options={dateFields.map((f) => ({ value: f.id as string | null, label: f.name, selected: f.id === config.startFieldId }))}
          onPick={(id) => void patchView({ config: { startFieldId: id } })}
          emptyText="没有日期字段，请先新建一个日期字段"
        />
        <ToolbarSelect
          icon={<FlagOutlined />}
          label="结束"
          text={endField?.name ?? '无'}
          options={[{ value: null as string | null, label: '无（单日）', selected: !config.endFieldId }, ...dateFields.map((f) => ({ value: f.id as string | null, label: f.name, selected: f.id === config.endFieldId }))]}
          onPick={(id) => void patchView({ config: { endFieldId: id } })}
        />
        <ToolbarSelect
          icon={<ApartmentOutlined />}
          label="前置"
          text={predField?.name ?? '无'}
          options={[{ value: null as string | null, label: '无（不画依赖线）', selected: !predFieldId }, ...predecessorFields.map((f) => ({ value: f.id as string | null, label: f.name, selected: f.id === predFieldId }))]}
          onPick={(id) => void patchView({ config: { predecessorFieldId: id } })}
          emptyText="没有可用作前置的字段：请先新建一个「关联记录」字段（目标为本表、多值、单向）"
          testId="predecessor"
        />
        <EventTitleSettings fields={table.fields} config={config} patch={patchView} />
      </ViewToolbar>

      {compact && <div className="shrink-0 border-b border-border bg-panel px-3 py-1">
        <button type="button" className="text-xs text-primary cursor-pointer" onClick={() => setFullLabels(!fullLabels)}>{fullLabels ? '收起标题列' : '展开标题列'}</button>
      </div>}

      {deps?.truncated && <div className="shrink-0 px-3 py-1 text-xs text-warning" role="status">
        依赖线和冲突仅覆盖按开始日期排序的前 {DEPENDENCY_LIMIT} 条记录，请缩小筛选范围。
      </div>}
      {startField && records && hasMore && <div className="shrink-0 flex items-center gap-3 px-3 py-1 text-xs">
        <span>已读取 {records.length} / {data.total} 条记录</span>
        {error && <span role="alert" className="text-danger">{error}</span>}
        <button type="button" className="text-primary" disabled={loadingMore} onClick={loadMore}>
          {loadingMore ? '加载中…' : error ? '重试' : '加载更多'}
        </button>
      </div>}

      {!startField ? (
        <EmptyGantt text="请在工具栏选择「开始」字段" />
      ) : records === null || (error && !hasMore) ? (
        <div className="flex-1 min-h-0 flex items-center justify-center">
          {error ? <LoadError message={error} onRetry={() => void data.reload()} /> : <Loading />}
        </div>
      ) : rows.length === 0 ? (
        <EmptyGantt text={hasMore ? '已读取的记录中没有开始日期，请继续加载' : '当前筛选下没有带开始日期的记录'} />
      ) : (
        <div className="flex-1 min-h-0 overflow-auto bg-panel" ref={scrollRef} data-gantt-scroll>
          <div className="relative" style={{ width: totalWidth }}>
            {/* 表头：月份行 + 日期行 */}
            <div className="grid sticky top-0 z-10 bg-panel border-b border-border" style={{ gridTemplateColumns: columns }} data-gantt-head>
              <div className="sticky left-0 z-10 bg-panel border-r border-border px-3 flex items-center text-xs text-text-3" style={{ gridColumn: '1', gridRow: '1 / span 2' }}>
                {rows.length} 条记录{conflicts.size ? <span className="ml-2 text-danger" data-gantt-conflict-count>{conflicts.size} 处冲突</span> : null}
              </div>
              {spans.map((span) => (
                <div key={span.month} className="h-6 px-2 flex items-center text-xs text-text-2 border-l border-line first:border-l-0" style={{ gridRow: '1', gridColumn: `span ${span.count}` }} title={span.label}>
                  <span className="truncate">{span.label}</span>
                </div>
              ))}
              {days.map((day) => {
                const isToday = day === today;
                const weekend = weekdayOf(day) >= 5;
                return (
                  <div
                    key={day}
                    className={cn('h-6 flex items-center justify-center text-xs border-l border-line', isToday ? 'bg-primary-weak text-primary font-medium' : weekend ? 'text-text-3' : 'text-text-2')}
                    style={{ gridRow: '2' }}
                    title={day}
                  >
                    {Number(day.slice(8))}
                  </div>
                );
              })}
            </div>

            {/* 行：标题列 + 条区；依赖连线画在这一层的坐标系里（随内容一起滚动） */}
            <div className="relative" style={{ height: rowsHeight }} data-gantt-rows>
              {rows.map((row) => {
                const { startDay, endDay } = eventDays(row.event, timeZone);
                const span = barSpan(days, startDay, endDay);
                const width = span ? (span.end - span.start + 1) * COL_W - 4 : 0;
                const title = titleOf(row);
                const dynamicTitle = hasDynamicTitle(row.event, table.fields);
                const conflict = conflictByRecord.get(row.record.id);
                const titleContent = <EventTitle event={row.event} fields={table.fields} separator={config.titleSeparator} timeZone={timeZone} />;
                return (
                  <div key={row.record.id} className="grid border-b border-line group" style={{ gridTemplateColumns: columns, height: ROW_H }} data-gantt-row={row.record.id}>
                    <button
                      type="button"
                      className="sticky left-0 z-[5] bg-panel border-r border-border px-3 flex items-center text-left text-sm text-text cursor-pointer group-hover:bg-panel-2"
                      onClick={() => drawer.open(row.record.id)}
                      title={dynamicTitle ? undefined : title}
                    >
                      <span className="truncate">{titleContent}</span>
                    </button>
                    <div className="relative" style={{ gridColumn: `2 / -1`, ...barAreaStyle }}>
                      {/* 月份分隔线 + 今天竖线 */}
                      {monthEdges.map((col) => (
                        <span key={col} className="absolute top-0 bottom-0 w-px bg-border-2 pointer-events-none" style={{ left: col * COL_W - 0.5 }} />
                      ))}
                      {todayIdx >= 0 ? <span className="absolute top-0 bottom-0 w-px bg-danger pointer-events-none" style={{ left: todayIdx * COL_W + COL_W / 2 }} data-gantt-today /> : null}
                      {span ? (
                        <button
                          type="button"
                          data-gantt-bar={row.record.id}
                          data-gantt-conflict={conflict ? '1' : undefined}
                          title={conflict ? `${title}：${describeConflict(conflict)}` : dynamicTitle ? undefined : `${title} · ${startDay}${endDay !== startDay ? ` ~ ${endDay}` : ''}`}
                          className={cn(
                            'absolute top-2 h-5 rounded cursor-pointer text-xs whitespace-nowrap transition-colors',
                            width >= 56 ? 'bg-primary text-on-color px-1.5 hover:bg-primary-hover text-left truncate' : 'bg-primary hover:bg-primary-hover',
                            conflict && 'ring-2 ring-danger ring-offset-1 ring-offset-panel',
                          )}
                          style={{ left: span.start * COL_W + 2, width }}
                          onClick={() => drawer.open(row.record.id)}
                        >
                          {width >= 56 ? titleContent : null}
                        </button>
                      ) : null}
                      {span && width < 56 ? (
                        <span className="absolute top-2 h-5 leading-5 text-xs text-text-2 pointer-events-none truncate max-w-32" style={{ left: span.start * COL_W + 2 + width + 4 }}>
                          {titleContent}
                        </span>
                      ) : null}
                    </div>
                  </div>
                );
              })}
              {/* 配了前置字段就常驻这一层（哪怕一条线也没有）：端到端测试靠它区分「没配」与「没有线」 */}
              {predFieldId ? (
                <svg className="absolute inset-0 z-[1] pointer-events-none" width={totalWidth} height={rowsHeight} data-gantt-lines>
                  {lines.map((line) => (
                    <g key={line.key} data-dep-line={line.key} data-dep-truncated={line.truncated ? '1' : undefined} className={cn(conflicts.has(line.key) && 'text-danger')}>
                      {/* 透明的粗命中线：点开就地编辑 */}
                      <path d={linePath(line.points)} className="pointer-events-stroke cursor-pointer" stroke="transparent" strokeWidth={10} fill="none" onClick={() => setEditing(line.key)} data-dep-hit={line.key} />
                      <path d={linePath(line.points)} className="stroke-current" stroke="var(--mt-text-3)" strokeWidth={1.5} fill="none" strokeDasharray={line.truncated ? '4 3' : undefined} />
                      <polygon points={arrowPoints(line.arrow)} fill={conflicts.has(line.key) ? 'var(--mt-danger)' : 'var(--mt-text-3)'} />
                      {/* 箭头尖的定位点：端到端测试量线头是否贴着条形 */}
                      <circle cx={line.arrow.x} cy={line.arrow.y} r={0.01} fill="transparent" data-dep-tip={line.key} />
                    </g>
                  ))}
                </svg>
              ) : null}
              {editingLine ? (
                <DependencyEditor
                  viewId={current.id}
                  edge={editingLine.edge}
                  conflict={conflicts.get(editingLine.key) ?? null}
                  fromTitle={titleById(editingLine.edge.fromRecordId) || '（窗口外）'}
                  toTitle={titleById(editingLine.edge.toRecordId)}
                  x={editingLine.mid[0]}
                  y={editingLine.mid[1]}
                  bounds={{ width: totalWidth, height: rowsHeight }}
                  onClose={() => setEditing(null)}
                  onSaved={() => bumpDeps()}
                />
              ) : null}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function EmptyGantt({ text }: { text: string }) {
  return (
    <div className="flex-1 min-h-0 flex items-center justify-center text-text-3" data-gantt-empty>
      {text}
    </div>
  );
}
