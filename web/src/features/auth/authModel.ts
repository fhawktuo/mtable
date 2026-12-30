import type { ApiToken } from '@/api/auth';

/** 令牌有效期的选项（合同 §1.6：必须指定，最长一年） */
export const TOKEN_LIFE_DAYS = [30, 90, 180, 365] as const;
export const DEFAULT_TOKEN_LIFE_DAYS = 90;

/** 创建令牌时的 expiresAt（ISO，UTC） */
export function tokenExpiry(days: number, now: Date = new Date()): string {
  return new Date(now.getTime() + days * 86_400_000).toISOString();
}

export function scopeLabel(scopes: string[]): string {
  return scopes.includes('write') ? '读写' : '只读';
}

/** 到期时间：已过期的标出来 */
export function expiryLabel(iso: string, now: number = Date.now()): { text: string; expired: boolean } {
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return { text: iso, expired: false };
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  return {
    text: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`,
    expired: ms < now,
  };
}

export function tokenRow(t: ApiToken, now: number = Date.now()) {
  const exp = expiryLabel(t.expiresAt, now);
  return { ...t, scopeLabel: scopeLabel(t.scopes), expiry: exp.text, expired: exp.expired };
}
