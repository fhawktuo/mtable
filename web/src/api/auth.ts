import { http } from './client';

/** 空间里的角色（合同 API-M4 §0.2）：从低到高 viewer < commenter < editor < admin < owner */
export type Role = 'viewer' | 'commenter' | 'editor' | 'admin' | 'owner';

export const ROLE_LABEL: Record<Role, string> = {
  viewer: '只读成员',
  commenter: '评论者',
  editor: '编辑者',
  admin: '管理员',
  owner: '所有者',
};

/** 目录登录（合同 API-M6 §2.3）：没启用时后端连这个键都不带 */
export interface LdapStatus {
  enabled: boolean;
  defaultRole: Role;
  /** 登录页那一行灰字，可能为空串 */
  hint: string;
}

export interface AuthStatus {
  setupRequired: boolean;
  ldap?: LdapStatus;
}

export interface MeUser {
  id: string;
  name: string;
  email: string | null;
  createdAt: string;
  /** local = 有本地密码；ldap = 密码在目录里，本地改不了（合同 API-M6 §2.3） */
  source: 'local' | 'ldap';
}

export interface MeWorkspace {
  id: string;
  name: string;
  slug: string;
  role: Role;
}

/** 当前是谁（合同 §1.4）。workspace 为 null = 登录了但不在任何空间里 */
export interface Me {
  user: MeUser;
  workspace: MeWorkspace | null;
  via: 'session' | 'token';
}

export interface SessionInfo {
  id: string;
  current: boolean;
  createdAt: string;
  lastSeenAt: string;
  expiresAt: string;
  absoluteExpiresAt: string;
  ip: string | null;
  userAgent: string | null;
}

export interface ApiToken {
  id: string;
  name: string;
  scopes: string[];
  createdAt: string;
  lastUsedAt: string | null;
  expiresAt: string;
  /** 只在创建时返回一次 */
  token?: string;
}

export interface CreateTokenInput {
  name: string;
  scopes: string[];
  expiresAt: string;
}

export const getAuthStatus = () => http.get<AuthStatus>('/auth/status');
/** 首次设置：给默认的账号设邮箱、名字、密码，顺便登录 */
export const setupAccount = (input: { email: string; name: string; password: string }) =>
  http.post<Me>('/auth/setup', input);
export const login = (email: string, password: string) => http.post<Me>('/auth/login', { email, password });
export const logout = () => http.post<void>('/auth/logout');
export const getMe = () => http.get<Me>('/auth/me');
export const patchMe = (input: { name?: string; email?: string }) => http.patch<Me>('/auth/me', input);
export const changePassword = (currentPassword: string, newPassword: string) =>
  http.put<void>('/auth/me/password', { currentPassword, newPassword });
export const listSessions = () => http.get<{ items: SessionInfo[] }>('/auth/sessions');
export const revokeSession = (id: string) => http.delete<void>('/auth/sessions/' + id);
export const listTokens = () => http.get<{ items: ApiToken[] }>('/auth/tokens');
export const createToken = (input: CreateTokenInput) => http.post<ApiToken>('/auth/tokens', input);
export const revokeToken = (id: string) => http.delete<void>('/auth/tokens/' + id);
