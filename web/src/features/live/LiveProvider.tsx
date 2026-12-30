import { useEffect, type ReactNode } from 'react';
import { LIVE_EVENT_TYPES, openEvents, type LiveEvent } from '@/api/live';
import { useAuthStore } from '@/store/auth';
import { emitLive, setLiveStatus } from './liveBus';
import { PresenceCollector } from './presence';
import { clearLinkLabels, invalidateLinkLabels } from '@/features/link/linkLabels';

/**
 * 登录后开一条到 /api/v1/events 的长连接，帧进总线。
 * 第一次连上的 ready 不广播（页面刚加载，数据本来就是新的）；之后每次重连的 ready 让各处全量重取。
 * 浏览器自己会重连；连到 CLOSED 才由我们退避重开。
 */
export function LiveProvider({ children }: { children: ReactNode }) {
  const userId = useAuthStore((s) => s.me?.user.id ?? null);

  useEffect(() => {
    if (!userId) return;
    let es: EventSource | null = null;
    let retries = 0;
    let timer: number | undefined;
    let connections = 0;

    const connect = () => {
      let suppressReady = connections === 0;
      connections += 1;
      setLiveStatus('connecting');
      es = openEvents();
      es.onopen = () => {
        retries = 0;
        setLiveStatus('open');
      };
      es.onerror = () => {
        setLiveStatus('down');
        if (es?.readyState === EventSource.CLOSED) {
          es.close();
          timer = window.setTimeout(connect, Math.min(30_000, 2_000 * 2 ** retries));
          retries += 1;
        }
      };
      for (const type of LIVE_EVENT_TYPES) {
        es.addEventListener(type, (e) => {
          if (type === 'ready' && suppressReady) {
            suppressReady = false;
            return;
          }
          try {
            const event = JSON.parse((e as MessageEvent).data) as LiveEvent;
            if (event.type === 'ready') clearLinkLabels();
            if (event.type === 'records.changed') {
              invalidateLinkLabels(event.tableId, event.truncated ? undefined : event.recordIds);
            }
            if (event.type === 'meta.changed' && event.tableId && (event.entity === 'field' || event.entity === 'table')) {
              invalidateLinkLabels(event.tableId);
            }
            emitLive(event);
          } catch {
            // 坏帧丢掉，不影响后面的
          }
        });
      }
    };

    connect();
    return () => {
      es?.close();
      window.clearTimeout(timer);
      clearLinkLabels();
      setLiveStatus('connecting');
    };
  }, [userId]);

  return (
    <>
      <PresenceCollector />
      {children}
    </>
  );
}
