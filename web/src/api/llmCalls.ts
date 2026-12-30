import { errorFromResponse, http, type RequestOptions } from './client';

/** 来路：哪条路径发起的模型调用 */
export type LlmCallOrigin = 'import_plan' | 'automation' | 'automation_retry' | 'connection_test';
/** 这次调用的结果 */
export type LlmCallStatus = 'success' | 'invalid' | 'http_error' | 'network_error';

export interface LlmCallCandidate {
  id: string;
  name: string;
  path: string[];
}

/** 一次真正发出去的模型分类调用（表 llm_call 的一行，方案 docs/LLM调用数据与日志方案.md §3.2） */
export interface LlmCall {
  id: string;
  createdAt: string;
  origin: LlmCallOrigin;
  runId: string | null;
  rowNumber: number | null;
  stepId: string | null;
  stepName: string | null;
  outputColumn: string;
  attempt: number;
  baseId: string | null;
  actorId: string | null;
  connectionId: string;
  model: string;
  endpointHost: string;
  responseModel: string | null;
  responseId: string | null;
  input: Record<string, unknown>;
  instructions: string;
  candidates: LlmCallCandidate[];
  promptVariant: string;
  promptVersion: number;
  taskKey: string;
  status: LlmCallStatus;
  httpStatus: number | null;
  rawContent: string | null;
  category: string | null;
  categoryPath: string[] | null;
  errorCode: string | null;
  error: string | null;
  latencyMs: number;
  promptTokens: number | null;
  completionTokens: number | null;
  overridden: boolean;
  finalValue: string | null;
}

export interface LlmCallList {
  items: LlmCall[];
  /** 下一页的 cursor（上一页最后一行的 id）；没有更多就是 null */
  next: string | null;
}

/** 同一个任务（说明 + 候选集）的汇总 */
export interface LlmCallTaskStats {
  taskKey: string;
  stepName: string | null;
  outputColumn: string;
  origin: LlmCallOrigin;
  candidates: number;
  calls: number;
  success: number;
  p50Ms: number;
  p95Ms: number;
  promptTokens: number | null;
  completionTokens: number | null;
  overridden: number;
  lastCalled: string;
}

export interface LlmCallSummary extends Omit<LlmCallTaskStats, 'taskKey' | 'stepName' | 'outputColumn' | 'origin' | 'candidates' | 'lastCalled'> {
  successRate: number;
  overriddenRate: number;
}

export interface LlmCallStats {
  tasks: LlmCallTaskStats[];
  total: LlmCallSummary;
}

/** 列表 / 统计 / 导出共用的筛选（接口参数 camelCase） */
export interface LlmCallQuery {
  baseId?: string;
  runId?: string;
  taskKey?: string;
  origin?: LlmCallOrigin;
  connectionId?: string;
  status?: LlmCallStatus;
  overridden?: boolean;
  from?: string;
  to?: string;
}

const clean = (q: LlmCallQuery): NonNullable<RequestOptions['query']> => ({
  baseId: q.baseId,
  runId: q.runId,
  taskKey: q.taskKey,
  origin: q.origin,
  connectionId: q.connectionId,
  status: q.status,
  overridden: q.overridden === undefined ? undefined : q.overridden ? 'true' : 'false',
  from: q.from,
  to: q.to,
});

/** 调用列表：cursor 翻页，默认 50 一页 */
export function listLlmCalls(q: LlmCallQuery, cursor?: string | null, limit = 50) {
  return http.get<LlmCallList>('/llm-calls', { ...clean(q), cursor: cursor ?? undefined, limit });
}

/** 按任务汇总 + 总计 */
export function getLlmCallStats(q: LlmCallQuery) {
  return http.get<LlmCallStats>('/llm-calls/stats', clean(q));
}

export interface LlmCallExport {
  blob: Blob;
  fileName: string;
  /** 单次导出的行数上限（到上限就用最后一行的 id 当 cursor 接着导） */
  limit: number;
}

/** 导出 NDJSON（默认只导成功的；一行一个样本） */
export async function exportLlmCalls(q: LlmCallQuery): Promise<LlmCallExport> {
  const path = '/llm-calls/export';
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(clean(q))) if (v !== undefined && v !== null) qs.set(k, String(v));
  const url = '/api/v1' + path + (qs.toString() ? '?' + qs.toString() : '');
  let res: Response;
  try {
    res = await fetch(url, { credentials: 'same-origin' });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    throw new (await import('./client')).ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试');
  }
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  const disposition = res.headers.get('content-disposition') ?? '';
  const name = /filename="([^"]+)"/.exec(disposition)?.[1] ?? 'llm-calls.ndjson';
  const limit = Number(res.headers.get('x-export-limit') ?? 0) || 0;
  return { blob: await res.blob(), fileName: name, limit };
}
