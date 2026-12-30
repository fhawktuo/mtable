import { useEffect, useRef, useState, type DragEvent, type ReactNode } from 'react';
import { useNavigate } from 'react-router';
import {
  AppstoreOutlined, BarChartOutlined, CalendarOutlined, CopyOutlined, DeleteOutlined, EditOutlined, FormOutlined,
  LeftOutlined, LinkOutlined, LockOutlined, MoreOutlined, PictureOutlined, PlusOutlined, RightOutlined, TableOutlined, UnlockOutlined,
} from '@ant-design/icons';
import { App, Checkbox, Dropdown, Modal, Radio, Tooltip } from 'antd';
import type { DuplicateViewInput, Table, View, ViewType, WorkspaceRole } from '@/api';
import { PublicLinksModal } from '@/features/share/PublicLinksModal';
import { roleAtLeast } from '@/features/members/membersModel';
import { useAuthStore } from '@/store/auth';
import { ApiError, errorMessage } from '@/api/client';
import { createView, deleteView, duplicateView, lockView, reorderViews, setViewVisibility, updateView } from '@/api/views';
import { TextPromptModal } from '@/components/TextPromptModal';
import { InlineNameInput } from '@/components/InlineNameInput';
import { VIEW_TYPE_LABELS } from '@/shared/viewCopy';
import { DuplicateViewModal } from './DuplicateViewModal';

export { VIEW_TYPE_LABELS };

const VIEW_TYPE_ICONS: Record<ViewType, ReactNode> = {
  grid: <TableOutlined />,
  kanban: <AppstoreOutlined />,
  gallery: <PictureOutlined />,
  calendar: <CalendarOutlined />,
  gantt: <BarChartOutlined />,
  form: <FormOutlined />,
};

export function ViewTypeIcon({ type, className }: { type: ViewType; className?: string }) {
  return <span className={className}>{VIEW_TYPE_ICONS[type]}</span>;
}

export const VIEW_TYPES: ViewType[] = ['grid', 'kanban', 'gallery', 'calendar', 'gantt', 'form'];

/** V4：锁着的视图不能改配置 / 改名 / 删除 / 移动 / 改分享，管理员先解锁 */
export const isViewLocked = (v: Pick<View, 'lock'> | null | undefined): boolean => v?.lock?.mode === 'locked';

/**
 * 视图切换条（40px）：全部视图按类型图标 + 名字列出，当前项高亮，锁着的带锁图标；「+」按类型新建；
 * 「…」或右键：重命名 / 左移右移 / 复制 / 锁定（管理员）/ 公开链接 / 删除；拖拽调整顺序（锁着的视图不能动）。
 * 改动直接写回 Table.views（不必整表重取）。
 */
export function ViewTabs({ table, view, setTable }: { table: Table; view: View | null; setTable: (update: (table: Table | null) => Table | null) => void }) {
  const navigate = useNavigate();
  const { message, modal } = App.useApp();
  const [prompt, setPrompt] = useState<{ kind: 'create'; type: ViewType } | null>(null);
  const [renaming, setRenaming] = useState<View | null>(null);
  const [sharing, setSharing] = useState<View | null>(null);
  const [visibility, setVisibility] = useState<{ view: View; unrestricted: boolean; roles: WorkspaceRole[] } | null>(null);
  // 关闭动画期间还留着源视图，弹窗内容不会先闪成空的
  const [duplicating, setDuplicating] = useState<{ view: View; open: boolean } | null>(null);
  // 公开链接是管理类接口：admin 以上才显示入口（合同 API-M11 §2.1）
  const role = useAuthStore((st) => st.me?.workspace?.role);
  const canPublish = roleAtLeast(role, 'admin');
  const [processing, setProcessing] = useState(false);
  const [dragging, setDragging] = useState<string | null>(null);
  const [dropHint, setDropHint] = useState<{ id: string; after: boolean } | null>(null);
  const dragOverRef = useRef<{ id: string; after: boolean } | null>(null);
  const tabsRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const tabs = tabsRef.current;
    const active = tabs?.querySelector<HTMLElement>('[data-active="1"]');
    if (!tabs || !active) return;
    const bounds = tabs.getBoundingClientRect();
    const item = active.getBoundingClientRect();
    if (item.left < bounds.left) tabs.scrollLeft += item.left - bounds.left;
    else if (item.right > bounds.right) tabs.scrollLeft += item.right - bounds.right;
  }, [view?.id]);

  const views = table.views;
  const go = (id: string) => navigate(`/bases/${table.baseId}/${table.id}/${id}`);

  const withViews = (views: View[]) => setTable((t) => (t ? { ...t, views } : t));

  const submitPrompt = async (name: string) => {
    if (!prompt) return;
    setProcessing(true);
    try {
      const created = await createView(table.id, { type: prompt.type, name });
      withViews([...views, created]);
      go(created.id);
      setPrompt(null);
    } catch (err) {
      message.error(`新建视图失败：${errorMessage(err)}`);
    } finally {
      setProcessing(false);
    }
  };

  const rename = async (name: string) => {
    const target = renaming;
    if (!target) return;
    try {
      const saved = await updateView(target.id, { name });
      setTable((t) => t ? { ...t, views: t.views.map((v) => v.id === saved.id ? saved : v) } : t);
      setRenaming((old) => old?.id === target.id ? null : old);
    } catch (err) {
      message.error(`重命名视图失败：${errorMessage(err)}`);
    }
  };

  // V3：副本排到末尾并立即切过去；失败时弹窗留着，已勾选的维度不丢
  const duplicate = async (input: DuplicateViewInput) => {
    const target = duplicating?.view;
    if (!target) return;
    setProcessing(true);
    try {
      const created = await duplicateView(target.id, input);
      withViews([...views, created]);
      go(created.id);
      setDuplicating(null);
    } catch (err) {
      message.error(`复制视图失败：${errorMessage(err)}`);
    } finally {
      setProcessing(false);
    }
  };

  const remove = (target: View) => {
    modal.confirm({
      title: `删除视图「${target.name}」？`,
      content: '只删除这个视图，记录不受影响。',
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      onOk: async () => {
        try {
          await deleteView(target.id);
          const rest = views.filter((v) => v.id !== target.id);
          withViews(rest);
          if (view?.id === target.id && rest[0]) go(rest[0].id);
        } catch (err) {
          if (ApiError.is(err) && err.code === 'LAST_VIEW') message.warning('至少保留一个视图');
          else message.error(`删除视图失败：${errorMessage(err)}`);
        }
      },
    });
  };

  // V4：锁定 / 解锁是管理员会话的管理操作；成功后锁与配置版本立即写回，广播回来的是同一份
  const toggleLock = async (target: View) => {
    const mode = isViewLocked(target) ? 'collaborative' : 'locked';
    setProcessing(true);
    try {
      const res = await lockView(target.id, mode);
      setTable((t) => (t ? { ...t, views: t.views.map((v) => (v.id === target.id ? { ...v, lock: res.lock, configVersion: (v.configVersion ?? 1) + 1 } : v)) } : t));
      message.success(mode === 'locked' ? `已锁定「${target.name}」，解锁前只有管理员能改` : `已解锁「${target.name}」`);
    } catch (err) {
      message.error(`${mode === 'locked' ? '锁定' : '解锁'}视图失败：${errorMessage(err)}`);
    } finally {
      setProcessing(false);
    }
  };

  const saveVisibility = async (revokePublic = false) => {
    if (!visibility) return;
    const target = visibility.view;
    setProcessing(true);
    try {
      const saved = await setViewVisibility(target.id, visibility.unrestricted ? null : visibility.roles, revokePublic);
      setTable((t) => t ? { ...t, views: t.views.map((v) => v.id === saved.id ? saved : v) } : t);
      setVisibility(null);
      message.success(`已更新「${target.name}」的可见角色`);
    } catch (err) {
      if (ApiError.is(err) && err.code === 'VIEW_SHARES_ACTIVE' && !revokePublic) {
        const details = typeof err.details === 'object' && err.details !== null ? err.details as { formShare?: boolean; publicLinkCount?: number } : {};
        const links = [details.formShare ? '1 个表单分享' : '', details.publicLinkCount ? `${details.publicLinkCount} 个公开链接` : ''].filter(Boolean).join('和');
        modal.confirm({
          title: '收紧角色并关闭公开链接？',
          content: `此视图有${links || '现有公开链接'}。确认后它们会立即失效，访客需要新建分享才能再次访问。`,
          okText: '关闭链接并保存',
          okButtonProps: { danger: true },
          cancelText: '取消',
          onOk: () => saveVisibility(true),
        });
      } else {
        message.error(`更新视图可见角色失败：${errorMessage(err)}`);
      }
    } finally {
      setProcessing(false);
    }
  };

  const move = async (id: string, dir: -1 | 1) => {
    const index = views.findIndex((v) => v.id === id);
    const to = index + dir;
    if (index < 0 || to < 0 || to >= views.length) return;
    const next = [...views];
    [next[index], next[to]] = [next[to]!, next[index]!];
    await reorder(next.map((v) => v.id));
  };

  const reorder = async (viewIds: string[]) => {
    try {
      const res = await reorderViews(table.id, { viewIds });
      withViews(res.items);
    } catch (err) {
      message.error(`调整顺序失败：${errorMessage(err)}`);
    }
  };

  const onDragStart = (e: DragEvent, id: string) => {
    e.dataTransfer.setData('text/plain', id);
    e.dataTransfer.effectAllowed = 'move';
    setDragging(id);
  };
  const onDragOver = (e: DragEvent, target: View, el: HTMLElement) => {
    if (!dragging || dragging === target.id) return;
    e.preventDefault();
    const rect = el.getBoundingClientRect();
    const after = e.clientX > rect.left + rect.width / 2;
    const hint = { id: target.id, after };
    dragOverRef.current = hint;
    if (!dropHint || dropHint.id !== hint.id || dropHint.after !== hint.after) setDropHint(hint);
  };
  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    const dragged = dragging;
    const hint = dragOverRef.current;
    setDragging(null);
    setDropHint(null);
    dragOverRef.current = null;
    if (!dragged || !hint || hint.id === dragged) return;
    const from = views.findIndex((v) => v.id === dragged);
    const targetIndex = views.findIndex((v) => v.id === hint.id);
    if (from < 0 || targetIndex < 0) return;
    const next = views.filter((v) => v.id !== dragged);
    const insertAt = next.findIndex((v) => v.id === hint.id) + (hint.after ? 1 : 0);
    next.splice(insertAt, 0, views[from]!);
    // V4：锁着的视图位置不能变，拖拽涉及它直接拦下（服务端也会 409）
    const movedLock = next.find((v, i) => isViewLocked(v) && v.id !== views[i]?.id);
    if (movedLock) {
      message.warning(`视图「${movedLock.name}」已锁定，请先解锁再调整顺序`);
      return;
    }
    if (next.some((v, i) => v.id !== views[i]?.id)) void reorder(next.map((v) => v.id));
  };

  // 锁着的视图：改名 / 删除 / 左移右移 / 公开链接都不可用；相邻那个是锁也移不动
  const lockedNeighbour = (index: number, dir: -1 | 1) => isViewLocked(views[index + dir]);
  const menuOf = (target: View) => ({
    items: [
      { key: 'rename', icon: <EditOutlined />, label: '重命名', disabled: isViewLocked(target) },
      { key: 'left', icon: <LeftOutlined />, label: '左移', disabled: views[0]?.id === target.id || isViewLocked(target) || lockedNeighbour(views.indexOf(target), -1) },
      { key: 'right', icon: <RightOutlined />, label: '右移', disabled: views.at(-1)?.id === target.id || isViewLocked(target) || lockedNeighbour(views.indexOf(target), 1) },
      { key: 'duplicate', icon: <CopyOutlined />, label: '复制视图…' },
      // V4：锁是管理操作，admin 以上才有入口；副本永远不带锁
      ...(canPublish
        ? [
            { key: 'visibility', icon: <LockOutlined />, label: '可见角色…' },
            { key: 'lock', icon: isViewLocked(target) ? <UnlockOutlined /> : <LockOutlined />, label: isViewLocked(target) ? '解锁视图' : '锁定视图' },
          ]
        : []),
      // S1：只有网格视图能公开；锁着的视图不能改分享
      ...(canPublish && ['grid', 'kanban', 'calendar'].includes(target.type)
        ? [{ key: 'public-links', icon: <LinkOutlined />, label: '公开链接…', disabled: isViewLocked(target) }]
        : []),
      { type: 'divider' as const },
      { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true, disabled: isViewLocked(target) },
    ],
    onClick: ({ key }: { key: string }) => {
      if (key === 'rename') setRenaming(target);
      else if (key === 'visibility') setVisibility({ view: target, unrestricted: target.visibleRoles == null, roles: (target.visibleRoles ?? []).filter((r): r is WorkspaceRole => r === 'viewer' || r === 'commenter' || r === 'editor') });
      else if (key === 'lock') void toggleLock(target);
      else if (key === 'public-links') setSharing(target);
      else if (key === 'duplicate') setDuplicating({ view: target, open: true });
      else if (key === 'delete') remove(target);
      else if (key === 'left') void move(target.id, -1);
      else if (key === 'right') void move(target.id, 1);
    },
  });

  return (
    <>
      <div className="mt-page-bar" data-table-heading>
        <span className="size-8 shrink-0 rounded-lg flex items-center justify-center bg-primary-weak text-primary">
          <TableOutlined />
        </span>
        <h1 className="mt-page-title min-w-0 truncate" title={table.name}>{table.name}</h1>
        <span className="text-xs font-medium text-text-2 bg-panel-3 rounded-md px-2 py-0.5">数据表</span>
      </div>
    <div className="h-[var(--mt-tabs-h)] shrink-0 flex items-center gap-1 pl-3 pr-2 border-b border-border bg-panel-2">
    <div
      ref={tabsRef}
      className="h-full flex-1 min-w-0 flex items-center gap-0.5 select-none overflow-x-auto overflow-y-hidden whitespace-nowrap [scrollbar-width:thin] [&>button]:shrink-0"
      data-view-tabs
      role="tablist"
      aria-label="数据表视图"
      onDrop={onDrop}
      onDragLeave={(e) => {
        // 离开整条 tab 栏才清掉插入提示（在子元素之间移动不算离开）
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          setDropHint(null);
          dragOverRef.current = null;
        }
      }}
    >
      <span className="mt-section-label px-1 shrink-0">视图</span>
      {views.map((v) => {
        const active = v.id === view?.id;
        const hint = dropHint?.id === v.id ? dropHint.after : null;
        const locked = isViewLocked(v);
        return (
          <div
            key={v.id}
            role="tab"
            aria-selected={active}
            tabIndex={0}
            onKeyDown={(e) => {
              if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                e.preventDefault(); go(v.id);
              }
            }}
            draggable={renaming?.id !== v.id && !locked}
            onDragStart={(e) => onDragStart(e, v.id)}
            onDragOver={(e) => onDragOver(e, v, e.currentTarget)}
            onDragEnd={() => { setDragging(null); setDropHint(null); dragOverRef.current = null; }}
            className={`group relative h-7 px-2 rounded-md flex items-center gap-1.5 text-sm cursor-pointer shrink-0 transition-colors ${
              active ? 'bg-panel text-primary border border-primary-bd font-medium' : 'text-text-2 hover:bg-panel-2 border border-transparent'
            } ${dragging === v.id ? 'opacity-50' : ''} ${hint === false ? 'border-l-2 border-l-primary' : ''} ${hint === true ? 'border-r-2 border-r-primary' : ''}`}
            onClick={() => go(v.id)}
            data-view-id={v.id}
            data-active={active ? '1' : undefined}
          >
            <ViewTypeIcon type={v.type} className={active ? 'text-primary' : 'text-text-3'} />
            {renaming?.id === v.id ? (
              <InlineNameInput initialValue={v.name} label="视图名称" onCancel={() => setRenaming(null)} onSubmit={rename} />
            ) : <span className="max-w-40 mt-ellipsis">{v.name}</span>}
            {locked ? (
              <Tooltip title="已锁定：管理员解锁后才能修改配置、改名或删除">
                <span data-view-lock="locked" className="text-text-3 text-xs inline-flex items-center" aria-label="已锁定"><LockOutlined /></span>
              </Tooltip>
            ) : null}
            <Dropdown menu={menuOf(v)} trigger={['click']}>
              <button
                type="button"
                aria-label={`视图 ${v.name} 的菜单`}
                className={`size-4 rounded flex items-center justify-center text-text-4 hover:text-text ${active ? '' : 'opacity-0 group-hover:opacity-100 focus:opacity-100'}`}
                onClick={(e) => e.stopPropagation()}
              >
                <MoreOutlined />
              </button>
            </Dropdown>
          </div>
        );
      })}
    </div>
      <Dropdown
        trigger={['click']}
        menu={{
          items: VIEW_TYPES.map((type) => ({ key: type, icon: VIEW_TYPE_ICONS[type], label: VIEW_TYPE_LABELS[type] })),
          onClick: ({ key }) => setPrompt({ kind: 'create', type: key as ViewType }),
        }}
      >
        <Tooltip title="新建视图" mouseEnterDelay={0.8}>
          <button type="button" className="size-7 shrink-0 rounded-md flex items-center justify-center text-text-3 hover:text-primary hover:bg-panel-3" aria-label="新建视图">
            <PlusOutlined />
          </button>
        </Tooltip>
      </Dropdown>
      <TextPromptModal
        open={prompt !== null}
        title={`新建${prompt ? VIEW_TYPE_LABELS[prompt.type] : ''}视图`}
        label="视图名称"
        initialValue={prompt ? VIEW_TYPE_LABELS[prompt.type] : ''}
        confirmText="新建"
        processing={processing}
        onCancel={() => setPrompt(null)}
        onSubmit={submitPrompt}
      />
      {sharing ? (
        <PublicLinksModal table={table} view={sharing} open onClose={() => setSharing(null)} />
      ) : null}
      <DuplicateViewModal
        open={duplicating?.open === true}
        source={duplicating?.view ?? null}
        processing={processing}
        onCancel={() => setDuplicating((d) => (d ? { ...d, open: false } : d))}
        onSubmit={duplicate}
      />
      <Modal
        open={visibility !== null}
        title={visibility ? `「${visibility.view.name}」可见角色` : '可见角色'}
        okText="保存"
        cancelText="取消"
        confirmLoading={processing}
        onCancel={() => setVisibility(null)}
        onOk={() => void saveVisibility()}
        destroyOnHidden
      >
        {visibility && <div className="flex flex-col gap-4" data-view-visibility>
          <Radio.Group
            value={visibility.unrestricted ? 'all' : 'limited'}
            onChange={(e) => setVisibility({ ...visibility, unrestricted: e.target.value === 'all' })}
            className="flex flex-col gap-3"
          >
            <Radio value="all">所有有表权限的成员</Radio>
            <Radio value="limited">只允许指定角色</Radio>
          </Radio.Group>
          {!visibility.unrestricted && <Checkbox.Group
            value={visibility.roles}
            onChange={(roles) => setVisibility({ ...visibility, roles: roles as WorkspaceRole[] })}
            options={[
              { label: '只读成员', value: 'viewer' },
              { label: '评论者', value: 'commenter' },
              { label: '编辑者', value: 'editor' },
            ]}
            className="ml-6 flex flex-col gap-2"
          />}
          <p className="text-xs text-text-3 m-0">管理员和所有者保留恢复入口。视图可见性不代替字段、记录数据权限。</p>
        </div>}
      </Modal>
    </div>
    </>
  );
}
