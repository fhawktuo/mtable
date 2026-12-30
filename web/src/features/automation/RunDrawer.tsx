import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Drawer, Segmented } from 'antd';
import { errorMessage } from '@/api/client';
import { getRun, getRunDeliveries, listRuns, rerunRun, resumeRun, retryNotificationDelivery, type NotificationDeliveryStatus, type Run, type RunStatus, type StepResult } from '@/api';
import { LoadError, Loading } from '@/components/LoadState';
import { browserTimeZone, formatDateTime } from '@/shared/format';
import { STEP_META, TRIGGER_META, runDuration } from './automationModel';
import { FlowReviewModal } from './FlowReviewModal';

const PAGE = 50;
const POLL_MS = 1000;
const POLL_MAX = 30;
const PRE = 'whitespace-pre-wrap break-all rounded bg-panel-3 p-2 font-mono text-xs max-h-64 overflow-auto';

export const RUN_STATUS_LABELS: Record<RunStatus, string> = { queued: '排队中', running: '运行中', review: '待核对', success: '成功', failed: '失败' };
const RUN_STATUS_CLASS: Record<RunStatus, string> = {
  queued: 'text-text-3 bg-panel-3',
  running: 'text-primary bg-primary-weak',
  review: 'text-warning bg-warning-weak',
  success: 'text-success bg-success-weak',
  failed: 'text-danger bg-danger-weak',
};
const STEP_STATUS_LABELS: Record<StepResult['status'], string> = { success: '成功', failed: '失败', skipped: '跳过' };
const STEP_STATUS_CLASS: Record<StepResult['status'], string> = {
  success: 'text-success bg-success-weak',
  failed: 'text-danger bg-danger-weak',
  skipped: 'text-text-3 bg-panel-3',
};
const STATUS_OPTIONS: { value: 'all' | RunStatus; label: string }[] = [
  { value: 'all', label: '全部' },
  { value: 'success', label: '成功' },
  { value: 'failed', label: '失败' },
  { value: 'running', label: '进行中' },
  { value: 'review', label: '待核对' },
];

const isActive = (s: RunStatus) => s === 'queued' || s === 'running';
const short = (id: string) => id.slice(0, 8) + '…';

/** 运行失败的原因：写明是哪个节点；还没跑到任何节点就是触发阶段 */
export function describeRunError(error: NonNullable<Run['error']>): string {
  const where = error.step ? `节点「${error.stepName || error.step}」` : '触发阶段';
  return `${where}：${error.message}`;
}

/** 这次是被什么触发的：手动 / 触发器名，加上记录、时间这些线索 */
function describeTrigger(run: Run, tz: string): string {
  const t = run.trigger;
  const head = t.manual ? '手动' : TRIGGER_META[t.type].label;
  const parts: string[] = [];
  if (t.recordId) parts.push('记录 ' + short(t.recordId));
  if (t.time) parts.push(formatDateTime(t.time, tz, true));
  if (t.date) parts.push(t.date);
  return [head, ...parts].join(' · ');
}

function ChildRunLink({ automationId, runId, onOpen }: {
  automationId: string; runId: string; onOpen: (automationId: string, runId: string) => void;
}) {
  const [status, setStatus] = useState<RunStatus | 'unavailable'>();
  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    const load = async (attempt: number) => {
      try {
        const run = await getRun(automationId, runId);
        if (stopped) return;
        setStatus(run.status);
        if (isActive(run.status) && attempt < POLL_MAX) timer = setTimeout(() => void load(attempt + 1), POLL_MS);
      } catch {
        if (!stopped) setStatus('unavailable');
      }
    };
    void load(0);
    return () => { stopped = true; clearTimeout(timer); };
  }, [automationId, runId]);
  if (status === 'unavailable') return <span className="text-text-3">子运行不可用</span>;
  if (!status) return <span className="text-text-3">正在读取子运行…</span>;
  return <Button type="link" size="small" onClick={() => onOpen(automationId, runId)}>
    查看子运行（{RUN_STATUS_LABELS[status]}）
  </Button>;
}

function StepLine({ step, onReview, onOpenChild }: {
  step: StepResult; onReview?: () => void; onOpenChild?: (automationId: string, runId: string) => void;
}) {
  const detail = step.detail as { count?: number; review?: number; childRunId?: string; automationId?: string } | null;
  const child = step.type === 'run_automation' && onOpenChild &&
    typeof detail?.childRunId === 'string' && typeof detail?.automationId === 'string'
    ? <ChildRunLink key={detail.childRunId} automationId={detail.automationId} runId={detail.childRunId} onOpen={onOpenChild} />
    : null;
  // 处理节点带着出错的行数：点一下直接去核对
  const review = step.type === 'process_data' && typeof detail?.review === 'number' ? detail.review : 0;
  const count = typeof detail?.count === 'number' ? detail.count : null;
  return (
    <li className="flex items-start gap-2 text-xs" data-step={step.key} data-step-status={step.status}>
      <span className={'shrink-0 px-1.5 py-0.5 rounded ' + STEP_STATUS_CLASS[step.status]}>
        {child && step.status === 'success' ? '已提交' : STEP_STATUS_LABELS[step.status]}
      </span>
      <span className="shrink-0 text-text-2">{step.name ? <>{step.name} <span className="font-mono text-text-3">{step.key}</span></> : <span className="font-mono">{step.key}</span>}</span>
      <span className="text-text-3 shrink-0">{STEP_META[step.type].label}</span>
      {step.status !== 'skipped' ? <span className="text-text-4 shrink-0">{step.ms} ms</span> : null}
      {step.error ? <span className="text-danger min-w-0 break-words">{step.error}</span> : null}
      {count != null ? <span className="text-text-3 shrink-0">{count} 行</span> : null}
      {review > 0 && (onReview
        ? <button type="button" className="text-warning underline decoration-dotted cursor-pointer shrink-0" data-step-review onClick={onReview}>{review} 行待核对</button>
        : <span className="text-warning shrink-0">{review} 行待核对</span>)}
      {child ?? (step.detail != null && count == null ? <span className="text-text-3 min-w-0 break-all">{JSON.stringify(step.detail)}</span> : null)}
    </li>
  );
}

/**
 * 运行日志：新的在前，按状态筛，游标翻页。
 * watchId 是刚点「立即运行 / 重新运行」得到的那次运行：盯着它跑完给一句提示，并自动展开。
 * 列表里还有排队 / 运行中的就每秒刷新一次（最多半分钟）。
 */
export function RunDrawer({ automationId, open, watchId, focusRunId, onClose, onSettled, onLocateNode, onOpenChild }: {
  automationId: string;
  open: boolean;
  watchId: string | null;
  focusRunId?: string | null;
  onClose: () => void;
  /** 被盯着的那次跑完了（成功或失败）之后调一次，外面好刷新最近运行 */
  onSettled?: () => void;
  /** 核对页点「定位节点」：关掉日志，回到画布选中那个节点 */
  onLocateNode?: (stepKey: string) => void;
  onOpenChild?: (automationId: string, runId: string) => void;
}) {
  const { message } = App.useApp();
  const tz = browserTimeZone();
  const [items, setItems] = useState<Run[] | null>(null);
  const [status, setStatus] = useState<'all' | RunStatus>('all');
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [rerunning, setRerunning] = useState<string | null>(null);
  const [reviewId, setReviewId] = useState<string | null>(null);
  const [deliveries, setDeliveries] = useState<Record<string, NotificationDeliveryStatus[]>>({});
  const [retryingDelivery, setRetryingDelivery] = useState<string | null>(null);
  const [polls, setPolls] = useState(0);
  const seq = useRef(0);
  const cursorRef = useRef<string | null>(null);
  const notified = useRef<Set<string>>(new Set());

  const load = useCallback(async () => {
    const n = ++seq.current;
    try {
      const page = await listRuns(automationId, status === 'all' ? { limit: PAGE } : { limit: PAGE, status });
      if (n !== seq.current) return;
      let runs = page.runs;
      const target = focusRunId ?? watchId;
      if (target && status === 'all' && !runs.some((x) => x.id === target)) {
        const extra = await getRun(automationId, target).catch(() => null);
        if (extra) runs = [extra, ...runs];
      }
      if (n !== seq.current) return;
      setItems(runs);
      cursorRef.current = page.nextCursor;
      setNextCursor(page.nextCursor);
      setError(null);
    } catch (err) {
      if (n === seq.current) setError(errorMessage(err));
    }
  }, [automationId, status, watchId, focusRunId]);

  useEffect(() => {
    if (!open) return;
    setItems(null);
    setPolls(0);
    if (focusRunId) setExpanded((prev) => new Set(prev).add(focusRunId));
    if (watchId) {
      notified.current.delete(watchId);
      setExpanded((prev) => new Set(prev).add(watchId));
    }
    void load();
  }, [open, load, watchId, focusRunId]);

  const activeCount = items?.filter((x) => isActive(x.status)).length ?? 0;

  const expandedKey = [...expanded].sort().join(',');
  useEffect(() => {
    if (!open || !expandedKey) return;
    let alive = true;
    for (const runId of expandedKey.split(',')) {
      void getRunDeliveries(automationId, runId).then((rows) => {
        if (alive) setDeliveries((prev) => ({ ...prev, [runId]: rows }));
      }).catch(() => undefined);
    }
    return () => { alive = false; };
  }, [automationId, expandedKey, open]);

  const pendingDeliveries = Object.values(deliveries).some((rows) => rows.some((d) => d.status === 'queued' || d.status === 'sending'));
  useEffect(() => {
    if (!open || !pendingDeliveries) return;
    const timer = setTimeout(() => {
      for (const runId of expanded) {
        void getRunDeliveries(automationId, runId).then((rows) => setDeliveries((prev) => ({ ...prev, [runId]: rows }))).catch(() => undefined);
      }
    }, 1500);
    return () => clearTimeout(timer);
  }, [automationId, expanded, open, pendingDeliveries]);

  useEffect(() => {
    if (activeCount > 0 || polls === 0) return;
    setPolls(0);
  }, [activeCount, polls]);

  useEffect(() => {
    if (!open || activeCount === 0 || polls >= POLL_MAX) return;
    const t = setTimeout(() => {
      void load().then(() => setPolls((p) => p + 1));
    }, POLL_MS);
    return () => clearTimeout(t);
  }, [open, activeCount, polls, load]);

  const watched = watchId ? (items?.find((x) => x.id === watchId) ?? null) : null;
  useEffect(() => {
    if (!watched || isActive(watched.status) || notified.current.has(watched.id)) return;
    notified.current.add(watched.id);
    setExpanded((prev) => new Set(prev).add(watched.id));
    if (watched.status === 'success') message.success('运行成功');
    else if (watched.status === 'review') message.info('运行已暂停，请核对导入数据');
    else if (watched.error) message.error('运行失败：' + describeRunError(watched.error));
    else message.error('运行失败：展开日志看哪一步出了错');
    onSettled?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [watched]);

  const loadMore = async () => {
    const cur = cursorRef.current;
    if (!cur || loadingMore) return;
    setLoadingMore(true);
    try {
      const page = await listRuns(automationId, status === 'all' ? { limit: PAGE, cursor: cur } : { limit: PAGE, cursor: cur, status });
      setItems((prev) => [...(prev ?? []), ...page.runs]);
      cursorRef.current = page.nextCursor;
      setNextCursor(page.nextCursor);
    } catch (err) {
      message.error('加载更早的运行失败：' + errorMessage(err));
    } finally {
      setLoadingMore(false);
    }
  };

  const rerun = async (run: Run) => {
    setRerunning(run.id);
    try {
      const { runId } = await rerunRun(automationId, run.id);
      message.info('已经重新排队');
      notified.current.delete(runId);
      setExpanded((prev) => new Set(prev).add(runId));
      cursorRef.current = null;
      await load();
    } catch (err) {
      message.error('重新运行失败：' + errorMessage(err));
    } finally {
      setRerunning(null);
    }
  };

  const resume = async (run: Run) => {
    setRerunning(run.id);
    try {
      await resumeRun(automationId, run.id);
      message.info('已从失败位置继续');
      setExpanded((prev) => new Set(prev).add(run.id));
      cursorRef.current = null;
      await load();
    } catch (err) {
      message.error('继续运行失败：' + errorMessage(err));
    } finally {
      setRerunning(null);
    }
  };

  const retryDelivery = async (runId: string, deliveryId: string) => {
    setRetryingDelivery(deliveryId);
    try {
      await retryNotificationDelivery(automationId, runId, deliveryId);
      const rows = await getRunDeliveries(automationId, runId);
      setDeliveries((prev) => ({ ...prev, [runId]: rows }));
      message.info('已重新加入投递队列');
    } catch (err) {
      message.error('重试投递失败：' + errorMessage(err));
    } finally {
      setRetryingDelivery(null);
    }
  };

  const toggle = (id: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const body = (() => {
    if (error && !items) return <LoadError message={error} onRetry={() => void load()} />;
    if (!items) return <Loading label="正在加载运行日志…" />;
    if (items.length === 0) return <div className="py-16 text-center text-sm text-text-3" data-runs-empty>还没有运行记录</div>;
    return (
      <>
        <ul>
          {items.map((run) => {
            const openRow = expanded.has(run.id);
            return (
              <li key={run.id} className="border-b border-line py-2" data-run-id={run.id} data-status={run.status}>
                <button type="button" className="w-full text-left flex items-center gap-2 px-1 py-1 rounded hover:bg-panel-2 cursor-pointer" aria-expanded={openRow} onClick={() => toggle(run.id)}>
                  <span className={'shrink-0 text-xs px-1.5 py-0.5 rounded ' + RUN_STATUS_CLASS[run.status]}>{RUN_STATUS_LABELS[run.status]}</span>
                  <span className="text-xs text-text-2 truncate">{describeTrigger(run, tz)}</span>
                  <span className="flex-1" />
                  <span className="text-xs text-text-4 shrink-0">{formatDateTime(run.createdAt, tz, true)}</span>
                  <span className="text-xs text-text-4 shrink-0 w-14 text-right">{runDuration(run) ?? (isActive(run.status) ? '…' : '')}</span>
                </button>
                {openRow ? (
                  <div className="px-2 py-2 flex flex-col gap-2">
                    <ol className="flex flex-col gap-1.5">
                      {run.steps.length === 0 ? <li className="text-xs text-text-3">{isActive(run.status) ? '还没开始跑' : '没有步骤记录'}</li>
                        : run.steps.map((s) => <StepLine key={s.key} step={s} onOpenChild={onOpenChild}
                          onReview={run.status === 'review' ? () => setReviewId(run.id) : undefined} />)}
                    </ol>
                    {run.error ? (
                      <div className="text-xs text-danger" data-run-error>
                        {describeRunError(run.error)}
                      </div>
                    ) : null}
                    {(deliveries[run.id]?.length ?? 0) > 0 ? <div className="rounded border border-line p-2" data-notification-deliveries>
                      <div className="mb-1 text-xs font-medium">外部通知</div>
                      <ul className="flex flex-col gap-1">
                        {deliveries[run.id]!.map((delivery) => <li key={delivery.id} className="flex flex-wrap gap-x-2 text-xs">
                          <span className="text-text-2">{delivery.channel === 'email' ? '邮件' : delivery.channel === 'dingtalk' ? '钉钉群' : '企业微信群'}</span>
                          <span className="text-text-3">{delivery.stepPath}</span>
                          <span className={delivery.status === 'sent' ? 'text-success' : delivery.status === 'failed' ? 'text-danger' : 'text-text-3'}>
                            {delivery.status === 'queued' ? '排队中' : delivery.status === 'sending' ? '发送中' : delivery.status === 'sent' ? '已送达' : '失败'}
                          </span>
                          {delivery.error ? <span className="text-danger">{delivery.error}</span> : null}
                          {delivery.status === 'failed' ? <Button size="small" loading={retryingDelivery === delivery.id} onClick={() => void retryDelivery(run.id, delivery.id)}>重试投递</Button> : null}
                        </li>)}
                      </ul>
                    </div> : null}
                    <div className="flex gap-2">
                      {run.status === 'review'
                        ? <Button size="small" type="primary" data-review-run onClick={() => setReviewId(run.id)}>核对导入</Button>
                        : !isActive(run.status) && <>
                          {run.status === 'failed' && <Button size="small" loading={rerunning === run.id} onClick={() => void resume(run)}>从失败处继续</Button>}
                          <Button size="small" loading={rerunning === run.id} onClick={() => void rerun(run)}>重新运行</Button>
                        </>}
                      <Button size="small" type="text" onClick={() => toggle(run.id)}>收起</Button>
                    </div>
                    {run.trigger.recordId || run.trigger.time ? <pre className={PRE}>{JSON.stringify(run.trigger, null, 2)}</pre> : null}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
        {nextCursor ? (
          <div className="py-3 text-center">
            <Button size="small" loading={loadingMore} onClick={() => void loadMore()}>加载更早的</Button>
          </div>
        ) : null}
      </>
    );
  })();

  return (
    <>
    <Drawer
      title="运行日志"
      size={760}
      placement="right"
      open={open}
      onClose={onClose}
      destroyOnHidden
      extra={<Segmented size="small" value={status} options={STATUS_OPTIONS} onChange={(v) => setStatus(v as 'all' | RunStatus)} />}
    >
      {body}
    </Drawer>
    {open && reviewId && <FlowReviewModal automationId={automationId} runId={reviewId}
      onClose={() => setReviewId(null)} onLocateNode={onLocateNode && ((key) => { setReviewId(null); onClose(); onLocateNode(key); })} onApproved={() => {
        setReviewId(null); setStatus('all'); setPolls(0); void load();
      }} />}
    </>
  );
}
