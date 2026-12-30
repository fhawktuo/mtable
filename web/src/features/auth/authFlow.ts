import type { Me } from '@/api/auth';

/** 站内地址才算回跳（登录页、首次设置页自己除外），防止跳到外站 */
export function safeRedirect(from: string | null | undefined): string | null {
  return from && from.startsWith('/') && !from.startsWith('//') && !from.startsWith('/login') && !from.startsWith('/setup') ? from : null;
}

/** 登录成功后去哪：有回跳地址就回去（例如邀请链接，没空间的人也要能回到那里）；否则不在任何空间里的人先进「未加入空间」页 */
export function redirectAfterLogin(me: Me, from: string | null | undefined): string {
  return safeRedirect(from) ?? (me.workspace ? '/' : '/no-workspace');
}

/** 头像底色：按名字（没有名字按邮箱）的字符码从调色板里挑一个，同一个人总是同一个颜色 */
const AVATAR_KEYS = ['blue', 'green', 'orange', 'purple', 'cyan', 'pink', 'teal', 'brown', 'red', 'yellow'] as const;

export function avatarColorKey(seed: string): string {
  let sum = 0;
  for (let i = 0; i < seed.length; i += 1) sum = (sum + seed.charCodeAt(i) * (i + 1)) % 9973;
  return AVATAR_KEYS[sum % AVATAR_KEYS.length] ?? 'gray';
}

export function avatarText(name: string, email: string | null): string {
  const source = (name || email || '?').trim();
  return source.slice(0, 1).toUpperCase();
}
