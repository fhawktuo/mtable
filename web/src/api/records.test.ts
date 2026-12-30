import { afterEach, describe, expect, it, vi } from 'vitest';
import { bulkRecords, createRecord, getRecord, updateRecord } from './records';

const ok = () => new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } });

/** fetch 假身：记下 (url, init) 供断言。 */
const fetchMock = () => vi.fn(async (_url: string, _init?: RequestInit) => ok());

afterEach(() => {
  vi.unstubAllGlobals();
});

/** timeZone 要落在查询串上：同一条记录 GET / PATCH 的公式派生值才能和列表一致（合同 §2.5） */
describe('getRecord / updateRecord 的 timeZone 查询参数', () => {
  it('getRecord：传了 timeZone 放查询串；不传不带', async () => {
    const fetch = fetchMock();
    vi.stubGlobal('fetch', fetch);
    await getRecord('r1', 'Asia/Shanghai');
    expect(fetch.mock.calls[0]?.[0]).toBe('/api/v1/records/r1?timeZone=Asia%2FShanghai');
    await getRecord('r1');
    expect(fetch.mock.calls[1]?.[0]).toBe('/api/v1/records/r1');
  });

  it('updateRecord：expectedVersion 与 timeZone 同在查询串，体里只有 data', async () => {
    const fetch = fetchMock();
    vi.stubGlobal('fetch', fetch);
    await updateRecord('r1', { f1: 'x' }, 3, 'UTC');
    const [url, init] = fetch.mock.calls[0]!;
    expect(url).toBe('/api/v1/records/r1?expectedVersion=3&timeZone=UTC');
    expect(init?.method).toBe('PATCH');
    expect(init?.body).toBe(JSON.stringify({ data: { f1: 'x' } }));
  });

  it('新建和批量写入同样把时区放在查询串', async () => {
    const fetch = fetchMock();
    vi.stubGlobal('fetch', fetch);
    await createRecord('t1', { f1: 0.125 }, 'UTC');
    await bulkRecords('t1', { inserts: [{ data: { f1: 0.125 } }] }, 'UTC');
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([
      '/api/v1/tables/t1/records?timeZone=UTC',
      '/api/v1/tables/t1/records/bulk?timeZone=UTC',
    ]);
  });

});
