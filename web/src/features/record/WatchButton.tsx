import { useCallback, useEffect, useState } from 'react';
import { App, Button, Tooltip } from 'antd';
import { EyeInvisibleOutlined, EyeOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { getWatchStatus, unwatchRecord, watchRecord, type WatchStatus } from '@/api/comments';
import { useLiveEvent } from '@/features/live/useLive';
import { cn } from '@/shared/cn';

/** 关注记录（合同 API-M4 §6.1）：被别人改了 / 删了会通知我。返回关注状态和别人在不在看 */
export function useWatch(recordId: string | null | undefined) {
  const [state, setState] = useState<WatchStatus | null>(null);
  const load = useCallback(async () => {
    if (!recordId) return;
    try {
      setState(await getWatchStatus(recordId));
    } catch {
      // 记录没了 / 网络抖动：按钮当成没关注
      setState(null);
    }
  }, [recordId]);
  useEffect(() => {
    setState(null);
    void load();
  }, [load]);
  // 别人关注 / 取消了：名单跟着变
  useLiveEvent((ev) => {
    if (ev.type === 'comments.changed' && ev.recordId === recordId) void load();
  });
  return { state, reload: load };
}

export function WatchButton({ recordId, recordTitle, onChanged }: { recordId: string; recordTitle: string; onChanged?: () => void }) {
  const { message } = App.useApp();
  const { state, reload } = useWatch(recordId);
  const watching = state?.watching ?? false;
  const toggle = async () => {
    try {
      if (watching) await unwatchRecord(recordId);
      else await watchRecord(recordId);
      await reload();
      onChanged?.();
    } catch (err) {
      message.error(`关注失败：${errorMessage(err)}`);
    }
  };
  const names = (state?.watchers ?? []).map((w) => w.name);
  const tip = watching ? '已关注：别人改了这条记录会通知你' : '关注这条记录：别人改了会通知你';
  return (
    <Tooltip
      title={
        <span>
          {tip}
          {names.length > 0 && <span className="block text-xs opacity-80">关注着：{names.join('、')}</span>}
        </span>
      }
    >
      <Button
        size="small"
        type="text"
        aria-label={watching ? '取消关注' : '关注这条记录'}
        aria-pressed={watching}
        data-watch={watching ? 'on' : 'off'}
        className={cn('text-text-3', watching && 'text-primary')}
        icon={watching ? <EyeOutlined /> : <EyeInvisibleOutlined />}
        onClick={() => void toggle()}
      >
        <span className="sr-only">{recordTitle}</span>
      </Button>
    </Tooltip>
  );
}
