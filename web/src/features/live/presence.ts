import { useEffect, useMemo } from 'react';
import { create } from 'zustand';
import { leavePresence, liveClientId, reportPresence, type PresenceBody } from '@/api/live';
import { useAuthStore } from '@/store/auth';
import { useUiStore } from '@/store/ui';
import { useLiveEvent } from './useLive';
import { applyPresence, cellKey, presenceView, prunePresence, type PresenceEntry, type PresenceMap, type PresenceView } from './presenceModel';

interface PresenceState {
  entries: PresenceMap;
  /** 「表|记录|字段」→ 正在编辑它的人；格子按 key 订阅，别人的心跳不会让整张网格重渲染 */
  editingByCell: Map<string, PresenceEntry>;
}

export const usePresenceStore = create<PresenceState>()(() => ({ entries: new Map(), editingByCell: new Map() }));

function reindex(entries: PresenceMap): Map<string, PresenceEntry> {
  const idx = new Map<string, PresenceEntry>();
  for (const e of entries.values()) {
    if (e.state !== 'editing') continue;
    idx.set(cellKey(e.tableId, e.recordId ?? '', e.fieldId), e);
  }
  return idx;
}

/** 挂在 LiveProvider 里：把 presence 帧收进 store，定期清过期的。 */
export function PresenceCollector() {
  useLiveEvent((ev) => {
    if (ev.type !== 'presence') return;
    usePresenceStore.setState((s) => {
      const entries = applyPresence(s.entries, ev);
      return entries === s.entries ? s : { entries, editingByCell: reindex(entries) };
    });
  });
  useEffect(() => {
    const timer = window.setInterval(() => {
      usePresenceStore.setState((s) => {
        const entries = prunePresence(s.entries);
        return entries === s.entries ? s : { entries, editingByCell: reindex(entries) };
      });
    }, 30_000);
    return () => window.clearInterval(timer);
  }, []);
  return null;
}

export function useTablePresence(tableId: string | null | undefined): PresenceView {
  const entries = usePresenceStore((s) => s.entries);
  const selfId = useAuthStore((s) => s.me?.user.id ?? null);
  return useMemo(() => presenceView(entries, tableId, selfId), [entries, tableId, selfId]);
}

/** 这个格子有没有别人正在编辑（没有就 null；按 key 订阅，心跳不会打扰） */
export function useEditingBy(tableId: string, recordId: string, fieldId: string | null): PresenceEntry | null {
  const selfId = useAuthStore((s) => s.me?.user.id ?? null);
  const entry = usePresenceStore((s) => s.editingByCell.get(cellKey(tableId, recordId, fieldId)) ?? null);
  return entry && entry.userId !== selfId ? entry : null;
}

/**
 * 这条记录上有谁正在编辑，返回名字；没有就 null。
 * fieldId 传 undefined = 任意格子或整条记录都算；传 null = 只看「整条记录」那种（记录抽屉）。
 */
export function useEditingLabel(tableId: string, recordId: string, fieldId: string | null | undefined): string | null {
  const entries = usePresenceStore((s) => s.entries);
  const selfId = useAuthStore((s) => s.me?.user.id ?? null);
  return useMemo(() => {
    for (const e of entries.values()) {
      if (e.state !== 'editing' || e.tableId !== tableId || e.recordId !== recordId || e.userId === selfId) continue;
      if (fieldId === undefined || e.fieldId === fieldId) return e.userName ?? null;
    }
    return null;
  }, [entries, tableId, recordId, fieldId, selfId]);
}

const VIEWING_EVERY_MS = 30_000;
const EDITING_EVERY_MS = 5_000;

function beat(body: PresenceBody) {
  void reportPresence({ ...body, clientId: liveClientId() }).catch(() => undefined);
}

function leave(body: PresenceBody) {
  void leavePresence({ ...body, clientId: liveClientId() }).catch(() => undefined);
}

/** 打开着某张表：30 秒报一次「我在看」；页面藏着不报（别人就不用看见你），离开时说一声走了。 */
export function useReportViewing(tableId: string | null): void {
  useEffect(() => {
    if (!tableId) return;
    const body: PresenceBody = { tableId, state: 'viewing' };
    const tick = () => {
      if (document.visibilityState === 'visible') beat(body);
    };
    tick();
    const timer = window.setInterval(tick, VIEWING_EVERY_MS);
    const onVisibility = () => {
      if (document.visibilityState === 'visible') tick();
      else leave(body);
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisibility);
      leave(body);
    };
  }, [tableId]);
}

/** 正在编辑某条记录的某个字段（fieldId 为 null = 记录抽屉里整条）：5 秒一报，不编辑了立刻说一声。 */
export function useReportEditing(key: { tableId: string; recordId: string; fieldId: string | null } | null): void {
  const tableId = key?.tableId;
  const recordId = key?.recordId;
  const fieldId = key?.fieldId;
  useEffect(() => {
    if (!tableId || !recordId) return;
    const body: PresenceBody = { tableId, recordId, fieldId: fieldId ?? undefined, state: 'editing' };
    beat(body);
    const timer = window.setInterval(() => beat(body), EDITING_EVERY_MS);
    return () => {
      window.clearInterval(timer);
      leave(body);
    };
  }, [tableId, recordId, fieldId]);
}

/** 网格里进入编辑态的那个格子 */
export function useReportCellEditing(tableId: string): void {
  const editing = useUiStore((s) => s.editing);
  const recordId = useUiStore((s) => s.selection?.recordId ?? null);
  const fieldId = useUiStore((s) => s.selection?.fieldId ?? null);
  useReportEditing(editing && recordId && fieldId ? { tableId, recordId, fieldId } : null);
}
