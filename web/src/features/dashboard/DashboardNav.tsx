import { useState } from 'react';
import { useNavigate } from 'react-router';
import { App, Dropdown, Tooltip } from 'antd';
import { DashboardOutlined, DeleteOutlined, EditOutlined, MoreOutlined, PlusOutlined } from '@ant-design/icons';
import { createDashboard, deleteDashboard, updateDashboard, type Dashboard } from '@/api';
import { TextPromptModal } from '@/components/TextPromptModal';
import { InlineNameInput } from '@/components/InlineNameInput';
import { cn } from '@/shared/cn';

/** 侧栏里的「仪表盘」一节：标题行 + 列表。放在与「表」同一个滚动区里。 */
export function DashboardNav({ baseId, dashboards, activeId, onChanged, query = '' }: {
  baseId: string;
  dashboards: Dashboard[];
  activeId: string;
  onChanged: () => Promise<void>;
  query?: string;
}) {
  const navigate = useNavigate();
  const { message, modal } = App.useApp();
  const [creating, setCreating] = useState(false);
  const [renaming, setRenaming] = useState<Dashboard | null>(null);
  const shown = dashboards.filter((dash) => !query || dash.name.toLocaleLowerCase().includes(query));
  if (query && !shown.length) return null;

  const go = (id: string) => navigate('/bases/' + baseId + '/dashboards/' + id);

  const handleCreate = async (name: string) => {
    try {
      const created = await createDashboard(baseId, name);
      setCreating(false);
      await onChanged();
      go(created.id);
    } catch (err) {
      message.error('新建仪表盘失败：' + (err as Error).message);
    }
  };

  const handleRename = async (name: string) => {
    const target = renaming;
    if (!target) return;
    if (name.trim() === target.name) {
      setRenaming((old) => old?.id === target.id ? null : old);
      return;
    }
    try {
      await updateDashboard(target.id, { name });
      setRenaming((old) => old?.id === target.id ? null : old);
      await onChanged();
    } catch (err) {
      message.error('重命名失败：' + (err as Error).message);
    }
  };

  /** 删除前确认；删掉的若是正在看的那个，回 Base 首页（会落到第一张表） */
  const handleDelete = (dash: Dashboard) => {
    modal.confirm({
      title: '删除仪表盘',
      content: '「' + dash.name + '」和它里面的组件会一起删除，无法恢复。',
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      onOk: async () => {
        try {
          await deleteDashboard(dash.id);
          await onChanged();
          if (dash.id === activeId) navigate('/bases/' + baseId);
        } catch (err) {
          message.error('删除失败：' + (err as Error).message);
        }
      },
    });
  };

  return (
    <>
      <div className="mt-4 px-2 pb-1 flex items-center justify-between mt-section-label">
        <span>仪表盘</span>
        <Tooltip title="新建仪表盘">
          <button
            type="button"
            onClick={() => setCreating(true)}
            className="size-6 rounded flex items-center justify-center hover:bg-panel-3 hover:text-text cursor-pointer"
            aria-label="新建仪表盘"
          >
            <PlusOutlined />
          </button>
        </Tooltip>
      </div>
      {dashboards.length === 0 && !query && <div className="px-2 py-1.5 text-xs text-text-3">还没有仪表盘</div>}
      {shown.map((dash) => {
        const active = dash.id === activeId;
        return (
          <div
            key={dash.id}
            data-nav-match
            role="link"
            aria-current={active ? 'page' : undefined}
            tabIndex={0}
            onClick={() => go(dash.id)}
            onKeyDown={(ev) => { if (ev.target === ev.currentTarget && (ev.key === 'Enter' || ev.key === ' ')) { ev.preventDefault(); go(dash.id); } }}
            className={cn(
              'group h-8 pr-1 pl-2 rounded-md flex items-center gap-2 text-sm cursor-pointer text-text-2',
              active ? 'bg-primary-weak text-primary' : 'hover:bg-panel-3 hover:text-text',
            )}
          >
            <span className={cn('size-5 rounded flex items-center justify-center text-xs', active ? 'bg-primary/15' : 'bg-panel-3 text-text-3')}>
              <DashboardOutlined />
            </span>
            {renaming?.id === dash.id ? (
              <InlineNameInput initialValue={dash.name} label="仪表盘名" onCancel={() => setRenaming(null)} onSubmit={handleRename} />
            ) : <span className="flex-1 truncate">{dash.name}</span>}
            {/* 悬停才出现的「⋯」：重命名 / 删除 */}
            <Dropdown
              trigger={['click']}
              menu={{
                items: [
                  { key: 'rename', icon: <EditOutlined />, label: '重命名' },
                  { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true },
                ],
                onClick: ({ key, domEvent }) => {
                  domEvent.stopPropagation();
                  if (key === 'rename') setRenaming(dash);
                  else handleDelete(dash);
                },
              }}
            >
              <button
                type="button"
                aria-label={dash.name + ' 的操作'}
                onClick={(ev) => ev.stopPropagation()}
                className={cn(
                  'size-5 rounded flex items-center justify-center text-text-3 hover:text-text hover:bg-panel-3',
                  active ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 focus:opacity-100',
                )}
              >
                <MoreOutlined />
              </button>
            </Dropdown>
          </div>
        );
      })}
      <TextPromptModal
        open={creating}
        title="新建仪表盘"
        label="仪表盘名"
        initialValue=""
        onCancel={() => setCreating(false)}
        onSubmit={handleCreate}
      />
    </>
  );
}
