import { useEffect, useEffectEvent, useState } from 'react';
import { createStore, useStore } from 'zustand';
import type { FormView, ViewFormConfig } from '@/api';
import { useAuthStore } from '@/store/auth';
import type { ViewPatch } from '@/features/view/useViewPatch';

interface PendingForm {
  form?: ViewFormConfig;
  version?: number;
  timer?: ReturnType<typeof setTimeout>;
  saving?: Promise<boolean>;
  failed?: boolean;
}

// 仅保存当前标签页中未写完的草稿。切走再回来时仍沿用同一个请求和编辑起点版本。
const newQueue = () => createStore<PendingForm>(() => ({}));
const unsaved = new Map<string, ReturnType<typeof newQueue>>();
const SAVE_DELAY_MS = 400;

export function useFormDraft({ view, patchView }: ViewPatch<FormView>) {
  const userId = useAuthStore((s) => s.me?.user.id);
  const key = userId + ':' + view.id;
  const [queue] = useState(() => unsaved.get(key) ?? newQueue());
  const pending = useStore(queue);
  const dirty = !!pending.form;
  const locked = view.lock?.mode === 'locked';
  const discard = () => {
    unsaved.delete(key);
    queue.setState({}, true);
  };
  const flush = (): Promise<boolean> => {
    const state = queue.getState();
    if (!state.form) return Promise.resolve(true);
    if (state.saving) return state.saving;
    clearTimeout(state.timer);
    if (locked) {
      queue.setState({ failed: true, timer: undefined });
      return Promise.resolve(false);
    }
    const drain = async () => {
      let version = state.version;
      while (true) {
        const form = queue.getState().form!;
        const saved = await patchView({ config: { form }, configVersion: version });
        if (!saved) {
          queue.setState({ failed: true, saving: undefined, version });
          return false;
        }
        if (form === queue.getState().form) {
          discard();
          return true;
        }
        // 请求在途又有输入，只写最后一版。不能沿用旧版本，也不能接管他人的更新。
        version = saved.configVersion;
      }
    };
    const saving = drain();
    queue.setState({ saving, timer: undefined, failed: false });
    return saving;
  };
  const save = (form: ViewFormConfig) => {
    if (locked) {
      void patchView({ config: { form } }); // 锁定时只更新本页预览
      return;
    }
    const state = queue.getState();
    clearTimeout(state.timer);
    unsaved.set(key, queue);
    queue.setState({
      form, version: state.version ?? view.configVersion, failed: false,
      timer: state.saving ? undefined : setTimeout(() => void flush(), SAVE_DELAY_MS),
    });
  };
  const leave = useEffectEvent(() => {
    if (queue.getState().timer !== undefined) void flush();
  });
  useEffect(() => () => leave(), []);
  useEffect(() => {
    if (!dirty) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [dirty]);
  return {
    draft: locked ? view.config.form : pending.form ?? view.config.form,
    save, flush, discard, locked, dirty, failed: pending.failed, saving: !!pending.saving,
  };
}
