import { allowed, policyOf } from './permissions.js';
import type { ServerResponse } from 'node:http';
import type { Job, JobStatus } from '../src/api/exports.js';
import type { Field, FilterGroup, RecordItem, SortItem } from '../src/api/types.js';
import type { ViewEvent } from '../src/api/types-m2-views.js';
import { eventInRange, eventOfRecord } from '../src/shared/events.js';
import { buildIcs, ICS_MAX_WINDOW_EVENTS } from '../src/shared/ics.js';
import { encodeChoices, encodeLinkNames } from './import-codec.js';
import { machineText } from '../src/shared/format.js';
import { cellValueOf } from '../src/shared/fieldMeta.js';
import { liveFields, requireVisibleView, toRecord, viewVisibleToCurrentUser, type MockDb } from './db.js';
import { requestUser, type AuthedRequest } from './handlers-auth.js';
import { notificationsOf } from './handlers-automations.js';
import { runQuery, querySourceOfView } from './handlers-records.js';
import { queryRows } from './handlers-views.js';
import { emitJobs, emitNotifications } from './live.js';
import type { Router } from './router.js';
import { HttpError, badRequest, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/** 做完的导出：文件内容放在内存里（真后端落在 Storage） */
export interface MockJob extends Job {
  policyRevision?: number;
  /** mock 里只有挂 Base 的任务 */
  baseId: string;
  content: string | null;
}

const SYNC_ROWS = 10_000;
const MAX_ICS_DAYS = 3680;
const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const humanSize = (n: number) => (n < 1024 ? `${n} B` : n < 1024 * 1024 ? `${Math.round(n / 1024)} KB` : `${(n / 1024 / 1024).toFixed(1)} MB`);

const jobsOf = (db: MockDb, baseId: string) => db.jobs.filter((j) => j.baseId === baseId);

function csvCell(s: string): string {
  return /[",\r\n]/.test(s) ? '"' + s.replaceAll('"', '""') + '"' : s;
}

type ColumnConfig = { fieldOrder?: string[]; hiddenFieldIds?: string[] };

function exportColumns(db: MockDb, tableId: string, view: { config: ColumnConfig }, mode: unknown): Field[] {
  const all = liveFields(db, tableId);
  if (mode === 'all') return all;
  const hidden = new Set(view.config?.hiddenFieldIds ?? []);
  const order = view.config?.fieldOrder ?? [];
  return all.filter((f) => !hidden.has(f.id)).sort((a, b) => {
    const ia = order.indexOf(a.id);
    const ib = order.indexOf(b.id);
    return (ia === -1 ? 9999 : ia) - (ib === -1 ? 9999 : ib) || a.position - b.position;
  });
}

/** 把当前视图能看到的记录写成 CSV 文本（mock 两种格式都写 CSV，只看流程） */
function buildCsv(db: MockDb, tableId: string, viewId: string, body: Record<string, unknown>, timeZone: string): { header: string[]; lines: string[] } {
  const view = db.views.get(viewId);
  const columns = exportColumns(db, tableId, view as unknown as { config: ColumnConfig }, body.fields);
  const links = new Map<string, (ids: unknown[]) => string>();
  for (const field of columns) {
    const target = field.type === 'link' ? field.options?.tableId : null;
    if (!target) continue;
    const policy = policyOf(db, target);
    if (policy?.allowExport === false) throw new HttpError(403, 'FORBIDDEN', '当前角色不可导出关联表');
    const fields = liveFields(db, target);
    const primary = fields.find((f) => f.isPrimary);
    links.set(field.id, (ids) => {
      if (!primary || policy?.hiddenFieldIds.includes(primary.id)) return '';
      return encodeLinkNames(ids.flatMap((id) => {
        const row = db.records.get(String(id));
        if (!row || row.tableId !== target || db.deleted.has(row.id) || !allowed(fields, row, policy)) return [];
        return [String(row.data[primary.id] ?? '')];
      }));
    });
  }
  const source = querySourceOfView(db, viewId);
  const query: { filter?: FilterGroup | null; sort?: SortItem[]; limit: number; cursor?: string } = { limit: 1000 };
  if (body.filter !== undefined) query.filter = body.filter as FilterGroup | null;
  if (body.sort !== undefined) query.sort = body.sort as SortItem[];
  const rows: RecordItem[] = [];
  for (;;) {
    const page = runQuery(db, source, query);
    // 直接用查询结果（带读时派生值 derived，合同 D12：导出的 rollup = 当前计算值）
    rows.push(...page.records);
    if (!page.page.nextCursor || rows.length > SYNC_ROWS + 1000) break;
    query.cursor = page.page.nextCursor;
  }
  return {
    header: columns.map((f) => csvCell(f.name)),
    // 机器导出保持原值口径（合同 F1）：数字按精度写，不带货币 / 百分比等单位
    lines: rows.map((row) => columns.map((f) => {
      const value = cellValueOf(row, f);
      if (f.type === 'link') return csvCell(Array.isArray(value) ? links.get(f.id)?.(value) ?? '' : '');
      return csvCell(f.type === 'multiSelect' && Array.isArray(value)
        ? encodeChoices(f.options?.choices ?? [], value)
        : machineText(f, value, timeZone));
    }).join(',')),
  };
}

const fileStem = (db: MockDb, tableId: string, viewId: string): string => {
  const d = new Date();
  const ymd = `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, '0')}${String(d.getDate()).padStart(2, '0')}`;
  return `${db.tables.get(tableId)?.name ?? '表'}-${db.views.get(viewId)?.name ?? '视图'}-${ymd}`;
};

/**
 * 日历导出 .ics（合同 API-M5 §2.3）：和真后端同一套规则——只认日历视图、必须给区间、
 * 任一 92 天窗口超过 5000 个事件报 413 不截断、标题不可见 / 为空的事件跳过并计数。
 */
function buildIcsExport(db: MockDb, viewId: string, body: Record<string, unknown>, timeZone: string): { text: string; rows: number; skipped: number; from: string; to: string } {
  const view = db.views.get(viewId)!;
  if (view.type !== 'calendar') throw badRequest('只有日历视图能导出 .ics', { field: 'format' });
  const dayOf = (v: unknown, label: string, missing: string): string => {
    if (v === undefined || v === null || v === '') throw badRequest(missing, { field: label });
    // Date.parse('2026-02-30') 不是 NaN（V8 顺延成 3 月 2 日），要回头核对一遍
    if (typeof v !== 'string' || !DAY_RE.test(v) || Number.isNaN(Date.parse(v)) || new Date(v).toISOString().slice(0, 10) !== v) throw badRequest('日期格式应为 YYYY-MM-DD', { field: label });
    return v;
  };
  const from = dayOf(body.from, 'from', '导出 .ics 需要指定开始日期');
  const to = dayOf(body.to, 'to', '导出 .ics 需要指定结束日期');
  if (from > to) throw badRequest('不能早于 from', { field: 'to' });
  const span = Math.round((Date.parse(to) - Date.parse(from)) / 86_400_000);
  if (span > MAX_ICS_DAYS) throw badRequest(`一次最多导出 ${MAX_ICS_DAYS} 天（约 10 年）`, { field: 'to' });
  const { rows, fields, timeZone: tz } = queryRows(db, view, { filter: body.filter, timeZone });
  const cfg = view.config;
  // 列权限：queryRows 已经把隐藏列剔掉了；开始 / 结束 / 标题字段不可见时和真后端一样直接拒，而不是悄悄少导
  const allFields = liveFields(db, view.tableId);
  const startField = allFields.find((f) => f.id === cfg.startFieldId);
  if (!startField) throw badRequest('日历视图没有配置开始字段', { field: 'config.startFieldId' });
  if (!fields.includes(startField)) throw badRequest('开始日期字段不在可见范围内，无法导出日历', { field: 'format' });
  if (cfg.endFieldId && !fields.some((f) => f.id === cfg.endFieldId)) throw badRequest('结束日期字段不在可见范围内，无法导出日历', { field: 'format' });
  const titleIds = cfg.titleFieldIds?.length ? cfg.titleFieldIds : [cfg.displayFieldId ?? allFields.find((f) => f.isPrimary)?.id];
  // 多个标题字段任一可见就能导（标题只由可见的那几列拼成），和真后端 ics.rs check_visible 一致
  if (!titleIds.some((id) => id && fields.some((f) => f.id === id))) throw badRequest('标题字段不在可见范围内，无法导出日历', { field: 'format' });
  const eventFields = {
    startField,
    endField: fields.find((f) => f.id === cfg.endFieldId) ?? null,
    displayField: fields.find((f) => f.id === cfg.displayFieldId) ?? null,
    primaryField: fields.find((f) => f.isPrimary) ?? null,
    titleFields: (cfg.titleFieldIds ?? []).flatMap((id) => fields.filter((f) => f.id === id)),
    titleSeparator: cfg.titleSeparator ?? undefined,
  };
  const events: ViewEvent[] = [];
  const seen = new Set<string>();
  for (const row of rows) {
    const record = toRecord(row);
    if (seen.has(record.id)) continue;
    const event = eventOfRecord(record, eventFields, tz);
    if (!event || !eventInRange(event, from, to, tz)) continue;
    seen.add(record.id);
    events.push(event);
  }
  // 任一 92 天窗口超上限 → 明确报错，不截断
  for (let w = from; w <= to; ) {
    const wEnd = addDaysClamp(w, 91, to);
    if (events.filter((ev) => eventInRange(ev, w, wEnd, tz)).length > ICS_MAX_WINDOW_EVENTS) {
      throw new HttpError(413, 'EXPORT_TOO_LARGE', `${w} 到 ${wEnd} 之间超过 ${ICS_MAX_WINDOW_EVENTS} 个事件，请缩小区间或加筛选后再导出`, { from: w, to: wEnd, limit: ICS_MAX_WINDOW_EVENTS, reason: 'window' });
    }
    if (wEnd >= to) break;
    w = addDaysClamp(wEnd, 1, to);
  }
  const written = events.filter((ev) => ev.title.trim() !== '');
  return { text: buildIcs(written, view.name, tz, Date.now()), rows: written.length, skipped: events.length - written.length, from, to };
}

const addDaysClamp = (ymd: string, days: number, max: string): string => {
  const next = new Date(Date.UTC(Number(ymd.slice(0, 4)), Number(ymd.slice(5, 7)) - 1, Number(ymd.slice(8, 10)) + days));
  const s = `${String(next.getUTCFullYear()).padStart(4, '0')}-${String(next.getUTCMonth() + 1).padStart(2, '0')}-${String(next.getUTCDate()).padStart(2, '0')}`;
  return s > max ? max : s;
};

const contentDisposition = (name: string): string =>
  `attachment; filename="export.${name.endsWith('xlsx') ? 'xlsx' : name.endsWith('ics') ? 'ics' : 'csv'}"; filename*=UTF-8''${encodeURIComponent(name)}`;

const CONTENT_TYPES: Record<string, string> = {
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  ics: 'text/calendar; charset=utf-8',
  csv: 'text/csv; charset=utf-8',
};

function sendFile(res: ServerResponse, job: MockJob): void {
  const text = job.content ?? '';
  res.statusCode = 200;
  res.setHeader('Content-Type', CONTENT_TYPES[job.format ?? 'csv'] ?? CONTENT_TYPES.csv!);
  res.setHeader('Content-Disposition', contentDisposition(job.fileName));
  res.setHeader('X-Export-Rows', String(job.rows ?? 0));
  if (job.skipped && job.skipped.noTitle > 0) res.setHeader('X-Export-Skipped', String(job.skipped.noTitle));
  res.setHeader('X-Export-Job', job.id);
  res.end(job.format === 'csv' ? '\uFEFF' + text : text);
}

const toJob = (job: MockJob): Job => {
  const { content: _c, ...rest } = job;
  return rest;
};

function setStatus(db: MockDb, job: MockJob, status: JobStatus, patch: Partial<MockJob> = {}): void {
  Object.assign(job, patch, { status });
  if (status === 'running') job.startedAt = nowIso();
  if (status === 'done' || status === 'failed' || status === 'cancelled' || status === 'discarded') job.finishedAt = nowIso();
  emitJobs(db, job);
}

function notifyReady(db: MockDb, job: MockJob): void {
  notificationsOf(db).push({
    id: uuid7(db.clock()),
    userId: job.requestedBy.id ?? 'u-owner',
    baseId: job.baseId,
    automationId: '',
    runId: '',
    title: `导出完成：${job.fileName}`,
    body: job.format === 'ics'
      ? `${job.rows ?? 0} 个事件 · ${humanSize(job.size ?? 0)}${job.skipped && job.skipped.noTitle > 0 ? `，跳过 ${job.skipped.noTitle} 条（标题不可见或为空）` : ''}`
      : `${job.rows ?? 0} 行 · ${humanSize(job.size ?? 0)}`,
    tableId: null,
    recordId: null,
    kind: 'export_ready',
    actor: null,
    commentId: null,
    readAt: null,
    createdAt: nowIso(),
  });
  emitNotifications(db);
}

/** 异步：排队 → 进行中 → 做完（真后端是 worker 认领；这里 1.2 秒走完） */
function runAsync(db: MockDb, job: MockJob, content: string): void {
  setTimeout(() => setStatus(db, job, 'running', { progress: { processed: 0, total: null } }), 400);
  setTimeout(() => {
    setStatus(db, job, 'done', { content, rows: job.rows ?? 0, size: content.length, progress: { processed: job.rows ?? 0, total: job.rows ?? 0 } });
    notifyReady(db, job);
  }, 1200);
}

export function registerJobRoutes(r: Router, db: MockDb): void {
  r.post('/views/:viewId/export', async (req, res, params, _q, body) => {
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    const view = db.views.get(params.viewId!);
    if (!view || db.deleted.has(view.id)) throw notFound('视图');
    requireVisibleView(db, view);
    const policy=policyOf(db,view.tableId);
    if(policy?.allowExport===false) throw new HttpError(403,'FORBIDDEN','当前角色不可导出此表');
    const format = body.format === undefined ? 'csv' : body.format;
    if (format !== 'csv' && format !== 'xlsx' && format !== 'ics') throw badRequest('format 只能是 csv、xlsx 或 ics', { field: 'format' });
    if (body.fields !== undefined && body.fields !== 'visible' && body.fields !== 'all') throw badRequest('fields 只能是 visible 或 all', { field: 'fields' });
    if (body.timeZone !== undefined && typeof body.timeZone !== 'string') throw badRequest('timeZone 必须是字符串', { field: 'timeZone' });
    for (const key of Object.keys(body)) {
      if (!['format', 'fields', 'filter', 'sort', 'timeZone', 'async', 'from', 'to'].includes(key)) throw badRequest(`未知字段：${key}`, { field: key });
    }
    const user = requestUser(req as AuthedRequest, db);
    const timeZone = typeof body.timeZone === 'string' ? body.timeZone : 'Asia/Shanghai';
    const ics = format === 'ics' ? buildIcsExport(db, view.id, body, timeZone) : null;
    const { header, lines } = ics ? { header: [] as string[], lines: [] as string[] } : buildCsv(db, view.tableId, view.id, body, timeZone);
    const text = ics ? ics.text : [header.join(','), ...lines].join('\r\n') + '\r\n';
    const rows = ics ? ics.rows : lines.length;
    const job: MockJob = {
      id: uuid7(db.clock()),
      jobType: 'export', policyRevision:policy?.revision ?? 0,
      baseId: db.tables.get(view.tableId)!.baseId,
      tableId: view.tableId,
      viewId: view.id,
      fileName: `${fileStem(db, view.tableId, view.id)}.${format}`,
      requestedBy: { id: user.id, kind: 'user', name: user.name },
      status: 'queued',
      rows: null,
      progress: null,
      size: null,
      error: null,
      createdAt: nowIso(),
      startedAt: null,
      finishedAt: null,
      expiresAt: new Date(Date.now() + 7 * 86_400_000).toISOString(),
      format,
      fields: body.fields === 'all' ? 'all' : 'visible',
      range: ics ? { from: ics.from, to: ics.to } : null,
      skipped: ics ? { noTitle: ics.skipped } : null,
      content: null,
    };
    db.jobs.push(job);
    // CSV / .ics 且没要求异步：一万行以内直接给文件（和真后端一样留一行任务）
    if ((format === 'csv' || format === 'ics') && body.async !== true && rows <= SYNC_ROWS) {
      setStatus(db, job, 'done', { content: text, rows, size: text.length, progress: { processed: rows, total: rows } });
      sendFile(res, job);
      return;
    }
    job.rows = rows;
    emitJobs(db, job);
    sendJson(res, 202, toJob(job));
    runAsync(db, job, text);
  });

  const findJob = (id: string, kind?: string): MockJob => {
    const job = db.jobs.find((j) => j.id === id && (!kind || j.jobType === kind));
    if (!job) throw new HttpError(404, 'RESOURCE_NOT_FOUND', `${kind === 'import' ? '导入' : '导出'}任务不存在或已删除`);
    return job;
  };

  r.get('/exports/:id', async (_req, res, params) => {
    const job = findJob(params.id!, 'export');
    const view = job.viewId ? db.views.get(job.viewId) : undefined;
    if (view) requireVisibleView(db, view);
    sendJson(res, 200, toJob(job));
  });
  r.get('/exports/:id/file', async (_req, res, params) => {
    const job = findJob(params.id!, 'export');
    const view = job.viewId ? db.views.get(job.viewId) : undefined;
    if (view) requireVisibleView(db, view);
    if(!view || db.deleted.has(view.id)) throw notFound('视图');
    const policy=policyOf(db,view.tableId);
    if(policy?.allowExport===false || (job.policyRevision ?? 0)!==(policy?.revision ?? 0)) throw new HttpError(403,'FORBIDDEN','数据权限已变化');
    if (job.status !== 'done') throw new HttpError(409, 'EXPORT_NOT_READY', '文件还没生成好', { status: job.status });
    sendFile(res, job);
  });
  r.delete('/exports/:id', async (_req, res, params) => {
    const job = findJob(params.id!, 'export');
    if (job.viewId) {
      const view = db.views.get(job.viewId);
      if (!view || db.deleted.has(view.id)) throw notFound('视图');
      requireVisibleView(db, view);
    }
    if (job.status === 'queued' || job.status === 'running') setStatus(db, job, 'cancelled');
    else {
      // 做完的只删文件，行留着当日志（多出 fileDeletedAt）；其余状态什么都不做
      job.content = null;
      if (job.status === 'done') job.fileDeletedAt = nowIso();
    }
    sendNoContent(res);
  });
  r.get('/bases/:baseId/jobs', async (_req, res, params, query) => {
    if (query.has('limit') && !/^\d+$/.test(query.get('limit')!)) throw badRequest('limit 必须是整数', { field: 'limit' });
    const limit = query.has('limit') ? Math.min(200, Number(query.get('limit'))) : 50;
    const items = jobsOf(db, params.baseId!).filter((job) => {
      if (!job.viewId) return true;
      const view = db.views.get(job.viewId);
      return !!view && viewVisibleToCurrentUser(db, view);
    }).slice(-limit).reverse().map(toJob);
    sendJson(res, 200, { items });
  });
}
