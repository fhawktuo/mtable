import { http } from './client';

/** MCP key 的管理（合同 API-M6 §1.3）：都在 Base 设置里，只认登录会话 */

export interface McpKey {
  id: string;
  baseId: string;
  name: string;
  /** 只有 ["read"] 或 ["read","write"] */
  scopes: string[];
  createdBy: { id: string; name: string };
  createdAt: string;
  lastUsedAt?: string | null;
  expiresAt: string;
  /** 撤销时间；没有 = 还能用 */
  revokedAt?: string | null;
  /** 只有刚建出来那一次带：明文只出现这一回 */
  token?: string;
}

export interface McpKeyList {
  items: McpKey[];
}

/** 一次经 key 的工具调用（审计表 mcp_call，方案 §4.4）：只有工具名与度量，没有参数值 */
export interface McpKeyCall {
  id: string;
  /** 毫秒时间戳 */
  createdAt: number;
  tool: string;
  status: 'success' | 'error';
  /** 失败时的错误码 */
  code?: string;
  ms: number;
  /** 成功时应答体字节数 */
  resultBytes?: number;
}

export interface McpKeyCallList {
  items: McpKeyCall[];
}

export interface CreateMcpKeyInput {
  name: string;
  scopes: string[];
  /** ISO；必须晚于现在、不超过 365 天 */
  expiresAt: string;
}

export const listMcpKeys = (baseId: string) => http.get<McpKeyList>(`/bases/${baseId}/mcp-keys`);
export const createMcpKey = (baseId: string, input: CreateMcpKeyInput) => http.post<McpKey>(`/bases/${baseId}/mcp-keys`, input);
export const revokeMcpKey = (id: string) => http.delete<void>(`/mcp-keys/${id}`);
/** 一个 key 最近 20 次调用 */
export const listMcpKeyCalls = (id: string) => http.get<McpKeyCallList>(`/mcp-keys/${id}/calls`);
