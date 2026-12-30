import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RecordItem } from '@/api';
import { searchRecords } from '@/api';
import { useRecords } from './useRecords';

vi.mock('@/api', () => ({ searchRecords: vi.fn() }));

const row = (n: number): RecordItem => ({
  id: `r${n}`, tableId: 't1', version: 1, createdAt: '', updatedAt: '',
  createdBy: 'u1', updatedBy: 'u1', data: { title: `记录 ${n}` },
});

afterEach(cleanup);

describe('useRecords 分页', () => {
  beforeEach(() => vi.mocked(searchRecords).mockReset());

  it('网格或画册实时刷新时抛弃旧分页，刷新后可继续翻页且旧响应不会覆盖', async () => {
    const page = (n: number, nextCursor: string | null) => ({
      records: [row(n)], page: { limit: 100, total: 2, nextCursor },
    });
    const delayed = () => {
      let resolve!: (value: ReturnType<typeof page>) => void;
      const promise = new Promise<ReturnType<typeof page>>((done) => { resolve = done; });
      return { promise, resolve };
    };
    const stale = delayed();
    const fresh = delayed();
    vi.mocked(searchRecords)
      .mockResolvedValueOnce(page(1, 'old'))
      .mockReturnValueOnce(stale.promise)
      .mockResolvedValueOnce(page(2, 'new'))
      .mockReturnValueOnce(fresh.promise);
    const { result } = renderHook(() => useRecords('v1', null, []));
    await waitFor(() => expect(result.current.hasMore).toBe(true));
    act(() => { result.current.loadMore(); result.current.loadMore(); });
    expect(result.current.loadingMore).toBe(true);
    expect(searchRecords).toHaveBeenCalledTimes(2);
    await act(() => result.current.reloadKeeping());
    expect(result.current.loadingMore).toBe(false);
    act(() => result.current.loadMore());
    expect(vi.mocked(searchRecords).mock.calls.at(-1)?.[1]?.cursor).toBe('new');
    await act(async () => { stale.resolve(page(42, 'stale')); });
    expect(result.current.loadingMore).toBe(true);
    expect(result.current.records.map((r) => r.id)).toEqual(['r2']);
    await act(async () => { fresh.resolve(page(3, null)); });
    expect(result.current.records.map((r) => r.id)).toEqual(['r2', 'r3']);
    expect(result.current.loadingMore || result.current.hasMore).toBe(false);
  });

  it('加载下一页并按记录 ID 去重，游标结束后关闭继续加载', async () => {
    let page = 0;
    vi.mocked(searchRecords).mockImplementation(async (_viewId, query) => {
      page += 1;
      if (query?.cursor || page > 1) {
        return {
          records: Array.from({ length: 100 }, (_, i) => row(i + 99)),
          page: { limit: 100, total: 199, nextCursor: null },
        };
      }
      return {
        records: Array.from({ length: 100 }, (_, i) => row(i)),
        page: { limit: 100, total: 199, nextCursor: 'page-2' },
      };
    });

    const { result } = renderHook(() => useRecords('v1', null, []));
    await waitFor(() => expect(result.current.records).toHaveLength(100));
    expect(result.current.hasMore).toBe(true);

    act(() => result.current.loadMore());
    await waitFor(() => expect(result.current.records).toHaveLength(199));
    expect(result.current.records[0]?.id).toBe('r0');
    expect(result.current.records.at(-1)?.id).toBe('r198');
    expect(result.current.hasMore).toBe(false);
  });
});
