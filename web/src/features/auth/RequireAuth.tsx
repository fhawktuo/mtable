import { useEffect } from 'react';
import { Navigate, Outlet, useLocation } from 'react-router';
import { useAuthStore } from '@/store/auth';
import { Loading } from '@/components/LoadState';
import { LiveProvider } from '@/features/live/LiveProvider';

/**
 * 登录门：启动时先认一次身份，没登录去登录页（记住回跳地址），登录了但不在任何空间去「未加入空间」页。
 * 公开表单（/f/:token）不走这里。
 */
export function RequireAuth() {
  const me = useAuthStore((s) => s.me);
  const ready = useAuthStore((s) => s.ready);
  const bootstrap = useAuthStore((s) => s.bootstrap);
  const location = useLocation();

  useEffect(() => {
    if (!ready) void bootstrap();
  }, [ready, bootstrap]);

  if (!ready) {
    return (
      <div className="h-full" data-auth-loading>
        <Loading />
      </div>
    );
  }
  if (!me) {
    return <Navigate to="/login" replace state={{ from: location.pathname + location.search }} />;
  }
  if (!me.workspace) return <Navigate to="/no-workspace" replace />;
  // 登录了才开实时长连接（合同 §7.4：全页一条 EventSource）
  return (
    <LiveProvider>
      <Outlet />
    </LiveProvider>
  );
}
