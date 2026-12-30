import type { ApiToken, Me, Role, SessionInfo } from '../src/api/auth.js';
import type { Invite } from '../src/api/members.js';
import type { MockDb } from './db.js';
import type { IncomingMessage, ServerResponse } from 'node:http';
import type { Router } from './router.js';
import { HttpError, badRequest, isObject, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/**
 * 合同 API-M4 §1 账号与会话的内存实现（成员与邀请在 handlers-members.ts，共用这里的数据）。
 * 为了不打扰日常开发：mock 启动时默认就是登录着的 owner（没带 Cookie 也当登录着），
 * 只有点了「退出登录」之后，没 Cookie 的请求才回 401。账号：owner@mtable.mock / mock-password。
 */
export const MOCK_COOKIE = 'mt_mock_session';
export const WORKSPACE_ID = 'w-default';
export const OWNER_ID = 'u-owner';
const DAY = 86_400_000;

export interface MockUser {
  id: string;
  name: string;
  email: string | null;
  password: string | null;
  createdAt: string;
  /** local = 有本地密码；ldap = 密码在目录里（合同 API-M6 §2.5） */
  source?: 'local' | 'ldap';
}

/** mock 里的目录账号（合同 API-M6 §3.3）：第一次用它登录就建号 */
export const MOCK_LDAP_LOGIN = 'ldap-user';
export const MOCK_LDAP_PASSWORD = 'ldap-pass';
export const MOCK_LDAP_EMAIL = 'ldap-user@mtable.test';
export const MOCK_LDAP_NAME = '目录用户';

export interface MockInvite extends Omit<Invite, 'url'> {
  token: string;
}

export interface MockAuth {
  setupRequired: boolean;
  users: Map<string, MockUser>;
  /** userId → 空间里的角色与加入时间 */
  members: Map<string, { role: Role; joinedAt: string }>;
  invites: Map<string, MockInvite>;
  /** 主动退出过：之后没 Cookie 的请求才算没登录 */
  signedOut: boolean;
  sessions: Map<string, SessionInfo & { current: boolean; userId: string }>;
  tokens: Map<string, ApiToken & { token: string }>;
}

export function createAuth(): MockAuth {
  return {
    setupRequired: false,
    users: new Map([[OWNER_ID, { id: OWNER_ID, name: 'owner', email: 'owner@mtable.mock', password: 'mock-password', createdAt: nowIso(0) }]]),
    members: new Map([[OWNER_ID, { role: 'owner', joinedAt: nowIso(0) }]]),
    invites: new Map(),
    signedOut: false,
    sessions: new Map(),
    tokens: new Map(),
  };
}

/** 登录门认过身份之后，把用户挂在请求上，后面的处理函数直接取 */
export interface AuthedRequest extends IncomingMessage {
  user?: MockUser;
}

export const ownerUser = (db: MockDb): MockUser => db.auth.users.get(OWNER_ID)!;

export const roleOf = (db: MockDb, userId: string): Role | null => db.auth.members.get(userId)?.role ?? null;

/** 登录身份（GET /auth/me 的形状）；角色以成员表为准 */
export function mockMe(db: MockDb, user: MockUser): Me {
  const role = roleOf(db, user.id);
  return {
    user: {
      id: user.id,
      name: user.name,
      email: user.email,
      createdAt: user.createdAt,
      source: user.source ?? 'local',
    },
    workspace: role ? { id: WORKSPACE_ID, name: '我的空间', slug: 'default', role } : null,
    via: 'session',
  };
}

/** 公开接口也能调：只认 Cookie，没有就是没登录（不像 requireLogin 那样默认成 owner） */
export function currentUser(db: MockDb, req: IncomingMessage): MockUser | null {
  const sid = cookieValue(req, MOCK_COOKIE);
  if (sid === null) return null;
  const s = db.auth.sessions.get(sid);
  if (!s || Date.parse(s.expiresAt) < Date.now()) throw new HttpError(401, 'SESSION_EXPIRED', '登录已过期，请重新登录');
  return db.auth.users.get(s.userId) ?? null;
}

/** 非公开接口的门：带了 Cookie 就按 Cookie 认；没带且没主动退出过 → 当登录着的 owner。 */
export function requireLogin(req: AuthedRequest, db: MockDb): void {
  const sid = cookieValue(req, MOCK_COOKIE);
  if (sid === null) {
    if (db.auth.signedOut) throw new HttpError(401, 'AUTHENTICATION_REQUIRED', '请先登录');
    req.user = ownerUser(db);
    return;
  }
  const s = db.auth.sessions.get(sid);
  if (!s || Date.parse(s.expiresAt) < Date.now()) throw new HttpError(401, 'SESSION_EXPIRED', '登录已过期，请重新登录');
  req.user = db.auth.users.get(s.userId) ?? ownerUser(db);
}

/** 已经过了 requireLogin 的处理函数取当前用户 */
export const requestUser = (req: AuthedRequest, db: MockDb): MockUser => req.user ?? ownerUser(db);

export const isPublicAuthPath = (path: string): boolean =>
  path === '/auth/status' ||
  path === '/auth/setup' ||
  path === '/auth/login' ||
  path.startsWith('/public/forms/') ||
  path.startsWith('/public/invites/') ||
  path.startsWith('/public/hooks/') ||
  path.startsWith('/public/shares/');

export function cookieValue(req: IncomingMessage, name: string): string | null {
  for (const part of String(req.headers.cookie ?? '').split(';')) {
    const [k, ...v] = part.trim().split('=');
    if (k === name) return v.join('=');
  }
  return null;
}

function newSession(db: MockDb, req: IncomingMessage, userId: string): string {
  const id = 's-' + db.auth.sessions.size + '-' + Math.random().toString(36).slice(2, 8);
  const now = Date.now();
  db.auth.sessions.set(id, {
    id,
    current: false,
    userId,
    createdAt: nowIso(now),
    lastSeenAt: nowIso(now),
    expiresAt: nowIso(now + 12 * 3600_000),
    absoluteExpiresAt: nowIso(now + 30 * DAY),
    ip: req.socket.remoteAddress ?? null,
    userAgent: String(req.headers['user-agent'] ?? ''),
  });
  return id;
}

export function setSessionCookie(res: ServerResponse, id: string): void {
  res.setHeader('Set-Cookie', `${MOCK_COOKIE}=${id}; Path=/; HttpOnly; SameSite=Lax`);
}

export const emailOk = (v: unknown): v is string => typeof v === 'string' && v.includes('@') && v.includes('.');
export const passwordOk = (v: unknown): v is string => typeof v === 'string' && v.length >= 8 && v.length <= 128;
export const nameOk = (v: unknown): v is string => typeof v === 'string' && v.trim().length >= 1 && v.trim().length <= 50;

export function registerAuthRoutes(r: Router, db: MockDb): void {
  r.get('/auth/status', async (_req, res) => {
    // mock 里目录登录一直开着：前端那几条分支（账号或邮箱、提示语、密码由目录管理）都能看到
    sendJson(res, 200, {
      setupRequired: db.auth.setupRequired,
      ldap: { enabled: true, defaultRole: 'editor', hint: 'mock 目录账号：ldap-user / ldap-pass' },
    });
  });

  r.post('/auth/setup', async (req: AuthedRequest, res, _params, _query, body) => {
    if (!db.auth.setupRequired) throw new HttpError(409, 'SETUP_CLOSED', '这个安装已经设置过账号了');
    const b = isObject(body) ? body : {};
    if (!emailOk(b.email) || !nameOk(b.name) || !passwordOk(b.password)) throw badRequest('邮箱、名字、密码都要填（密码至少 8 位）');
    Object.assign(ownerUser(db), { email: b.email.trim().toLowerCase(), name: b.name.trim(), password: b.password });
    db.auth.setupRequired = false;
    db.auth.signedOut = false;
    const id = newSession(db, req, OWNER_ID);
    setSessionCookie(res, id);
    sendJson(res, 200, mockMe(db, ownerUser(db)));
  });

  r.post('/auth/login', async (req: AuthedRequest, res, _params, _query, body) => {
    const b = isObject(body) ? body : {};
    const email = typeof b.email === 'string' ? b.email.trim().toLowerCase() : '';
    const password = typeof b.password === 'string' ? b.password : '';
    // 先本地、后目录（合同 API-M6 §2.2）：本地密码永远优先
    let user = [...db.auth.users.values()].find((u) => u.email === email && u.password === password);
    if (!user && !db.auth.setupRequired && email === MOCK_LDAP_LOGIN && password === MOCK_LDAP_PASSWORD) {
      // 目录里认出来了：按邮箱建号（source = ldap、没有本地密码）、给默认角色
      user = {
        id: 'u-' + uuid7(),
        name: MOCK_LDAP_NAME,
        email: MOCK_LDAP_EMAIL,
        password: null,
        createdAt: nowIso(),
        source: 'ldap',
      };
      db.auth.users.set(user.id, user);
      db.auth.members.set(user.id, { role: 'editor', joinedAt: nowIso() });
    }
    if (db.auth.setupRequired || !user) throw new HttpError(401, 'INVALID_CREDENTIALS', '账号或密码不对');
    db.auth.signedOut = false;
    const id = newSession(db, req, user.id);
    setSessionCookie(res, id);
    sendJson(res, 200, mockMe(db, user));
  });

  r.post('/auth/logout', async (req, res) => {
    const sid = cookieValue(req, MOCK_COOKIE);
    if (sid) db.auth.sessions.delete(sid);
    db.auth.signedOut = true;
    res.setHeader('Set-Cookie', `${MOCK_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0`);
    sendNoContent(res);
  });

  r.get('/auth/me', async (req: AuthedRequest, res) => {
    const sid = cookieValue(req, MOCK_COOKIE);
    for (const s of db.auth.sessions.values()) s.current = s.id === sid;
    requireLogin(req, db);
    sendJson(res, 200, mockMe(db, requestUser(req, db)));
  });

  r.patch('/auth/me', async (req: AuthedRequest, res, _params, _query, body) => {
    const user = requestUser(req, db);
    const b = isObject(body) ? body : {};
    if (b.name !== undefined) {
      if (!nameOk(b.name)) throw badRequest('名字须在 1–50 字之间', { field: 'name' });
      user.name = b.name.trim();
    }
    if (b.email !== undefined) {
      if (!emailOk(b.email)) throw badRequest('邮箱格式不对', { field: 'email' });
      user.email = b.email.trim().toLowerCase();
    }
    sendJson(res, 200, mockMe(db, user));
  });

  r.put('/auth/me/password', async (req: AuthedRequest, res, _params, _query, body) => {
    const user = requestUser(req, db);
    const b = isObject(body) ? body : {};
    // 密码在目录里、本地又没有密码的账号，本地改不了（合同 API-M6 §2.4）
    if ((user.source ?? 'local') === 'ldap' && user.password === null) {
      throw new HttpError(409, 'LDAP_MANAGED', '这个账号的密码由目录管理，请到目录里改');
    }
    if (b.currentPassword !== user.password) throw new HttpError(401, 'INVALID_CREDENTIALS', '当前密码不对');
    if (!passwordOk(b.newPassword)) throw badRequest('新密码至少 8 位', { field: 'newPassword' });
    user.password = b.newPassword;
    sendNoContent(res);
  });

  r.get('/auth/sessions', async (req: AuthedRequest, res) => {
    const sid = cookieValue(req, MOCK_COOKIE);
    const items = [...db.auth.sessions.values()]
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt))
      .map((s) => ({ ...s, current: s.id === sid }));
    sendJson(res, 200, { items });
  });

  r.delete('/auth/sessions/:id', async (req, res, params) => {
    if (params.id === cookieValue(req, MOCK_COOKIE)) db.auth.signedOut = true;
    db.auth.sessions.delete(params.id ?? '');
    sendNoContent(res);
  });

  const tokenOut = ({ token: _token, ...t }: ApiToken & { token: string }): ApiToken => t;

  r.get('/auth/tokens', async (_req, res) => {
    sendJson(res, 200, { items: [...db.auth.tokens.values()].map(tokenOut) });
  });

  r.post('/auth/tokens', async (_req, res, _params, _query, body) => {
    const b = isObject(body) ? body : {};
    if (!nameOk(b.name)) throw badRequest('令牌要有个名字', { field: 'name' });
    const raw = Array.isArray(b.scopes) ? b.scopes : [];
    const scopes = raw.filter((s): s is string => s === 'read' || s === 'write');
    if (!(scopes.includes('read') && raw.length === scopes.length)) throw badRequest('scopes 只能是 ["read"] 或 ["read","write"]', { field: 'scopes' });
    const exp = typeof b.expiresAt === 'string' ? Date.parse(b.expiresAt) : Number.NaN;
    if (Number.isNaN(exp) || exp <= Date.now()) throw new HttpError(400, 'TOKEN_EXPIRY_REQUIRED', '要指定一个将来的到期时间', { field: 'expiresAt' });
    const token = 'mt_' + Array.from({ length: 43 }, () => Math.floor(Math.random() * 36).toString(36)).join('');
    const t: ApiToken & { token: string } = { id: 't-' + (db.auth.tokens.size + 1), name: b.name.trim(), scopes, createdAt: nowIso(), lastUsedAt: null, expiresAt: new Date(exp).toISOString(), token };
    db.auth.tokens.set(t.id, t);
    sendJson(res, 201, t);
  });

  r.delete('/auth/tokens/:id', async (_req, res, params) => {
    if (!db.auth.tokens.delete(params.id ?? '')) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '令牌不存在');
    sendNoContent(res);
  });
}
