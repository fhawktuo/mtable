import { create } from 'zustand';
import { setTransactionHandler } from '@/api/client';
import { labelFor, loadStack, pushUndo, saveStack, type UndoEntry } from '@/features/undo/undoStack';
import { useAuthStore } from './auth';

/**
 * C1 撤销栈（实施方案 12 · C1）：单标签页保留本人最近 50 次可撤销写入。
 * - 栈按标签页会话（sessionStorage 按用户分键），两标签页不串栈
 * - 退出账号清栈
 * - 只有登录会话的交互写入才带 X-MT-Transaction-Id，由 apiRequest 交到这里
 */
interface UndoState {
  userId: string | null;
  entries: UndoEntry[];
  /** 登录用户变了：换人读这个人的栈，退出就清 */
  attach: (userId: string | null) => void;
  push: (entry: UndoEntry) => void;
  remove: (id: string) => void;
  clear: () => void;
}

export const useUndoStore = create<UndoState>((set, get) => ({
  userId: null,
  entries: [],
  attach: (userId) => {
    if (userId === get().userId) return;
    if (userId) set({ userId, entries: loadStack(userId) });
    else {
      const prev = get().userId;
      if (prev) saveStack(prev, []);
      set({ userId: null, entries: [] });
    }
  },
  push: (entry) => {
    const { userId, entries } = get();
    if (!userId) return;
    const next = pushUndo(entries, entry);
    saveStack(userId, next);
    set({ entries: next });
  },
  remove: (id) => {
    const { userId, entries } = get();
    const next = entries.filter((e) => e.id !== id);
    if (next.length !== entries.length && userId) {
      saveStack(userId, next);
      set({ entries: next });
    }
  },
  clear: () => {
    const { userId } = get();
    if (userId) saveStack(userId, []);
    set({ entries: [] });
  },
}));

// 成功响应带了事务 id：只有记录写入才入栈（labelFor 决定）
setTransactionHandler((id, method, path, body) => {
  const label = labelFor(method, path, body);
  if (!label) return;
  useUndoStore.getState().push({ id, label, at: Date.now() });
});

// 跟着登录态走：登录时读这个人的栈，退出时清
let lastUser: string | null | undefined;
const followAuth = (userId: string | null) => {
  if (userId === lastUser) return;
  lastUser = userId;
  useUndoStore.getState().attach(userId);
};
useAuthStore.subscribe((s) => {
  const userId = s.me?.user.id ?? null;
  followAuth(userId);
});
// 这段代码随网格页按需加载，此时登录态多半已经就位：先按当前状态对齐一次，再等变化
followAuth(useAuthStore.getState().me?.user.id ?? null);
