import { Link } from 'react-router';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { TrashPanel } from './TrashPanel';

/** 工作台的回收站（合同 API-M5 §4.1）：只有被删的数据空间 */
export function TrashPage() {
  return (
    <div className="h-full flex flex-col bg-bg">
      <header className="h-[var(--mt-topbar-h)] shrink-0 flex items-center justify-between px-5 bg-panel border-b border-border">
        <Link to="/" className="flex items-center gap-2.5 text-text">
          <span className="size-6 rounded-md bg-primary text-on-color text-sm font-bold flex items-center justify-center">m</span>
          <span className="font-semibold text-md">mtable</span>
          <span className="text-border-2 mx-1">/</span>
          <span className="text-text-2">回收站</span>
        </Link>
        <div className="flex items-center gap-3">
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
        </div>
      </header>
      <main className="flex-1 overflow-auto p-6">
        <div className="max-w-[1120px] mx-auto flex flex-col gap-6">
          <div>
            <h1 className="mt-page-title mb-1">回收站</h1>
            <p className="text-sm text-text-3">在保留期内可以恢复或彻底删除已删除的数据空间。</p>
          </div>
          <TrashPanel />
        </div>
      </main>
    </div>
  );
}
