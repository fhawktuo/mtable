import { useEffect, useState, type ReactNode } from 'react';
import { Link } from 'react-router';
import { Drawer } from 'antd';
import { HomeOutlined, MenuOutlined } from '@ant-design/icons';
import type { Base, Dashboard, Table } from '@/api';
import { solidVar, onSolidTextVar } from '@/theme/palette';
import { Rail } from './Rail';
import { Sidebar } from './Sidebar';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { RecordSearch } from '@/features/search/RecordSearch';

/** 应用主界面布局：54px rail + 240px 侧栏 + 主区；窄屏（< 768px）侧栏收进抽屉，顶部换成一条导航栏 */
export function TableShell({ base, tables, dashboards, currentTableId, currentDashboardId, onNewTable, onTablesChanged, onTableDeleted, onDashboardsChanged, onWebhooks, currentAutomationId, currentPlanId, automationVersion, onAutomationsChanged, children }: {
  base: Base;
  tables: Table[];
  /** M2：Base 下的仪表盘（侧栏「仪表盘」一节） */
  dashboards: Dashboard[];
  currentTableId: string;
  /** M2：当前打开的仪表盘 id（不在仪表盘里时为空串） */
  currentDashboardId: string;
  /** M3：当前打开的自动化 id（不在自动化里时为空串） */
  currentAutomationId: string;
  currentPlanId: string;
  /** 侧栏自动化列表的版本号，变了就重取 */
  automationVersion: number;
  onAutomationsChanged: () => Promise<void>;
  onDashboardsChanged: () => Promise<void>;
  /** 表菜单里的「Webhook」 */
  onWebhooks: (tableId: string) => void;
  onNewTable: () => void;
  onTablesChanged: () => Promise<void>;
  onTableDeleted: (tableId: string) => Promise<void>;
  children: ReactNode;
}) {
  // 窄屏抽屉：换了表或仪表盘就自动收起
  const [navOpen, setNavOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        setSearchOpen(true);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
  const [navCollapsed, setNavCollapsed] = useState(() => {
    try { return localStorage.getItem('mtable:sidebar-collapsed') === '1'; } catch { return false; }
  });
  const toggleNav = () => {
    const next = !navCollapsed;
    setNavCollapsed(next);
    try { localStorage.setItem('mtable:sidebar-collapsed', next ? '1' : '0'); } catch { /* 可继续使用 */ }
  };
  useEffect(() => {
    setNavOpen(false);
  }, [currentTableId, currentDashboardId, currentAutomationId, currentPlanId]);

  const sidebar = (
    <Sidebar
      base={base}
      tables={tables}
      dashboards={dashboards}
      currentTableId={currentTableId}
      currentDashboardId={currentDashboardId}
      onNewTable={onNewTable}
      onTablesChanged={onTablesChanged}
      onTableDeleted={onTableDeleted}
      onDashboardsChanged={onDashboardsChanged}
      onWebhooks={onWebhooks}
      currentAutomationId={currentAutomationId} currentPlanId={currentPlanId}
      automationVersion={automationVersion}
      onAutomationsChanged={onAutomationsChanged}
      onSearch={() => { setNavOpen(false); setSearchOpen(true); }}
    />
  );

  return (
    <div className="h-full flex overflow-hidden bg-bg">
      <div className="hidden md:block shrink-0 h-full">
        <Rail base={base} navCollapsed={navCollapsed} onToggleNav={toggleNav} />
      </div>
      <div className={navCollapsed ? "hidden" : "hidden md:flex min-h-0"} id="workspace-sidebar">
        {sidebar}
      </div>
      <div className="flex-1 flex flex-col min-w-0 min-h-0">
        <header className="md:hidden h-11 shrink-0 flex items-center gap-2 px-2 bg-panel border-b border-border">
          <button
            type="button"
            aria-label="打开导航"
            onClick={() => setNavOpen(true)}
            className="size-8 rounded-md flex items-center justify-center text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer"
          >
            <MenuOutlined />
          </button>
          <span
            className="size-6 rounded flex items-center justify-center text-sm"
            style={{ background: solidVar(base.color), color: onSolidTextVar(base.color) }}
          >
            {base.icon || <span className="text-xs font-semibold">{base.name.slice(0, 1)}</span>}
          </span>
          <span className="flex-1 min-w-0 truncate text-text-3 text-sm">{base.name}</span>
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
          <Link
            to="/"
            aria-label="返回工作台"
            className="size-8 rounded-md flex items-center justify-center text-text-2 hover:bg-panel-3 hover:text-text"
          >
            <HomeOutlined />
          </Link>
        </header>
        {children}
      </div>
      <Drawer
        placement="left"
        size={280}
        open={navOpen}
        onClose={() => setNavOpen(false)}
        title={base.name}
        styles={{ body: { padding: 0 } }}
      >
        {sidebar}
      </Drawer>
      <RecordSearch open={searchOpen} onClose={() => setSearchOpen(false)} baseId={base.id} tables={tables} currentTableId={currentTableId} />
    </div>
  );
}
