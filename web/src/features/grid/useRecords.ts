import { useCallback, useEffect, useRef, useState } from 'react';
import { searchRecords, type FilterGroup, type GroupBySpec, type RecordItem, type SortItem } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { browserTimeZone } from '@/shared/format';
import { filterUsesRelativeDates } from '@/shared/filterEval';
import { ymdInZone } from '@/shared/time';
import { useTodayMs } from '@/shared/useTodayMs';

export interface RecordsHook {
  orderVersion?: number;
  records: RecordItem[];
  /** 与 records 等长的分组键（没分组时为 null） */
  groups: (string | null)[] | null;
  /** 第一页返回的总数 */
  total: number | null;
  loading: boolean;
  loadingMore: boolean;
  hasMore: boolean;
  error: string | null;
  loadMore: () => void;
  /** 从第一页重取（丢弃已加载的后续页） */
  reload: () => Promise<void>;
  /** 重取，但尽量保住已经加载的条数（分组字段被改掉后记录要换组，得整体重排） */
  reloadKeeping: () => Promise<void>;
  replace: (record: RecordItem) => void;
  remove: (id: string) => void;
  append: (record: RecordItem) => void;
}

export const PAGE_SIZE = 100;
/** 合同：limit 最大 1000 */
const PAGE_MAX = 1000;

export interface RecordsQuery {
  /** 默认按视图加载。无视图的查询（如仪表盘下钻）传表查询函数和表 id。 */
  search?: typeof searchRecords;
  pageSize?: number;
  timeZone?: string;
  /** 服务端另有使用相对日期的筛选时，跨日也需重取。 */
  refreshDaily?: boolean;
  /** 手动续页时若游标失效，重取首页。自动翻页的视图不启用，避免反复刷新。 */
  reloadOnStaleCursor?: boolean;
  groupBy?: GroupBySpec[];
  /** 新增记录后它在哪一组（追加行时要带上组键） */
  groupKeyOf?: (record: RecordItem) => string | null;
}

interface Loaded {
  records: RecordItem[];
  groups: (string | null)[] | null;
}

/**
 * 按 view + 筛选 + 排序（+ 分组）分页读取记录（游标无限加载）。筛选 / 排序变化时清空重取。
 * 分组时同一条记录可能出现在多组里（多选分组），所以按「记录 id + 组键」区分行。
 */
export function useRecords(sourceId: string, filter: FilterGroup | null, sort: SortItem[], enabled = true, query: RecordsQuery = {}): RecordsHook {
  const [orderVersion, setOrderVersion] = useState(0);
  const [loaded, setLoaded] = useState<Loaded>({ records: [], groups: null });
  const [total, setTotal] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMore, setHasMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const cursorRef = useRef<string | null>(null);
  const reqRef = useRef(0);
  const filterRef = useRef(filter);
  const sortRef = useRef(sort);
  const groupByRef = useRef(query.groupBy);
  const groupKeyOfRef = useRef(query.groupKeyOf);
  const loadedRef = useRef(0);
  filterRef.current = filter;
  sortRef.current = sort;
  groupByRef.current = query.groupBy;
  groupKeyOfRef.current = query.groupKeyOf;
  loadedRef.current = loaded.records.length;
  // 相对时间的条件（今天 / 未来 N 天…）跨过午夜结果会变：日期进了 key，午夜或页面回到前台时重新取数
  const { search = searchRecords, pageSize = PAGE_SIZE, timeZone = browserTimeZone(), reloadOnStaleCursor } = query;
  const todayMs = useTodayMs(timeZone);
  const today = query.refreshDaily || filterUsesRelativeDates(filter) ? ymdInZone(todayMs, timeZone) : '';
  const key = JSON.stringify([sourceId, filter, sort, query.groupBy, today, pageSize, timeZone]);

  const rowKey = (r: RecordItem, g: string | null | undefined) => `${r.id}|${g ?? ''}`;

  const fetchPage = useCallback(async (cursor: string | null, version: number, limit: number) => {
    const res = await search(sourceId, { filter: filterRef.current, sort: sortRef.current, groupBy: groupByRef.current, limit, cursor, timeZone });
    if (version !== reqRef.current) return;
    cursorRef.current = res.page.nextCursor;
    setHasMore(Boolean(res.page.nextCursor));
    if (cursor === null) {
      setOrderVersion(res.page.orderVersion ?? 0);
      setTotal(res.page.total);
      setLoaded({ records: res.records, groups: res.recordGroups ? [...res.recordGroups] : null });
      return;
    }
    setLoaded((prev) => {
      const withGroups = prev.groups !== null;
      const seen = new Set(withGroups ? prev.records.map((r, i) => rowKey(r, prev.groups?.[i])) : prev.records.map((r) => r.id));
      const add: RecordItem[] = [];
      const addGroups: (string | null)[] = [];
      res.records.forEach((r, i) => {
        const g = res.recordGroups?.[i] ?? null;
        const k = withGroups ? rowKey(r, g) : r.id;
        if (seen.has(k)) return;
        seen.add(k);
        add.push(r);
        addGroups.push(g);
      });
      return { records: [...prev.records, ...add], groups: withGroups ? [...(prev.groups ?? []), ...addGroups] : null };
    });
  }, [sourceId, search, timeZone]);

  const loadFirst = useCallback(async (limit: number) => {
    const version = ++reqRef.current;
    // 刷新作废了在途的下一页。它的 finally 不能再改新一轮的状态。
    cursorRef.current = null;
    setLoadingMore(false);
    setHasMore(false);
    setLoading(true);
    setError(null);
    try {
      await fetchPage(null, version, limit);
    } catch (err) {
      if (version !== reqRef.current) return;
      setLoaded({ records: [], groups: null });
      setTotal(null);
      setHasMore(false);
      setError(errorMessage(err));
    } finally {
      if (version === reqRef.current) setLoading(false);
    }
  }, [fetchPage]);

  useEffect(() => {
    if (!enabled) return;
    setLoaded({ records: [], groups: null });
    setTotal(null);
    void loadFirst(pageSize);
    return () => {
      reqRef.current += 1;
    };
  }, [key, enabled, loadFirst, pageSize]);

  const loadMore = useCallback(() => {
    const cursor = cursorRef.current;
    if (!cursor || loadingMore) return;
    // 同一帧的多次滚动只消费一次游标。
    cursorRef.current = null;
    const version = reqRef.current;
    setLoadingMore(true);
    setError(null);
    fetchPage(cursor, version, pageSize)
      .catch((err) => {
        if (version !== reqRef.current) return;
        if (reloadOnStaleCursor && ApiError.is(err) && err.code === 'CURSOR_STALE') return loadFirst(pageSize);
        cursorRef.current = cursor;
        setError(errorMessage(err));
      })
      .finally(() => { if (version === reqRef.current) setLoadingMore(false); });
  }, [fetchPage, loadFirst, loadingMore, pageSize, reloadOnStaleCursor]);

  const replace = useCallback((record: RecordItem) => {
    setLoaded((prev) => ({ ...prev, records: prev.records.map((r) => (r.id === record.id ? record : r)) }));
  }, []);
  const remove = useCallback((id: string) => {
    setLoaded((prev) => {
      const keep = prev.records.map((r) => r.id !== id);
      return {
        records: prev.records.filter((_, i) => keep[i]),
        groups: prev.groups ? prev.groups.filter((_, i) => keep[i]) : null,
      };
    });
    setTotal((t) => (t === null ? null : Math.max(0, t - 1)));
  }, []);
  const append = useCallback((record: RecordItem) => {
    setLoaded((prev) => (prev.records.some((r) => r.id === record.id) ? prev : {
      records: [...prev.records, record],
      groups: prev.groups ? [...prev.groups, groupKeyOfRef.current?.(record) ?? null] : null,
    }));
    setTotal((t) => (t === null ? null : t + 1));
  }, []);

  const reload = useCallback(() => loadFirst(pageSize), [loadFirst, pageSize]);
  const reloadKeeping = useCallback(() => loadFirst(Math.min(PAGE_MAX, Math.max(pageSize, loadedRef.current))), [loadFirst, pageSize]);

  return { orderVersion, records: loaded.records, groups: loaded.groups, total, loading, loadingMore, hasMore, error, loadMore, reload, reloadKeeping, replace, remove, append };
}
