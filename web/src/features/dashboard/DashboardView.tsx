import { DailyReport } from './DailyReport';
import type { TableSource } from '@/api/types-m2-dash';
import { ReportLink } from '@/features/share/ReportLink';
import { http } from '@/api/client';
import { summaryFnsForField } from '@/shared/groupStats';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useNavigate } from 'react-router';
import { App, Button, Dropdown, Tooltip } from 'antd';
import type { MenuProps } from 'antd';
import { AreaChartOutlined, BarChartOutlined, DotChartOutlined, FileTextOutlined, LineChartOutlined, PieChartOutlined, TableOutlined } from '@ant-design/icons';
import {
  DashboardOutlined, DeleteOutlined, EditOutlined, LeftOutlined, MoreOutlined, PlusOutlined, ReloadOutlined,
} from '@ant-design/icons';
import type { EventCallback, Layout, LayoutItem } from 'react-grid-layout';
import type { Dashboard, DashboardFilter, DashboardLayout, Widget, WidgetSource, WidgetType } from '@/api/types-m2-dash';
import type { SummaryFn } from '@/api/types-m2-views';
import type { FilterNode, Table } from '@/api/types';
import { createWidget, deleteDashboard, deleteWidget, getBase, getDashboard, getDashboardData, saveDashboardLayout, updateDashboard } from '@/api';
import { useResource } from '@/app/useResource';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { InlineNameInput } from '@/components/InlineNameInput';
import { LoadError, Loading } from '@/components/LoadState';
import { browserTimeZone } from '@/shared/format';
import { useElementWidth } from '@/shared/useElementWidth';
import { fieldValueType, isDateType, isNumericType, isSelectType } from '@/shared/fieldMeta';
import { findFreeSpot, WIDGET_DEFAULTS } from '@/shared/dashStats';
import { useLiveRefresh } from '@/features/live/useLive';
import { dashboardRefreshKeys } from '@/features/live/liveRefresh';
import './dashboard.css';
import { DashCanvas } from './DashCanvas';
import { DrilldownDrawer, drillTarget, type DrillTarget } from './DrilldownDrawer';
import { WidgetCard } from './WidgetCard';
import { WidgetConfigDrawer } from './WidgetConfigDrawer';
import { DashboardFilterBar, DashboardFilterDrawer } from './DashboardFilters';
import { useDashboardFilters } from './useDashboardFilters';

/** 新建某种组件时的默认数据源：挑第一张有合适字段的表，让组件一上来就能算出数 */
function defaultSource(type: WidgetType, tables: Table[]): { source: WidgetSource; tableId?: string } | null {
  if (tables.length === 0) return null;
  const dateTable = tables.find((t) => t.fields.some((f) => isDateType(fieldValueType(f))));
  const table = type === 'line' || type === 'area' ? dateTable ?? tables[0] : tables[0];
  if (!table) return null;
  const numeric = table.fields.find((f) => isNumericType(fieldValueType(f)));
  const dateField = table.fields.find((f) => isDateType(fieldValueType(f)));
  const select = table.fields.find((f) => isSelectType(f.type));
  const first = table.fields[0];
  if (!first) return null;
  const aggregate = { fieldId: (numeric ?? first).id, fn: (numeric ? 'sum' : 'count') as SummaryFn };
  switch (type) {
    case 'scatter': {
      const t = tables.find(t => t.fields.filter(f => summaryFnsForField(f).includes('sum')).length >= 2);
      return t ? { source: { tableId: t.id, fieldIds: t.fields.filter(f => summaryFnsForField(f).includes('sum')).slice(0,2).map(f=>f.id), limit: 100 }, tableId: t.id } : null;
    }
    case 'radar': {
      const metrics = table.fields.flatMap(f => summaryFnsForField(f).filter(fn => !['earliest','latest'].includes(fn)).map(fn => ({ fieldId: f.id, fn })));
      if (metrics.length < 3) return null;
      return { source: { tableId: table.id, groupBy: { fieldId: (select ?? first).id }, aggregate: metrics[0]!, additionalAggregates: metrics.slice(1,3) }, tableId: table.id };
    }
    case 'funnel':
      return { source: { tableId: table.id, groupBy: { fieldId: (select ?? first).id }, aggregate, sort: 'key' }, tableId: table.id };
    case 'gauge':
    case 'metric':
      return { source: { tableId: table.id, aggregate }, tableId: table.id };
    case 'bar': case 'hbar': case 'pie':
      // 单维度图表一上来就按分类配色，条形图按值深浅，免得一排同色的柱子
      return {
        source: { tableId: table.id, groupBy: { fieldId: (select ?? first).id }, aggregate, colorMode: type === 'hbar' ? 'gradient' : 'category' },
        tableId: table.id,
      };
    case 'line': case 'area':
      return { source: { tableId: table.id, groupBy: dateField ? { fieldId: dateField.id, granularity: 'month' } : { fieldId: (select ?? first).id }, aggregate }, tableId: table.id };
    case 'table':
      return { source: { tableId: table.id }, tableId: table.id };
    case 'pivot': {
      const row = select ?? first;
      const col = table.fields.find((f) => f.id !== row.id && (isSelectType(f.type) || isDateType(fieldValueType(f)))) ?? table.fields.find((f) => f.id !== row.id);
      if (!col) return null;
      return {
        source: { tableId: table.id, rowFieldId: row.id, colFieldId: col.id, colGranularity: isDateType(fieldValueType(col)) ? 'month' : undefined, aggregate },
        tableId: table.id,
      };
    }
    case 'text':
      return { source: { text: '## 说明\n\n这里写说明文字，支持 **粗体**、*斜体*、行内 \x60代码\x60 与 [链接](https://example.com)。\n\n- 要点一\n- 要点二\n\n每月 1 号更新。' } };
  }
}

function agoText(ms: number | null): string {
  if (!ms) return '';
  const diff = Math.max(0, Date.now() - ms);
  if (diff < 60_000) return '刚刚';
  const min = Math.floor(diff / 60_000);
  if (min < 60) return min + ' 分钟前';
  const h = Math.floor(min / 60);
  return h < 24 ? h + ' 小时前' : Math.floor(h / 24) + ' 天前';
}

const TYPE_ICON: Record<WidgetType, ReactNode> = {
  funnel: <BarChartOutlined />, gauge: <PieChartOutlined />, radar: <PieChartOutlined />, scatter: <BarChartOutlined />,
  metric: <DotChartOutlined />, bar: <BarChartOutlined />, hbar: <BarChartOutlined />, pie: <PieChartOutlined />,
  line: <LineChartOutlined />, area: <AreaChartOutlined />, table: <TableOutlined />, pivot: <TableOutlined />, text: <FileTextOutlined />,
};
type MenuItem = Required<MenuProps>['items'][number];

const posOf = (w: Widget, positions: Record<string, DashboardLayout>): DashboardLayout => positions[w.id] ?? w.layout;
const samePos = (a: DashboardLayout, b: DashboardLayout) => a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;

export function DashboardView({ baseId, dashboardId, dashboards, onChanged }: {
  baseId: string;
  dashboardId: string;
  dashboards: Dashboard[];
  onChanged: () => Promise<void>;
}) {
  void dashboards;
  const { message, modal } = App.useApp();
  const role = useAuthStore((s) => s.me?.workspace?.role);
  const canEdit = roleAtLeast(role, 'editor');
  const navigate = useNavigate();
  const timeZone = useMemo(() => browserTimeZone(), []);
  const detail = useResource(() => getDashboard(dashboardId), [dashboardId]);
  const filterSession = useDashboardFilters(dashboardId);
  const cascade = detail.data?.filters?.filter(f=>f.parentId) ?? [];
  const cascadeKey = cascade.length ? JSON.stringify([dashboardId,detail.data?.filters,filterSession.state]) : '';
  const options = useResource(async () => {
    const ids = cascadeKey ? await http.post<Record<string,string[]>>('/dashboards/'+dashboardId+'/filter-options',filterSession.state) : {};
    return { key: cascadeKey, ids };
  }, [cascadeKey]);
  const candidates = options.data?.key === cascadeKey ? options.data.ids : undefined;
  useEffect(() => {
    if (!candidates || !cascadeKey) return;
    // 一次修正一层，再按新的祖先值获取候选。过期结果由 useResource 丢弃。
    for (const f of cascade.sort((a,b)=>Number(!!cascade.find(p=>p.id===a.parentId))-Number(!!cascade.find(p=>p.id===b.parentId)))) {
      const value = Object.hasOwn(filterSession.state,f.id) ? filterSession.state[f.id] : f.value;
      if (!value || !('values' in value)) continue;
      const values = value.values.filter(id=>candidates[f.id]?.includes(id));
      if (values.length !== value.values.length) {
        filterSession.setValue(f.id,values.length ? {values} : null);
        break;
      }
    }
  }, [candidates, cascadeKey]);
  const dataRes = useResource(() => getDashboardData(dashboardId, filterSession.encoded), [dashboardId, filterSession.encoded]);
  const baseRes = useResource(() => getBase(baseId), [baseId]);
  // 实时：这个数据空间里任一张表的记录变了 → 重取组件数据；别人改了仪表盘 / 组件 → 重取详情（合同 §7.4 软重取）
  const liveTableIds = useMemo(() => baseRes.data ? new Set(baseRes.data.tables.map((t) => t.id)) : undefined, [baseRes.data]);
  useLiveRefresh((ev) => dashboardRefreshKeys(ev, baseId, dashboardId, liveTableIds), (keys) => {
    if (keys.has('base')) void baseRes.reload();
    if (keys.has('detail')) void detail.reload();
    if (keys.has('data')) {
      void dataRes.reload();
      if (cascadeKey) void options.reload();
    }
  }, 500, `${baseId}:${dashboardId}`);
  const tables = baseRes.data?.tables ?? [];
  const tableById = useMemo(() => new Map(tables.map((t) => [t.id, t])), [tables]);
  const { ref: canvasRef, width: canvasWidth } = useElementWidth<HTMLDivElement>();
  const desktop = canvasWidth >= 980;

  const [widgets, setWidgets] = useState<Widget[]>([]);
  const [positions, setPositions] = useState<Record<string, DashboardLayout>>({});
  const [editing, setEditing] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [filterEditor, setFilterEditor] = useState<DashboardFilter | 'new' | null>(null);
  const [openFilterId, setOpenFilterId] = useState<string | null>(null);
  const [configId, setConfigId] = useState<string | null>(null);
  const [drill, setDrill] = useState<DrillTarget | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [loadedAt, setLoadedAt] = useState<number | null>(null);
  const [, setTick] = useState(0);

  const dashboard = detail.data?.dashboard;
  const dataById = useMemo(() => new Map((dataRes.data?.widgets ?? []).map((i) => [i.id, i])), [dataRes.data]);

  useEffect(() => {
    if (detail.data) setWidgets(detail.data.widgets);
  }, [detail.data]);
  // 空仪表盘：直接进编辑态，引导添加第一个组件
  useEffect(() => {
    if (canEdit && detail.data && detail.data.widgets.length === 0) setEditing(true);
    if (!canEdit) setEditing(false);
  }, [detail.data, canEdit]);
  useEffect(() => {
    if (dataRes.data) setLoadedAt(Date.now());
  }, [dataRes.data]);
  useEffect(() => {
    const t = window.setInterval(() => setTick((n) => n + 1), 30_000);
    return () => window.clearInterval(t);
  }, []);

  // 最新状态给防抖保存用，避免闭包拿到旧的
  const widgetsRef = useRef(widgets);
  widgetsRef.current = widgets;
  const positionsRef = useRef(positions);
  positionsRef.current = positions;
  const saveTimer = useRef<number | null>(null);
  const persistLayout = useCallback(async () => {
    saveTimer.current = null;
    const ws = widgetsRef.current;
    const pos = positionsRef.current;
    const payload = ws.map((w) => ({ id: w.id, ...posOf(w, pos) }));
    if (payload.length === 0) {
      setDirty(false);
      return;
    }
    try {
      const res = await saveDashboardLayout(dashboardId, { layout: payload });
      setWidgets((prev) => prev.map((w) => res.items.find((x) => x.id === w.id) ?? w));
      // 只清掉这次保存成功且之后没再动过的位置
      setPositions((prev) => {
        const next = { ...prev };
        for (const p of payload) {
          if (next[p.id] && samePos(next[p.id]!, p)) delete next[p.id];
        }
        return next;
      });
      setDirty(false);
    } catch (err) {
      message.error('保存布局失败：' + (err as Error).message);
      setPositions({});
      setDirty(false);
    }
  }, [dashboardId, message]);

  const scheduleSave = useCallback(() => {
    setDirty(true);
    if (saveTimer.current) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => void persistLayout(), 400);
  }, [persistLayout]);

  // 离开时还有没存完的布局，补存一次（不关心结果）
  useEffect(() => () => {
    if (saveTimer.current) {
      window.clearTimeout(saveTimer.current);
      const ws = widgetsRef.current;
      const pos = positionsRef.current;
      if (ws.length) void saveDashboardLayout(dashboardId, { layout: ws.map((w) => ({ id: w.id, ...posOf(w, pos) })) }).catch(() => undefined);
    }
  }, [dashboardId]);

  const onLayoutChange = useCallback((next: Layout) => {
    setPositions((prev) => {
      let changed = false;
      const nextPos = { ...prev };
      for (const item of next) {
        const cur = prev[item.i] ?? widgetsRef.current.find((w) => w.id === item.i)?.layout;
        if (!cur || !samePos(cur, item)) {
          nextPos[item.i] = { x: item.x, y: item.y, w: item.w, h: item.h };
          changed = true;
        }
      }
      return changed ? nextPos : prev;
    });
  }, []);
  const onStop: EventCallback = useCallback(() => scheduleSave(), [scheduleSave]);

  const layout: LayoutItem[] = useMemo(() => widgets.map((w) => ({
    i: w.id, ...posOf(w, positions), minW: WIDGET_DEFAULTS[w.type].minW, minH: WIDGET_DEFAULTS[w.type].minH,
  })), [widgets, positions]);

  const finishEditing = () => {
    setEditing(false);
    setFilterEditor(null);
    setOpenFilterId(null);
    if (saveTimer.current) void persistLayout();
  };

  const refresh = () => {
    void dataRes.reload();
    void detail.reload();
  };

  /* ----- 仪表盘级操作 ----- */

  const rename = async (name: string) => {
    if (!dashboard || name.trim() === dashboard.name) {
      setRenaming(false);
      return;
    }
    try {
      await updateDashboard(dashboardId, { name });
      setRenaming(false);
      void detail.reload();
      await onChanged();
    } catch (err) {
      message.error('重命名失败：' + (err as Error).message);
    }
  };

  const removeDashboard = () => {
    modal.confirm({
      title: '删除仪表盘',
      content: '「' + (dashboard?.name ?? '') + '」和它里面的组件会一起删除，无法恢复。',
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      onOk: async () => {
        try {
          await deleteDashboard(dashboardId);
          await onChanged();
          navigate('/bases/' + baseId);
        } catch (err) {
          message.error('删除失败：' + (err as Error).message);
        }
      },
    });
  };

  /* ----- 组件级操作 ----- */

  const addWidget = async (type: WidgetType) => {
    if (tables.length === 0) {
      message.warning('这个数据空间还没有表，先建一张表再加组件');
      return;
    }
    const picked = defaultSource(type, tables);
    if (!picked) {
      message.warning('没有可用的字段');
      return;
    }
    const d = WIDGET_DEFAULTS[type];
    // 前端总是给一个不重叠的位置（合同里省略 layout 时的默认位置会和别的组件叠在一起）
    const spot = findFreeSpot(widgets.map((w) => posOf(w, positions)), d.w, d.h);
    try {
      const created = await createWidget(dashboardId, { type, source: picked.source, layout: spot });
      setWidgets((prev) => [...prev, created]);
      setConfigId(created.id);
      void dataRes.reload();
    } catch (err) {
      message.error('添加组件失败：' + (err as Error).message);
    }
  };

  const removeWidget = async (widget: Widget) => {
    try {
      await deleteWidget(widget.id);
      setWidgets((prev) => prev.filter((w) => w.id !== widget.id));
      setPositions((prev) => {
        const next = { ...prev };
        delete next[widget.id];
        return next;
      });
      if (configId === widget.id) setConfigId(null);
      void dataRes.reload();
    } catch (err) {
      message.error('删除组件失败：' + (err as Error).message);
    }
  };

  const onSaved = (updated: Widget) => {
    setWidgets((prev) => prev.map((w) => (w.id === updated.id ? updated : w)));
    void dataRes.reload();
  };

  const openDrill = (widget: Widget, extra: FilterNode | null, label: string) => {
    const item = dataById.get(widget.id);
    const global = item && 'filter' in item ? item.filter : null;
    setDrill(drillTarget(widget, global, extra, label));
  };

  const filtersSaved = () => {
    if (filterEditor && filterEditor !== 'new') filterSession.reset(filterEditor.id);
    void detail.reload(); void dataRes.reload();
  };

  /* ----- 渲染 ----- */

  if (detail.loading && !detail.data) {
    return <div className="h-full"><Loading label="正在加载仪表盘…" /></div>;
  }
  if (detail.errorObj && !detail.data) {
    return <div className="h-full"><LoadError message={detail.error ?? '加载失败'} onRetry={() => void detail.reload()} /></div>;
  }

  const configWidget = widgets.find((w) => w.id === configId) ?? null;
  const ordered = [...widgets].sort((a, b) => posOf(a, positions).y - posOf(b, positions).y || posOf(a, positions).x - posOf(b, positions).x);
  const drillTable = drill ? tableById.get(drill.tableId) : undefined;

  const renderCard = (w: Widget) => (
    <WidgetCard
      key={w.id}
      widget={w}
      item={dataById.get(w.id)}
      loading={dataRes.loading}
      editing={editing}
      canEdit={canEdit}
      table={tableById.get((w.source as { tableId?: string }).tableId ?? '')}
      timeZone={timeZone}
      onConfigure={() => {
        if (!canEdit) return;
        if (!editing) setEditing(true);
        setConfigId(w.id);
      }}
      onDelete={() => void removeWidget(w)}
      onRefresh={refresh}
      onDrill={(point) => openDrill(w, point.filter, point.label == null ? '未填写' : String(point.label))}
      onDrillFilter={(filter, label) => openDrill(w, filter, label)}
      onChooseFilter={setOpenFilterId}
    />
  );

  const addItems: MenuItem[] = (Object.keys(WIDGET_DEFAULTS) as WidgetType[]).map((type) => ({
    key: type,
    label: WIDGET_DEFAULTS[type].title,
    icon: TYPE_ICON[type],
  }));
  const addMenu = (
    <Dropdown menu={{ items: addItems, onClick: ({ key }) => void addWidget(key as WidgetType) }} trigger={['click']}>
      <Button icon={<PlusOutlined />}>添加组件</Button>
    </Dropdown>
  );

  return (
    <div className="h-full flex flex-col min-h-0 min-w-0">
      {/* 顶栏 48px：返回 + 名字 + 状态；右侧按查看 / 编辑态切换 */}
      <div className="mt-page-bar">
        <Button type="text" icon={<LeftOutlined />} aria-label="返回数据表" onClick={() => navigate('/bases/' + baseId)} />
        <span className="size-8 shrink-0 rounded-lg hidden sm:flex items-center justify-center bg-primary-weak text-primary"><DashboardOutlined /></span>
        {renaming && dashboard ? (
          <InlineNameInput initialValue={dashboard.name} label="仪表盘名" onCancel={() => setRenaming(false)} onSubmit={rename} />
        ) : <h1 className="mt-page-title min-w-0 max-w-[40%] truncate">{dashboard?.name}</h1>}
        {editing ? (
          <span className="hidden sm:inline text-xs text-warning bg-warning-weak rounded-sm px-1.5 py-0.5">编辑中</span>
        ) : (
          <span className="hidden sm:inline text-xs text-primary bg-primary-weak rounded-sm px-1.5 py-0.5">仪表盘</span>
        )}
        <div className="flex-1" />
        {editing ? (
          <>
            {dirty ? <span className="hidden sm:inline text-xs text-text-3">保存布局中…</span> : null}
            {!desktop && <span className="hidden sm:inline text-xs text-text-3">宽屏可拖动调整布局</span>}
            {addMenu}
            <Button type="primary" onClick={finishEditing}>完成</Button>
          </>
        ) : (
          <>
            <span className="hidden lg:inline text-xs text-text-3">{agoText(loadedAt) ? '刷新于 ' + agoText(loadedAt) : ''}</span>
            <Tooltip title="重新取数">
              <Button type="text" size="small" icon={<ReloadOutlined />} aria-label="刷新" loading={dataRes.loading} onClick={refresh} />
            </Tooltip>
            {dashboard && roleAtLeast(role,'admin') && <DailyReport key={"daily-" + dashboard.id} id={dashboard.id} widgets={widgets} />}
            {dashboard && <ReportLink key={"public-" + dashboard.id} path={'/dashboards/'+dashboard.id}
              options={widgets.filter(w => !['pivot', 'text'].includes(w.type) &&
                (w.type !== 'table' || (w.source as TableSource).fieldIds?.length)).map(w=>({value:w.id,label:w.title || w.type}))}
              filters={(detail.data?.filters ?? []).filter((f) => !!f.options?.length).map((f) => ({ value: f.id, label: f.label }))} />}
            {canEdit && <Button type="primary" icon={<EditOutlined />} onClick={() => setEditing(true)}>编辑</Button>}
            {canEdit && <Dropdown
              menu={{ items: [{ key: 'rename', icon: <EditOutlined />, label: '重命名' }, { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true }], onClick: ({ key }) => (key === 'rename' ? setRenaming(true) : removeDashboard()) }}
              trigger={['click']}
            >
              <Button type="text" size="small" icon={<MoreOutlined />} aria-label="更多" />
            </Dropdown>}
          </>
        )}
      </div>

      <DashboardFilterBar candidates={candidates} filters={detail.data?.filters ?? []} state={filterSession.state} tables={tables} widgets={widgets} editing={editing && canEdit && !!detail.data}
        onChange={filterSession.setValue} onEdit={setFilterEditor} onAdd={() => setFilterEditor('new')}
        openId={openFilterId} setOpenId={setOpenFilterId} />

      <div ref={canvasRef} className="flex-1 min-h-0 overflow-auto bg-bg p-4">
        {dataRes.errorObj && !dataRes.data ? (
          <LoadError message={dataRes.error ?? '加载失败'} onRetry={() => void dataRes.reload()} />
        ) : widgets.length === 0 ? (
          <div className="h-full flex flex-col items-center justify-center gap-3 text-text-3">
            <div className="text-sm">这个仪表盘还没有组件</div>
            {canEdit && addMenu}
          </div>
        ) : desktop ? (
          <div className="mt-dash-desktop" data-dashboard-layout="grid">
            <DashCanvas layout={layout} editing={editing} onLayoutChange={onLayoutChange} onDragStop={onStop} onResizeStop={onStop}>
              {ordered.map((w) => (
                <div key={w.id} className="h-full" data-type={w.type}>{renderCard(w)}</div>
              ))}
            </DashCanvas>
          </div>
        ) : (
          <div className="mt-dash-flow" data-dashboard-layout="flow" data-wide={canvasWidth >= 540}>
            {ordered.map((w) => (
              <div key={w.id} data-type={w.type}>{renderCard(w)}</div>
            ))}
          </div>
        )}
      </div>

      {filterEditor ? <DashboardFilterDrawer filters={detail.data?.filters} key={filterEditor === 'new' ? 'new' : filterEditor.id}
        dashboardId={dashboardId} filter={filterEditor === 'new' ? null : filterEditor} tables={tables} widgets={widgets}
        onClose={() => setFilterEditor(null)} onSaved={filtersSaved} /> : null}

      {configWidget ? (
        <WidgetConfigDrawer
          open
          widget={configWidget}
          tables={tables}
          timeZone={timeZone}
          filters={detail.data?.filters ?? []}
          filterState={filterSession.state}
          onClose={() => setConfigId(null)}
          onSaved={onSaved}
          onDelete={() => void removeWidget(configWidget)}
        />
      ) : null}

      <DrilldownDrawer target={drill} table={drillTable} timeZone={timeZone} onClose={() => setDrill(null)} />
    </div>
  );
}
