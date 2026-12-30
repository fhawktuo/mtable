import { useEffect, useRef, useState } from 'react';
import { Select } from 'antd';
import { create } from 'zustand';
import { http } from '@/api/client';
import { useAuthStore } from '@/store/auth';
import { memberName, replaceMemberNames } from '@/shared/memberNames';
import { currentUserToken } from '@/shared/filterEval';

type Candidate = { id: string; name: string };
const directory = create<{ items?: Candidate[]; error?: boolean }>(() => ({}));
let pending: Promise<void> | undefined;
let generation = 0;
useAuthStore.subscribe((state, old) => {
  if (state.me !== old.me) {
    generation++;
    pending = undefined;
    replaceMemberNames([]);
    directory.setState({}, true);
  }
});

async function load(version: number) {
  const items: Candidate[] = [];
  try {
    for (;;) {
      const page = await http.get<{ items: Candidate[]; more: boolean }>('/members/candidates', { offset: items.length, limit: 100 });
      if (version !== generation) return;
      items.push(...page.items);
      if (!page.more || !page.items.length) break;
    }
    replaceMemberNames(items);
    directory.setState({ items, error: false });
  } catch {
    if (version === generation) directory.setState({ error: true });
  } finally {
    if (version === generation) pending = undefined;
  }
}

export function useMemberNames(enabled: boolean) {
  const user = useAuthStore((s) => s.me?.user.id);
  const state = directory((s) => enabled ? s : undefined);
  useEffect(() => {
    if (enabled && user && !directory.getState().items) pending ??= load(generation);
  }, [enabled, user]);
  return state;
}

export function MemberPicker({ value, multiple, dynamic, onChange, disabled, onClose }: {
  value: unknown; multiple?: boolean; dynamic?: boolean; disabled?: boolean;
  onChange: (ids: string[], current: boolean) => void; onClose?: () => void;
}) {
  const data = useMemberNames(true);
  const cancelled = useRef(false);
  const [draft, setDraft] = useState<string[]>();
  const ids: string[] = draft ?? (currentUserToken(value) ? ['currentUser'] : Array.isArray(value) ? value : value ? [String(value)] : []);
  const options = (data?.items ?? []).map(({ id }) => ({ value: id, label: memberName(id) }));
  if (dynamic) options.unshift({ value: 'currentUser', label: '当前用户' });
  return <Select<string | string[]> showSearch={{ optionFilterProp: 'label' }} allowClear disabled={disabled}
    aria-label="选择成员" placeholder="搜索成员" style={{ width: '100%' }} popupMatchSelectWidth={false}
    options={options} mode={multiple ? 'multiple' : undefined} maxTagCount="responsive"
    loading={!data?.items && !data?.error} notFoundContent={data?.error ? '成员加载失败' : '没有匹配成员'}
    autoFocus={!!onClose} defaultOpen={!!onClose} value={multiple ? ids : ids[0]}
    labelRender={({ label, value: id }) => label ?? memberName(String(id))}
    onInputKeyDown={(e) => { e.stopPropagation(); if (e.key === 'Escape') { cancelled.current = true; onClose?.(); } }}
    onOpenChange={(open) => {
      if (open && !pending) pending = load(generation);
      if (!open && onClose && !cancelled.current) {
        if (draft) onChange(draft, false);
        else onClose();
      }
    }}
    onChange={(next) => {
      const list = Array.isArray(next) ? next : next ? [next] : [];
      if (onClose && multiple) return setDraft(list);
      if (onClose) cancelled.current = true;
      const current = list.at(-1) === 'currentUser';
      onChange(current ? [] : list.filter((id) => id !== 'currentUser'), current);
    }} />;
}
