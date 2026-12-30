import { BaseArchive } from './BaseArchive';
import { OpenApiPanel } from './OpenApiPanel';
import { PermissionsPanel } from '@/features/settings/PermissionsPanel';
import { useAuthStore } from '@/store/auth';
import { Link, Navigate, useParams } from 'react-router';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { getBase } from '@/api';
import { useResource } from '@/app/useResource';
import { LoadError } from '@/components/LoadState';
import { JobsPanel } from './JobsPanel';
import { ImportButton } from '@/features/import/ImportButton';
import { TrashPanel } from '@/features/trash/TrashPanel';
import { McpPanel } from '@/features/mcp/McpPanel';
import { LlmCallsPanel } from '@/features/llmCalls/LlmCallsPanel';
import { AuditLogPanel } from '@/features/settings/AuditLogPanel';
import { SettingsNavigation } from '@/features/settings/SettingsNavigation';

const TABS = [
  { slug: 'import-export', label: '导入导出', description: '查看这个数据空间的导入和导出任务。导出文件可在保留期内下载，任务完成后会发送通知。' },
  { slug: 'permissions', label: '数据权限', description: '按表和角色限制可见记录与字段。所有者始终保留完整权限。' },
  { slug: 'trash', label: '回收站', description: '恢复或彻底删除这个数据空间中的表、字段、视图和记录。保留期内可以恢复。' },
  { slug: 'api', label: 'API 文档', description: '搜索接口，复制只读查询示例，或下载当前权限范围内的 OpenAPI 规范。' },
  { slug: 'mcp', label: 'MCP', description: '管理外部智能体访问这个数据空间的密钥，并查看最近调用。' },
  { slug: 'llm-calls', label: '模型分类调用', description: '查看分类结果、人工修正和用量统计，不含 AI 单元格生成。' },
  { slug: 'audit', label: '操作日志', description: '查看这个数据空间的操作记录。记录级改动可在对应表的历史中查看。' },
] as const;
type Slug = (typeof TABS)[number]['slug'];
const isSlug = (v: string): v is Slug => TABS.some((tab) => tab.slug === v);

/** 数据空间设置的各页共用导航和内容区域。 */
export function BaseSettingsPage() {
  const { baseId = '', slug = '' } = useParams();
  const base = useResource(() => getBase(baseId), [baseId]);

  const role = useAuthStore((s) => s.me?.workspace?.role);
  const canManage = role === 'admin' || role === 'owner';
  if (!isSlug(slug) || (slug === 'permissions' && !canManage)) return <Navigate to={`/bases/${baseId}/settings/import-export`} replace />;
  const tab = TABS.find((item) => item.slug === slug)!;

  return (
    <div className="h-full flex flex-col bg-bg">
      <header className="h-[var(--mt-topbar-h)] shrink-0 flex items-center justify-between px-5 bg-panel border-b border-border">
        <Link to={`/bases/${baseId}`} className="flex items-center gap-2.5 text-text min-w-0">
          <span className="size-6 shrink-0 rounded-md bg-primary text-on-color text-sm font-bold flex items-center justify-center">m</span>
          <span className="font-semibold text-md">mtable</span>
          <span className="text-border-2 mx-1">/</span>
          <span className="text-text-2 truncate max-w-48">{base.data?.base.name ?? '…'}</span>
          <span className="text-border-2 mx-1">/</span>
          <span className="text-text-2">设置</span>
        </Link>
        <div className="flex items-center gap-3">
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
        </div>
      </header>
      <main className="flex-1 overflow-auto px-4 py-6 sm:px-8">
        <div className="mx-auto max-w-[1280px] flex flex-col gap-6">
          <h1 className="mt-page-title">设置</h1>
          {base.error ? (
            <LoadError message={base.error} onRetry={() => void base.reload()} />
          ) : (
            <div className="mt-settings-layout">
              <SettingsNavigation active={slug} items={TABS.filter((item) => canManage || item.slug !== 'permissions').map((item) => ({
                key: item.slug, label: item.label, to: `/bases/${baseId}/settings/${item.slug}`,
              }))} />
              <section className="min-w-0 flex flex-col gap-5" aria-label={tab.label}>
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="flex-1 min-w-0">
                    <h2 className="text-lg font-semibold text-text">{tab.label}</h2>
                    <p className="mt-1 text-sm text-text-3">{tab.description}</p>
                  </div>
                  {slug === 'import-export' && <ImportButton baseId={baseId} primary />}
                </div>
                {slug === 'import-export' && role === 'owner' && <BaseArchive key={"archive-" + baseId} baseId={baseId} />}
                {slug === 'import-export' && <JobsPanel key={baseId} baseId={baseId} />}
                {slug === 'permissions' && <PermissionsPanel key={baseId} baseId={baseId} owner={role === 'owner'} />}
                {slug === 'trash' && <TrashPanel key={baseId} baseId={baseId} />}
                {slug === 'api' && <OpenApiPanel key={baseId} baseId={baseId} />}
                {slug === 'mcp' && <McpPanel key={baseId} baseId={baseId} />}
                {slug === 'llm-calls' && <LlmCallsPanel key={baseId} baseId={baseId} />}
                {slug === 'audit' && <AuditLogPanel key={baseId} baseId={baseId} />}
              </section>
            </div>
          )}
        </div>
      </main>
    </div>
  );
}
