import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Alert, App, Button, DatePicker, Drawer, Select, Table, Tag, Tooltip } from 'antd';
import { DownloadOutlined, ReloadOutlined } from '@ant-design/icons';
import dayjs, { type Dayjs } from 'dayjs';
import { useNavigate } from 'react-router';
import { findAutomationRun } from './findAutomationRun';
import {
  exportLlmCalls,
  getLlmCallStats,
  listLlmCalls,
  type LlmCall,
  type LlmCallList,
  type LlmCallOrigin,
  type LlmCallQuery,
  type LlmCallStats,
  type LlmCallStatus,
  type LlmCallTaskStats,
} from '@/api/llmCalls';
import { downloadBlob, errorMessage } from '@/api';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { ERROR_CODE_LABEL, ORIGIN_LABEL, ORIGIN_OPTIONS, STATUS_COLOR, STATUS_LABEL, STATUS_OPTIONS, headline, labelOf, latency, rate, taskTitle, tokens } from './llmCallsModel';
import { cn } from '@/shared/cn';
import { useElementWidth } from '@/shared/useElementWidth';

type Overridden = 'yes' | 'no';
const OVERRIDDEN_OPTIONS = [
  { value: 'yes', label: '只看被人工改过的' },
  { value: 'no', label: '只看没改过的' },
];
const when = (iso: string) => dayjs(iso).format('MM-DD HH:mm:ss');

/**
 * Base 设置 →「模型分类调用」（方案 docs/LLM调用数据与日志方案.md §3.6）：这个 Base 的每次模型分类调用。
 * 上面四个数 + 按任务汇总，点任务下钻到调用列表；导出 NDJSON 给训练脚本。
 */
export function LlmCallsPanel({ baseId }: { baseId: string }) {
  const { message } = App.useApp();
  const navigate = useNavigate();
  const [openingRun, setOpeningRun] = useState(false);
  const role = useAuthStore((s) => s.me?.workspace?.role);
  const admin = roleAtLeast(role, 'admin');
  const { ref, width } = useElementWidth<HTMLDivElement>();
  const [range, setRange] = useState<[string | undefined, string | undefined] | null>(null);
  const [detail, setDetail] = useState<LlmCall | null>(null);
  const request = useRef(0);
  const [taskKey, setTaskKey] = useState<string | undefined>();
  const [origin, setOrigin] = useState<LlmCallOrigin | undefined>();
  const [status, setStatus] = useState<LlmCallStatus | undefined>();
  const [overridden, setOverridden] = useState<Overridden | undefined>();
  // 翻页：栈顶是当前页的 cursor（第一页 undefined）；下一页 push，上一页 pop
  const [cursors, setCursors] = useState<(string | undefined)[]>([undefined]);
  const cursor = cursors[cursors.length - 1];
  const [stats, setStats] = useState<LlmCallStats | null>(null);
  const [list, setList] = useState<LlmCallList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [exporting, setExporting] = useState(false);

  const query: LlmCallQuery = useMemo(
    () => ({ baseId, taskKey, origin, status, overridden: overridden === undefined ? undefined : overridden === 'yes', from: range?.[0], to: range?.[1] }),
    [baseId, taskKey, origin, status, overridden, range],
  );

  const load = useCallback(async () => {
    if (!admin) return;
    const seq = ++request.current;
    setLoading(true);
    setError(null);
    try {
      const [s, l] = await Promise.all([getLlmCallStats(query), listLlmCalls(query, cursor)]);
      if (seq === request.current) { setStats(s); setList(l); }
    } catch (err) {
      if (seq === request.current) setError(errorMessage(err));
    } finally {
      if (seq === request.current) setLoading(false);
    }
  }, [admin, query, cursor]);
  useEffect(() => {
    void load();
  }, [load]);

  // 改筛选就回第一页
  const refine = <T,>(set: (v: T) => void) => (v: T) => {
    set(v);
    setCursors([undefined]);
  };

  const exportNow = async () => {
    setExporting(true);
    try {
      const file = await exportLlmCalls(query);
      downloadBlob(file.blob, file.fileName);
      message.success(
        file.limit ? `已导出。单次最多 ${file.limit.toLocaleString()} 行，到上限就缩小筛选范围` : '已导出',
      );
    } catch (err) {
      message.error(`导出失败：${errorMessage(err)}`);
    } finally {
      setExporting(false);
    }
  };

  const openRun = async (runId: string) => {
    setOpeningRun(true);
    try {
      const automationId = await findAutomationRun(baseId, runId);
      if (!automationId) { message.info('关联运行已删除或不可用'); return; }
      navigate(`/bases/${baseId}/automations/${automationId}?run=${encodeURIComponent(runId)}`);
    } catch (error) { message.error(errorMessage(error)); }
    finally { setOpeningRun(false); }
  };

  if (!admin) return <div className="text-sm text-text-3">只有管理员能看模型分类调用记录。</div>;

  const total = stats?.total;
  const tasks = stats?.tasks ?? [];
  const items = list?.items ?? [];
  const from = range?.[0] ? dayjs(range[0]) : null;
  const to = range?.[1] ? dayjs(range[1]) : null;
  const datesChanged = (start: Dayjs | null, end: Dayjs | null) => {
    setRange(start || end ? [start?.startOf('day').toISOString(), end?.endOf('day').toISOString()] : null);
    setCursors([undefined]);
  };

  const taskColumns = [
    {
      title: '任务（步骤 → 输出列）',
      render: (_: unknown, t: LlmCallTaskStats) => (
        <button
          type="button"
          className={cn('text-left cursor-pointer hover:text-primary', taskKey === t.taskKey && 'text-primary font-medium')}
          onClick={() => refine(setTaskKey)(taskKey === t.taskKey ? undefined : t.taskKey)}
          data-llm-task={t.taskKey}
        >
          {taskTitle(t)}
          <span className="text-xs text-text-3 ml-2">{t.candidates} 个候选 · {ORIGIN_LABEL[t.origin]}</span>
        </button>
      ),
    },
    { title: '调用', dataIndex: 'calls', width: 80, align: 'right' as const },
    { title: '成功率', width: 90, align: 'right' as const, render: (_: unknown, t: LlmCallTaskStats) => rate(t.success, t.calls) },
    { title: '耗时 p50 / p95', width: 150, align: 'right' as const, render: (_: unknown, t: LlmCallTaskStats) => <span className="font-mono">{latency(t.p50Ms)} / {latency(t.p95Ms)}</span> },
    { title: 'token 入 / 出', width: 130, align: 'right' as const, render: (_: unknown, t: LlmCallTaskStats) => <span className="font-mono">{tokens(t)}</span> },
    { title: '人工纠正', width: 100, align: 'right' as const, render: (_: unknown, t: LlmCallTaskStats) => `${t.overridden}（${rate(t.overridden, t.success)}）` },
    { title: '最近调用', dataIndex: 'lastCalled', width: 130, render: (v: string) => <span className="text-text-3">{when(v)}</span> },
  ];

  const callColumns = [
    { title: '时间', dataIndex: 'createdAt', width: 130, render: (v: string) => <span className="text-text-3 font-mono">{when(v)}</span> },
    { title: '来路', dataIndex: 'origin', width: 100, render: (v: LlmCallOrigin) => <Tag>{ORIGIN_LABEL[v]}</Tag> },
    {
      title: '行',
      width: 110,
      render: (_: unknown, c: LlmCall) => (
        <span className="font-mono text-text-2">
          {c.rowNumber !== null ? `第 ${c.rowNumber} 行 · ` : ''}第 {c.attempt} 次
        </span>
      ),
    },
    { title: '步骤 → 列', render: (_: unknown, c: LlmCall) => taskTitle({ stepName: c.stepName ?? c.stepId, outputColumn: c.outputColumn }) },
    { title: '模型', width: 160, ellipsis: true, render: (_: unknown, c: LlmCall) => <Tooltip title={`${c.endpointHost} · ${c.responseModel ?? c.model}`}><span className="font-mono text-xs">{c.model}</span></Tooltip> },
    {
      title: '类别',
      render: (_: unknown, c: LlmCall) => (
        <span className="flex items-center gap-1.5">
          <span>{labelOf(c)}</span>
          {c.overridden && <Tag color="warning">人工</Tag>}
        </span>
      ),
    },
    {
      title: '状态',
      dataIndex: 'status',
      width: 160,
      render: (_: unknown, c: LlmCall) => (
        <span className="flex items-center gap-1.5">
          <Tag color={STATUS_COLOR[c.status]}>{STATUS_LABEL[c.status]}</Tag>
          {c.errorCode && (
            <Tooltip title={c.error ?? undefined}>
              <span className="text-xs text-text-3 font-mono" data-llm-error-code={c.errorCode}>{ERROR_CODE_LABEL[c.errorCode] ?? c.errorCode}</span>
            </Tooltip>
          )}
        </span>
      ),
    },
    { title: '耗时', dataIndex: 'latencyMs', width: 90, align: 'right' as const, render: (v: number) => <span className="font-mono">{latency(v)}</span> },
    { title: '详情', width: 72, render: (_: unknown, c: LlmCall) => <Button type="link" size="small" onClick={() => setDetail(c)}>查看</Button> },
    { title: 'token 入 / 出', width: 120, align: 'right' as const, render: (_: unknown, c: LlmCall) => <span className="font-mono text-xs">{c.promptTokens ?? '—'} / {c.completionTokens ?? '—'}</span> },
  ];

  return (
    <div ref={ref} className="flex flex-col gap-6" data-llm-panel>
      <div className="flex flex-col gap-3">
        <div><h2 className="text-lg font-semibold text-text">模型分类调用概览</h2><p className="text-sm text-text-3">仅统计模型分类调用，不含 AI 单元格生成。统计和记录随筛选条件更新。</p></div>
        <div className="flex flex-wrap items-center gap-2">
          {width && width < 600 ? (
            <div className="flex flex-wrap gap-2 w-full" data-llm-dates>
              <DatePicker aria-label="调用开始日期" placeholder="开始日期" value={from} inputReadOnly
                disabledDate={(d) => !!to && d.isAfter(to, 'day')} onChange={(d) => datesChanged(d, to)} />
              <DatePicker aria-label="调用结束日期" placeholder="结束日期" value={to} inputReadOnly
                disabledDate={(d) => !!from && d.isBefore(from, 'day')} onChange={(d) => datesChanged(from, d)} />
            </div>
          ) : (
            <DatePicker.RangePicker aria-label="调用时间范围" placeholder={['开始日期', '结束日期']} allowClear
              allowEmpty={[true, true]} value={range ? [from, to] : null}
              onChange={(dates) => datesChanged(dates?.[0] ?? null, dates?.[1] ?? null)} />
          )}
          <Select allowClear placeholder="所有来源" className="w-36" value={origin} options={ORIGIN_OPTIONS} onChange={(v) => refine(setOrigin)(v ?? undefined)} data-llm-filter-origin />
          <Select allowClear placeholder="所有状态" className="w-36" value={status} options={STATUS_OPTIONS} onChange={(v) => refine(setStatus)(v ?? undefined)} data-llm-filter-status />
          <Select allowClear placeholder="人工改过与否" className="w-44" value={overridden} options={OVERRIDDEN_OPTIONS} onChange={(v) => refine(setOverridden)(v ?? undefined)} data-llm-filter-overridden />
          {(range || origin || status || overridden || taskKey) && <Button type="text" onClick={() => {
            setRange(null); setOrigin(undefined); setStatus(undefined); setOverridden(undefined); setTaskKey(undefined); setCursors([undefined]);
          }}>清除筛选</Button>}
        </div>
      </div>
      <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
        {(total ? headline(total) : []).map((h) => (
          <div key={h.label} className="rounded-xl border border-border bg-panel px-4 py-3" data-llm-stat={h.label}>
            <div className="text-xs text-text-3">{h.label}</div>
            <div className="mt-1 text-lg font-semibold text-text font-mono">{h.value}</div>
            <div className="text-xs text-text-3 mt-0.5">{h.hint}</div>
          </div>
        ))}
      </div>

      <section>
        <div className="flex items-center gap-2 mb-2">
          <h2 className="text-md font-semibold text-text">按任务</h2>
          {width > 0 && width < 920 && <span className="text-xs text-text-3">左右滑动查看完整统计</span>}
        </div>
        <div className="rounded-xl border border-border bg-panel overflow-hidden" data-llm-tasks>
          <Table<LlmCallTaskStats> rowKey="taskKey" size="small" pagination={false} loading={loading && !stats} dataSource={tasks} columns={taskColumns}
            scroll={{ x: 920 }}
            locale={{ emptyText: '还没有模型分类调用。跑一次带分类步骤的导入方案或自动化就有了。' }} />
        </div>
      </section>

      <section>
        <div className="flex flex-wrap items-center gap-2 mb-2">
          <h2 className="text-md font-semibold text-text mr-auto">调用记录</h2>
          {!status && <span className="text-xs text-text-3">默认仅导出成功调用</span>}
          {taskKey && <Tag closable onClose={() => refine(setTaskKey)(undefined)}>任务 {tasks.find((t) => t.taskKey === taskKey) ? taskTitle(tasks.find((t) => t.taskKey === taskKey)!) : taskKey.slice(0, 8)}</Tag>}
          <Tooltip title="按当前筛选导出 NDJSON。未选择状态时仅导出成功调用，单次最多 10 万行。">
            <Button icon={<DownloadOutlined />} loading={exporting} onClick={() => void exportNow()} data-llm-export>导出 NDJSON</Button>
          </Tooltip>
          <Button icon={<ReloadOutlined />} onClick={() => void load()} aria-label="刷新调用记录" data-llm-reload />
        </div>
        {error && <Alert type="error" showIcon title={error} className="mb-2" />}
        <div className="rounded-xl border border-border bg-panel overflow-hidden">
          <Table<LlmCall>
            rowKey="id"
            size="small"
            pagination={false}
            loading={loading}
            dataSource={items}
            columns={callColumns}
            onRow={(c) => ({ 'data-llm-row': c.id, 'data-llm-status': c.status }) as Record<string, unknown>}
            scroll={{ x: 1100 }}
            locale={{ emptyText: '这个筛选下没有调用记录。' }}
          />
          <div className="flex items-center justify-between px-3 py-2 text-xs text-text-3 border-t border-border">
            <span>第 {cursors.length} 页 · 本页 {items.length} 条</span>
            <span className="flex items-center gap-2">
              <Button size="small" disabled={cursors.length <= 1 || loading} onClick={() => setCursors((c) => c.slice(0, -1))} data-llm-prev>上一页</Button>
              <Button size="small" disabled={!list?.next || loading} onClick={() => setCursors((c) => [...c, list?.next ?? undefined])} data-llm-next>下一页</Button>
            </span>
          </div>
        </div>
      </section>
    <Drawer title={detail ? '调用详情 · ' + taskTitle({ stepName: detail.stepName ?? detail.stepId, outputColumn: detail.outputColumn }) : '调用详情'}
      open={!!detail} onClose={() => setDetail(null)} size={520}>
      {detail && <>
        {detail.runId && (detail.origin === 'automation' || detail.origin === 'automation_retry') &&
          <Button className="mb-4" loading={openingRun} onClick={() => void openRun(detail.runId!)}>打开关联运行</Button>}
        <CallDetail c={detail} />
      </>}
    </Drawer>
    </div>
  );
}

/** 调用详情按结果、输入和响应信息分区。 */
function CallDetail({ c }: { c: LlmCall }) {
  return <div className="flex flex-col gap-4 text-sm text-text-2">
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-2">
      <h3 className="font-semibold text-text">分类结果</h3>
      <div><Tag color={STATUS_COLOR[c.status]}>{STATUS_LABEL[c.status]}</Tag>{labelOf(c)}</div>
      {c.overridden && <div>人工改为 {c.finalValue || '（清空）'}</div>}
      {c.error && <div className="text-danger">{c.error}</div>}
      <div className="text-text-3">{latency(c.latencyMs)} · token {c.promptTokens ?? '—'} / {c.completionTokens ?? '—'}</div>
    </section>
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-2">
      <h3 className="font-semibold text-text">请求内容</h3>
      <div className="text-xs text-text-3">输入</div>
      <pre className="whitespace-pre-wrap break-all font-mono text-xs m-0 bg-panel-2 rounded p-2">{JSON.stringify(c.input, null, 2)}</pre>
      <div className="text-xs text-text-3">说明</div><div className="break-words">{c.instructions || '—'}</div>
      <div className="text-xs text-text-3">候选</div><div>{c.candidates.map((x) => x.name).join('、') || '—'}</div>
    </section>
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-2">
      <h3 className="font-semibold text-text">模型响应</h3>
      <pre className="whitespace-pre-wrap break-all font-mono text-xs m-0 bg-panel-2 rounded p-2">{c.rawContent ?? '—'}</pre>
      <div className="text-text-3">模型 {c.responseModel ?? c.model}</div>
      <div className="text-text-3">路径 {c.categoryPath?.join(' / ') ?? '—'}</div>
      <div className="text-text-3">响应 {[c.responseId, c.httpStatus !== null ? `HTTP ${c.httpStatus}` : null].filter(Boolean).join(' · ') || '—'}</div>
    </section>
  </div>;
}
