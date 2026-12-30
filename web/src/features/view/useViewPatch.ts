import { useCallback, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { App } from 'antd';
import type { Table, UpdateViewInput, View } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { updateView } from '@/api/views';

export type SetTable = Dispatch<SetStateAction<Table | null>>;

export interface ViewPatch<V extends View = View> {
  /** 本地已知的最新视图（保存成功后立即更新，不必等整表重取）；锁着的视图是页面内的临时状态 */
  view: V;
  patchView: (input: UpdateViewInput) => Promise<View | null>;
  /** 用服务端返回的视图替换本地（例如删除字段后重取表） */
  adoptView: (view: V) => void;
  saving: boolean;
}

/** 服务端说页面手里的视图过期了（被人改过 412）或刚被锁上（409）：提示并丢掉本地状态，等广播把新视图带回来 */
export function isStaleViewError(err: unknown): boolean {
  return ApiError.is(err) && (err.code === 'VERSION_CONFLICT' || err.code === 'VIEW_LOCKED');
}

const mergeConfig = (base: View['config'], patch: Partial<View['config']>) => ({ ...base, ...patch });

/**
 * 非网格视图共用的「改视图配置」：PATCH → 更新本地视图 → 写回 Table.views；失败只提示，不回滚界面以外的状态。
 * V4：锁着的视图（lock.mode === 'locked'）把改动留在页面状态、不发请求——按 configVersion 记，刷新或锁一变就回服务端配置。
 */
export function useViewPatch<V extends View>(view: V, setTable: SetTable): ViewPatch<V> {
  const { message } = App.useApp();
  const [local, setLocal] = useState<V | null>(null);
  const [saving, setSaving] = useState(false);
  const pending = useRef(0);
  const [override, setOverride] = useState<{ version: number | undefined; view: V } | null>(null);
  // 锁以服务端的 view 为准：管理员一解锁（广播回来的 configVersion 也变了），临时状态立刻作废
  const locked = view.lock?.mode === 'locked';
  // 表重取回来的视图可能比本地新（别人改了），取 updatedAt 较新者
  const current = local && local.updatedAt > view.updatedAt ? local : view;
  const page = locked && override && override.version === view.configVersion ? override.view : current;

  const adoptView = useCallback((next: V) => {
    setLocal(next);
    setOverride(null);
    setTable((t) => (t?.id === next.tableId ? { ...t, views: t.views.map((v) => (v.id === next.id && (v.configVersion ?? 0) <= (next.configVersion ?? 0) ? next : v)) } : t));
  }, [setTable]);

  const patchView = useCallback(async (input: UpdateViewInput): Promise<View | null> => {
    if (locked) {
      const next = { ...page, ...input, config: input.config ? mergeConfig(page.config, input.config) : page.config } as V;
      setOverride({ version: view.configVersion, view: next });
      return next;
    }
    pending.current += 1;
    setSaving(true);
    try {
      const saved = await updateView(current.id, { ...input, configVersion: input.configVersion ?? current.configVersion });
      // PATCH 不改类型，所以返回的仍是同一种视图
      const typed = saved as V;
      adoptView(typed);
      return typed;
    } catch (err) {
      message.error(`视图保存失败：${errorMessage(err)}`);
      if (isStaleViewError(err)) setLocal(null);
      return null;
    } finally {
      pending.current -= 1;
      if (pending.current === 0) setSaving(false);
    }
  }, [adoptView, current, locked, message, page, view.configVersion]);

  return { view: page, patchView, adoptView, saving };
}
