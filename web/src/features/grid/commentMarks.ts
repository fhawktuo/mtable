import { useCallback, useEffect } from 'react';
import { create } from 'zustand';
import { getCommentMarks } from '@/api/comments';
import { useDebouncedCallback, useLiveEvent } from '@/features/live/useLive';
import { cellKey, marksByKey } from '@/features/record/commentsModel';

/**
 * 每张表「还没解决的讨论」角标（合同 API-M4 §5 comment-marks）。
 * 网格打开一张表时取一次；这张表的评论变了（comments.changed）重取；本地发了评论也让它 +1。
 */
interface MarksState {
  /** tableId → 键到条数 */
  byTable: Record<string, Map<string, number>>;
  set: (tableId: string, marks: Map<string, number>) => void;
}

export const useCommentMarksStore = create<MarksState>()((set) => ({
  byTable: {},
  set: (tableId, marks) => set((s) => ({ byTable: { ...s.byTable, [tableId]: marks } })),
}));

/** 取一张表的角标并订阅它的变化；返回这张表的键 → 条数（没取过是空 Map） */
export function useCommentMarks(tableId: string | null | undefined): Map<string, number> {
  const load = useCallback(async () => {
    if (!tableId) return;
    try {
      const r = await getCommentMarks(tableId);
      useCommentMarksStore.getState().set(tableId, marksByKey(r.marks));
    } catch {
      // 网络抖动：角标先不显示，下次评论变更再取
    }
  }, [tableId]);
  useEffect(() => {
    void load();
  }, [load]);
  const fire = useDebouncedCallback(load, 300);
  useLiveEvent(
    useCallback(
      (ev) => {
        if (ev.type === 'ready' && tableId) fire();
        if (ev.type === 'comments.changed' && ev.tableId === tableId) fire();
      },
      [tableId, fire],
    ),
  );
  return useCommentMarksStore((s) => s.byTable[tableId ?? ''] ?? EMPTY);
}

const EMPTY: Map<string, number> = new Map();

/** 某个单元格（或整条记录）的角标数 */
export function useCommentCount(tableId: string, recordId: string, fieldId: string | null | undefined): number {
  const marks = useCommentMarksStore((s) => s.byTable[tableId]);
  return marks?.get(cellKey(recordId, fieldId)) ?? 0;
}

/** 本地写了一条评论 / 解决了一条：立刻重取这张表的角标 */
export function bumpCommentMarks(tableId: string): void {
  void getCommentMarks(tableId)
    .then((r) => useCommentMarksStore.getState().set(tableId, marksByKey(r.marks)))
    .catch(() => undefined);
}
