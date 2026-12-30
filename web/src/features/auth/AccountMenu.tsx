import { useState } from 'react';
import { useNavigate } from 'react-router';
import { Dropdown } from 'antd';
import { LogoutOutlined, SettingOutlined, TeamOutlined, UserOutlined } from '@ant-design/icons';
import { useAuthStore } from '@/store/auth';
import { PALETTE_BASE_KEYS, onSolidTextVar, solidVar } from '@/theme/palette';
import { cn } from '@/shared/cn';
import { AccountDrawer } from './AccountDrawer';
import { avatarColorKey, avatarText } from './authFlow';

/** 头像：名字首字 + 按人固定的底色 */
export function Avatar({ name, email, size = 24, className }: { name: string; email: string | null; size?: number; className?: string }) {
  const key = avatarColorKey(name || email || '?') as (typeof PALETTE_BASE_KEYS)[number];
  return (
    <span
      className={cn('rounded-full shrink-0 inline-flex items-center justify-center font-semibold select-none', className)}
      style={{ width: size, height: size, fontSize: Math.round(size * 0.46), background: solidVar(key), color: onSolidTextVar(key) }}
      aria-hidden
    >
      {avatarText(name, email)}
    </span>
  );
}

/** 右上角的账号入口：点头像出菜单（账号设置 / 退出登录）。窄的地方只显示头像 */
export function AccountMenu({ placement = 'bottomRight' }: { placement?: 'bottomRight' | 'rightTop' }) {
  const navigate = useNavigate();
  const me = useAuthStore((s) => s.me);
  const logout = useAuthStore((s) => s.logout);
  const [settings, setSettings] = useState(false);
  // 管理成员和邀请要管理员（合同 API-M4 §2）
  const canManage = me?.workspace?.role === 'admin' || me?.workspace?.role === 'owner';

  if (!me) return null;
  return (
    <>
      <Dropdown
        trigger={['click']}
        placement={placement}
        menu={{
          items: [
            ...(canManage ? [{ key: 'members', icon: <TeamOutlined />, label: '成员与邀请' }] : []),
            ...(canManage ? [{ key: 'settings', icon: <SettingOutlined />, label: '系统设置' }] : []),
            { key: 'account', icon: <UserOutlined />, label: '账号设置' },
            { type: 'divider' },
            { key: 'logout', icon: <LogoutOutlined />, label: '退出登录' },
          ],
          onClick: ({ key }) => {
            if (key === 'members') navigate('/members');
            else if (key === 'settings') navigate('/settings/general');
            else if (key === 'account') setSettings(true);
            else if (key === 'logout') void logout();
          },
        }}
      >
        <button
          type="button"
          data-account-menu
          aria-label="账号"
          className="h-8 px-1.5 rounded-md flex items-center gap-2 text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer transition-colors"
        >
          <Avatar name={me.user.name} email={me.user.email} />
          <span className="hidden xl:block max-w-[120px] truncate text-sm">{me.user.name}</span>
        </button>
      </Dropdown>
      <AccountDrawer open={settings} onClose={() => setSettings(false)} />
    </>
  );
}
