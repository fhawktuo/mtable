import { identity, policyOf } from './permissions.js';
import type { Dashboard, DashboardLayout, DashboardFilterState, FilterNotice, Widget, WidgetSource, WidgetType } from '../src/api/types-m2-dash.js';
import type { FilterGroup } from '../src/api/types.js';
import type { DateGranularity } from '../src/api/types-m2-views.js';
import { effectiveDashboardFilter, filteredWidgetSource } from '../src/shared/dashboardFilters.js';
import type { Field } from '../src/api/types.js';
import { computeWidgetData, DEFAULT_WIDGET_LAYOUT, validateLayoutItem, validateWidgetSource, WIDGET_DEFAULTS } from '../src/shared/dashStats.js';
import { assembleTable, rowForRead, isDeleted, liveFields, liveRecords, liveTables, type MockDb, type TableMeta } from './db.js';
import { filtersOf } from './dashboard-filter-store.js';
import { seedDashboards } from './dash-seed.js';
import { badRequest, duplicate, HttpError, notFound, nowIso, uuid7 } from './util.js';

/**
 * 仪表盘与组件的内存数据：用 WeakMap 挂在 MockDb 上（不改 db.ts），第一次用到时给演示 Base 预置仪表盘。
 * 校验与计算都调 src/shared/dashStats.ts 的纯逻辑，这里只管存取。
 */

export interface DashStore {
  dashboards: Map<string, Dashboard>;
  widgets: Map<string, Widget>;
}

const stores = new WeakMap<MockDb, DashStore>();

export const MAX_DASHBOARD_NAME = 100;
export const MAX_WIDGET_TITLE = 200;

export function dashStore(db: MockDb): DashStore {
  let store = stores.get(db);
  if (!store) {
    store = { dashboards: new Map(), widgets: new Map() };
    stores.set(db, store);
    seedDashboards(db, store);
  }
  return store;
}

/* ---------- 查询 ---------- */

export function listDashboards(db: MockDb, baseId: string): Dashboard[] {
  if (isDeleted(db, baseId)) return [];
  return [...dashStore(db).dashboards.values()]
    .filter((d) => d.baseId === baseId && !isDeleted(db, d.id))
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

export function requireBase(db: MockDb, baseId: string) {
  const base = db.bases.get(baseId);
  if (!base || isDeleted(db, baseId)) throw notFound('数据空间');
  return base;
}

export function requireDashboard(db: MockDb, id: string): Dashboard {
  const dash = dashStore(db).dashboards.get(id);
  if (!dash || isDeleted(db, id)) throw notFound('仪表盘');
  return dash;
}

export function requireWidget(db: MockDb, id: string): Widget {
  const widget = dashStore(db).widgets.get(id);
  if (!widget || isDeleted(db, id)) throw notFound('组件');
  return widget;
}

export function widgetsOf(db: MockDb, dashboardId: string): Widget[] {
  return [...dashStore(db).widgets.values()]
    .filter((x) => x.dashboardId === dashboardId && !isDeleted(db, x.id))
    .sort((a, b) => a.layout.y - b.layout.y || a.layout.x - b.layout.x || a.id.localeCompare(b.id));
}

/* ---------- 仪表盘增删改 ---------- */

export function cleanDashboardName(v: unknown): string {
  if (typeof v !== 'string') throw badRequest('仪表盘名必须是字符串', { field: 'name' });
  const name = v.trim();
  if (!name || name.length > MAX_DASHBOARD_NAME) {
    throw badRequest('仪表盘名长度须在 1–' + MAX_DASHBOARD_NAME + ' 字之间', { field: 'name' });
  }
  return name;
}

function assertNameFree(db: MockDb, baseId: string, name: string, exceptId?: string): void {
  if (listDashboards(db, baseId).some((d) => d.id !== exceptId && d.name === name)) {
    throw duplicate('同一数据空间内已有名为「' + name + '」的仪表盘');
  }
}

export function createDashboard(db: MockDb, baseId: string, rawName: unknown): Dashboard {
  requireBase(db, baseId);
  const name = cleanDashboardName(rawName);
  assertNameFree(db, baseId, name);
  const ts = nowIso(db.clock());
  const dashboard: Dashboard = {
    id: uuid7(db.clock()),
    baseId,
    name,
    position: listDashboards(db, baseId).reduce((m, d) => Math.max(m, d.position), 0) + 1024,
    createdAt: ts,
    updatedAt: ts,
  };
  dashStore(db).dashboards.set(dashboard.id, dashboard);
  return dashboard;
}

export function renameDashboard(db: MockDb, dashboard: Dashboard, rawName: unknown): Dashboard {
  const name = cleanDashboardName(rawName);
  assertNameFree(db, dashboard.baseId, name, dashboard.id);
  dashboard.name = name;
  dashboard.updatedAt = nowIso(db.clock());
  return dashboard;
}

/** 连同组件一起软删除 */
export function deleteDashboard(db: MockDb, dashboard: Dashboard): void {
  db.deleted.add(dashboard.id);
  for (const w of widgetsOf(db, dashboard.id)) db.deleted.add(w.id);
}

/* ---------- 组件增删改 ---------- */

const WIDGET_TYPES: readonly WidgetType[] = ['gauge', 'funnel', 'radar', 'scatter', 'metric', 'bar', 'hbar', 'pie', 'line', 'area', 'table', 'pivot', 'text'];

/** 数据源校验的上下文：表必须属于组件所在仪表盘的数据空间，字段取这张表未删的 */
function sourceContext(db: MockDb, baseId: string) {
  const tablesOf = (tableId: string): TableMeta | undefined => {
    const meta = db.tables.get(tableId);
    return meta && meta.baseId === baseId && !isDeleted(db, tableId) ? meta : undefined;
  };
  return {
    tablesOf,
    fieldsOf: (tableId: string): Field[] | undefined => {
      const meta = tablesOf(tableId);
      return meta ? liveFields(db, meta.id) : undefined;
    },
  };
}

function throwIfIssue(issue: { field: string; message: string } | null): void {
  if (issue) throw badRequest(issue.message, { field: issue.field });
}

export function cleanWidgetTitle(v: unknown, type: WidgetType): string {
  if (v === undefined || v === null) return WIDGET_DEFAULTS[type].title;
  if (typeof v !== 'string') throw badRequest('title 必须是字符串', { field: 'title' });
  const title = v.trim() || WIDGET_DEFAULTS[type].title;
  if (title.length > MAX_WIDGET_TITLE) throw badRequest('title 不能超过 ' + MAX_WIDGET_TITLE + ' 字', { field: 'title' });
  return title;
}

function readLayout(v: unknown): DashboardLayout {
  const err = validateLayoutItem(v);
  if (err) throw badRequest(err, { field: 'layout' });
  const { x, y, w, h } = v as DashboardLayout;
  return { x, y, w, h };
}

export function createWidget(db: MockDb, dashboard: Dashboard, input: Record<string, unknown>): Widget {
  const type = input.type as WidgetType;
  if (!WIDGET_TYPES.includes(type)) throw badRequest('不支持的组件类型：' + String(input.type), { field: 'type' });
  throwIfIssue(validateWidgetSource(type, input.source, sourceContext(db, dashboard.baseId)));
  // 合同：省略 layout 时服务端给默认位置
  const layout = input.layout === undefined || input.layout === null ? { ...DEFAULT_WIDGET_LAYOUT } : readLayout(input.layout);
  const ts = nowIso(db.clock());
  const widget: Widget = {
    id: uuid7(db.clock()),
    dashboardId: dashboard.id,
    type,
    title: cleanWidgetTitle(input.title, type),
    source: input.source as WidgetSource,
    layout,
    createdAt: ts,
    updatedAt: ts,
  };
  dashStore(db).widgets.set(widget.id, widget);
  touch(db, dashboard);
  return widget;
}

/** 部分更新：type 建好后不能改；source 只要出现就整体校验 */
export function updateWidget(db: MockDb, widget: Widget, input: Record<string, unknown>): Widget {
  if (input.type !== undefined && input.type !== widget.type) throw badRequest('组件类型建好后不能改', { field: 'type' });
  const dashboard = requireDashboard(db, widget.dashboardId);
  if (input.title !== undefined) widget.title = cleanWidgetTitle(input.title, widget.type);
  if (input.source !== undefined) {
    if (input.source === null || typeof input.source !== 'object') throw badRequest('source 必须是对象', { field: 'source' });
    throwIfIssue(validateWidgetSource(widget.type, input.source, sourceContext(db, dashboard.baseId)));
    widget.source = input.source as WidgetSource;
  }
  if (input.layout !== undefined) {
    if (input.layout === null || typeof input.layout !== 'object') throw badRequest('layout 必须是对象', { field: 'layout' });
    widget.layout = readLayout(input.layout);
  }
  widget.updatedAt = nowIso(db.clock());
  touch(db, dashboard);
  return widget;
}

/** 整体保存：layout 必须恰好是这个仪表盘的全部组件 */
export function saveLayout(db: MockDb, dashboard: Dashboard, raw: unknown): Widget[] {
  if (!Array.isArray(raw)) throw badRequest('layout 必须是数组', { field: 'layout' });
  const widgets = widgetsOf(db, dashboard.id);
  const byId = new Map(widgets.map((x) => [x.id, x]));
  const seen = new Set<string>();
  raw.forEach((item, i) => {
    const path = 'layout[' + i + ']';
    if (typeof item !== 'object' || item === null || typeof (item as { id?: unknown }).id !== 'string') {
      throw badRequest(path + ' 必须是 {id,x,y,w,h}', { field: path });
    }
    const { id } = item as { id: string };
    if (!byId.has(id)) throw badRequest('组件 ' + id + ' 不属于这个仪表盘', { field: path + '.id' });
    if (seen.has(id)) throw badRequest('layout 里组件 ' + id + ' 出现了两次', { field: path + '.id' });
    seen.add(id);
    const { x, y, w, h } = item as { x: unknown; y: unknown; w: unknown; h: unknown };
    const err = validateLayoutItem({ x, y, w, h });
    if (err) throw badRequest(path + '：' + err, { field: path });
    byId.get(id)!.layout = { x: x as number, y: y as number, w: w as number, h: h as number };
  });
  if (seen.size !== widgets.length) throw badRequest('layout 必须带上仪表盘的全部组件', { field: 'layout' });
  const ts = nowIso(db.clock());
  for (const x of widgets) x.updatedAt = ts;
  touch(db, dashboard);
  return widgets;
}

export function deleteWidget(db: MockDb, widget: Widget): void {
  db.deleted.add(widget.id);
  touch(db, requireDashboard(db, widget.dashboardId));
}

function touch(db: MockDb, dashboard: Dashboard): void {
  dashboard.updatedAt = nowIso(db.clock());
}

/* ---------- 数据 ---------- */

export interface WidgetDataItemOut {
  id: string;
  data?: unknown;
  error?: { code: string; message: string };
  filter?: FilterGroup | null;
  notFiltered?: FilterNotice | null;
  grain?: DateGranularity | null;
  needsValue?: { filterId: string; filterLabel: string };
}

/**
 * 每个组件各算各的：表 / 字段被删时只是这一项变成 error，不影响别的组件。
 * 相对日期（本月 / 本周）按真实当前时间算，与 records/search 一致。
 */
export function dashboardData(db: MockDb, dashboard: Dashboard, state: DashboardFilterState = {}, timeZone = 'Asia/Shanghai'): WidgetDataItemOut[] {
  const filters = filtersOf(db, dashboard.id);
  const tables = liveTables(db, dashboard.baseId).map((t) => assembleTable(db, t));
  const nowMs = Date.now();
  const inputs = new Map<string, ReturnType<typeof widgetInput>>();
  return widgetsOf(db, dashboard.id).map((widget) => {
    try {
      if (widget.type === 'text') return { id: widget.id, data: null };
      const tableId = (widget.source as { tableId: string }).tableId;
      // 日期锚点和组件都按本次读取的派生值计算，避免公式日期被当成空列。
      const input = inputs.get(tableId) ?? widgetInput(db, tableId, timeZone, nowMs);
      inputs.set(tableId, input);
      const effective = effectiveDashboardFilter({ filters, state, widget, tableId, tables, rows: input.rows, timeZone, nowMs });
      if (effective.needsValue) return { id: widget.id, needsValue: effective.needsValue };
      const source = filteredWidgetSource(widget.source, widget.type, effective);
      return { id: widget.id, data: computeWidgetData({ ...input, type: widget.type, source }),
        ...(effective.filter ? { filter: effective.filter } : {}),
        ...(effective.notFiltered ? { notFiltered: effective.notFiltered } : {}),
        ...(effective.grain ? { grain: effective.grain } : {}) };
    } catch (err) {
      if (err instanceof HttpError) return { id: widget.id, error: { code: err.code, message: err.message } };
      throw err;
    }
  });
}

export function widgetData(db: MockDb, widget: Widget, timeZone = 'Asia/Shanghai'): unknown {
  if (widget.type === 'text') return null;
  const source = widget.source as { tableId: string };
  return computeWidgetData({ ...widgetInput(db, source.tableId, timeZone, Date.now()), type: widget.type, source: widget.source });
}

function widgetInput(db: MockDb, tableId: string, timeZone: string, nowMs: number) {
  if (!db.tables.has(tableId) || isDeleted(db, tableId)) throw notFound('表');
  // 数据源里引用的字段在校验时都是存在的；之后被删掉的由共享逻辑按空值处理
  const policy = policyOf(db, tableId);
  const fields = liveFields(db, tableId).filter((f) => !policy?.hiddenFieldIds.includes(f.id));
  return {
    userId: identity.getStore(),
    rows: liveRecords(db, tableId).map((r) => rowForRead(db, fields, r, { timeZone, nowMs })),
    fields,
    timeZone,
    nowMs,
  };
}
