/**
 * T3 入站 Webhook 的 mock（合同 API-M12）。**关键语义以真库测试为准**
 * （crates/mt-api/tests/t3_inbound_webhook.rs），这里只是开发时点页面用；已知偏差：
 * - 签名是对 JSON.stringify(body) 重序列化后的文本算的，不是原始请求字节；
 * - 64 KB 上限按字符串长度（字符数）算，不按字节；
 * - 限频按端点计、不分 IP，也没把「验过凭据才计数」做全；
 * - 收件只留内存、不按保留期清理；凭据明文存在内存里以便校验。
 */
import { createHmac, createHash, randomBytes } from 'node:crypto';
import type { IncomingMessage } from 'node:http';
import type { HookField, HookMode } from '../src/api/types-m12-hooks.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import { identity } from './permissions.js';
import { automationStoreOf, enqueueWebhook, type StoredAutomation } from './handlers-automations.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/** T3 入站 Webhook（合同 API-M12）：端点凭据只存 mock 里以便校验；收件去重按 (端点, 事件号) */
export interface MockHookEndpoint {
  endpointId: string;
  automationId: string;
  mode: HookMode;
  /** bearer：完整令牌 mthk_…；signature：签名密钥 */
  credential: string;
  status: 'enabled' | 'disabled';
  version: number;
  createdBy: string;
  createdAt: string;
  rotatedAt: string | null;
  disabledAt: string | null;
}

interface HookStore {
  /** automationId → 端点（一条自动化最多一个） */
  endpoints: Map<string, MockHookEndpoint>;
  /** `${endpointId}\n${eventId}` → { hash, receiptNo } */
  receipts: Map<string, { hash: string; receiptNo: string }[]>;
  /** endpointId → 最近一分钟的受理时刻 */
  rate: Map<string, number[]>;
}

const stores = new WeakMap<MockDb, HookStore>();
const storeOf = (db: MockDb): HookStore => {
  let s = stores.get(db);
  if (!s) {
    s = { endpoints: new Map(), receipts: new Map(), rate: new Map() };
    stores.set(db, s);
  }
  return s;
};

export const HOOK_MOCK_CONSTS = { MAX_BODY_BYTES: 64 * 1024, RATE_PER_MIN: 120, RATE_WINDOW_MS: 60_000, TIMESTAMP_WINDOW_SECS: 300 } as const;

const sha256 = (s: string) => createHash('sha256').update(s).digest('hex');
const newToken = () => randomBytes(32).toString('base64url');
const hookClosed = (message = '入站端点已停用或自动化已撤回，不再接收') => new HttpError(403, 'HOOK_CLOSED', message);
const credentialInvalid = (reason: string, message: string) => new HttpError(401, 'HOOK_CREDENTIAL_INVALID', message, { reason });

function requireEditor(db: MockDb): string {
  const userId = identity.getStore();
  const role = userId ? db.auth.members.get(userId)?.role : undefined;
  if (!userId || !(role === 'editor' || role === 'admin' || role === 'owner')) throw new HttpError(403, 'FORBIDDEN', '需要编辑权限');
  return userId;
}

function automationOf(db: MockDb, id: string): StoredAutomation {
  const a = automationStoreOf(db).automations.get(id) as StoredAutomation | undefined;
  if (!a || a.deletedAt) throw notFound('自动化');
  return a;
}

/** 发布版触发器里声明的入站字段（真实后端：每次发布同步端点快照，等价） */
function publishedFields(a: StoredAutomation): HookField[] | null {
  if (!a.live || a.live.trigger.type !== 'webhook_received') return null;
  const c = a.live.trigger.config as unknown as { fields?: HookField[]; retentionDays?: number };
  return Array.isArray(c.fields) ? c.fields : [];
}

function endpointOf(db: MockDb, automationId: string): MockHookEndpoint {
  const ep = storeOf(db).endpoints.get(automationId);
  if (!ep) throw notFound('入站端点');
  return ep;
}

function endpointOut(db: MockDb, ep: MockHookEndpoint, a: StoredAutomation) {
  const user = db.auth.users.get(ep.createdBy);
  const c = a.live!.trigger.config as unknown as { retentionDays?: number };
  return {
    endpointId: ep.endpointId, automationId: ep.automationId, mode: ep.mode, status: ep.status, version: ep.version,
    fields: publishedFields(a) ?? [], retentionDays: c.retentionDays ?? 7, path: `/api/v1/public/hooks/${ep.endpointId}`,
    createdAt: ep.createdAt, rotatedAt: ep.rotatedAt, disabledAt: ep.disabledAt, createdBy: { id: ep.createdBy, name: user?.name ?? null },
  };
}

const newCredential = (mode: HookMode) => (mode === 'bearer' ? `mthk_${newToken()}` : newToken());

/** 生成或重新启用：同一自动化只有一个端点，重复生成 = 换凭据、版本 +1 */
function upsertEndpoint(db: MockDb, a: StoredAutomation, mode: HookMode, userId: string) {
  const s = storeOf(db);
  const ts = nowIso(db.clock());
  const existing = s.endpoints.get(a.id);
  const ep: MockHookEndpoint = {
    endpointId: existing?.endpointId ?? uuid7(db.clock()), automationId: a.id, mode, credential: newCredential(mode),
    status: 'enabled', version: (existing?.version ?? 0) + 1, createdBy: existing?.createdBy ?? userId,
    createdAt: existing?.createdAt ?? ts, rotatedAt: existing ? ts : null, disabledAt: null,
  };
  s.endpoints.set(a.id, ep);
  return ep;
}

function header(req: IncomingMessage, name: string): string | null {
  const h = req.headers as Record<string, unknown>;
  const hit = Object.keys(h).find((k) => k.toLowerCase() === name);
  const v = hit ? h[hit] : undefined;
  return typeof v === 'string' ? v : null;
}

export function registerHookRoutes(r: Router, db: MockDb): void {
  /* ---------- 管理面（editor 以上；合同 API-M12 §3） ---------- */
  r.post('/automations/:id/hook-endpoint', async (_req, res, params, _q, body) => {
    const userId = requireEditor(db);
    const a = automationOf(db, params.id!);
    if (!a.live) throw new HttpError(409, 'AUTOMATION_NOT_PUBLISHED', '先发布自动化，再建入站端点');
    if (!publishedFields(a)) throw badRequest('只有「收到 Webhook」触发器的自动化才能建入站端点', { field: 'trigger' });
    const input = isObject(body) ? body : {};
    if (Object.keys(input).some((k) => k !== 'mode')) throw badRequest('不认识的字段', { field: Object.keys(input).find((k) => k !== 'mode') });
    const mode = input.mode;
    if (mode !== 'bearer' && mode !== 'signature') throw badRequest('mode 只能是 bearer 或 signature', { field: 'mode' });
    const ep = upsertEndpoint(db, a, mode, userId);
    sendJson(res, 201, { ...endpointOut(db, ep, a), credential: ep.credential });
  });

  r.get('/automations/:id/hook-endpoint', async (_req, res, params) => {
    requireEditor(db);
    const a = automationOf(db, params.id!);
    sendJson(res, 200, endpointOut(db, endpointOf(db, a.id), a));
  });

  r.post('/automations/:id/hook-endpoint/rotate', async (_req, res, params, _q, body) => {
    requireEditor(db);
    const a = automationOf(db, params.id!);
    const ep = endpointOf(db, a.id);
    if (body !== undefined && body !== null) throw badRequest('轮换不接受参数');
    if (ep.status === 'disabled') throw hookClosed('入站端点已停用，先重新启用再轮换凭据');
    ep.credential = newCredential(ep.mode);
    ep.version += 1;
    ep.rotatedAt = nowIso(db.clock());
    sendJson(res, 201, { endpointId: ep.endpointId, version: ep.version, credential: ep.credential });
  });

  r.delete('/automations/:id/hook-endpoint', async (_req, res, params) => {
    requireEditor(db);
    const a = automationOf(db, params.id!);
    const ep = endpointOf(db, a.id);
    if (ep.status === 'enabled') {
      ep.status = 'disabled';
      ep.disabledAt = nowIso(db.clock());
      // 凭据同时作废：和真实后端一样，之后拿旧凭据来是 401
      ep.credential = newCredential(ep.mode);
    }
    sendNoContent(res);
  });

  /* ---------- 公开收件（匿名；合同 API-M12 §4） ---------- */
  r.post('/public/hooks/:endpointId', async (req, res, params, _q, body) => {
    const raw = JSON.stringify(body ?? null);
    if (raw.length > HOOK_MOCK_CONSTS.MAX_BODY_BYTES) throw new HttpError(413, 'PAYLOAD_TOO_LARGE', '请求体超过 64 KB');
    const s = storeOf(db);
    const ep = [...s.endpoints.values()].find((x) => x.endpointId === params.endpointId);
    if (!ep) throw notFound('入站端点');
    const a = automationStoreOf(db).automations.get(ep.automationId) as StoredAutomation | undefined;

    // 1) 凭据：按端点模式验，不降级、不看 Cookie / 个人令牌
    let signedEvent: string | null = null;
    if (ep.mode === 'bearer') {
      const auth = header(req, 'authorization');
      if (auth === null) throw credentialInvalid('missing', '缺少凭据：Authorization: Bearer <令牌>');
      const presented = auth.replace(/^\s*bearer\s+/i, '');
      if (presented !== ep.credential) throw credentialInvalid('mismatch', '凭据不对');
    } else {
      const ts = header(req, 'x-mt-timestamp') ?? '';
      const event = header(req, 'x-mt-event-id') ?? '';
      const sig = header(req, 'x-mt-signature') ?? '';
      if (!ts || !event || !sig) throw credentialInvalid('missing', '缺少签名头：X-Mt-Timestamp / X-Mt-Event-Id / X-Mt-Signature');
      const secs = Number(ts);
      if (!Number.isInteger(secs)) throw credentialInvalid('bad_timestamp', 'X-Mt-Timestamp 必须是 Unix 秒');
      if (Math.abs(Math.floor(Date.now() / 1000) - secs) > HOOK_MOCK_CONSTS.TIMESTAMP_WINDOW_SECS) throw credentialInvalid('timestamp_expired', '签名已过期');
      const input = `${ts}\n${event}\n${raw}`;
      const expected = `sha256=${createHmac('sha256', ep.credential).update(input).digest('hex')}`;
      if (sig !== expected) throw credentialInvalid('mismatch', '签名不对');
      signedEvent = event;
    }

    // 2) 端点 / 自动化此刻还开着吗
    if (ep.status === 'disabled' || !a || a.deletedAt || !a.live || !a.active || a.live.trigger.type !== 'webhook_received') throw hookClosed();

    // 3) 限流：端点每分钟 120 次
    const nowMs = Date.now();
    const recent = (s.rate.get(ep.endpointId) ?? []).filter((t) => nowMs - t < HOOK_MOCK_CONSTS.RATE_WINDOW_MS);
    if (recent.length >= HOOK_MOCK_CONSTS.RATE_PER_MIN) throw new HttpError(429, 'RATE_LIMIT_EXCEEDED', '请求太频繁，请稍后再试');
    recent.push(nowMs);
    s.rate.set(ep.endpointId, recent);

    // 4) 正文：eventId + 声明字段
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象', { field: '(body)' });
    const eventId = body.eventId;
    if (typeof eventId !== 'string' || !eventId) throw badRequest('缺少事件号 eventId（字符串）', { field: 'body.eventId' });
    if ([...eventId].length > 200 || [...eventId].some((ch) => ch.charCodeAt(0) < 32)) throw badRequest('事件号不能超过 200 个字符、不能含控制字符', { field: 'body.eventId' });
    if (signedEvent !== null && signedEvent !== eventId) throw credentialInvalid('event_mismatch', '签名头里的事件号与正文不一致');
    const fields = publishedFields(a)!;
    for (const key of Object.keys(body)) {
      if (key !== 'eventId' && !fields.some((f) => f.name === key)) throw badRequest(`没有声明的字段：${key}`, { field: `body.${key}` });
    }
    const minimal: Record<string, unknown> = {};
    for (const f of fields) {
      const v = body[f.name];
      if (v === undefined) {
        if (f.required) throw badRequest(`${f.name}：必填字段没有填`, { field: `body.${f.name}` });
        continue;
      }
      const ok = f.type === 'string' ? typeof v === 'string' && [...v].length <= (f.maxLength ?? 1000) : f.type === 'number' ? typeof v === 'number' && Number.isFinite(v) : typeof v === 'boolean';
      if (!ok) throw badRequest(`${f.name}：要的是${f.type === 'string' ? '字符串' : f.type === 'number' ? '数字' : '布尔值'}`, { field: `body.${f.name}` });
      minimal[f.name] = v;
    }

    // 5) 去重 + 入队：同事件同内容 → 原受理号；同号异内容 → 409
    const hash = sha256(raw);
    const key = `${ep.endpointId}\n${eventId}`;
    const prior = (s.receipts.get(key) ?? []).at(-1);
    if (prior) {
      if (prior.hash === hash) {
        sendJson(res, 202, { receipt: prior.receiptNo, duplicate: true });
        return;
      }
      throw new HttpError(409, 'HOOK_EVENT_CONFLICT', '这个事件号已经受理过，但内容和上次不一样；换一个事件号再发');
    }
    const receiptNo = uuid7(db.clock());
    const run = enqueueWebhook(db, a.id, { eventId, receiptNo, body: minimal });
    if (!run) throw hookClosed();
    s.receipts.set(key, [...(s.receipts.get(key) ?? []), { hash, receiptNo }]);
    sendJson(res, 202, { receipt: receiptNo, duplicate: false });
  });
}
