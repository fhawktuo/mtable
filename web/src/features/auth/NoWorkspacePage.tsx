import { useEffect, useState } from 'react';
import { Navigate } from 'react-router';
import { Button } from 'antd';
import { ReloadOutlined } from '@ant-design/icons';
import { useAuthStore } from '@/store/auth';
import { Loading } from '@/components/LoadState';
import { AuthShell } from './AuthShell';
import { LogoutButton } from './LogoutButton';

/** 登录了，但不是任何空间的成员：等管理员邀请（M4-B），或者退出换账号 */
export function NoWorkspacePage() {
  const me = useAuthStore((s) => s.me);
  const ready = useAuthStore((s) => s.ready);
  const bootstrap = useAuthStore((s) => s.bootstrap);
  const [refreshing, setRefreshing] = useState(false);
  useEffect(() => {
    if (!ready) void bootstrap();
  }, [ready, bootstrap]);

  if (!ready) return <Loading />;
  if (!me) return <Navigate to="/login" replace />;
  if (me.workspace) return <Navigate to="/" replace />;

  const refresh = async () => {
    setRefreshing(true);
    try { await bootstrap(); } finally { setRefreshing(false); }
  };
  return (
    <AuthShell title="你还没有加入任何空间" description="请让空间的管理员给你发邀请链接，打开链接就能加入。" footer={<LogoutButton />}>
      <div className="flex items-center justify-between gap-3 text-sm text-text-2" data-no-workspace>
        <span className="min-w-0 truncate">
          当前账号：<span className="text-text">{me.user.name}</span>
          {me.user.email && <span className="text-text-3">（{me.user.email}）</span>}
        </span>
        <Button size="small" loading={refreshing} icon={<ReloadOutlined />} onClick={() => void refresh()}>
          我已加入，刷新
        </Button>
      </div>
    </AuthShell>
  );
}
