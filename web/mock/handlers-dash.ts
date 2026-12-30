import type { Router } from './router.js';
import type { MockDb } from './db.js';
import {
  createDashboard, createWidget, dashboardData, deleteDashboard, deleteWidget, listDashboards,
  renameDashboard, requireBase, requireDashboard, requireWidget, saveLayout, updateWidget, widgetsOf,
} from './dash-store.js';
import { badRequest, isObject, sendJson, sendNoContent } from './util.js';
import type { DashboardFilterInput } from '../src/api/types-m2-dash.js';
import { cascadeOptions, createFilter, decodeFilterState, deleteFilter, filtersOf, patchFilter } from './dashboard-filter-store.js';

/**
 * 合同 §2.7 仪表盘端点的内存实现。数据在 dash-store.ts 里，这里只做路由与请求体的形状检查。
 * 错误统一抛 HttpError，由 plugin.ts 的中间件转成 { error: { code, message, details } }。
 */
export function registerDashboardRoutes(router: Router, db: MockDb): void {
  const body = (v: unknown): Record<string, unknown> => {
    if (!isObject(v)) throw badRequest('请求体必须是 JSON 对象');
    return v;
  };

  /* ----- 仪表盘 ----- */

  router.get('/bases/:baseId/dashboards', async (_req, res, params) => {
    requireBase(db, params.baseId!);
    sendJson(res, 200, { items: listDashboards(db, params.baseId!) });
  });

  router.post('/bases/:baseId/dashboards', async (_req, res, params, _query, raw) => {
    const created = createDashboard(db, params.baseId!, body(raw).name);
    sendJson(res, 201, created);
  });

  router.get('/dashboards/:dashboardId', async (_req, res, params) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    sendJson(res, 200, { dashboard, widgets: widgetsOf(db, dashboard.id), filters: filtersOf(db, dashboard.id) });
  });

  router.get('/dashboards/:dashboardId/filters', async (_req, res, params) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    sendJson(res, 200, { items: filtersOf(db, dashboard.id) });
  });
  router.post('/dashboards/:dashboardId/filters', async (_req, res, params, _query, raw) => {
    const input = { value: null, appliesTo: { mode: 'all' }, required: false, ...body(raw) } as unknown as DashboardFilterInput;
    sendJson(res, 201, createFilter(db, params.dashboardId!, input));
  });
  router.patch('/filters/:id', async (_req, res, params, _query, raw) => {
    sendJson(res, 200, patchFilter(db, params.id!, body(raw) as Partial<DashboardFilterInput>));
  });
  router.delete('/filters/:id', async (_req, res, params) => {
    deleteFilter(db, params.id!);
    sendNoContent(res);
  });

  router.patch('/dashboards/:dashboardId', async (_req, res, params, _query, raw) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    const input = body(raw);
    if (input.name !== undefined) renameDashboard(db, dashboard, input.name);
    sendJson(res, 200, dashboard);
  });

  router.delete('/dashboards/:dashboardId', async (_req, res, params) => {
    deleteDashboard(db, requireDashboard(db, params.dashboardId!));
    sendNoContent(res);
  });

  /* ----- 组件 ----- */

  router.post('/dashboards/:dashboardId/filter-options', async (_req,res,params,_query,raw)=>{
    sendJson(res,200,cascadeOptions(db,params.dashboardId!,body(raw) as import('../src/api/types-m2-dash.js').DashboardFilterState));
  });
  router.post('/dashboards/:dashboardId/widgets', async (_req, res, params, _query, raw) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    sendJson(res, 201, createWidget(db, dashboard, body(raw)));
  });

  router.patch('/widgets/:widgetId', async (_req, res, params, _query, raw) => {
    const widget = requireWidget(db, params.widgetId!);
    sendJson(res, 200, updateWidget(db, widget, body(raw)));
  });

  router.delete('/widgets/:widgetId', async (_req, res, params) => {
    deleteWidget(db, requireWidget(db, params.widgetId!));
    sendNoContent(res);
  });

  router.add('PUT', '/dashboards/:dashboardId/layout', async (_req, res, params, _query, raw) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    const input = body(raw);
    if (!Array.isArray(input.layout)) throw badRequest('layout 必须是数组', { field: 'layout' });
    sendJson(res, 200, { items: saveLayout(db, dashboard, input.layout) });
  });

  /* ----- 数据 ----- */

  router.get('/dashboards/:dashboardId/data', async (_req, res, params, query) => {
    const dashboard = requireDashboard(db, params.dashboardId!);
    sendJson(res, 200, { widgets: dashboardData(db, dashboard, decodeFilterState(query.get('f')), query.get('timeZone') ?? 'Asia/Shanghai') });
  });
}
