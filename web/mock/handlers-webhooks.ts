import process from 'node:process';
import type { CellValue, Field, RecordItem } from '../src/api/types.js';
import type { DeliveryStatus, OutgoingRequest, Webhook, WebhookDelivery, WebhookOp } from '../src/api/webhooks.js';
import { machineText } from '../src/shared/format.js';
import { scanTemplate } from '../src/features/webhook/webhookModel.js';
import { liveFields, liveRecords, toRecord, type MockDb } from './db.js';
import type { Router } from './router.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/**
 * 合同 §3 出站 Webhook 的内存实现：配置的增删改 + 投递日志。
 * 真后端的扇出在 drain 里、投递在 worker 里；这里记录一写入就扇出，投递用定时器模拟：
 * 地址里带 fail → 500（不再重试），带 down → 网络错误（按 retries 重试），其它 → 200。
 */
interface StoredWebhook extends Webhook {
  secret: string | null;
  deletedAt: string | null;
}

interface Store {
  webhooks: Map<string, StoredWebhook>;
  deliveries: Map<string, WebhookDelivery>;
  /** 还没发完的投递对应的载荷 */
  payloads: Map<string, EventPayload>;
}

interface EventPayload {
  event: { op: string; occurredAt: string; tableId: string; tableName: string; actor: { id: string | null; kind: string }; changedFieldIds: string[] };
  recordId: string | null;
  before: RecordItem | null;
  after: RecordItem | null;
}

const stores = new WeakMap<MockDb, Store>();
const storeOf = (db: MockDb): Store => {
  let s = stores.get(db);
  if (!s) {
    s = { webhooks: new Map(), deliveries: new Map(), payloads: new Map() };
    stores.set(db, s);
  }
  return s;
};

const OPS: readonly WebhookOp[] = ['insert', 'update', 'delete'];
const METHODS = ['POST', 'PUT', 'PATCH'];
const STATUSES: readonly DeliveryStatus[] = ['pending', 'sending', 'success', 'failed', 'skipped'];
const DEFAULT_LIMIT = 50;
const MAX_LIMIT = 200;
const TIME_ZONE = 'Asia/Shanghai';

/* ---------- 读取 ---------- */

function tableOf(db: MockDb, id: string) {
  const t = db.tables.get(id);
  if (!t || db.deleted.has(id)) throw notFound('表');
  return t;
}

const publicOf = ({ secret: _secret, deletedAt: _deletedAt, ...w }: StoredWebhook): Webhook => w;

function liveWebhooks(db: MockDb, tableId: string): StoredWebhook[] {
  return [...storeOf(db).webhooks.values()]
    .filter((w) => w.tableId === tableId && !w.deletedAt)
    .sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id));
}

function webhookOf(db: MockDb, id: string): StoredWebhook {
  const w = storeOf(db).webhooks.get(id);
  if (!w || w.deletedAt) throw notFound('Webhook');
  return w;
}

/* ---------- 校验（与后端同口径，错误带 details.field） ---------- */

function requireString(v: unknown, field: string, label: string, max: number): string {
  if (typeof v !== 'string' || !v.trim()) throw badRequest(`${label}不能为空`, { field });
  const s = v.trim();
  if (s.length > max) throw badRequest(`${label}最多 ${max} 个字符`, { field });
  return s;
}

function assertNameFree(db: MockDb, tableId: string, name: string, exceptId?: string): void {
  if (liveWebhooks(db, tableId).some((w) => w.name === name && w.id !== exceptId)) {
    throw new HttpError(409, 'DUPLICATE_VALUE', `已经有一个叫「${name}」的 Webhook`, { field: 'name' });
  }
}

function cleanOps(v: unknown): WebhookOp[] {
  const list = Array.isArray(v) ? v : [];
  if (list.length === 0) throw badRequest('至少选一种触发时机', { field: 'ops' });
  list.forEach((x, i) => {
    if (!OPS.includes(x as WebhookOp)) throw badRequest(`ops[${i}] 不是 insert / update / delete`, { field: `ops[${i}]` });
  });
  return [...new Set(list)] as WebhookOp[];
}

function cleanMethod(v: unknown): string {
  const m = typeof v === 'string' && v.trim() ? v.trim().toUpperCase() : 'POST';
  if (!METHODS.includes(m)) throw badRequest('method 只能是 POST / PUT / PATCH', { field: 'method' });
  return m;
}

function cleanHeaders(v: unknown): Record<string, string> {
  if (v === undefined || v === null) return {};
  if (!isObject(v)) throw badRequest('headers 必须是对象', { field: 'headers' });
  const entries = Object.entries(v);
  if (entries.length > 20) throw badRequest('最多 20 个 Header', { field: 'headers' });
  for (const [k, val] of entries) {
    if (typeof val !== 'string') throw badRequest(`headers.${k} 必须是字符串`, { field: `headers.${k}` });
    if (val.length > 1000) throw badRequest(`headers.${k} 超过 1000 个字符`, { field: `headers.${k}` });
  }
  return Object.fromEntries(entries) as Record<string, string>;
}

function cleanTemplate(v: unknown): string | null {
  if (v === undefined || v === null) return null;
  if (typeof v !== 'string') throw badRequest('bodyTemplate 必须是字符串', { field: 'bodyTemplate' });
  if (v.length > 64 * 1024) throw badRequest('bodyTemplate 太长（上限 64 KB）', { field: 'bodyTemplate' });
  if (!v.trim()) return null;
  const scan = scanTemplate(v);
  if (scan.error) throw badRequest(`bodyTemplate：${scan.error}`, { field: 'bodyTemplate' });
  return v;
}

function cleanRetries(v: unknown): number {
  if (v === undefined || v === null) return 3;
  if (typeof v !== 'number' || !Number.isInteger(v) || v < 0 || v > 5) throw badRequest('retries 在 0–5 之间', { field: 'retries' });
  return v;
}

function cleanSecret(v: unknown): string | null {
  if (v === undefined || v === null) return null;
  if (typeof v !== 'string') throw badRequest('secret 必须是字符串', { field: 'secret' });
  if (v.length > 256) throw badRequest('secret 最多 256 个字符', { field: 'secret' });
  return v === '' ? null : v;
}

function cleanFieldIds(db: MockDb, tableId: string, v: unknown): string[] | null {
  if (v === undefined || v === null) return null;
  if (!Array.isArray(v) || v.some((x) => typeof x !== 'string')) throw badRequest('fieldIds 必须是字符串数组', { field: 'fieldIds' });
  if (v.length === 0) return null;
  const known = new Set(liveFields(db, tableId).map((f) => f.id));
  const unknown = v.filter((id) => !known.has(id));
  if (unknown.length) throw badRequest(`fieldIds 里有 ${unknown.length} 个不属于这张表的字段`, { field: 'fieldIds', unknown });
  return [...v];
}

export function hostIsPrivate(host: string): boolean {
  const h = host.toLowerCase().replace(/^\[|\]$/g, '');
  if (h === 'localhost' || h.endsWith('.localhost') || h.endsWith('.local') || h.endsWith('.internal') || h.endsWith('.home.arpa')) return true;
  if (h === '::1' || h === '::' || /^f[cd]/.test(h) || /^fe[89ab]/.test(h) || h.startsWith('::ffff:')) return true;
  const m = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(h);
  if (!m) return false;
  const a = Number(m[1]);
  const b = Number(m[2]);
  return a === 0 || a === 10 || a === 127 || (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127);
}

export const allowPrivate = () => ['1', 'true', 'yes', 'on'].includes((process.env.MT_WEBHOOK_ALLOW_PRIVATE ?? '').toLowerCase());

function cleanUrl(v: unknown): string {
  if (typeof v !== 'string' || !v.trim()) throw badRequest('填要推送到的地址', { field: 'url' });
  const url = v.trim();
  if (url.length > 2048) throw badRequest('url 最多 2048 个字符', { field: 'url' });
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    throw badRequest('地址要以 http:// 或 https:// 开头', { field: 'url' });
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') throw badRequest('只支持 http / https', { field: 'url' });
  if (hostIsPrivate(u.hostname) && !allowPrivate()) {
    throw new HttpError(422, 'WEBHOOK_TARGET_REJECTED', `${u.hostname} 是内网或本机地址，默认不往这推。确需推送请在服务端设 MT_WEBHOOK_ALLOW_PRIVATE=true`, { field: 'url', host: u.hostname });
  }
  return url;
}

/* ---------- 扇出与模拟投递 ---------- */

function resolveKey(key: string, p: EventPayload, fields: Field[]): string {
  if (key === 'recordId') return p.recordId ?? '';
  const [head, ...rest] = key.split('.');
  let cur: unknown;
  if (head === 'record') {
    cur = p.after ?? p.before;
  } else if (head === 'event') {
    cur = p.event;
  } else {
    const f = fields.find((x) => x.id === key);
    if (!f) return '';
    const v = (p.after?.data[key] ?? p.before?.data[key] ?? null) as CellValue;
    // 模板里的字段值按原值口径渲染（与真后端 display_text 一致，不带货币 / 百分比等单位）
    return machineText(f, v, TIME_ZONE);
  }
  for (const part of rest) cur = isObject(cur) ? cur[part] : undefined;
  return cur === null || cur === undefined ? '' : String(cur);
}

function renderBody(template: string, p: EventPayload, fields: Field[]): string {
  return template.replace(/\{\{(.*?)\}\}/g, (_m, raw: string) => resolveKey(String(raw).trim(), p, fields));
}

function enqueue(db: MockDb, w: StoredWebhook, op: WebhookOp | null, payload: EventPayload): WebhookDelivery {
  const s = storeOf(db);
  const d: WebhookDelivery = {
    id: uuid7(db.clock()), webhookId: w.id, eventId: uuid7(db.clock()), recordId: payload.recordId, op, status: 'pending', attempts: 0,
    request: null, responseStatus: null, responseBody: null, error: null, ms: null, createdAt: nowIso(db.clock()),
  };
  s.deliveries.set(d.id, d);
  s.payloads.set(d.id, payload);
  simulate(db, d.id, 500);
  return d;
}

function simulate(db: MockDb, id: string, delayMs: number): void {
  setTimeout(() => {
    const s = storeOf(db);
    const d = s.deliveries.get(id);
    const payload = s.payloads.get(id);
    if (!d || !payload || d.status !== 'pending') return;
    const w = s.webhooks.get(d.webhookId);
    if (!w || w.deletedAt || !w.active) {
      d.status = 'skipped';
      d.finishedAt = nowIso(db.clock());
      s.payloads.delete(id);
      return;
    }
    // 认领
    d.status = 'sending';
    d.attempts += 1;
    const headers = { ...w.headers };
    if (!Object.keys(headers).some((k) => k.toLowerCase() === 'content-type')) headers['content-type'] = 'application/json';
    const request: OutgoingRequest = { method: w.method, url: w.url, headers, body: w.bodyTemplate ? renderBody(w.bodyTemplate, payload, liveFields(db, w.tableId)) : JSON.stringify(payload) };
    d.request = request;
    d.ms = 40 + Math.floor(Math.random() * 300);
    setTimeout(() => {
      const cur = s.deliveries.get(id);
      if (!cur || cur.status !== 'sending') return;
      const target = w.url.toLowerCase();
      if (target.includes('down')) {
        cur.error = '连接失败：mock 模拟的网络错误';
        cur.status = cur.attempts <= w.retries ? 'pending' : 'failed';
      } else if (target.includes('fail')) {
        cur.responseStatus = 500;
        cur.responseBody = '{"error":"mock failure"}';
        cur.status = 'failed';
      } else {
        cur.responseStatus = 200;
        cur.responseBody = '{"ok":true}';
        cur.status = 'success';
      }
      if (cur.status === 'pending') {
        cur.nextAttemptAt = nowIso(db.clock() + 1000);
        simulate(db, id, 1000);
      } else {
        cur.finishedAt = nowIso(db.clock());
        delete cur.nextAttemptAt;
        s.payloads.delete(id);
      }
    }, 200);
  }, delayMs);
}

/** 记录写入后由 handlers-records 调用：同表、启用、op 匹配、字段白名单有交集的各排一条投递 */
export function fanOutWebhooks(db: MockDb, tableId: string, op: WebhookOp, changedFieldIds: string[], before: RecordItem | null, after: RecordItem | null): void {
  const table = db.tables.get(tableId);
  const rec = after ?? before;
  if (!table || !rec) return;
  const payload: EventPayload = {
    event: { op, occurredAt: nowIso(db.clock()), tableId, tableName: table.name, actor: { id: rec.createdBy || null, kind: 'user' }, changedFieldIds },
    recordId: rec.id,
    before,
    after,
  };
  for (const w of liveWebhooks(db, tableId)) {
    const only = w.fieldIds;
    if (!w.active || !w.ops.includes(op)) continue;
    if (only && !changedFieldIds.some((id) => only.includes(id))) continue;
    enqueue(db, w, op, payload);
  }
}

/* ---------- 路由 ---------- */

export function registerWebhookRoutes(router: Router, db: MockDb): void {
  const s = storeOf(db);
  const body = (v: unknown): Record<string, unknown> => {
    if (!isObject(v)) throw badRequest('请求体必须是 JSON 对象');
    return v;
  };

  router.get('/tables/:tableId/webhooks', async (_req, res, params) => {
    tableOf(db, params.tableId!);
    sendJson(res, 200, { items: liveWebhooks(db, params.tableId!).map(publicOf) });
  });

  router.post('/tables/:tableId/webhooks', async (_req, res, params, _query, raw) => {
    const tableId = params.tableId!;
    tableOf(db, tableId);
    const input = body(raw);
    const name = requireString(input.name, 'name', '名称', 100);
    assertNameFree(db, tableId, name);
    const secret = cleanSecret(input.secret);
    const w: StoredWebhook = {
      id: uuid7(db.clock()), tableId, name, ops: cleanOps(input.ops ?? OPS), fieldIds: cleanFieldIds(db, tableId, input.fieldIds), url: cleanUrl(input.url),
      method: cleanMethod(input.method), headers: cleanHeaders(input.headers), bodyTemplate: cleanTemplate(input.bodyTemplate), secret, hasSecret: secret !== null,
      retries: cleanRetries(input.retries), active: typeof input.active === 'boolean' ? input.active : true,
      createdAt: nowIso(db.clock()), updatedAt: nowIso(db.clock()), deletedAt: null,
    };
    s.webhooks.set(w.id, w);
    sendJson(res, 201, publicOf(w));
  });

  router.patch('/webhooks/:id', async (_req, res, params, _query, raw) => {
    const current = webhookOf(db, params.id!);
    const input = body(raw);
    const w = { ...current };
    const disableOnly = input.active === false && Object.keys(input).length === 1;
    if (input.name !== undefined) {
      const name = requireString(input.name, 'name', '名称', 100);
      assertNameFree(db, w.tableId, name, w.id);
      w.name = name;
    }
    if (input.ops !== undefined) w.ops = cleanOps(input.ops);
    // 三态：没传 = 不变，null = 清空
    if (!disableOnly) w.fieldIds = cleanFieldIds(db, w.tableId, input.fieldIds === undefined ? w.fieldIds : input.fieldIds);
    if (input.url !== undefined) w.url = cleanUrl(input.url);
    if (input.method !== undefined) w.method = cleanMethod(input.method);
    if (input.headers !== undefined) w.headers = cleanHeaders(input.headers);
    if (input.bodyTemplate !== undefined) w.bodyTemplate = cleanTemplate(input.bodyTemplate);
    if (input.secret !== undefined) {
      w.secret = cleanSecret(input.secret);
      w.hasSecret = w.secret !== null;
    }
    if (input.retries !== undefined) w.retries = cleanRetries(input.retries);
    if (input.active !== undefined) {
      if (typeof input.active !== 'boolean') throw badRequest('active 必须是布尔值', { field: 'active' });
      w.active = input.active;
    }
    if (!disableOnly || current.active) w.updatedAt = nowIso(db.clock());
    s.webhooks.set(w.id, w);
    sendJson(res, 200, publicOf(w));
  });

  router.delete('/webhooks/:id', async (_req, res, params) => {
    const w = webhookOf(db, params.id!);
    w.deletedAt = nowIso(db.clock());
    for (const d of s.deliveries.values()) {
      if (d.webhookId === w.id && d.status === 'pending') {
        d.status = 'skipped';
        d.finishedAt = nowIso(db.clock());
        delete d.nextAttemptAt;
      }
    }
    sendNoContent(res);
  });

  router.post('/webhooks/:id/test', async (_req, res, params) => {
    const w = webhookOf(db, params.id!);
    const latest = liveRecords(db, w.tableId).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))[0] ?? null;
    const after = latest ? toRecord(latest) : null;
    const payload: EventPayload = {
      event: { op: 'test', occurredAt: nowIso(db.clock()), tableId: w.tableId, tableName: db.tables.get(w.tableId)?.name ?? '', actor: { id: after?.createdBy ?? null, kind: 'user' }, changedFieldIds: [] },
      recordId: after?.id ?? null,
      before: null,
      after,
    };
    sendJson(res, 202, { deliveryId: enqueue(db, w, null, payload).id });
  });

  router.get('/webhooks/:id/deliveries', async (_req, res, params, query) => {
    const w = webhookOf(db, params.id!);
    for (const key of query.keys()) {
      if (!['limit', 'cursor', 'status'].includes(key)) throw badRequest(`未知参数：${key}`, { field: key });
    }
    let limit = DEFAULT_LIMIT;
    const rawLimit = query.get('limit');
    if (rawLimit !== null) {
      limit = Number(rawLimit);
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LIMIT) throw badRequest(`limit 在 1–${MAX_LIMIT} 之间`, { field: 'limit' });
    }
    const status = query.get('status');
    if (status !== null && !STATUSES.includes(status as DeliveryStatus)) throw badRequest('status 只能是 pending / sending / success / failed / skipped', { field: 'status' });
    const cursor = query.get('cursor');
    if (cursor !== null && !/^[^\s.]+\.[0-9a-zA-Z-]+$/.test(cursor)) throw badRequest('cursor 无效', { field: 'cursor' });

    const all = [...s.deliveries.values()]
      .filter((d) => d.webhookId === w.id && (status === null || d.status === status))
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt) || b.id.localeCompare(a.id));
    let start = 0;
    if (cursor) {
      const [at, id] = cursor.split('.') as [string, string];
      const idx = all.findIndex((d) => d.createdAt === decodeURIComponent(at) && d.id === id);
      if (idx < 0) throw badRequest('cursor 无效', { field: 'cursor' });
      start = idx + 1;
    }
    const page = all.slice(start, start + limit);
    const last = page[page.length - 1];
    sendJson(res, 200, { deliveries: page, nextCursor: last && start + limit < all.length ? `${encodeURIComponent(last.createdAt)}.${last.id}` : null });
  });
}
