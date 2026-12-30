import type { ApiErrorBody } from './types';
// 用相对路径：mock/plugin.ts 经 src/api/comments.ts 把这个文件打进 node 侧的 vite.config 包，那里没有 @ 别名
import { recordApiFailure } from '../shared/diag.js';

const BASE = '/api/v1';

/** 带上合同错误码与 details 的错误类（{error:{code,message,details}}）。 */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details: unknown;
  /** 后端观测中间件给的 X-Request-Id；报错提示里带上它，管理员拿它去服务端日志里找 */
  readonly requestId?: string;

  constructor(status: number, code: string, message: string, details: unknown = undefined, requestId?: string) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.details = details;
    this.requestId = requestId;
  }

  static is(err: unknown): err is ApiError {
    return err instanceof ApiError;
  }

  /** 合同 §0：WRITE_CONFLICT 的 details 形状 */
  conflictDetails(): { expectedVersion?: number; currentVersion?: number; current?: unknown } | null {
    if (this.code !== 'WRITE_CONFLICT' || typeof this.details !== 'object' || this.details === null) return null;
    return this.details as { expectedVersion?: number; currentVersion?: number; current?: unknown };
  }
}

/**
 * 任何接口回「没登录 / 登录过期」（401）时通知一声，由 auth store 清登录态、路由门送回登录页。
 * /auth/* 下的接口不触发：登录失败、启动时问身份都是正常流程。
 */
let unauthorizedHandler: (() => void) | null = null;
export function setUnauthorizedHandler(fn: () => void): void {
  unauthorizedHandler = fn;
}

/**
 * C1 撤销：登录会话的记录写入成功响应带 X-MT-Transaction-Id（204 也带），交给撤销栈。
 * 只有 res.ok 且有这个头才通知；method / path / body 给栈判断是哪种动作。
 */
type TransactionHandler = (txnId: string, method: string, path: string, body: unknown) => void;
let transactionHandler: TransactionHandler | null = null;
export function setTransactionHandler(fn: TransactionHandler | null): void {
  transactionHandler = fn;
}

export interface RequestOptions {
  query?: Record<string, string | number | boolean | null | undefined>;
  body?: unknown;
  signal?: AbortSignal;
  /** 额外请求头（公开分享的授权走 Authorization: Bearer ms1.…，不是登录凭据） */
  headers?: Record<string, string>;
}

function buildUrl(path: string, query?: RequestOptions['query']): string {
  const url = BASE + path;
  if (!query) return url;
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (v === undefined || v === null) continue;
    qs.set(k, String(v));
  }
  const s = qs.toString();
  return s ? `${url}?${s}` : url;
}

export async function apiRequest<T>(method: string, path: string, opts: RequestOptions = {}): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  let body: BodyInit | undefined;
  if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(opts.body);
  }
  if (opts.headers) Object.assign(headers, opts.headers);
  let res: Response;
  try {
    // 同源带上 Cookie（mt_session）。开发时前端和后端同源（vite 代理 /api），生产由后端直接托管
    res = await fetch(buildUrl(path, opts.query), { method, headers, body, signal: opts.signal, credentials: 'same-origin' });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    // 用户主动取消的不算；其它（断网、超时）记一条前端诊断
    recordApiFailure({ method, path, status: 0, code: 'NETWORK_ERROR' });
    throw new ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试');
  }

  if (res.ok) {
    const txnId = res.headers.get('x-mt-transaction-id');
    if (txnId) transactionHandler?.(txnId, method, path, opts.body);
  }

  if (res.status === 204) return undefined as T;

  const text = await res.text();
  let parsed: unknown = undefined;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = undefined;
    }
  }

  if (!res.ok) throw await errorFromResponse(res, parsed, path, method);
  return parsed as T;
}

/**
 * 把失败的响应变成带合同错误码的 ApiError。不走 apiRequest 的请求（导出要拿文件流）也用它，
 * 错误形状才一致。parsed 是已经解过的响应体，没解过就不传。
 * 每次失败都记一条前端诊断（方案 §4.3），带响应头里的 X-Request-Id。
 */
export async function errorFromResponse(res: Response, parsed?: unknown, path = '', method = 'GET'): Promise<ApiError> {
  if (parsed === undefined) {
    // 调用方可能已经把响应体读掉了（apiRequest 先读 text 再 JSON.parse），再读会抛 "Body is unusable"，当没有体
    const text = await res.text().catch(() => '');
    try {
      parsed = text ? JSON.parse(text) : undefined;
    } catch {
      parsed = undefined;
    }
  }
  const err = (parsed as ApiErrorBody | undefined)?.error;
  const requestId = res.headers.get('x-request-id') ?? undefined;
  const code = err && typeof err.code === 'string' ? err.code : `HTTP_${res.status}`;
  recordApiFailure({ method, path, status: res.status, code, requestId });
  if (
    res.status === 401 &&
    err &&
    (err.code === 'AUTHENTICATION_REQUIRED' || err.code === 'SESSION_EXPIRED') &&
    !path.startsWith('/auth/')
  ) {
    unauthorizedHandler?.();
  }
  if (err && typeof err.code === 'string') {
    return new ApiError(res.status, err.code, err.message || '请求失败', err.details, requestId);
  }
  return new ApiError(res.status, `HTTP_${res.status}`, `请求失败（HTTP ${res.status}）`, undefined, requestId);
}

export const http = {
  get: <T>(path: string, query?: RequestOptions['query'], signal?: AbortSignal) =>
    apiRequest<T>('GET', path, { query, signal }),
  post: <T>(path: string, body?: unknown, query?: RequestOptions['query']) =>
    apiRequest<T>('POST', path, { body, query }),
  patch: <T>(path: string, body?: unknown, query?: RequestOptions['query']) =>
    apiRequest<T>('PATCH', path, { body, query }),
  put: <T>(path: string, body?: unknown, query?: RequestOptions['query']) => apiRequest<T>('PUT', path, { body, query }),
  delete: <T>(path: string, query?: RequestOptions['query'], body?: unknown) => apiRequest<T>('DELETE', path, { query, body }),
};

/** 给人看的错误文案；接口错误带请求 ID，用户截图就能对上服务端日志（方案 §4.3）。 */
export function errorMessage(err: unknown): string {
  if (err instanceof ApiError) return err.requestId ? `${err.message}（请求 ID：${err.requestId}）` : err.message;
  if (err instanceof Error) return err.message;
  return '操作失败';
}
