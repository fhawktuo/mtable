import { useState } from 'react';
import { useNavigate } from 'react-router';
import { App, Button, Dropdown, Input } from 'antd';
import { ApiOutlined, DeleteOutlined, EditOutlined, MoreOutlined, PlusOutlined, RobotOutlined, SearchOutlined, SwapOutlined, TableOutlined } from '@ant-design/icons';
import { deleteTable, updateTable, type Base, type Dashboard, type Table } from '@/api';
import { DashboardNav } from '@/features/dashboard/DashboardNav';
import { ImportPlanNav } from '@/features/importPlan/ImportPlanNav';
import { AutomationNav } from '@/features/automation/AutomationNav';
import { InlineNameInput } from '@/components/InlineNameInput';
import { solidVar, onSolidTextVar } from '@/theme/palette';
import { cn } from '@/shared/cn';

export function Sidebar({
  base, tables, dashboards, currentTableId, currentDashboardId, onTablesChanged, onTableDeleted, onNewTable, onDashboardsChanged, onWebhooks, currentAutomationId, currentPlanId, automationVersion, onAutomationsChanged, onSearch,
}: {
  base: Base;
  tables: Table[];
  dashboards: Dashboard[];
  currentTableId: string;
  currentDashboardId: string;
  currentAutomationId: string;
  currentPlanId: string;
  automationVersion: number;
  onAutomationsChanged: () => Promise<void>;
  onDashboardsChanged: () => Promise<void>;
  onTablesChanged: () => Promise<void>;
  onTableDeleted: (tableId: string) => Promise<void>;
  onNewTable: () => void;
  onWebhooks: (tableId: string) => void;
  onSearch: () => void;
}) {
  const { message, modal } = App.useApp();
  const navigate = useNavigate();
  const [renaming, setRenaming] = useState<Table | null>(null);
  const [query, setQuery] = useState('');
  const term = query.trim().toLocaleLowerCase();
  const shownTables = tables.filter((t) => !term || t.name.toLocaleLowerCase().includes(term));

  const handleRename = async (name: string) => {
    const target = renaming;
    if (!target) return;
    try {
      await updateTable(target.id, { name });
      setRenaming((old) => old?.id === target.id ? null : old);
      await onTablesChanged();
    } catch (err) {
      message.error(`重命名失败：${(err as Error).message}`);
    }
  };

  const handleDelete = (table: Table) => {
    modal.confirm({
      title: '删除表',
      autoFocusButton: 'cancel',
      content: `确定将「${table.name}」移入回收站？其中的字段和记录会一并移入回收站，可在保留期内从数据空间菜单恢复。`,
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      async onOk() {
        try {
          await deleteTable(table.id);
          message.success('已删除');
          await onTableDeleted(table.id);
        } catch (err) {
          message.error(`删除失败：${(err as Error).message}`);
        }
      },
    });
  };

  return (
    <aside className="w-full md:w-[var(--mt-side-w)] shrink-0 h-full bg-panel md:border-r border-border flex flex-col min-h-0">
      <div className="h-14 shrink-0 flex items-center gap-2.5 px-4 border-b border-border">
        <span
          className="size-7 rounded-md flex items-center justify-center text-base"
          style={{ background: solidVar(base.color), color: onSolidTextVar(base.color) }}
        >
          {base.icon || <TableOutlined />}
        </span>
        <span className="font-semibold text-text truncate">{base.name}</span>
        {/* Base 级的设置（导入导出、回收站、MCP、模型调用）从这里进（合同 API-M5 §6、API-M6 §3.1） */}
        <Dropdown
          trigger={['click']}
          menu={{
            items: [
              { key: 'import-export', icon: <SwapOutlined />, label: '导入导出' },
              { key: 'trash', icon: <DeleteOutlined />, label: '回收站' },
              { key: 'mcp', icon: <ApiOutlined />, label: 'MCP' },
              { key: 'llm-calls', icon: <RobotOutlined />, label: '模型分类调用' },
            ],
            onClick: ({ key }) => {
              if (key === 'import-export') navigate(`/bases/${base.id}/settings/import-export`);
              if (key === 'trash') navigate(`/bases/${base.id}/settings/trash`);
              if (key === 'mcp') navigate(`/bases/${base.id}/settings/mcp`);
              if (key === 'llm-calls') navigate(`/bases/${base.id}/settings/llm-calls`);
            },
          }}
        >
          <button type="button" aria-label="数据空间菜单" className="ml-auto size-6 rounded flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text cursor-pointer">
            <MoreOutlined />
          </button>
        </Dropdown>
      </div>
      <div className="px-3 pt-3 pb-2">
        <Button block type="default" icon={<SearchOutlined />} onClick={onSearch} className="mb-2 text-left" aria-label="搜索记录">
          <span className="flex-1 text-left">搜索记录</span><span className="text-xs text-text-3">⌘ K</span>
        </Button>
        <Input allowClear prefix={<SearchOutlined className="text-text-3" />} value={query}
          onChange={(e) => setQuery(e.target.value)} placeholder="搜索导航" aria-label="搜索工作区导航" />
      </div>
      {(!term || shownTables.length > 0) && <div className="px-4 pt-2 pb-1 flex items-center justify-between">
        <span className="mt-section-label">表</span>
        <Button type="text" size="small" icon={<PlusOutlined />} onClick={onNewTable} aria-label="新建表">新建表</Button>
      </div>}
      <nav className="flex-1 overflow-auto px-2 py-1" aria-label="工作区导航" data-nav-search={term ? 'active' : undefined}>
        {tables.length === 0 && !term && <div className="px-2 py-3 text-xs text-text-3">还没有表</div>}
        {shownTables.map((table) => {
          const active = table.id === currentTableId;
          // 点整行就切过去（落到这张表的第一个视图）；只有「⋯」和它弹出的菜单不冒泡
          const firstView = table.views[0];
          const go = () => navigate(firstView ? `/bases/${base.id}/${table.id}/${firstView.id}` : `/bases/${base.id}/${table.id}`);
          return (
            <div
              key={table.id}
              data-nav-match
              role="link"
              tabIndex={0}
              aria-current={active ? 'page' : undefined}
              onClick={go}
              onKeyDown={(ev) => {
                if (ev.target === ev.currentTarget && (ev.key === 'Enter' || ev.key === ' ')) { ev.preventDefault(); go(); }
              }}
              className={cn(
                'group h-8 -mx-0 px-2 rounded-md flex items-center gap-2 text-sm cursor-pointer text-text-2',
                active ? 'bg-primary-weak text-primary' : 'hover:bg-panel-3 hover:text-text',
              )}
            >
              <span className={cn('size-5 rounded flex items-center justify-center text-xs', active ? 'bg-primary/15' : 'bg-panel-3 text-text-3')}>
                <TableOutlined />
              </span>
              {renaming?.id === table.id ? (
                <InlineNameInput initialValue={table.name} label="表名" onCancel={() => setRenaming(null)} onSubmit={handleRename} />
              ) : <span className="flex-1 truncate">{table.name}</span>}
              <Dropdown
                trigger={['click']}
                menu={{
                  items: [
                    { key: 'webhooks', icon: <ApiOutlined />, label: 'Webhook' },
                    { key: 'rename', icon: <EditOutlined />, label: '重命名' },
                    { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true },
                  ],
                  onClick: ({ key, domEvent }) => {
                    domEvent.stopPropagation();
                    if (key === 'webhooks') onWebhooks(table.id);
                    if (key === 'rename') setRenaming(table);
                    if (key === 'delete') handleDelete(table);
                  },
                }}
              >
                <button
                  type="button"
                  aria-label="表菜单"
                  onClick={(ev) => ev.stopPropagation()}
                  className={cn('size-6 rounded flex items-center justify-center hover:bg-panel-3/80', active ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 focus:opacity-100')}
                >
                  <MoreOutlined />
                </button>
              </Dropdown>
            </div>
          );
        })}
        <DashboardNav baseId={base.id} dashboards={dashboards} activeId={currentDashboardId} onChanged={onDashboardsChanged} query={term} />
        <AutomationNav baseId={base.id} activeId={currentAutomationId} version={automationVersion} tables={tables} onChanged={onAutomationsChanged} query={term} />
        <ImportPlanNav baseId={base.id} activeId={currentPlanId} version={automationVersion} query={term} />
        {term && <div className="mt-nav-empty" role="status">
          <span>没有匹配的导航项</span>
          <Button size="small" type="link" onClick={() => setQuery('')}>清除搜索</Button>
        </div>}
      </nav>

    </aside>
  );
}
