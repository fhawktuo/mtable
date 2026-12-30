import { allowed, rules, type Policy } from './permissions.js';
import { liveFields, liveRecords } from './db.js';
import { validateFilter } from '../src/shared/filterEval.js';
import type { Role } from '../src/api/auth.js';
import type { Invite, InviteInfo, Member } from '../src/api/members.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import {
  currentUser,
  emailOk,
  mockMe,
  nameOk,
  passwordOk,
  requestUser,
  roleOf,
  setSessionCookie,
  type AuthedRequest,
  type MockInvite,
  type MockUser,
} from './handlers-auth.js';
import { HttpError, badRequest, isObject, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/** 合同 API-M4 §2 成员与邀请的内存实现 */

const ROLES: readonly Role[] = ['viewer', 'commenter', 'editor', 'admin', 'owner'];
const roleAtLeast = (role: Role | null | undefined, min: Role): boolean => role != null && ROLES.indexOf(role) >= ROLES.indexOf(min);
const isRole = (v: unknown): v is Role => typeof v === 'string' && (ROLES as readonly string[]).includes(v);

const ADMIN_ONLY = () => new HttpError(403, 'FORBIDDEN', '只有管理员能做这件事');
const OWNERS_ONLY = () => new HttpError(403, 'ADMIN_REQUIRED', '只有所有者能管理所有者');
const GONE = () => new HttpError(404, 'INVITE_UNAVAILABLE', '这条邀请链接不存在、已经用过或过期了');

interface InviteRow extends MockInvite {
  validDays: number;
}

const usable = (inv: MockInvite): boolean => !inv.acceptedAt && !inv.revokedAt && Date.parse(inv.expiresAt) > Date.now();
const inviteUrl = (token: string): string => `http://mtable.mock/invite/${token}`;
const newToken = () => Array.from({ length: 43 }, () => Math.floor(Math.random() * 36).toString(36)).join('');

function memberOut(db: MockDb, userId: string, viewerRole: Role | null): Member {
  const u = db.auth.users.get(userId)!;
  const m = db.auth.members.get(userId)!;
  return { userId, name: u.name, email: roleAtLeast(viewerRole, 'admin') ? u.email : null, role: m.role, joinedAt: m.joinedAt };
}

const membersOut = (db: MockDb, viewerRole: Role | null) => ({
  members: [...db.auth.members.keys()].map((uid) => memberOut(db, uid, viewerRole)).sort((a, b) => a.joinedAt.localeCompare(b.joinedAt)),
});

const inviteOut = ({ token: _token, validDays: _d, ...inv }: InviteRow, withUrl = false): Invite => ({ ...inv, url: withUrl ? inviteUrl(_token) : null });

function findUsable(db: MockDb, key: { id?: string; token?: string }): InviteRow | undefined {
  for (const inv of db.auth.invites.values() as IterableIterator<InviteRow>) {
    const hit = key.token ? inv.token === key.token : inv.id === key.id;
    if (hit && usable(inv)) return inv;
  }
  return undefined;
}

function needAdmin(req: AuthedRequest, db: MockDb): { me: MockUser; myRole: Role } {
  const me = requestUser(req, db);
  const myRole = roleOf(db, me.id);
  if (myRole === null || !roleAtLeast(myRole, 'admin')) throw ADMIN_ONLY();
  return { me, myRole };
}

export function registerMemberRoutes(r: Router, db: MockDb): void {
  r.get('/members/candidates', async (_req, res, _params, q) => {
    const ids = q.get('ids')?.split(',');
    const offset = Math.max(0, Number(q.get('offset') ?? 0));
    const limit = Math.min(100, Number(q.get('limit') ?? 30));
    const items = membersOut(db, null).members.filter((m) => (!ids || ids.includes(m.userId)) &&
      m.name.toLowerCase().includes((q.get('q') ?? '').toLowerCase())).map((m) => ({ id: m.userId, name: m.name }));
    sendJson(res, 200, { items: items.slice(offset, offset + limit), more: items.length > offset + limit });
  });
  r.get('/bases/:baseId/permissions', async (req, res, params) => {
    needAdmin(req, db);
    sendJson(res, 200, { items: [...rules(db).values()].filter((p) => db.tables.get(p.tableId)?.baseId === params.baseId) });
  });
  function validate(req: AuthedRequest, base: string, p: Policy) {
    const { myRole } = needAdmin(req, db);
    if (!p || !isRole(p.role) || roleAtLeast(p.role, myRole)) throw ADMIN_ONLY();
    const fields = liveFields(db, p.tableId);
    if (db.tables.get(p.tableId)?.baseId !== base || !['all', 'filter', 'none'].includes(p.rowMode) ||
        [...p.hiddenFieldIds, ...p.readOnlyFieldIds].some((id) => !fields.some((f) => f.id === id)) ||
        p.hiddenFieldIds.some((id) => p.readOnlyFieldIds.includes(id)) ||
        (p.rowMode === 'filter') !== !!p.filter?.children.length ||
        validateFilter(p.filter, fields.filter((f) => !p.hiddenFieldIds.includes(f.id)))) throw badRequest('权限设置不合法');
    return fields;
  }
  r.put('/bases/:baseId/permissions', async (req, res, params, _q, body) => {
    const p = body as Policy;
    validate(req, params.baseId!, p);
    const key = p.tableId + '/' + p.role;
    if ((rules(db).get(key)?.revision ?? 0) !== p.revision) throw new HttpError(409, 'WRITE_CONFLICT', '权限已被修改，请重新加载');
    const saved = { ...p, revision: p.revision + 1 };
    rules(db).set(key, saved);
    sendJson(res, 200, saved);
  });
  r.post('/bases/:baseId/permissions/preview', async (req, res, params, _q, body) => {
    const { policy, userId } = body as { policy: Policy; userId: string };
    const fields = validate(req, params.baseId!, policy);
    if (roleOf(db, userId) !== policy.role) throw ADMIN_ONLY();
    sendJson(res, 200, { count: liveRecords(db, policy.tableId).filter((r) => allowed(fields, r, policy, userId)).length });
  });
  r.get('/members', async (req: AuthedRequest, res) => {
    const me = requestUser(req, db);
    sendJson(res, 200, membersOut(db, roleOf(db, me.id)));
  });

  r.patch('/members/:userId', async (req: AuthedRequest, res, params, _query, body) => {
    const { me, myRole } = needAdmin(req, db);
    const b = isObject(body) ? body : {};
    if (!isRole(b.role)) throw badRequest('角色不对', { field: 'role' });
    const uid = params.userId ?? '';
    const cur = db.auth.members.get(uid);
    if (!cur) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '这个人不是空间成员');
    if (cur.role === 'owner') throw OWNERS_ONLY();
    if (b.role === 'owner' && myRole !== 'owner') throw OWNERS_ONLY();
    const owners = [...db.auth.members.values()].filter((m) => m.role === 'owner').length;
    if (uid === me.id && myRole === 'owner' && owners <= 1 && b.role !== 'owner') throw new HttpError(409, 'LAST_OWNER', '空间至少要留一个所有者');
    db.auth.members.set(uid, { ...cur, role: b.role });
    sendJson(res, 200, membersOut(db, roleOf(db, me.id)));
  });

  r.delete('/members/:userId', async (req: AuthedRequest, res, params) => {
    const uid = params.userId ?? '';
    const cur = db.auth.members.get(uid);
    if (!cur) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '这个人不是空间成员');
    if (uid !== requestUser(req, db).id) {
      const { myRole } = needAdmin(req, db);
      if (cur.role === 'owner' || (cur.role === 'admin' && myRole !== 'owner')) throw myRole === 'owner' ? OWNERS_ONLY() : ADMIN_ONLY();
    }
    if (cur.role === 'owner') throw new HttpError(409, 'LAST_OWNER', '所有者不能退出空间');
    db.auth.members.delete(uid);
    for (const [recordId, watchers] of db.watches) {
      watchers.delete(uid);
      if (!watchers.size) db.watches.delete(recordId);
    }
    sendNoContent(res);
  });

  r.get('/invites', async (req: AuthedRequest, res) => {
    needAdmin(req, db);
    const items = [...(db.auth.invites.values() as IterableIterator<InviteRow>)].filter(usable).map((inv) => inviteOut(inv));
    sendJson(res, 200, { items });
  });

  r.post('/invites', async (req: AuthedRequest, res, _params, _query, body) => {
    const { myRole } = needAdmin(req, db);
    const b = isObject(body) ? body : {};
    if (!isRole(b.role)) throw badRequest('角色不对', { field: 'role' });
    if (b.role === 'owner' && myRole !== 'owner') throw OWNERS_ONLY();
    let email: string | null = null;
    if (b.email !== undefined && b.email !== null && b.email !== '') {
      if (!emailOk(b.email)) throw badRequest('邮箱格式不对', { field: 'email' });
      email = b.email.trim().toLowerCase();
    }
    const days = b.expiresInDays === undefined ? 7 : Number(b.expiresInDays);
    if (!Number.isInteger(days) || days < 1 || days > 30) throw badRequest('有效期 1–30 天', { field: 'expiresInDays' });
    const now = Date.now();
    const inv: InviteRow = {
      id: uuid7(now),
      role: b.role,
      email,
      createdAt: new Date(now).toISOString(),
      expiresAt: new Date(now + days * 86_400_000).toISOString(),
      acceptedAt: null,
      revokedAt: null,
      token: newToken(),
      validDays: days,
    };
    db.auth.invites.set(inv.id, inv);
    sendJson(res, 201, inviteOut(inv, true));
  });

  r.post('/invites/:id/rotate', async (req: AuthedRequest, res, params) => {
    needAdmin(req, db);
    const inv = findUsable(db, { id: params.id });
    if (!inv) throw GONE();
    const now = Date.now();
    inv.token = newToken();
    inv.createdAt = new Date(now).toISOString();
    inv.expiresAt = new Date(now + inv.validDays * 86_400_000).toISOString();
    sendJson(res, 200, inviteOut(inv, true));
  });

  r.delete('/invites/:id', async (req: AuthedRequest, res, params) => {
    needAdmin(req, db);
    const inv = db.auth.invites.get(params.id ?? '') as InviteRow | undefined;
    if (!inv) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '邀请不存在');
    if (!inv.revokedAt && !inv.acceptedAt) inv.revokedAt = nowIso();
    sendNoContent(res);
  });

  // ---------- 公开：邀请页 ----------
  r.get('/public/invites/:token', async (_req, res, params) => {
    const inv = findUsable(db, { token: params.token });
    if (!inv) throw GONE();
    const info: InviteInfo = { workspaceName: '我的空间', role: inv.role, email: inv.email, expiresAt: inv.expiresAt };
    sendJson(res, 200, info);
  });

  r.post('/public/invites/:token/accept', async (req: AuthedRequest, res, params, _query, body) => {
    const inv = findUsable(db, { token: params.token });
    if (!inv) throw GONE();
    const b = isObject(body) ? body : {};
    const newAccount = b.email !== undefined || b.password !== undefined || b.name !== undefined;
    if (!newAccount) {
      // 已登录的人：以当前身份加入（已经是成员就什么都不改）
      const me = currentUser(db, req);
      if (!me) throw new HttpError(401, 'AUTHENTICATION_REQUIRED', '请先登录，或者填资料新建账号');
      if (!db.auth.members.has(me.id)) {
        db.auth.members.set(me.id, { role: inv.role, joinedAt: nowIso() });
        inv.acceptedAt = nowIso();
      }
      sendJson(res, 200, mockMe(db, me));
      return;
    }
    if (!nameOk(b.name) || !emailOk(b.email) || !passwordOk(b.password)) throw badRequest('名字、邮箱、密码都要填（密码至少 8 位）');
    const email = b.email.trim().toLowerCase();
    if (inv.email && inv.email !== email) throw badRequest('这条邀请不是给这个邮箱的', { field: 'email' });
    if ([...db.auth.users.values()].some((u) => u.email === email)) throw new HttpError(409, 'ACCOUNT_EXISTS', '这个邮箱已经有账号了');
    const user: MockUser = { id: 'u-' + uuid7(), name: b.name.trim(), email, password: b.password, createdAt: nowIso() };
    db.auth.users.set(user.id, user);
    db.auth.members.set(user.id, { role: inv.role, joinedAt: nowIso() });
    inv.acceptedAt = nowIso();
    setSessionCookie(res, sessionFor(db, req, user.id));
    sendJson(res, 201, mockMe(db, user));
  });

}

function sessionFor(db: MockDb, req: AuthedRequest, userId: string): string {
  // 和 handlers-auth 的会话形状保持一致
  const id = 's-' + db.auth.sessions.size + '-' + Math.random().toString(36).slice(2, 8);
  const now = Date.now();
  db.auth.sessions.set(id, {
    id,
    current: false,
    userId,
    createdAt: new Date(now).toISOString(),
    lastSeenAt: new Date(now).toISOString(),
    expiresAt: new Date(now + 12 * 3600_000).toISOString(),
    absoluteExpiresAt: new Date(now + 30 * 86_400_000).toISOString(),
    ip: req.socket.remoteAddress ?? null,
    userAgent: String(req.headers['user-agent'] ?? ''),
  });
  return id;
}
