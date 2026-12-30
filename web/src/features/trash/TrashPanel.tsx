import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Input, Modal, Select, Tooltip } from 'antd';
import { DeleteOutlined, ReloadOutlined, UndoOutlined } from '@ant-design/icons';
import { ApiError, errorMessage } from '@/api/client';
import { listTrash, purgeTrash, restoreTrash, type TrashItem, type TrashKind, type TrashList } from '@/api/trash';
import { LoadError, Loading } from '@/components/LoadState';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { useDebouncedCallback, useLiveEvent } from '@/features/live/useLive';
import { relativeTime } from '@/features/notification/notificationModel';
import { childrenLine, daysLeft, deletedByLine, TRASH_KIND_LABEL, TRASH_KIND_TONE } from './trashModel';

function appendPage(current: TrashList, next: TrashList): TrashList {
  const keys = new Set(current.items.map((item) => item.kind + ':' + item.id));
  return {
    items: [...current.items, ...next.items.filter((item) => !keys.has(item.kind + ':' + item.id))],
    page: next.page,
  };
}

/**
 * 回收站列表（合同 API-M5 §4）：baseId 不传 = 工作台的回收站（只有被删的数据空间）。
 * 恢复要 editor；彻底删除要 admin，确认时输入名字。
 */
export function TrashPanel({ baseId }: { baseId?: string }) {
  const { message } = App.useApp();
  const me = useAuthStore((st) => st.me);
  const [page, setPage] = useState<TrashList | null>(null);
  const [kind, setKind] = useState<TrashKind>();
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [moreLoading, setMoreLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const request = useRef(0);
  const loadedPages = useRef(1);

  const reload = useCallback(async () => {
    const seq = ++request.current;
    setLoading(true);
    setMoreLoading(false);
    try {
      const query = { ...(baseId ? { baseId } : {}), ...(kind ? { kind } : {}), limit: 50 };
      let result = await listTrash(query);
      // 恢复或删除会改变后续页的游标，按新游标重取用户已经展开的页。
      let count = 1;
      while (seq === request.current && count < loadedPages.current && result.page.nextCursor) {
        result = appendPage(result, await listTrash({ ...query, cursor: result.page.nextCursor }));
        count++;
      }
      if (seq === request.current) {
        loadedPages.current = count;
        setPage(result);
        setError(null);
      }
    } catch (err) {
      if (seq === request.current) setError(errorMessage(err));
    } finally {
      if (seq === request.current) setLoading(false);
    }
  }, [baseId, kind]);

  useEffect(() => {
    loadedPages.current = 1;
    setPage(null);
    void reload();
    return () => { request.current += 1; };
  }, [reload]);

  const more = async () => {
    const cursor = page?.page.nextCursor;
    if (!cursor || loading || moreLoading) return;
    const seq = request.current;
    loadedPages.current++;
    setMoreLoading(true);
    try {
      const next = await listTrash({ ...(baseId ? { baseId } : {}), ...(kind ? { kind } : {}), limit: 50, cursor });
      if (seq === request.current) setPage((current) => current && appendPage(current, next));
    } catch (err) {
      if (seq === request.current) {
        loadedPages.current--;
        message.error(`加载失败：${errorMessage(err)}`);
      }
    } finally {
      if (seq === request.current) setMoreLoading(false);
    }
  };

  const refresh = useDebouncedCallback(() => void reload(), 300);
  useEffect(() => {
    const visible = () => { if (!document.hidden) refresh(); };
    window.addEventListener('focus', visible);
    document.addEventListener('visibilitychange', visible);
    return () => {
      window.removeEventListener('focus', visible);
      document.removeEventListener('visibilitychange', visible);
    };
  }, [refresh]);

  useLiveEvent((ev) => {
    if (ev.type === 'ready') return refresh();
    // 元数据恢复发 create，记录恢复由数据库触发器发 update。
    if (ev.type === 'meta.changed' && ['create', 'delete', 'restore', 'purge'].includes(ev.op)) {
      if (!baseId ? ev.entity === 'base' : ev.baseId === baseId && ['base', 'table', 'field', 'view'].includes(ev.entity)) refresh();
    }
    if (ev.type === 'records.changed' && baseId && (!kind || kind === 'record')) {
      if (ev.ops.delete || ev.ops.restore || ev.truncated || page?.items.some((item) =>
        item.kind === 'record' && item.tableId === ev.tableId && ev.recordIds.includes(item.id))) refresh();
    }
  });

  const actionFailed = (item: TrashItem, err: unknown) => {
    if (ApiError.is(err) && err.status === 404) {
      setPage((current) => current && {
        ...current, items: current.items.filter((old) => old.kind !== item.kind || old.id !== item.id),
      });
      message.info(`「${item.name}」已不在回收站中，可能已恢复或彻底删除`);
      void reload();
    } else message.error(errorMessage(err));
  };

  const restore = async (item: TrashItem) => {
    setBusyId(item.id);
    try {
      const r = await restoreTrash(item.kind, item.id);
      message.success(r.name !== item.name ? `已恢复为「${r.name}」（重名自动改名）` : `已恢复「${item.name}」`);
      void reload();
    } catch (err) {
      actionFailed(item, err);
    } finally {
      setBusyId(null);
    }
  };

  const purge = async (item: TrashItem) => {
    setBusyId(item.id);
    try {
      await purgeTrash(item.kind, item.id);
      message.success(`已彻底删除「${item.name}」`);
      void reload();
    } catch (err) {
      actionFailed(item, err);
    } finally {
      setBusyId(null);
    }
  };

  const canRestore = roleAtLeast(me?.workspace?.role, 'editor');
  const canPurge = roleAtLeast(me?.workspace?.role, 'admin');

  const items = page?.items ?? [];
  return (
    <section className="flex flex-col gap-3" aria-label="回收站内容">
      <div className="flex flex-wrap items-center gap-2">
        {baseId && <Select<TrashKind> allowClear placeholder="全部类型" value={kind} onChange={setKind} className="w-36" aria-label="回收站类型"
          options={(['table', 'field', 'view', 'record'] as TrashKind[]).map((value) => ({ value, label: TRASH_KIND_LABEL[value] }))} />}
        <Button icon={<ReloadOutlined />} loading={loading && !!page} onClick={() => void reload()} aria-label="刷新回收站" />
        {page && <span className="text-xs text-text-3">已加载 {items.length} 项</span>}
      </div>
      <div className="rounded-xl border border-border bg-panel" data-trash-list>
        {error ? <LoadError message={error} onRetry={() => void reload()} /> : !page ? <Loading /> : items.length === 0 ? (
          <div className="p-8 text-center text-sm text-text-3 flex flex-col items-center gap-3" data-trash-empty>
            <span className="size-12 rounded-xl bg-panel-2 text-xl text-text-3 flex items-center justify-center" aria-hidden><DeleteOutlined /></span>
            <span>{kind ? '没有这类已删除的内容。' : baseId ? '回收站是空的。删除的表、字段、视图和记录会在保留期内显示在这里。' : '工作台回收站是空的。删除的数据空间会在保留期内显示在这里。'}</span>
          </div>
        ) : (
          <ul className="divide-y divide-border">
            {items.map((item) => (
              <li key={`${item.kind}:${item.id}`} className="flex flex-wrap items-center gap-3 px-4 py-3" data-trash-item data-trash-kind={item.kind} data-trash-id={item.id}>
                <span className={`shrink-0 rounded px-1.5 py-0.5 text-xs ${TRASH_KIND_TONE[item.kind]}`}>{TRASH_KIND_LABEL[item.kind]}</span>
                <div className="min-w-40 flex-1">
                  <div className="flex flex-wrap items-center gap-2 text-sm text-text">
                    <span className="break-all" data-trash-name>{item.name}</span>
                    {childrenLine(item) && <span className="text-xs text-text-3">{childrenLine(item)}</span>}
                  </div>
                  <div className="mt-0.5 text-xs text-text-3">
                    {deletedByLine(item)} 删除于 {relativeTime(item.deletedAt)} · 剩 {daysLeft(item.expiresAt)} 天
                  </div>
                </div>
                {canRestore && <Tooltip title="恢复">
                  <Button size="small" icon={<UndoOutlined />} loading={busyId === item.id} onClick={() => void restore(item)} data-trash-restore>恢复</Button>
                </Tooltip>}
                {canPurge && <PurgeButton item={item} busy={busyId === item.id} onOk={() => void purge(item)} />}
              </li>
            ))}
          </ul>
        )}
      </div>
      {page?.page.nextCursor && <div><Button disabled={loading} loading={moreLoading} onClick={() => void more()}>加载更多</Button></div>}
    </section>
  );
}

/** 彻底删除：二次确认，要输入名字（合同 §4.3） */
function PurgeButton({ item, busy, onOk }: { item: TrashItem; busy: boolean; onOk: () => void }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  const ok = text === item.name;
  return (
    <>
      <Button size="small" danger type="text" icon={<DeleteOutlined />} aria-label="彻底删除" onClick={() => { setText(''); setOpen(true); }} data-trash-purge />
      <Modal
        title={`彻底删除「${item.name}」`}
        open={open}
        onCancel={() => setOpen(false)}
        okText="彻底删除"
        okButtonProps={{ danger: true, disabled: !ok, loading: busy }}
        onOk={() => { setOpen(false); onOk(); }}
        cancelText="取消"
        width={440}
      >
        <p className="mb-3 text-sm text-text-2">删了就找不回来了，连它带的孩子、历史、评论一起清掉。要继续，请输入它的名字：</p>
        <Input value={text} onChange={(e) => setText(e.target.value)} placeholder={item.name} aria-label="输入名字确认" />
      </Modal>
    </>
  );
}
