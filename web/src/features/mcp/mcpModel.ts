import type { McpKey, McpKeyCall } from '@/api/mcp';

/** MCP key 管理页的纯函数（合同 API-M6 §3.1） */

export const MCP_KEY_LIFE_DAYS = [30, 90, 180, 365] as const;
export const DEFAULT_MCP_KEY_LIFE_DAYS = 90;
/** 一个 Base 最多几个未撤销的 key（合同 §0.3，后端也校验） */
export const MAX_MCP_KEYS = 20;

/** 建 key 时的 expiresAt（ISO，UTC） */
export function mcpKeyExpiry(days: number, now: Date = new Date()): string {
  return new Date(now.getTime() + days * 86_400_000).toISOString();
}

export function isWritable(scopes: string[]): boolean {
  return scopes.includes('write');
}

/** 能力文案：只读 / 可读写 */
export function scopeText(scopes: string[]): string {
  return isWritable(scopes) ? '可读写' : '只读';
}

export type KeyState = 'active' | 'expired' | 'revoked';

export function keyState(key: Pick<McpKey, 'expiresAt' | 'revokedAt'>, now: number = Date.now()): KeyState {
  if (key.revokedAt) return 'revoked';
  const ms = Date.parse(key.expiresAt);
  return Number.isNaN(ms) || ms <= now ? 'expired' : 'active';
}

export const KEY_STATE_LABEL: Record<KeyState, string> = {
  active: '生效中',
  expired: '已过期',
  revoked: '已撤销',
};

/** 只有生效中的 key 能撤销 */
export function canRevoke(key: Pick<McpKey, 'expiresAt' | 'revokedAt'>, now: number = Date.now()): boolean {
  return keyState(key, now) === 'active';
}

/** 还剩几个名额；满了就不再让建 */
export function liveCount(keys: McpKey[], now: number = Date.now()): number {
  return keys.filter((k) => keyState(k, now) === 'active').length;
}

export function canCreateMore(keys: McpKey[], now: number = Date.now()): boolean {
  return liveCount(keys, now) < MAX_MCP_KEYS;
}

/** 建完之后给人粘的配置片段（合同 §3.1） */
/** 一次调用的结果一句话：成功给应答大小，失败给错误码；耗时跟着 */
export function callOutcome(c: Pick<McpKeyCall, 'status' | 'code' | 'resultBytes'>): string {
  if (c.status === 'error') return c.code ? `失败 · ${c.code}` : '失败';
  const bytes = c.resultBytes;
  if (bytes === undefined) return '成功';
  if (bytes < 1024) return `成功 · ${bytes} B`;
  if (bytes < 1024 * 1024) return `成功 · ${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `成功 · ${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

export function mcpConfigSnippet(token: string, origin: string = typeof window === 'undefined' ? 'http://localhost:8080' : window.location.origin): string {
  return JSON.stringify(
    {
      mcpServers: {
        mtable: {
          type: 'http',
          url: `${origin}/api/v1/mcp`,
          headers: { 'X-API-Key': token },
        },
      },
    },
    null,
    2,
  );
}
