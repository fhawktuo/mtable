import { describe, expect, it } from 'vitest';
import type { McpKey } from '@/api/mcp';
import {
  DEFAULT_MCP_KEY_LIFE_DAYS,
  KEY_STATE_LABEL,
  MAX_MCP_KEYS,
  callOutcome,
  canCreateMore,
  canRevoke,
  isWritable,
  keyState,
  liveCount,
  mcpConfigSnippet,
  mcpKeyExpiry,
  scopeText,
} from './mcpModel';

describe('callOutcome', () => {
  it('成功给应答大小，失败给错误码', () => {
    expect(callOutcome({ status: 'success', resultBytes: 300 })).toBe('成功 · 300 B');
    expect(callOutcome({ status: 'success', resultBytes: 4096 })).toBe('成功 · 4.0 KB');
    expect(callOutcome({ status: 'success', resultBytes: 512 * 1024 })).toBe('成功 · 512 KB');
    expect(callOutcome({ status: 'success' })).toBe('成功');
    expect(callOutcome({ status: 'error', code: 'MCP_BASE_MISMATCH' })).toBe('失败 · MCP_BASE_MISMATCH');
    expect(callOutcome({ status: 'error' })).toBe('失败');
  });
});

const NOW = Date.parse('2026-12-11T10:00:00.000Z');
const key = (over: Partial<McpKey> = {}): McpKey => ({
  id: 'k1',
  baseId: 'b1',
  name: '冒烟',
  scopes: ['read'],
  createdBy: { id: 'u1', name: 'owner' },
  createdAt: new Date(NOW - 1000).toISOString(),
  lastUsedAt: null,
  expiresAt: new Date(NOW + 86_400_000).toISOString(),
  revokedAt: null,
  ...over,
});

describe('mcpModel', () => {
  it('有效期按天数往后推', () => {
    expect(mcpKeyExpiry(30, new Date(NOW))).toBe('2027-01-10T10:00:00.000Z');
    expect(DEFAULT_MCP_KEY_LIFE_DAYS).toBe(90);
  });

  it('能力文案', () => {
    expect(isWritable(['read', 'write'])).toBe(true);
    expect(isWritable(['read'])).toBe(false);
    expect(scopeText(['read', 'write'])).toBe('可读写');
    expect(scopeText(['read'])).toBe('只读');
  });

  it('状态：生效 / 过期 / 撤销（撤销优先于过期）', () => {
    expect(keyState(key(), NOW)).toBe('active');
    expect(keyState(key({ expiresAt: new Date(NOW - 1).toISOString() }), NOW)).toBe('expired');
    expect(keyState(key({ revokedAt: new Date(NOW).toISOString() }), NOW)).toBe('revoked');
    expect(keyState(key({ revokedAt: new Date(NOW).toISOString(), expiresAt: new Date(NOW - 1).toISOString() }), NOW)).toBe('revoked');
    expect(KEY_STATE_LABEL.expired).toBe('已过期');
  });

  it('只有生效中的能撤销；名额只数生效中的', () => {
    expect(canRevoke(key(), NOW)).toBe(true);
    expect(canRevoke(key({ revokedAt: new Date(NOW).toISOString() }), NOW)).toBe(false);
    const keys = [key(), key({ revokedAt: new Date(NOW).toISOString() }), key({ expiresAt: new Date(NOW - 1).toISOString() })];
    expect(liveCount(keys, NOW)).toBe(1);
    expect(canCreateMore(keys, NOW)).toBe(true);
    const full = Array.from({ length: MAX_MCP_KEYS }, () => key());
    expect(canCreateMore(full, NOW)).toBe(false);
  });

  it('配置片段带地址与 key', () => {
    const text = mcpConfigSnippet('mtk_abc', 'http://mtable.test:8080');
    expect(JSON.parse(text)).toEqual({
      mcpServers: { mtable: { type: 'http', url: 'http://mtable.test:8080/api/v1/mcp', headers: { 'X-API-Key': 'mtk_abc' } } },
    });
  });
});