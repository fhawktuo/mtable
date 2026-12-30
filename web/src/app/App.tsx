import { lazy, Suspense } from 'react';
import { Route, Routes, useLocation } from 'react-router';
import { BasesHome } from '@/features/bases/BasesHome';
import { NotFound } from '@/app/NotFound';
import { LoginPage } from '@/features/auth/LoginPage';
import { SetupPage } from '@/features/auth/SetupPage';
import { NoWorkspacePage } from '@/features/auth/NoWorkspacePage';
import { RequireAuth } from '@/features/auth/RequireAuth';
import { Loading } from '@/components/LoadState';
import { PageLoadBoundary } from './PageLoadBoundary';

const TablePage = lazy(() => import('@/features/table/TablePage').then((m) => ({ default: m.TablePage })));
const PublicFormPage = lazy(() => import('@/features/publicForm/PublicFormPage').then((m) => ({ default: m.PublicFormPage })));
const PublicSharePage = lazy(() => import('@/features/share/PublicSharePage').then((m) => ({ default: m.PublicSharePage })));
const MembersPage = lazy(() => import('@/features/members/MembersPage').then((m) => ({ default: m.MembersPage })));
const BaseSettingsPage = lazy(() => import('@/features/export/BaseSettingsPage').then((m) => ({ default: m.BaseSettingsPage })));
const TrashPage = lazy(() => import('@/features/trash/TrashPage').then((m) => ({ default: m.TrashPage })));
const InvitePage = lazy(() => import('@/features/members/InvitePage').then((m) => ({ default: m.InvitePage })));
const SettingsPage = lazy(() => import('@/features/settings/SettingsPage').then((m) => ({ default: m.SettingsPage })));

export function App() {
  const { pathname } = useLocation();
  return (
    <PageLoadBoundary resetKey={pathname}>
      <Suspense fallback={<Loading label="页面加载中…" />}>
        <Routes>
          {/* 公开：登录、首次设置、公开表单、邀请链接 */}
          <Route path="/login" element={<LoginPage />} />
          <Route path="/setup" element={<SetupPage />} />
          <Route path="/no-workspace" element={<NoWorkspacePage />} />
          <Route path="/f/:token" element={<PublicFormPage />} />
          <Route path="/public/shares" element={<PublicSharePage />} />
          <Route path="/invite/:token" element={<InvitePage />} />
          {/* 要登录且在空间里 */}
          <Route element={<RequireAuth />}>
            <Route path="/" element={<BasesHome />} />
            <Route path="/members" element={<MembersPage />} />
            <Route path="/trash" element={<TrashPage />} />
            {/* 系统设置（合同 API-M9）：管理员看，所有者改 */}
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="/settings/:slug" element={<SettingsPage />} />
            <Route path="/bases/:baseId" element={<TablePage />} />
            {/* 站内通知的深链接 /bases/:baseId/:tableId?record=<id>：TablePage 补上第一个视图并打开记录 */}
            <Route path="/bases/:baseId/:tableId" element={<TablePage />} />
            <Route path="/bases/:baseId/:tableId/:viewId" element={<TablePage />} />
            <Route path="/bases/:baseId/dashboards/:dashboardId" element={<TablePage />} />
            <Route path="/bases/:baseId/automations/:automationId" element={<TablePage />} />
            <Route path="/bases/:baseId/import-plans/:planId" element={<TablePage />} />
            {/* Base 设置（导入导出、回收站）：静态段 settings 优先于 :tableId */}
            <Route path="/bases/:baseId/settings/:slug" element={<BaseSettingsPage />} />
          </Route>
          <Route path="*" element={<NotFound />} />
        </Routes>
      </Suspense>
    </PageLoadBoundary>
  );
}
