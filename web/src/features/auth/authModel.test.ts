import { describe, expect, it } from 'vitest';
import { expiryLabel, scopeLabel, tokenExpiry } from './authModel';

describe('个人令牌', () => {
  it('有效期按天数算，默认 90 天不超过一年', () => {
    const now = new Date('2026-12-11T00:00:00Z');
    expect(tokenExpiry(90, now)).toBe('2027-03-11T00:00:00.000Z');
    expect(Date.parse(tokenExpiry(365, now)) - now.getTime()).toBe(365 * 86_400_000);
  });
  it('权限文案', () => {
    expect(scopeLabel(['read'])).toBe('只读');
    expect(scopeLabel(['read', 'write'])).toBe('读写');
  });
  it('到期时间标出已过期', () => {
    const now = Date.parse('2026-12-11T00:00:00Z');
    expect(expiryLabel('2026-12-01T00:00:00Z', now).expired).toBe(true);
    expect(expiryLabel('2027-01-01T00:00:00Z', now).expired).toBe(false);
  });
});
