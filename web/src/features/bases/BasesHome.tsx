import { useState } from 'react';
import { Link, useNavigate } from 'react-router';
import { App, Button, Input, Segmented, Select } from 'antd';
import { ApartmentOutlined, DeleteOutlined, PlusOutlined, SearchOutlined, SortAscendingOutlined } from '@ant-design/icons';
import { createBase, deleteBase, listBases, updateBase, type Base, type CreateBaseInput } from '@/api';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { BaseFormModal } from './BaseFormModal';
import { BaseCard } from './BaseCard';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { useLiveRefresh } from '@/features/live/useLive';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { basesRefreshKeys } from '@/features/live/liveRefresh';
import { useWorkspacePreferences } from './useWorkspacePreferences';
import { toggleFavorite, visibleBases, type BaseSort } from './workspacePreferences';

export function BasesHome() {
  const navigate = useNavigate();
  const workspace = useAuthStore((s) => s.me?.workspace);
  const canEdit = roleAtLeast(workspace?.role, 'editor');
  const { message, modal } = App.useApp();
  const { data, error, loading, reload, setData } = useResource(() => listBases(), []);
  // 别人新建 / 改名 / 删了 Base：列表跟着变（实时）
  useLiveRefresh(basesRefreshKeys, () => { void reload(); }, 300, 'bases');
  const [form, setForm] = useState<{ open: boolean; base: Base | null }>({ open: false, base: null });
  const [busy, setBusy] = useState(false);

  const bases = data?.items ?? [];
  const { prefs, update } = useWorkspacePreferences();
  const [query, setQuery] = useState('');
  const [view, setView] = useState<'all' | 'favorites' | 'recent'>('all');
  const [sort, setSort] = useState<BaseSort>('recent');
  const shown = visibleBases(bases, prefs, query, view === 'favorites', sort)
    .filter((base) => view !== 'recent' || prefs.recent.includes(base.id));

  const card = (base: Base) => <BaseCard key={base.id} base={base} canEdit={canEdit} favorite={prefs.favorites.includes(base.id)}
    visitedAt={prefs.visitedAt?.[base.id]}
    onFavorite={() => update((p) => toggleFavorite(p, base.id))}
    onOpen={() => navigate(`/bases/${base.id}`)}
    onRename={(name) => rename(base, name)}
    onConfigure={() => setForm({ open: true, base })}
    onDelete={() => handleDelete(base)} />;

  const rename = async (base: Base, name: string): Promise<boolean> => {
    try {
      const updated = await updateBase(base.id, { name });
      setData((d) => (d ? { items: d.items.map((b) => (b.id === updated.id ? updated : b)) } : d));
      return true;
    } catch (err) {
      message.error(`重命名失败：${(err as Error).message}`);
      return false;
    }
  };

  const handleDelete = (base: Base) => {
    modal.confirm({
      title: '删除数据空间',
      autoFocusButton: 'cancel',
      content: `确定删除「${base.name}」？其中的表和记录会一并移入回收站，可在保留期内恢复。`,
      okText: '删除',
      okButtonProps: { danger: true },
      cancelText: '取消',
      async onOk() {
        if (!roleAtLeast(useAuthStore.getState().me?.workspace?.role, 'editor')) return;
        try {
          await deleteBase(base.id);
          setData((d) => (d ? { items: d.items.filter((b) => b.id !== base.id) } : d));
          message.success('已删除');
        } catch (err) {
          message.error(`删除失败：${(err as Error).message}`);
        }
      },
    });
  };

  const handleSubmit = async (input: CreateBaseInput) => {
    setBusy(true);
    try {
      if (form.base) {
        const updated = await updateBase(form.base.id, input);
        setData((d) => (d ? { items: d.items.map((b) => (b.id === updated.id ? updated : b)) } : d));
        setForm({ open: false, base: null });
        message.success('已保存');
      } else {
        const created = await createBase(input);
        await reload();
        setForm({ open: false, base: null });
        navigate(`/bases/${created.id}`);
      }
    } catch (err) {
      message.error(`保存失败：${(err as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="h-full flex flex-col bg-bg">
      <header className="h-[var(--mt-topbar-h)] shrink-0 flex items-center justify-between px-3 sm:px-5 bg-panel border-b border-border">
        <Link to="/" className="flex items-center gap-2.5 text-text whitespace-nowrap" aria-label="mtable 工作台">
          <span className="size-6 rounded-md bg-primary text-on-color text-sm font-bold flex items-center justify-center">m</span>
          <span className="font-semibold text-md">mtable</span>
          <span className="hidden min-[420px]:inline text-border-2 mx-1">/</span>
          <span className="hidden min-[420px]:inline text-text-2">工作台</span>
        </Link>
        <div className="flex shrink-0 items-center gap-1.5 sm:gap-3">
          <Button className="max-sm:w-8 max-sm:gap-0! max-sm:px-0!" icon={<DeleteOutlined />} onClick={() => navigate('/trash')} aria-label="回收站">
            <span className="hidden sm:inline">回收站</span>
          </Button>
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
        </div>
      </header>
      <main className="flex-1 overflow-auto px-4 py-6 sm:px-8">
        <div className="mt-home-content">
          <section className="mt-home-intro" aria-labelledby="workspace-title">
            <div className="mt-home-intro-copy">
              <div className="mt-home-space">
                <ApartmentOutlined aria-hidden="true" />
                <span>{workspace?.name ?? '工作空间'}</span>
              </div>
              <h1 id="workspace-title" className="mt-workspace-title">我的数据空间</h1>
              <p>{canEdit ? '管理、收藏和打开工作空间中的数据空间。' : '搜索、收藏和打开工作空间中的数据空间。'}</p>
            </div>
            <WorkspaceIllustration />
            {canEdit && <Button type="primary" size="large" icon={<PlusOutlined />} onClick={() => setForm({ open: true, base: null })}>新建数据空间</Button>}
          </section>

          <section className="mt-home-library" aria-labelledby="base-list-title">
            <div className="mt-home-list-heading">
              <h2 id="base-list-title">数据空间列表</h2>
              {!loading || data ? <span className="mt-home-count" aria-label={`当前显示 ${shown.length} 个数据空间`}>{shown.length}</span> : null}
            </div>
            <div className="mt-home-toolbar" data-workspace-controls>
              <Segmented value={view}
                options={[{ label: '全部', value: 'all' }, { label: '最近访问', value: 'recent' }, { label: '收藏', value: 'favorites' }]}
                onChange={(v) => setView(v as typeof view)} />
              <div className="mt-home-toolbar-actions">
                <Input allowClear prefix={<SearchOutlined />} placeholder="搜索数据空间"
                  aria-label="搜索数据空间" value={query} onChange={(e) => setQuery(e.target.value)} className="mt-home-search" />
                <div className="mt-home-sort">
                  <SortAscendingOutlined aria-hidden="true" />
                  <Select aria-label="数据空间排序" value={sort} onChange={setSort}
                    options={[{ value: 'recent', label: '最近访问' }, { value: 'updated', label: '最近更新' }, { value: 'name', label: '名称排序' }]} />
                </div>
              </div>
            </div>
            {loading && !data ? (
              <Loading />
            ) : error ? (
              <LoadError message={error} onRetry={() => void reload()} />
            ) : shown.length === 0 ? (
              <div className="mt-home-empty" role="status">
                <span className="text-text-2">{query || view !== 'all' ? '没有匹配的数据空间' : '还没有数据空间'}</span>
                {query || view !== 'all'
                  ? <Button onClick={() => { setQuery(''); setView('all'); }}>查看全部</Button>
                  : canEdit && <Button type="primary" icon={<PlusOutlined />} onClick={() => setForm({ open: true, base: null })}>新建数据空间</Button>}
              </div>
            ) : (
              <div className="mt-home-grid">{shown.map(card)}</div>
            )}
          </section>
        </div>
      </main>
      <BaseFormModal
        open={canEdit && form.open}
        base={form.base}
        processing={busy}
        onCancel={() => setForm({ open: false, base: null })}
        onSubmit={handleSubmit}
      />
    </div>
  );
}

/** 工作台标题区的装饰图，随窗口宽度收起。 */
function WorkspaceIllustration() {
  return (
    <div className="mt-home-art" aria-hidden="true">
      <div className="mt-home-art-back" />
      <div className="mt-home-art-sheet">
        <div className="mt-home-art-bar"><i /><i /><i /></div>
        <div className="mt-home-art-cells">
          {Array.from({ length: 12 }, (_, i) => <span key={i} />)}
        </div>
      </div>
    </div>
  );
}
