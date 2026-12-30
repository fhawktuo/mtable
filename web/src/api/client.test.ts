import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, errorMessage, http, setTransactionHandler } from './client';
import { clearDiag, diagEntries, diagText } from '@/shared/diag';

const ok = new Response('{}', { status: 200 });

afterEach(() => {
  clearDiag();
  vi.unstubAllGlobals();
});

describe('apiRequest 失败', () => {
  it('非 2xx：ApiError 带请求 ID，errorMessage 带出来，诊断缓冲记一条', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        new Response(JSON.stringify({ error: { code: 'VALIDATION_FAILED', message: '名字太长', details: null } }), {
          status: 400,
          headers: { 'content-type': 'application/json', 'x-request-id': 'req-0123456789abcdef' },
        }),
      ),
    );
    const err = await http.post('/bases/x/mcp-keys', {}).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    const api = err as ApiError;
    expect(api.status).toBe(400);
    expect(api.code).toBe('VALIDATION_FAILED');
    expect(api.requestId).toBe('req-0123456789abcdef');
    expect(errorMessage(api)).toBe('名字太长（请求 ID：req-0123456789abcdef）');
    expect(diagEntries()).toHaveLength(1);
    expect(diagEntries()[0]).toMatchObject({ level: 'warn', source: 'api', requestId: 'req-0123456789abcdef' });
    expect(diagEntries()[0]?.message).toBe('POST /bases/x/mcp-keys → 400 VALIDATION_FAILED');
    expect(diagText()).toContain('POST /bases/x/mcp-keys → 400 VALIDATION_FAILED · 请求 ID req-0123456789abcdef');
  });

  it('5xx 记为 error；启动时问身份的 401 不记', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"error":{"code":"INTERNAL","message":"炸了"}}', { status: 500 })));
    await http.get('/bases').catch(() => undefined);
    expect(diagEntries()[0]).toMatchObject({ level: 'error', source: 'api' });
    expect(diagEntries()[0]?.message).toBe('GET /bases → 500 INTERNAL');
    clearDiag();
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"error":{"code":"AUTHENTICATION_REQUIRED","message":"请先登录"}}', { status: 401 })));
    await http.get('/auth/me').catch(() => undefined);
    expect(diagEntries()).toHaveLength(0);
    // 没有 JSON 体的 502 → HTTP_502
    vi.stubGlobal('fetch', vi.fn(async () => new Response('bad gateway', { status: 502 })));
    const err = (await http.get('/bases').catch((e: unknown) => e)) as ApiError;
    expect(err.code).toBe('HTTP_502');
  });

  it('断网：NETWORK_ERROR 也记一条', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => {
      throw new TypeError('Failed to fetch');
    }));
    const err = (await http.get('/bases').catch((e: unknown) => e)) as ApiError;
    expect(err.code).toBe('NETWORK_ERROR');
    expect(diagEntries()[0]?.message).toBe('GET /bases → 网络错误 NETWORK_ERROR');
    // 没有 errorMessage 的普通错误不受影响
    expect(errorMessage(new Error('x'))).toBe('x');
  });

  it('成功的不记', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ok));
    await http.get('/healthz-like');
    expect(diagEntries()).toHaveLength(0);
  });
});

describe('apiRequest × C1 事务 id', () => {
  afterEach(() => setTransactionHandler(null));

  it('成功响应带 X-MT-Transaction-Id（含 204）→ 交给事务处理器，带上 method / path / body', async () => {
    const seen: unknown[][] = [];
    setTransactionHandler((...args) => seen.push(args));
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ id: 'r1' }), { status: 201, headers: { 'x-mt-transaction-id': 'txn-1' } })),
    );
    await http.post('/tables/t1/records', { data: { a: 1 } });
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status: 204, headers: { 'X-MT-Transaction-Id': 'txn-2' } })));
    expect(await http.delete('/records/r1', { expectedVersion: 1 })).toBeUndefined();
    expect(seen).toEqual([
      ['txn-1', 'POST', '/tables/t1/records', { data: { a: 1 } }],
      ['txn-2', 'DELETE', '/records/r1', undefined],
    ]);
  });

  it('没有事务 id、失败响应（即使带了头）、没装处理器：都不通知', async () => {
    const seen: unknown[][] = [];
    setTransactionHandler((...args) => seen.push(args));
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{}', { status: 200 })));
    await http.get('/records/r1');
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ error: { code: 'WRITE_CONFLICT', message: 'x', details: null } }), { status: 409, headers: { 'x-mt-transaction-id': 'txn-3' } })),
    );
    await http.patch('/records/r1', { data: {} }).catch(() => undefined);
    expect(seen).toEqual([]);
    setTransactionHandler(null);
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{}', { status: 200, headers: { 'x-mt-transaction-id': 'txn-4' } })));
    await expect(http.get('/records/r1')).resolves.toEqual({});
  });
});
