import { create } from 'zustand';
import { setUnauthorizedHandler } from '@/api/client';
import { getMe, logout as logoutRequest, type Me } from '@/api/auth';
import { clearStack } from '@/features/undo/undoStack';

/** 退出账号清掉这个标签页的撤销栈（C1）：撤销栈的路由块不一定加载着，所以在这里直接清存储 */
const dropUndoStack = () => {
  const id = useAuthStore.getState().me?.user.id;
  if (id) clearStack(id);
};

interface AuthState {
  me: Me | null;
  /** 启动时问过一次 /auth/me 没有（没问过之前别急着跳登录页） */
  ready: boolean;
  bootstrap: () => Promise<void>;
  setMe: (me: Me | null) => void;
  logout: () => Promise<void>;
}

export const useAuthStore = create<AuthState>()((set) => ({
  me: null,
  ready: false,
  /** 应用启动时认一次身份；没登录、登录过期都算 me = null，由路由门决定去哪 */
  bootstrap: async () => {
    try {
      set({ me: await getMe(), ready: true });
    } catch {
      set({ me: null, ready: true });
    }
  },
  setMe: (me) => set({ me, ready: true }),
  logout: async () => {
    // 接口失败也照样清本地登录态：Cookie 过期了本来就等于没登录
    if ('serviceWorker' in navigator) await import('@/features/notification/WebPush').then(m=>m.unsubscribePush()).catch(()=>undefined);
    await logoutRequest().catch(() => undefined);
    dropUndoStack();
    set({ me: null });
  },
}));

// 任何接口回「没登录 / 登录过期」：清掉本地登录态，路由门会把人送回登录页（/auth/* 自己不触发）
setUnauthorizedHandler(() => {
  dropUndoStack();
  useAuthStore.setState({ me: null });
});
