import type { RecordItem } from '../src/api/types';
import { isDeleted, liveFields, type MockDb, type MockRevision } from './db.js';
import { allowed, policyOf } from './permissions.js';
import type { Router } from './router.js';
import { HttpError, badRequest, isObject, notFound, sendJson, sendNoContent } from './util.js';

const retention = 7 * 86400 * 1000;

export function registerPreviewRoutes(router: Router, db: MockDb) {
  router.get('/auth/push', async (_req, res) => sendJson(res, 200, { key: null }));
  router.put('/auth/push', async (_req, res, _params, _query, body) => {
    if (!isObject(body) || typeof body.endpoint !== 'string' || body.enable !== false) {
      throw badRequest('预览环境未配置浏览器推送', { field: 'endpoint' });
    }
    sendNoContent(res);
  });

  // 这几项需要真实的迁移包签发服务或报表渲染进程，界面也会提示。
  const unavailable = async () => { throw new HttpError(501, 'PREVIEW_UNAVAILABLE', '该操作需要连接真实服务'); };
  router.get('/bases/:id/archive', unavailable);
  router.post('/archives/restore', unavailable);
  router.get('/dashboards/:id/daily/:day/pdf', unavailable);

  router.get('/tables/:id/events', async (_req, res, params, query) => {
    const tableId = params.id!;
    for (const key of query.keys()) {
      if (!['ops', 'since', 'limit'].includes(key)) throw badRequest('未知参数', { field: key });
    }
    const limit = Number(query.get('limit') || '200');
    if (!Number.isInteger(limit) || limit < 1 || limit > 1000) throw badRequest('limit 必须为 1–1000', { field: 'limit' });
    const ops = query.get('ops') ? query.get('ops')!.split(',') : undefined;
    if (ops?.some((op) => !['insert', 'update', 'delete'].includes(op))) throw badRequest('操作类型无效', { field: 'ops' });
    const since = query.get('since');
    if (!db.tables.has(tableId) || isDeleted(db, tableId)) throw notFound('表');
    const oldest = db.clock() - retention;
    const list = [...db.history]
      .flatMap(([id, rows]) => db.records.get(id)?.tableId === tableId ? rows : [])
      .filter((row) => Date.parse(row.occurredAt) >= oldest)
      .sort((a, b) => a.occurredAt.localeCompare(b.occurredAt));
    const start = since ? list.findIndex((e) => e.id === since) + 1 : 0;
    if (since && start === 0) throw new HttpError(400, 'CURSOR_INVALID', '事件游标无效', { field: 'since' });
    const policy = policyOf(db, tableId);
    const fields = liveFields(db, tableId);
    const hidden = new Set(policy?.hiddenFieldIds);
    const project = (row: RecordItem | null) => row && ({
      ...row, data: Object.fromEntries(Object.entries(row.data).filter(([id]) => !hidden.has(id))),
    });
    // 与实服一致，游标依据按操作类型筛选后的原始页面。行权限看记录的当前状态。
    if (policy?.rowMode === 'none') return sendJson(res, 200, { events: [], nextCursor: null });
    const restricted = policy && (policy.rowMode === 'filter' || hidden.size || policy.readOnlyFieldIds.length);
    const page: MockRevision[] = [];
    for (let i = start; i < list.length && page.length <= limit; i++) {
      const event = list[i]!;
      if (!ops?.length || ops.includes(event.op)) page.push(event);
    }
    const events = [];
    for (const { fields: changes, version: _, event: { before, after, source }, ...event } of page.slice(0, limit)) {
      if (restricted) {
        const row = db.records.get(event.recordId);
        if (!row || isDeleted(db, row.id) || !allowed(fields, row, policy)) continue;
      }
      const changedFieldIds = changes.map((field) => field.fieldId).filter((id) => !hidden.has(id));
      events.push({ ...event, tableId, before: project(before), after: project(after), source, changedFieldIds });
    }
    sendJson(res, 200, { events, nextCursor: page.length > limit ? page[limit - 1]!.id : null });
  });
}
