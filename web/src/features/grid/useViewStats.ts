import { useCallback, useEffect, useState } from 'react';
import { getViewStats, type FilterGroup, type GroupBySpec, type StatsAggregate, type StatsGroup } from '@/api';
import { errorMessage } from '@/api/client';
import { browserTimeZone } from '@/shared/format';

export interface ViewStatsQuery {
  /** 总是显式传：null = 不用任何筛选（工具栏里临时改的筛选也要反映到汇总上） */
  filter: FilterGroup | null;
  groupBy: GroupBySpec[];
  aggregates: StatsAggregate[];
}

export interface ViewStatsHook {
  groups: StatsGroup[];
  /** key → 组 */
  byKey: Map<string, StatsGroup>;
  loading: boolean;
  error: string | null;
  /** 记录增删改之后让汇总重新取 */
  reload: () => void;
}

const keyStr = (key: string | null) => (key === null ? '\u0000' : key);

/** 列底汇总 / 组标题的计数与汇总（合同 §2.2）。enabled 为假时不发请求。 */
export function useViewStats(viewId: string, query: ViewStatsQuery, enabled: boolean, version: number): ViewStatsHook {
  const [groups, setGroups] = useState<StatsGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const key = JSON.stringify([viewId, query, enabled, version, nonce]);

  useEffect(() => {
    if (!enabled) {
      setGroups([]);
      return;
    }
    let alive = true;
    setLoading(true);
    getViewStats(viewId, { filter: query.filter, groupBy: query.groupBy, aggregates: query.aggregates, timeZone: browserTimeZone() })
      .then((res) => {
        if (!alive) return;
        setGroups(res.groups);
        setError(null);
      })
      .catch((err: unknown) => {
        if (!alive) return;
        setError(errorMessage(err));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  const reload = useCallback(() => setNonce((n) => n + 1), []);
  const byKey = new Map(groups.map((g) => [keyStr(g.key), g] as const));
  return { groups, byKey, loading, error, reload };
}
