import { WebPush } from './WebPush';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router';
import { App, Badge, Button, Popover, Segmented } from 'antd';
import { BellOutlined, CheckOutlined, CloseOutlined, DownloadOutlined, EyeOutlined, FormOutlined, MessageOutlined, ThunderboltOutlined, UploadOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import {
  deleteNotification,
  getUnreadCount,
  listNotifications,
  markAllNotificationsRead,
  markNotificationRead,
  type Notification,
} from '@/api/notifications';
import { LoadError, Loading } from '@/components/LoadState';
import { useLiveEvent } from '@/features/live/useLive';
import { cn } from '@/shared/cn';
import { KIND_LABEL, notificationLink, notificationSource, relativeTime } from './notificationModel';

const PAGE = 30;
/** 没有推送之前（M4 换 SSE），未读数按这个间隔轮询 */
const POLL_MS = 30_000;
type Filter = 'all' | 'unread';

/** 通知有增减时别处广播一下，铃铛立刻重取未读数 */
export const NOTIFICATIONS_CHANGED_EVENT = 'mt:notifications-changed';

/** 未读数：挂载时取一次，之后定时、窗口重新获得焦点、收到变更广播时各取一次。取失败不打扰用户，下一轮再试。 */
function useUnreadCount() {
  const [count, setCount] = useState(0);
  const seq = useRef(0);
  const refresh = useCallback(async () => {
    const v = ++seq.current;
    try {
      const r = await getUnreadCount();
      if (v === seq.current) setCount(r.count);
    } catch {
      // 网络抖动：不打扰，下一轮再取
    }
  }, []);
  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => void refresh(), POLL_MS);
    const onWake = () => void refresh();
    window.addEventListener('focus', onWake);
    document.addEventListener('visibilitychange', onWake);
    window.addEventListener(NOTIFICATIONS_CHANGED_EVENT, onWake);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', onWake);
      document.removeEventListener('visibilitychange', onWake);
      window.removeEventListener(NOTIFICATIONS_CHANGED_EVENT, onWake);
    };
  }, [refresh]);
  // 实时：服务端推来「你的通知变了」（合同 API-M4 §4）
  useLiveEvent((ev) => {
    if (ev.type === 'notifications.changed') void refresh();
  });
  return { count, setCount };
}

/** 来源的图标：自动化 ⚡、评论 💬、关注的记录 👁、表单 📝、导出 ⬇、导入 ⬆ */
function KindIcon({ kind }: { kind: Notification['kind'] }) {
  switch (kind) {
    case 'mention':
      return <MessageOutlined />;
    case 'record_updated':
      return <EyeOutlined />;
    case 'form_submitted':
      return <FormOutlined />;
    case 'export_ready':
      return <DownloadOutlined />;
    case 'import_finished':
      return <UploadOutlined />;
    default:
      return <ThunderboltOutlined />;
  }
}

/**
 * 站内通知的铃铛（合同 API-M3 §6、API-M4 §6）：角标是未读数；点开是收件箱（全部 / 未读、全部已读、加载更早的）。
 * 点一条 → 标记已读并跳到那条记录（没有链接就到 Base；记录已删就到表）；悬停出删除。
 */
export function NotificationBell({ placement }: { placement: 'rightTop' | 'bottomRight' }) {
  const navigate = useNavigate();
  const { message } = App.useApp();
  const { count, setCount } = useUnreadCount();
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<Filter>('all');
  const [items, setItems] = useState<Notification[] | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);
  const cursorRef = useRef<string | null>(null);
  // 相对时间的「现在」：每次打开取一次，列表里的时间在一次打开期间不跳动
  const nowRef = useRef(Date.now());

  const load = useCallback(
    async (mode: 'replace' | 'more') => {
      const v = ++seq.current;
      if (mode === 'more') setLoadingMore(true);
      else {
        setLoading(true);
        setError(null);
      }
      try {
        const params = mode === 'more' && cursorRef.current ? { cursor: cursorRef.current } : { limit: PAGE, unread: filter === 'unread' || undefined };
        const page = await listNotifications(params);
        if (v !== seq.current) return;
        cursorRef.current = page.nextCursor;
        setNextCursor(page.nextCursor);
        setItems((prev) => (mode === 'more' && prev ? [...prev, ...page.items] : page.items));
        setCount(page.unreadCount);
      } catch (err) {
        if (v === seq.current) setError(errorMessage(err));
      } finally {
        if (v === seq.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    },
    [filter, setCount],
  );

  // 每次打开、换筛选都重新取第一页：中间可能有新通知（实时的通知变更也算一次）
  const [liveTick, setLiveTick] = useState(0);
  useLiveEvent((ev) => {
    if (ev.type === 'notifications.changed') setLiveTick((t) => t + 1);
  });
  useEffect(() => {
    if (!open) return;
    nowRef.current = Date.now();
    void load('replace');
  }, [open, load, liveTick]);

  const openNotification = (n: Notification) => {
    setOpen(false);
    if (!n.readAt) {
      // 乐观更新：先当它已读，跳转不等接口
      const readAt = new Date().toISOString();
      setItems((prev) => prev?.map((x) => (x.id === n.id ? { ...x, readAt } : x)) ?? null);
      setCount((c) => Math.max(0, c - 1));
      void markNotificationRead(n.id).catch(() => undefined);
    }
    navigate(notificationLink(n));
  };

  const readAll = async () => {
    try {
      const r = await markAllNotificationsRead();
      setCount(0);
      if (filter === 'unread') void load('replace');
      else {
        const readAt = new Date().toISOString();
        setItems((prev) => prev?.map((x) => (x.readAt ? x : { ...x, readAt })) ?? null);
      }
      message.success(r.updated > 0 ? `已把 ${r.updated} 条标为已读` : '没有未读的通知');
    } catch (err) {
      message.error(`操作失败：${errorMessage(err)}`);
    }
  };

  const remove = async (n: Notification) => {
    try {
      await deleteNotification(n.id);
      setItems((prev) => prev?.filter((x) => x.id !== n.id) ?? null);
      if (!n.readAt) setCount((c) => Math.max(0, c - 1));
      message.success('已删除');
    } catch (err) {
      message.error(`删除失败：${errorMessage(err)}`);
    }
  };

  const content = (
    <div data-notification-panel>
      <div className="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-border">
        <div className="flex items-center justify-between gap-1 w-full min-[440px]:w-auto">
          <span className="font-medium text-text whitespace-nowrap">通知</span>
          <WebPush />
        </div>
        <Segmented
          size="small"
          value={filter}
          onChange={(v) => setFilter(v as Filter)}
          options={[
            { label: '全部', value: 'all' },
            { label: '未读', value: 'unread' },
          ]}
        />
        <Button type="link" size="small" icon={<CheckOutlined />} disabled={count === 0} onClick={() => void readAll()} data-read-all>
          全部已读
        </Button>
      </div>
      <div className="max-h-[min(420px,55dvh)] overflow-auto py-1">
        {loading && !items ? (
          <Loading />
        ) : error ? (
          <LoadError message={error} onRetry={() => void load('replace')} />
        ) : !items || items.length === 0 ? (
          <div className="mt-panel-empty" data-notifications-empty>
            <span className="mt-panel-empty-icon" aria-hidden><BellOutlined /></span>
            <span>{filter === 'unread' ? '没有未读的通知' : '还没有通知'}</span>
          </div>
        ) : (
          items.map((n) => (
            <div
              key={n.id}
              role="button"
              tabIndex={0}
              data-notification-id={n.id}
              data-unread={n.readAt ? undefined : 'true'}
              className="group flex items-start gap-2 rounded-md px-2 py-2 cursor-pointer hover:bg-panel-3 focus-visible:outline-2 focus-visible:outline-primary"
              data-kind={n.kind}
              onClick={() => openNotification(n)}
              onKeyDown={(e) => {
                if (e.target !== e.currentTarget) return;
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  openNotification(n);
                }
              }}
            >
              <span className={cn('flex size-8 shrink-0 items-center justify-center rounded-lg text-sm', n.readAt ? 'bg-panel-2 text-text-3' : 'bg-primary-weak text-primary')} title={KIND_LABEL[n.kind]}>
                <KindIcon kind={n.kind} />
              </span>
              <span className="flex-1 min-w-0">
                <span className={cn('block text-sm text-text truncate', !n.readAt && 'font-semibold')}>{n.title}</span>
                {n.body && <span className="block text-xs text-text-3 truncate">{n.body}</span>}
                <span className="block text-xs text-text-4 mt-0.5 truncate">
                  {notificationSource(n)} · {relativeTime(n.createdAt, nowRef.current)}
                </span>
              </span>
              {!n.readAt && <span className="mt-2 size-1.5 shrink-0 rounded-full bg-primary" aria-label="未读" />}
              <button
                type="button"
                aria-label="删除这条通知"
                className="size-6 shrink-0 rounded flex items-center justify-center text-text-4 hover:text-danger hover:bg-panel-3 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 cursor-pointer"
                onClick={(e) => {
                  e.stopPropagation();
                  void remove(n);
                }}
              >
                <CloseOutlined />
              </button>
            </div>
          ))
        )}
      </div>
      {nextCursor && (
        <div className="pt-2 border-t border-border text-center">
          <Button type="link" size="small" loading={loadingMore} onClick={() => void load('more')}>
            加载更早的
          </Button>
        </div>
      )}
    </div>
  );

  return (
    <Popover trigger="click" placement={placement} align={{ overflow: { shiftX: true, adjustX: true, adjustY: true } }} arrow={false} open={open} onOpenChange={setOpen} content={content}>
      <button
        type="button"
        aria-label="通知"
        data-notification-bell
        data-unread-count={count}
        className={cn('rounded-lg flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text transition-colors cursor-pointer', placement === 'rightTop' ? 'size-9' : 'size-8 rounded-md')}
      >
        <Badge count={count} overflowCount={99} size="small" offset={[2, -2]}>
          <BellOutlined className="text-base" />
        </Badge>
      </button>
    </Popover>
  );
}
