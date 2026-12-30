import { http } from './client';
import type { Role } from './auth';

/** 合同 API-M4 §2 成员与邀请 */

export interface Member {
  userId: string;
  name: string;
  /** 只有管理员和所有者看得到，其它人是 null */
  email: string | null;
  role: Role;
  joinedAt: string;
}

export interface Invite {
  id: string;
  role: Role;
  /** 限定只能这个邮箱用；null = 谁拿到链接都能用 */
  email: string | null;
  createdAt: string;
  expiresAt: string;
  acceptedAt: string | null;
  revokedAt: string | null;
  /** 只在新建和换链接的那一次返回 */
  url: string | null;
}

export interface InviteInfo {
  workspaceName: string;
  role: Role;
  email: string | null;
  expiresAt: string;
}

export interface CreateInviteInput {
  role: Role;
  email?: string | null;
  /** 1–30 天，默认 7 */
  expiresInDays?: number;
}

export const listMembers = () => http.get<{ members: Member[] }>('/members');
export const setMemberRole = (userId: string, role: Role) => http.patch<{ members: Member[] }>(`/members/${userId}`, { role });
/** 管理员移出别人；本人调用 = 退出空间 */
export const removeMember = (userId: string) => http.delete<void>(`/members/${userId}`);

export const listInvites = () => http.get<{ items: Invite[] }>('/invites');
export const createInvite = (input: CreateInviteInput) => http.post<Invite>('/invites', input);
/** 换一个链接，旧的立刻作废 */
export const rotateInvite = (id: string) => http.post<Invite>(`/invites/${id}/rotate`);
export const revokeInvite = (id: string) => http.delete<void>(`/invites/${id}`);

export const getInvite = (token: string) => http.get<InviteInfo>(`/public/invites/${token}`);
/** 传资料 = 新建账号并加入；不传 = 以当前登录的身份加入 */
export const acceptInvite = (token: string, profile?: { name: string; email: string; password: string }) =>
  http.post<import('./auth').Me>(`/public/invites/${token}/accept`, profile ?? {});
