import { useEffect, useMemo, useReducer, useState } from 'react';
import { CalendarOutlined, FlagOutlined, LeftOutlined, PlusOutlined, RightOutlined } from '@ant-design/icons';
import { Popover, Segmented } from 'antd';
import type { CalendarView, Field, RecordData, Table, ViewEvent } from '@/api';
import { errorMessage } from '@/api/client';
import { getEvents } from '@/api/views';
import { LoadError, Loading } from '@/components/LoadState';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { type SetTable, useViewPatch } from '@/features/view/useViewPatch';
import { ToolbarSelect, ViewToolbar } from '@/features/view/ViewToolbar';
import { cn } from '@/shared/cn';
import { ExportMenu } from '@/features/export/ExportMenu';
import { ImportButton } from '@/features/import/ImportButton';
import { addDays, eventDays } from '@/shared/events';
import { isDateType } from '@/shared/fieldMeta';
import { browserTimeZone } from '@/shared/format';
import { useElementWidth } from '@/shared/useElementWidth';
import { EventTitle, hasDynamicTitle } from './EventTitle';
import { DailySummarySettings, EventTitleSettings, dailySummaryLabels } from './EventSettings';
import {
  WEEKDAY_LABELS,
  eventTime,
  monthGrid,
  monthLabel,
  placeEvents,
  shiftMonth,
  todayIn,
  weekdayOf,
  weekDays,
  ymdOf,
  type PlacedEvent,
} from './calendarModel';

type BoardProps = { table: Table; view: CalendarView; setTable: SetTable; reloadTable: () => void; /** 别人改了这张表时 +1（实时） */ liveSeq?: number };

/** 一次最多取多少事件（合同 §2.5：默认 1000、上限 5000）；超出后服务端只返回 truncated */
const EVENT_LIMIT = 2000;
/** 月视图每格最多直接显示几条，其余收进「更多」 */
const MONTH_CELL_MAX = 3;

/** 月视图首尾各多取一周，跨月的事件在相邻格子里也能看到 */
const BUFFER_DAYS = 7;

type Mode = 'month' | 'week';

/** 点某天新建记录时的预填值：日期字段给当天；日期时间字段给当天上午 9 点（浏览器本地时间） */
export function presetForDay(field: Field | null, day: string): RecordData {
  if (!field) return {};
  if (field.type !== 'dateTime') return { [field.id]: day };
  const [y, m, d] = day.split('-').map(Number);
  const ms = new Date(y ?? 0, (m ?? 1) - 1, d ?? 1, 9, 0, 0).getTime();
  return { [field.id]: new Date(ms).toISOString() };
}

export function CalendarBoard({ table, view, setTable, reloadTable, liveSeq = 0 }: BoardProps) {
  const { ref: layoutRef, width } = useElementWidth<HTMLDivElement>();
  const compact = width < 650;
  const drawer = useRecordDrawer();
  const timeZone = browserTimeZone();
  const { view: current, patchView } = useViewPatch(view, setTable);
  const config = current.config;

  const dateFields = table.fields.filter((f) => isDateType(f.type));
  const startField = table.fields.find((f) => f.id === config.startFieldId) ?? null;
  const endField = table.fields.find((f) => f.id === config.endFieldId) ?? null;

  const today = todayIn(timeZone);
  const [anchor, setAnchor] = useState(today);
  const [mode, setMode] = useState<Mode>('month');
  const [openMore, setOpenMore] = useState<string | null>(null);

  const anchorYear = Number(anchor.slice(0, 4));
  const anchorMonth = Number(anchor.slice(5, 7));
  const cells = useMemo(() => monthGrid(anchorYear, anchorMonth), [anchorYear, anchorMonth]);
  const days = useMemo(
    () => (mode === 'month' ? cells.map((c) => c.day) : weekDays(anchor)),
    [mode, cells, anchor],
  );
  // 请求区间 = 可见日期 ± 一周缓冲；月视图 42 + 14 = 56 天，周视图 28 天，都在合同 92 天上限内
  const from = addDays(days[0] ?? anchor, -BUFFER_DAYS);
  const to = addDays(days[days.length - 1] ?? anchor, BUFFER_DAYS);

  const [state, setState] = useState<{ events: ViewEvent[]; truncated: boolean; dailySummaries?: Record<string, (number | null)[]> } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadSeq, bump] = useReducer((n: number) => n + 1, 0);
  const filterJson = JSON.stringify(config.filter);
  const requestFilter = useMemo(() => (config.filter ? (JSON.parse(filterJson) as typeof config.filter) : undefined), [config.filter, filterJson]);
  const startFieldId = startField?.id ?? null;
  const endFieldId = endField?.id ?? null;
  const eventConfigKey = JSON.stringify([config.displayFieldId, config.titleFieldIds, config.titleSeparator, config.dailySummaries]);

  useEffect(() => {
    if (!startFieldId) {
      setState({ events: [], truncated: false });
      return;
    }
    const ctrl = new AbortController();
    setError(null);
    getEvents(current.id, { from, to, timeZone, limit: EVENT_LIMIT, ...(requestFilter ? { filter: requestFilter } : {}) }, ctrl.signal)
      .then((res) => setState(res))
      .catch((err: unknown) => {
        if (!ctrl.signal.aborted) setError(errorMessage(err));
      });
    return () => ctrl.abort();
  }, [current.id, startFieldId, endFieldId, eventConfigKey, from, to, timeZone, requestFilter, reloadSeq, liveSeq]);

  // 抽屉里改了日期、新建或删除了记录 → 事件区间会变，整段重取
  useEffect(() => drawer.subscribe(() => bump()), [drawer, reloadTable]);

  const placed = useMemo(() => placeEvents(state?.events ?? [], days, timeZone), [state, days, timeZone]);
  const listDays = days.filter((day) => (mode === 'week' || day.startsWith(anchor.slice(0, 7)))
    && ((placed.get(day)?.length ?? 0) > 0 || state?.dailySummaries?.[day] !== undefined));

  const go = (delta: number) => {
    if (mode === 'month') {
      const m = shiftMonth(anchorYear, anchorMonth, delta);
      setAnchor(ymdOf(m.year, m.month, 1));
    } else {
      setAnchor(addDays(anchor, delta * 7));
    }
    setOpenMore(null);
  };
  const switchMode = (next: Mode) => {
    setMode(next);
    setAnchor(today);
    setOpenMore(null);
  };

  const newRecord = (day: string) => drawer.openNew(presetForDay(startField, day));
  const openEvent = (ev: ViewEvent) => drawer.open(ev.recordId);

  const label = mode === 'month' ? monthLabel(anchorYear, anchorMonth) : `${days[0]} ~ ${days[days.length - 1]}`;

  return (
    <div ref={layoutRef} className="flex-1 min-h-0 flex flex-col" data-calendar data-cal-mode={mode} data-cal-layout={compact ? 'list' : 'grid'}>
      <ViewToolbar
        right={
          <>
            {state?.truncated ? (
              <span className="mr-2 text-xs text-warning" role="status" data-cal-truncated>
                事件过多，只显示前 {state.events.length} 条
              </span>
            ) : null}
            {table.allowImport !== false && <ImportButton baseId={table.baseId} tableId={table.id} />}
            {table.allowExport !== false && <ExportMenu source={{ baseId: table.baseId, viewId: current.id, calendar: { from: days[0] ?? anchor, to: days[days.length - 1] ?? anchor } }} />}
            <Segmented
              size="small"
              value={mode}
              onChange={(v) => switchMode(v as Mode)}
              options={[
                { label: '月', value: 'month' },
                { label: '周', value: 'week' },
              ]}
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
          options={[{ value: null as string | null, label: '无（单日事件）', selected: !config.endFieldId }, ...dateFields.map((f) => ({ value: f.id as string | null, label: f.name, selected: f.id === config.endFieldId }))]}
          onPick={(id) => void patchView({ config: { endFieldId: id } })}
        />
        <EventTitleSettings fields={table.fields} config={config} patch={patchView} />
        <DailySummarySettings fields={table.fields} config={config} patch={patchView} />
      </ViewToolbar>

      <div className="h-10 shrink-0 flex items-center gap-1 px-3 border-b border-border bg-panel">
        <button
          type="button"
          data-cal-prev
          aria-label={mode === 'month' ? '上个月' : '上一周'}
          className="size-7 rounded-md flex items-center justify-center text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
          onClick={() => go(-1)}
        >
          <LeftOutlined />
        </button>
        <button
          type="button"
          data-cal-today
          className="h-7 px-2 rounded-md text-sm text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
          onClick={() => {
            setAnchor(today);
            setOpenMore(null);
          }}
        >
          今天
        </button>
        <button
          type="button"
          data-cal-next
          aria-label={mode === 'month' ? '下个月' : '下一周'}
          className="size-7 rounded-md flex items-center justify-center text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
          onClick={() => go(1)}
        >
          <RightOutlined />
        </button>
        <span className="ml-2 text-md text-text font-medium" data-cal-label>
          {label}
        </span>
        {error ? <span className="ml-3 text-xs text-danger">{error}</span> : null}
      </div>

      {!compact && <div className="grid shrink-0 border-b border-border bg-panel" style={{ gridTemplateColumns: 'repeat(7, minmax(0, 1fr))' }} data-cal-weekhead>
        {WEEKDAY_LABELS.map((w, i) => (
          <div key={w} className={cn('h-8 px-2 flex items-center text-xs', i >= 5 ? 'text-text-3' : 'text-text-2')}>
            {w}
          </div>
        ))}
      </div>}

      {!startField ? (
        <EmptyCalendar />
      ) : state === null ? (
        // 首次还没拿到数据：整块显示加载 / 错误；之后出错只在标题行提示，保留已显示的日期
        <div className="flex-1 min-h-0 flex items-center justify-center">
          {error ? <LoadError message={error} onRetry={() => bump()} /> : <Loading />}
        </div>
      ) : compact ? (
        <div className="flex-1 min-h-0 overflow-auto bg-panel p-3 flex flex-col gap-3" data-cal-list>
          <div className="flex flex-wrap items-center gap-2">
            <label className="text-xs text-text-2">新建日期 <input type="date" value={anchor} onChange={(e) => { if (e.target.value) setAnchor(e.target.value); }} className="ml-1 rounded border border-border bg-panel px-2 py-1 text-text" /></label>
            <button type="button" className="rounded bg-primary px-2 py-1 text-xs text-on-color" onClick={() => newRecord(anchor)}><PlusOutlined /> 新建</button>
          </div>
          {listDays.map((day) => (
            <section key={day} className="rounded-lg border border-border p-2">
              <h3 className="mb-1 text-sm font-medium text-text">{day} · 周{WEEKDAY_LABELS[weekdayOf(day)]}{day === today ? ' · 今天' : ''}</h3>
              <DailyStats labels={dailySummaryLabels(config.dailySummaries ?? [], table.fields, state.dailySummaries?.[day])} />
              {(placed.get(day) ?? []).map(({ event, isStart }) => <WeekEvent key={event.recordId} event={event} isStart={isStart} timeZone={timeZone} fields={table.fields} separator={config.titleSeparator} onOpen={openEvent} />)}
            </section>
          ))}
          {!listDays.length && <p className="text-sm text-text-3">当前时间范围内没有事件</p>}
        </div>
      ) : mode === 'month' ? (
        <div
          className="flex-1 min-h-0 grid overflow-hidden border-b border-border"
          style={{ gridTemplateColumns: 'repeat(7, minmax(0, 1fr))', gridTemplateRows: `repeat(${cells.length / 7}, minmax(0, 1fr))` }}
          data-cal-grid
        >
          {cells.map((cell) => {
            const list = placed.get(cell.day) ?? [];
            const shown = list.slice(0, MONTH_CELL_MAX);
            const rest = list.length - shown.length;
            return (
              <div
                key={cell.day}
                data-cal-day={cell.day}
                data-today={cell.day === today || undefined}
                className={cn('relative min-w-0 border-b border-r border-line p-1 flex flex-col', cell.weekday >= 5 && 'bg-panel-2')}
                onClick={() => newRecord(cell.day)}
              >
                <div className="flex items-center gap-1.5 mb-0.5 shrink-0">
                  <span
                    className={cn(
                      'min-w-5 h-5 px-1 rounded-full text-xs flex items-center justify-center',
                      cell.day === today ? 'bg-primary text-on-color font-medium' : cell.inMonth ? 'text-text' : 'text-text-4',
                    )}
                  >
                    {Number(cell.day.slice(8))}
                  </span>
                  {cell.day === today ? <span className="text-xs text-primary">今天</span> : null}
                  {list.length > 1 && <span className="ml-auto text-xs text-text-3 tabular-nums" aria-label={`${list.length} 条事件`}>{list.length}</span>}
                </div>
                <DailyStats labels={dailySummaryLabels(config.dailySummaries ?? [], table.fields, state.dailySummaries?.[cell.day])} />
                {shown.map(({ event, isStart }) => (
                  <EventChip key={event.recordId} event={event} isStart={isStart} timeZone={timeZone} fields={table.fields} separator={config.titleSeparator} onOpen={openEvent} />
                ))}
                {rest > 0 ? (
                  <Popover
                    open={openMore === cell.day}
                    onOpenChange={(open) => setOpenMore(open ? cell.day : null)}
                    trigger="click"
                    placement="bottomLeft"
                    content={
                      <div className="w-64 flex flex-col gap-1" data-cal-more>
                        <div className="text-xs text-text-3 mb-1">{cell.day} · 共 {list.length} 条</div>
                        {list.map(({ event, isStart }) => (
                          <EventChip key={event.recordId} event={event} isStart={isStart} timeZone={timeZone} fields={table.fields} separator={config.titleSeparator} onOpen={(ev) => { setOpenMore(null); openEvent(ev); }} />
                        ))}
                      </div>
                    }
                  >
                    <button
                      type="button"
                      className="mt-auto self-start px-1 rounded text-xs text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
                      onClick={(e) => e.stopPropagation()}
                      data-cal-more-btn
                    >
                      还有 {rest} 条
                    </button>
                  </Popover>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : (
        <div className="flex-1 min-h-0 grid overflow-hidden" style={{ gridTemplateColumns: 'repeat(7, minmax(0, 1fr))' }} data-cal-grid>
          {days.map((day) => {
            const list = placed.get(day) ?? [];
            const weekday = `周${WEEKDAY_LABELS[weekdayOf(day)] ?? ''}`;
            return (
              <div
                key={day}
                data-cal-day={day}
                className="min-w-0 border-r border-line last:border-r-0 flex flex-col bg-panel"
                onClick={() => newRecord(day)}
              >
                <div className={cn('shrink-0 h-10 px-2 flex items-center gap-1.5 border-b border-line', day === today && 'bg-primary-weak')}>
                  <span className="text-xs text-text-3">{weekday}</span>
                  <span className={cn('text-md font-medium', day === today ? 'text-primary' : 'text-text')}>{day.slice(5).replace('-', '/')}</span>
                  {day === today ? <span className="text-xs text-primary">今天</span> : null}
                </div>
                <DailyStats labels={dailySummaryLabels(config.dailySummaries ?? [], table.fields, state.dailySummaries?.[day])} />
                <div className="flex-1 min-h-0 overflow-auto p-1.5 flex flex-col gap-1">
                  {list.map(({ event, isStart }) => (
                    <WeekEvent key={event.recordId} event={event} isStart={isStart} timeZone={timeZone} fields={table.fields} separator={config.titleSeparator} onOpen={openEvent} />
                  ))}
                  <button
                    type="button"
                    className="mt-1 h-7 rounded-md border border-dashed border-border-2 text-xs text-text-3 hover:border-primary-bd hover:text-primary cursor-pointer flex items-center justify-center gap-1"
                    onClick={(e) => {
                      e.stopPropagation();
                      newRecord(day);
                    }}
                  >
                    <PlusOutlined />
                    新建
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

function DailyStats({ labels }: { labels: string[] }) {
  if (!labels.length) return null;
  return <div data-cal-daily-stats className="px-1 text-[11px] text-text-3 shrink-0 truncate" title={labels.join(' · ')}>{labels.join(' · ')}</div>;
}

function EmptyCalendar() {
  return (
    <div className="flex-1 min-h-0 flex flex-col items-center justify-center gap-1 text-text-3">
      <CalendarOutlined className="text-xl" />
      <div>请在工具栏选择「开始」字段</div>
    </div>
  );
}

function EventChip({ event, isStart, timeZone, fields, separator, onOpen }: { event: ViewEvent; isStart: boolean; timeZone: string; fields: Field[]; separator?: string | null; onOpen: (ev: ViewEvent) => void }) {
  const time = isStart ? eventTime(event, timeZone) : null;
  return (
    <button
      type="button"
      data-cal-event={event.recordId}
      title={hasDynamicTitle(event, fields) ? undefined : event.title}
      className={cn(
        'w-full h-5 px-1.5 mb-0.5 rounded text-xs text-left truncate cursor-pointer shrink-0',
        isStart ? 'bg-primary-weak text-primary' : 'text-primary border border-primary-bd border-dashed',
      )}
      onClick={(e) => {
        e.stopPropagation();
        onOpen(event);
      }}
    >
      {time ? <span className="opacity-70 mr-1">{time}</span> : null}
      {isStart ? null : <span className="opacity-70 mr-0.5">↳</span>}
      <EventTitle event={event} fields={fields} separator={separator} timeZone={timeZone} />
    </button>
  );
}

function WeekEvent({ event, isStart, timeZone, fields, separator, onOpen }: Pick<PlacedEvent, 'event' | 'isStart'> & { timeZone: string; fields: Field[]; separator?: string | null; onOpen: (ev: ViewEvent) => void }) {
  const time = eventTime(event, timeZone);
  const { startDay, endDay } = eventDays(event, timeZone);
  return (
    <button
      type="button"
      data-cal-event={event.recordId}
      className={cn(
        'w-full text-left rounded-md px-2 py-1 cursor-pointer border shrink-0',
        isStart ? 'bg-primary-weak border-primary-bd' : 'bg-panel border-dashed border-border-2',
      )}
      onClick={(e) => {
        e.stopPropagation();
        onOpen(event);
      }}
    >
      <div className="text-xs text-text-3">
        {!isStart ? '延续' : time ? time : '全天'}
        {endDay !== startDay ? ` · 至 ${endDay.slice(5).replace('-', '/')}` : ''}
      </div>
      <div className="text-sm text-text truncate"><EventTitle event={event} fields={fields} separator={separator} timeZone={timeZone} /></div>
    </button>
  );
}
