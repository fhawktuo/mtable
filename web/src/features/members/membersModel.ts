import dayjs from 'dayjs';
import { ROLE_LABEL, type Role } from '@/api/auth';

/** 角色从低到高（合同 API-M4 §0.2） */
export const ROLE_ORDER: readonly Role[] = ['viewer', 'commenter', 'editor', 'admin', 'owner'];

export const roleAtLeast = (role: Role | null | undefined, min: Role): boolean =>
  role !== null && role !== undefined && ROLE_ORDER.indexOf(role) >= ROLE_ORDER.indexOf(min);

/** 能不能改这个人的角色 / 把 TA 移出：自己得至少是管理员，动不了所有者 */
export const canManageMember = (actor: Role | null | undefined, target: Role): boolean => roleAtLeast(actor, 'admin') && target !== 'owner';

/** 发邀请时能选的角色：所有者都能发，管理员最多发到管理员 */
export function inviteRoleOptions(actor: Role | null | undefined): Role[] {
  if (actor === 'owner') return ['viewer', 'commenter', 'editor', 'admin', 'owner'];
  if (actor === 'admin') return ['viewer', 'commenter', 'editor', 'admin'];
  return [];
}

export const INVITE_DAYS = [1, 7, 14, 30] as const;
export const DEFAULT_INVITE_DAYS = 7;

export const roleOptions = (roles: readonly Role[]) => roles.map((r) => ({ value: r, label: ROLE_LABEL[r] }));

/** 这条邀请是给谁的 */
export const inviteWho = (email: string | null): string => (email ? email : '任何人');

/** 到期时间的说法；按设备时区显示 */
export function expiryText(iso: string, now: dayjs.Dayjs = dayjs()): string {
  const at = dayjs(iso);
  if (at.isBefore(now)) return '已过期';
  return `到 ${at.format('YYYY-MM-DD HH:mm')} 过期`;
}

/** 页面上一条邀请的一句话说明，例如「编辑者 · member@example.com · 到 2026-12-18 10:00 过期」 */
export function inviteSummary(invite: { role: Role; email: string | null; expiresAt: string }, now: dayjs.Dayjs = dayjs()): string {
  return `${ROLE_LABEL[invite.role]} · ${inviteWho(invite.email)} · ${expiryText(invite.expiresAt, now)}`;
}

/** 退出空间后登录身份里 workspace 变空（GET /auth/me 的结果就是这样） */
export const withoutWorkspace = <T extends { workspace: unknown }>(me: T): T => ({ ...me, workspace: null });
