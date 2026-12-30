import type { AnchorHealth, AuditAnchorPage, AuditLogItem, AuditStatus, ExternalCheck } from '../src/api/audit.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import { HttpError, sendJson } from './util.js';

/** 合同 API-M10 §1 审计链的内存实现：一份状态、几个锚点。没有真的链，够画页面。 */

interface MockAudit {
  status: AuditStatus;
  anchors: AuditAnchorPage['anchors'];
}

const hex = (seed: number, len = 64) => {
  let s = '';
  for (let i = 0; i < len; i += 1) s += ((seed * (i + 7) * 2654435761) >>> (i % 16)).toString(16).slice(-1).padStart(1, '0')[0]!;
  return s;
};

const emptyChain = (chain: string) => ({ chain, seq: 0, head: '00', verifiedSeq: 0, verifiedHead: '00', ok: 0, purged: 0, released: 0, brokenTotal: 0, broken: [], unlinked: 0, lastVerifiedAt: '0001-01-01T00:00:00Z' });

const fresh = (): MockAudit => {
  const now = new Date().toISOString();
  const heads: Record<string, { seq: number; head: string }> = {};
  const chains = ['record_revision', 'app_setting_log', 'mcp_call', 'llm_call', 'audit_log'].map((chain, i) => {
    const seq = [128, 6, 412, 57, 23][i]!;
    const h = hex(i + 1);
    heads[chain] = { seq, head: h };
    return { ...emptyChain(chain), seq, head: h, verifiedSeq: seq, verifiedHead: h, ok: seq - (i === 0 ? 2 : 0), purged: i === 0 ? 2 : 0, lastVerifiedAt: now };
  });
  const anchor: AnchorHealth = { latestSeq: 2, latestAt: now, pending: false, overdue: false, sinks: ['objectLock', 'dingtalk'], unpublished: 0, error: null };
  return {
    status: { chains, full: true, checkedAt: now, ok: true, error: null, anchor, external: null, reconcile: { checkedAt: now, records: 128, gapTotal: 0, gaps: [], error: null } },
    anchors: [2, 1].map((seq) => ({
      seq,
      heads,
      prevHash: hex(seq + 10),
      hash: hex(seq + 20),
      createdAt: now,
      published: seq === 2 ? [{ sink: 'objectLock', at: now }, { sink: 'dingtalk', at: now }] : [{ sink: 'objectLock', at: now }],
    })),
  };
};

const store = new WeakMap<MockDb, MockAudit>();
const auditOf = (db: MockDb): MockAudit => {
  let s = store.get(db);
  if (!s) {
    s = fresh();
    store.set(db, s);
  }
  return s;
};

export function registerAuditRoutes(r: Router, db: MockDb): void {
  const admin = (req: AuthedRequest) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) === null) throw new HttpError(403, 'FORBIDDEN', '只有管理员能看审计链');
  };

  r.get('/audit/status', async (req: AuthedRequest, res) => {
    admin(req);
    sendJson(res, 200, auditOf(db).status);
  });

  r.get('/audit/verify', async (req: AuthedRequest, res, _params, query) => {
    admin(req);
    for (const k of query.keys()) if (!['full', 'external'].includes(k)) throw new HttpError(400, 'VALIDATION_FAILED', `${k}：不认识的查询参数`);
    const s = auditOf(db);
    const external = query.get('external') === '1';
    const now = new Date().toISOString();
    const check: ExternalCheck | null = external
      ? { ok: true, checkedAt: now, compared: s.anchors.length, mismatched: [], missing: [], extra: [], error: null }
      : s.status.external;
    s.status = { ...s.status, full: query.get('full') === '1', checkedAt: now, external: check };
    sendJson(res, 200, s.status);
  });

  r.get('/audit/anchors', async (req: AuthedRequest, res, _params, query) => {
    admin(req);
    const s = auditOf(db);
    const limit = Number(query.get('limit') ?? 50);
    const before = query.get('cursor') ? Number(query.get('cursor')) : null;
    const all = s.anchors.filter((a) => before === null || a.seq < before).slice(0, limit);
    sendJson(res, 200, { anchors: all, nextCursor: null });
  });

  r.get('/audit/logs', async (req: AuthedRequest, res, _params, query) => {
    admin(req);
    for (const k of query.keys()) if (!['baseId', 'actorId', 'actorKind', 'action', 'targetType', 'since', 'until', 'limit', 'cursor'].includes(k)) throw new HttpError(400, 'VALIDATION_FAILED', `${k}：不认识的查询参数`);
    const all = sampleLogs(db);
    const want = (k: string) => query.get(k);
    const filtered = all.filter((l) => (!want('action') || l.action === want('action')) && (!want('targetType') || l.targetType === want('targetType')) && (!want('baseId') || l.baseId === want('baseId')));
    const limit = Math.min(Number(want('limit') ?? 50), 200);
    const offset = want('cursor') ? Number(want('cursor')) : 0;
    const items = filtered.slice(offset, offset + limit);
    sendJson(res, 200, { items, nextCursor: offset + limit < filtered.length ? String(offset + limit) : null });
  });}

/** 几条样例：够看页面长什么样；baseId 取库里第一个 Base，没有就当系统级 */
function sampleLogs(db: MockDb): AuditLogItem[] {
  const base = [...db.bases.values()][0];
  const me = [...db.auth.users.values()][0];
  const t = (minAgo: number) => new Date(Date.now() - minAgo * 60_000).toISOString();
  const actor = { id: me?.id ?? null, kind: 'user', name: me?.name ?? null };
  const src = { ip: '127.0.0.1', userAgent: 'mock', requestId: 'mock-req-0000000000000001' };
  return [
    { id: 'log-1', createdAt: t(2), baseId: base?.id ?? null, baseName: base?.name ?? null, actor, action: 'create', targetType: 'table', targetId: 'tbl-new', targetName: '客户台账', before: null, after: { name: '客户台账', description: '' }, source: src, requestId: src.requestId },
    { id: 'log-2', createdAt: t(9), baseId: base?.id ?? null, baseName: base?.name ?? null, actor, action: 'update', targetType: 'field', targetId: 'fld-1', targetName: '金额', before: { isRequired: false }, after: { isRequired: true }, source: src, requestId: src.requestId },
    { id: 'log-3', createdAt: t(31), baseId: null, baseName: null, actor, action: 'role_change', targetType: 'member', targetId: 'u-2', targetName: '王小明', before: { role: 'viewer' }, after: { role: 'editor' }, source: src, requestId: src.requestId },
    { id: 'log-4', createdAt: t(75), baseId: null, baseName: null, actor: { id: null, kind: 'user', name: null }, action: 'login_failed', targetType: 'user', targetId: null, targetName: 'someone@example.com', before: null, after: null, source: { ip: '10.0.0.9', userAgent: 'curl' }, requestId: null },
    { id: 'log-5', createdAt: t(140), baseId: base?.id ?? null, baseName: base?.name ?? null, actor, action: 'delete', targetType: 'view', targetId: 'vw-9', targetName: '旧的看板', before: { name: '旧的看板', config: { filter: '{}' } }, after: null, source: src, requestId: src.requestId },
    { id: 'log-6', createdAt: t(61 * 24), baseId: null, baseName: null, actor, action: 'update', targetType: 'setting', targetId: null, targetName: 'general.defaultTz,retention.historyDays', before: null, after: { changedPaths: ['general.defaultTz', 'retention.historyDays'] }, source: src, requestId: src.requestId },
  ];
}