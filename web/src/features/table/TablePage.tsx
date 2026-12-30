import { lazy, Suspense, useEffect, useState } from 'react';
import { TableOutlined } from '@ant-design/icons';
import { useLocation, useNavigate, useParams } from 'react-router';
import { ApiError } from '@/api/client';
import { getBase, getTable, type Table } from '@/api';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { TableShell } from './TableShell';
import { GridArea } from './GridArea';
import { EmptyTable } from './EmptyTable';
import { RecordDrawerProvider } from '@/features/record/RecordDrawerProvider';
import { NewTableModal } from './NewTableModal';
import { WebhookDrawer } from '@/features/webhook/WebhookDrawer';
import { useReportViewing } from '@/features/live/presence';
import { useLiveRefresh } from '@/features/live/useLive';
import { tableRefreshKeys } from '@/features/live/liveRefresh';
import { useWorkspacePreferences } from '@/features/bases/useWorkspacePreferences';
import { visitBase } from '@/features/bases/workspacePreferences';
import { LookupTablesProvider } from '@/shared/lookup';

const DashboardView = lazy(() => import('@/features/dashboard/DashboardView').then((m) => ({ default: m.DashboardView })));
const ImportPlanPage = lazy(() => import('@/features/importPlan/ImportPlanPage').then((m) => ({ default: m.ImportPlanPage })));
const AutomationEditor = lazy(() => import('@/features/automation/AutomationEditor').then((m) => ({ default: m.AutomationEditor })));
const ViewArea = lazy(() => import('@/features/view/ViewArea').then((m) => ({ default: m.ViewArea })));

/**
 * /bases/:baseId（无表时显示空状态，有表则跳到第一张表）
 * /bases/:baseId/:tableId/:viewId（应用主界面）
 * /bases/:baseId/dashboards/:dashboardId（仪表盘，M2）
 * /bases/:baseId/automations/:automationId（自动化编辑器，M3）
 */
export function TablePage() {
  const { baseId = '', tableId = '', viewId = '', dashboardId = '', automationId = '', planId = '' } = useParams();
  const navigate = useNavigate();
  const location = useLocation();
  const { update: updatePreferences } = useWorkspacePreferences();
  const baseRes = useResource(() => getBase(baseId), [baseId]);
  const tableRes = useResource(() => (tableId ? getTable(tableId) : Promise.resolve(null)), [tableId]);
  const [newTableOpen, setNewTableOpen] = useState(false);
  // 表菜单「Webhook」打开的抽屉；非空 = 打开的表 id
  const [webhookTableId, setWebhookTableId] = useState<string | null>(null);
  // 侧栏「自动化」列表的版本号：自动化增删改后 +1 让它重取
  const [automationVersion, setAutomationVersion] = useState(0);

  // 打开着哪张表就报「我在看」（30 秒一报，别人工具栏上的头像据此显示）
  useReportViewing(tableId || null);

  // 别人改了结构（新建 / 改名 / 删字段、视图、表、仪表盘、自动化）：侧栏、字段列、视图页签跟着变（合同 §7.4 软重取）
  useLiveRefresh((ev) => tableRefreshKeys(ev, baseId, tableId), (keys) => {
    if (keys.has('base')) void baseRes.reload();
    if (keys.has('table')) void tableRes.reload();
    if (keys.has('automations')) setAutomationVersion((v) => v + 1);
  }, 300, `${baseId}:${tableId}`);

  const tables = baseRes.data?.tables ?? [];
  const dashboards = baseRes.data?.dashboards ?? [];
  const table = tableRes.data;
  useEffect(() => {
    const id = baseRes.data?.base.id;
    if (id && id === baseId) updatePreferences((prefs) => visitBase(prefs, id));
  }, [baseId, baseRes.data?.base.id, updatePreferences]);
  const view = table?.views.find((v) => v.id === viewId) ?? null;
  const tableGone = ApiError.is(tableRes.errorObj) && tableRes.errorObj.code === 'RESOURCE_NOT_FOUND';

  const goFirst = (list: Table[]) => {
    const first = list.find((item) => item.views.length > 0);
    if (first?.views[0]) navigate(`/bases/${baseId}/${first.id}/${first.views[0].id}`, { replace: true });
    else navigate(`/bases/${baseId}`, { replace: true });
  };

  // 没有 tableId：有表就去第一张；表不存在（被删）：也回退
  useEffect(() => {
    if (!baseRes.data) return;
    if (!tableId) {
      // 在仪表盘里（或 Base 下什么都没有）时不跳转
      if (!dashboardId && !automationId && !planId && tables.some((item) => item.views.length > 0)) goFirst(tables);
      return;
    }
    if (tableGone) goFirst(tables);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [baseRes.data, tableGone, tableId]);

  // 有表但没有有效 viewId：跳到第一个视图（只在表的路由上；从表页切到仪表盘 / 自动化时 viewId 为空，
  // 上一张表的 tableRes 数据还没清掉，不能拿它往回跳）。带上原来的查询串：?record=<id> 的深链接不能弄丢
  useEffect(() => {
    // 必须确认 table 就是 URL 里那张表：换了表的一瞬间 tableRes 还是上一张表的数据，
    // 拿它去找新 viewId 必然找不到，会把刚点开的表弹回上一张（侧栏永远停在第一张表）
    if (tableId && table && table.id === tableId && !view) {
      const v = table.views[0];
      if (v) navigate({ pathname: `/bases/${baseId}/${table.id}/${v.id}`, search: location.search }, { replace: true });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [table?.id, table?.views, tableId, viewId]);

  const refreshTables = async () => {
    await baseRes.reload();
  };
  const reloadTable = async () => {
    await Promise.all([tableRes.reload(), baseRes.reload()]);
  };

  const refreshAutomations = async () => {
    setAutomationVersion((v) => v + 1);
    await baseRes.reload();
  };

  const handleTableDeleted = async (deletedId: string) => {
    const detail = await getBase(baseId).catch(() => null);
    await baseRes.reload();
    if (deletedId === tableId) goFirst(detail?.tables ?? []);
  };

  const handleCreated = (created: Table) => {
    void refreshTables();
    const v = created.views[0];
    navigate(`/bases/${baseId}/${created.id}/${v?.id ?? ''}`);
  };

  if (baseRes.error && !baseRes.data) {
    return (
      <div className="h-full">
        <LoadError message={baseRes.error} onRetry={() => void baseRes.reload()} />
      </div>
    );
  }
  if (!baseRes.data) {
    return (
      <div className="h-full">
        <Loading />
      </div>
    );
  }

  const base = baseRes.data.base;
  const showView = table && view && !tableRes.error;

  return (
    <LookupTablesProvider tables={tables.map((t) => table?.id === t.id ? table : t)}>
    <TableShell
      base={base}
      tables={tables}
      dashboards={dashboards}
      currentTableId={tableId}
      currentDashboardId={dashboardId}
      onNewTable={() => setNewTableOpen(true)}
      onTablesChanged={refreshTables}
      onTableDeleted={handleTableDeleted}
      onDashboardsChanged={refreshTables}
      onWebhooks={setWebhookTableId}
      currentAutomationId={automationId}
      currentPlanId={planId}
      automationVersion={automationVersion}
      onAutomationsChanged={refreshAutomations}
    >
      <Suspense fallback={<Loading />}>
        {planId ? (
          <ImportPlanPage key={planId} baseId={baseId} planId={planId} tables={tables} onChanged={refreshAutomations} />
        ) : automationId ? (
          <AutomationEditor key={automationId} baseId={baseId} automationId={automationId} tables={tables} onChanged={refreshAutomations} onDeleted={() => void refreshTables()} />
        ) : dashboardId ? (
          <DashboardView key={dashboardId} baseId={baseId} dashboardId={dashboardId} dashboards={dashboards} onChanged={refreshTables} />
        ) : showView ? (
          // 记录抽屉由各视图共用：网格双击行号、看板卡片、日历 / 甘特的事件都从这里打开
          <RecordDrawerProvider key={view.id} table={table}>
            {view.type === 'grid' ? (
              <GridArea key={view.id} table={table} setTable={tableRes.setData} reloadTable={reloadTable} viewId={view.id} />
            ) : (
              <ViewArea key={view.id} table={table} view={view} setTable={tableRes.setData} reloadTable={reloadTable} />
            )}
          </RecordDrawerProvider>
        ) : table && table.views.length === 0 ? (
          <div className="flex-1 flex flex-col items-center justify-center gap-2 text-center bg-bg px-6" data-no-visible-views>
            <span className="size-12 rounded-xl bg-panel-3 flex items-center justify-center text-xl text-text-4"><TableOutlined /></span>
            <div className="text-text-2 font-medium">没有可访问的视图</div>
            <div className="max-w-md text-sm text-text-3">请联系管理员调整视图可见角色。表的字段与记录权限仍按数据权限设置。</div>
          </div>
        ) : tableRes.loading ? (
          <Loading />
        ) : tableRes.error && !tableGone ? (
          <LoadError message={tableRes.error} onRetry={() => void tableRes.reload()} />
        ) : tables.length > 0 && tables.every((item) => item.views.length === 0) ? (
          <div className="flex-1 flex flex-col items-center justify-center gap-2 text-center bg-bg px-6" data-no-visible-views>
            <span className="size-12 rounded-xl bg-panel-3 flex items-center justify-center text-xl text-text-4"><TableOutlined /></span>
            <div className="text-text-2 font-medium">没有可访问的视图</div>
            <div className="max-w-md text-sm text-text-3">请联系管理员调整视图可见角色。表的字段与记录权限仍按数据权限设置。</div>
          </div>
        ) : (
          <EmptyTable onNewTable={() => setNewTableOpen(true)} />
        )}
      </Suspense>
      <NewTableModal open={newTableOpen} baseId={baseId} onCancel={() => setNewTableOpen(false)} onCreated={handleCreated} />
      <WebhookDrawer tableId={webhookTableId} open={webhookTableId !== null} onClose={() => setWebhookTableId(null)} />
    </TableShell>
    </LookupTablesProvider>
  );
}
