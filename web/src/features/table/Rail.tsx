import { Link } from 'react-router';
import { HomeOutlined, MenuFoldOutlined, MenuUnfoldOutlined, TableOutlined } from '@ant-design/icons';
import { Tooltip } from 'antd';
import type { Base } from '@/api';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { solidVar, onSolidTextVar } from '@/theme/palette';
import { cn } from '@/shared/cn';

export function Rail({ base, navCollapsed, onToggleNav }: { base: Base | null; navCollapsed: boolean; onToggleNav: () => void }) {
  return (
    <aside className="h-full w-[var(--mt-rail-w)] shrink-0 bg-panel border-r border-border flex flex-col items-center py-3 gap-3 [&_[data-account-menu]]:px-1 [&_[data-account-menu]>span:last-child]:hidden">
      <Link to="/" className="size-8 rounded-lg bg-primary text-on-color text-sm font-bold flex items-center justify-center" title="mtable 工作台">
        m
      </Link>
      <Tooltip title={navCollapsed ? '展开侧栏' : '收起侧栏'} placement="right">
        <button type="button" onClick={onToggleNav} aria-label={navCollapsed ? '展开侧栏' : '收起侧栏'}
          aria-expanded={!navCollapsed} aria-controls="workspace-sidebar"
          className="size-9 rounded-lg flex items-center justify-center text-text-2 hover:bg-panel-3 hover:text-text">
          {navCollapsed ? <MenuUnfoldOutlined /> : <MenuFoldOutlined />}
        </button>
      </Tooltip>
      <Link to="/" className={cn('size-9 rounded-lg flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text transition-colors')} title="返回工作台">
        <HomeOutlined />
      </Link>
      {base && (
        <Tooltip title={base.name} placement="right">
          <span
            className="size-9 rounded-lg flex items-center justify-center text-lg ring-2 ring-primary-weak"
            style={{ background: solidVar(base.color), color: onSolidTextVar(base.color) }}
          >
            {base.icon || <TableOutlined />}
          </span>
        </Tooltip>
      )}
      {!base && <span className="size-9 rounded-lg bg-panel-3" />}
      {/* 铃铛和账号头像贴在左下角，弹层都朝右 */}
      <div className="mt-auto flex flex-col items-center gap-2">
        <NotificationBell placement="rightTop" />
        <AccountMenu placement="rightTop" />
      </div>
    </aside>
  );
}
