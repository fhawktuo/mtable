import { useEffect, useMemo, useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router';
import { Alert, App, Button, Dropdown, Input, Modal, Select, Switch, Tooltip } from 'antd';
import { ApiOutlined, HistoryOutlined, LeftOutlined, MoreOutlined, PlayCircleOutlined } from '@ant-design/icons';
import { ApiError, errorMessage } from '@/api/client';
import { plansApi } from '@/api/importPlans';
import {
  deleteAutomation, discardAutomationDraft, getAutomation, publishAutomation, replaceAutomation, runAutomation, searchTableRecords,
  updateAutomationMeta, type AutomationFileInput, type AutomationInput, type SearchResponse, type Table,
} from '@/api';
import { useResource } from '@/app/useResource';
import { useUnsavedChanges } from '@/app/useUnsavedChanges';
import { rebaseDraft } from '@/features/importPlan/rebaseDraft';
import { LoadError, Loading } from '@/components/LoadState';
import { browserTimeZone, displayText } from '@/shared/format';
import { useElementWidth } from '@/shared/useElementWidth';
import {
  RECORD_TRIGGERS, draftFromAutomation, sameDraft, triggerVariables, validateDraft, type DraftIssue,
} from './automationModel';
import { FlowCanvas } from './FlowCanvas';
import { compileCanvas, legacyGraph } from './canvasModel';
import { RunDrawer } from './RunDrawer';
import { RunFileModal } from './RunFileModal';
import { HookEndpointModal } from './HookEndpointModal';
import { RunVarsModal } from './RunVariables';
import { ModelConnectionsDrawer } from '@/features/importPlan/ModelConnectionsDrawer';
import { automationFormulaKeys, invalidFormulaCount, RuleFormulaDraftContext, useRuleFormulaDrafts } from '@/features/importPlan/RuleFormulaEditor';

type Busy = 'save' | 'publish' | 'toggle' | 'run' | null;

/** 记录类触发器手动运行时要挑一条记录 */
function RecordPickerModal({ table, open, processing, onCancel, onPick }: {
  table: Table | null;
  open: boolean;
  processing: boolean;
  onCancel: () => void;
  onPick: (recordId: string) => void;
}) {
  const [picked, setPicked] = useState<string | undefined>();
  const res = useResource<SearchResponse | null>(() => (open && table ? searchTableRecords(table.id, { limit: 50 }) : Promise.resolve(null)), [table?.id, open]);
  const primary = table?.fields.find((f) => f.isPrimary) ?? table?.fields[0] ?? null;
  const options = (res.data?.records ?? []).map((rec) => ({
    value: rec.id,
    label: (primary ? displayText(primary, rec.data[primary.id] ?? null, browserTimeZone()) : rec.id) + ' · ' + rec.id.slice(0, 8),
  }));
  return (
    <Modal
      title="挑一条记录来跑"
      open={open}
      onCancel={onCancel}
      okText="运行"
      okButtonProps={{ disabled: !picked, loading: processing }}
      onOk={() => picked && onPick(picked)}
      destroyOnHidden
    >
      <div className="text-xs text-text-3 mb-2">这个自动化由记录触发，手动运行相当于「这条记录刚刚触发了它」。只列最新的 50 条。</div>
      <Select showSearch optionFilterProp="label" className="w-full" placeholder="按标题找一条记录" value={picked} options={options} onChange={setPicked} data-pick-record />
    </Modal>
  );
}

/**
 * 自动化编辑器：/bases/:baseId/automations/:automationId。
 * 画布负责节点布局、连线和配置；头部负责保存、发布、启停和运行。
 * 没发布过时保存直接改线上；发布过之后保存进草稿，要点发布才生效。
 */
export function AutomationEditor({ baseId, automationId, tables, onChanged, onDeleted }: {
  baseId: string;
  automationId: string;
  tables: Table[];
  onChanged: () => Promise<void>;
  onDeleted: () => void;
}) {
  const navigate = useNavigate();
  const header = useElementWidth<HTMLDivElement>();
  const [searchParams, setSearchParams] = useSearchParams();
  const linkedRunId = searchParams.get('run');
  const { message, modal } = App.useApp();
  const formulas = useRuleFormulaDrafts();
  const pruneFormulas = formulas.prune;
  const res = useResource(() => getAutomation(automationId), [automationId]);
  const models = useResource(() => plansApi.models(), [automationId]);
  const a = res.data;
  const saved = useMemo(() => a && draftFromAutomation(a), [a]);
  const [edits, setEdits] = useState<AutomationInput | null>(null);
  const draft = edits ?? saved;
  const [remoteIssue, setRemoteIssue] = useState<DraftIssue | null>(null);
  const [showIssue, setShowIssue] = useState(false);
  const [busy, setBusy] = useState<Busy>(null);
  const [runsOpen, setRunsOpen] = useState(() => !!linkedRunId);
  const [hookOpen, setHookOpen] = useState(false);
  const [watchId, setWatchId] = useState<string | null>(null);
  const [focus, setFocus] = useState<{ key: string; seq: number } | null>(null);
  const [picking, setPicking] = useState(false);
  const [fileOpen, setFileOpen] = useState(false);
  const [varsOpen, setVarsOpen] = useState(false);
  const [modelsOpen, setModelsOpen] = useState(false);

  useEffect(() => {
    if (draft) pruneFormulas(automationFormulaKeys(draft));
  }, [draft, pruneFormulas]);

  const edit = (next: AutomationInput | null) => {
    setRemoteIssue(null);
    setShowIssue(false);
    setEdits(next);
  };

  const invalidFormulas = draft ? invalidFormulaCount(formulas.drafts, automationFormulaKeys(draft)) : 0;
  const dirty = !!draft && !!saved && (!sameDraft(draft, saved) || invalidFormulas > 0);
  const allowLeave = useUnsavedChanges(dirty);
  const compiled = draft ? compileCanvas(draft.graph ?? legacyGraph(draft.steps), draft.steps) : null;
  const issue = draft && compiled
    ? compiled.error ? { path: 'graph', message: compiled.error } : validateDraft({ ...draft, steps: compiled.steps }, { tables })
    : null;
  const highlight = issue ?? remoteIssue;
  const ctxTable = tables.find((t) => t.id === draft?.tableId) ?? null;

  const fail = (what: string, err: unknown) => {
    const path = ApiError.is(err) ? (err.details as { field?: unknown } | undefined)?.field : undefined;
    if (typeof path === 'string') setRemoteIssue({ path, message: errorMessage(err) });
    message.error(what + '：' + errorMessage(err));
  };

  const save = async () => {
    if (!draft) return;
    if (invalidFormulas) { message.warning('请先修正规则公式'); return; }
    if (issue) {
      setShowIssue(true);
      message.warning('还有地方没填好：' + issue.message);
      return;
    }
    setBusy('save');
    try {
      const updated = await replaceAutomation(automationId, { ...draft, steps: compiled?.steps ?? draft.steps });
      res.setData(updated);
      setEdits((current) => rebaseDraft(draft, current, draftFromAutomation(updated)));
      setRemoteIssue(null);
      message.success(updated.hasDraft ? '已存成草稿，发布后生效' : '已保存');
      await onChanged();
    } catch (err) {
      fail('保存失败', err);
    } finally {
      setBusy(null);
    }
  };

  const publish = async () => {
    setBusy('publish');
    try {
      const updated = await publishAutomation(automationId);
      res.setData(updated);
      message.success(updated.active ? '已发布，开始生效' : '已发布；打开启用开关才会触发');
      await onChanged();
    } catch (err) {
      fail('发布失败', err);
    } finally {
      setBusy(null);
    }
  };

  const toggleActive = async (active: boolean) => {
    setBusy('toggle');
    try {
      const updated = await updateAutomationMeta(automationId, { active });
      res.setData(updated);
      message.success(active ? '已启用' : '已停用');
      await onChanged();
    } catch (err) {
      fail(active ? '启用失败' : '停用失败', err);
    } finally {
      setBusy(null);
    }
  };

  const discard = () =>
    modal.confirm({
      title: '丢掉草稿？',
      content: '线上版本不变，草稿里的修改会没了。',
      okText: '丢掉',
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          res.setData(await discardAutomationDraft(automationId));
          edit(null);
          formulas.reset();
          message.success('已丢掉草稿');
        } catch (err) {
          fail('丢草稿失败', err);
        }
      },
    });

  const remove = () =>
    modal.confirm({
      title: '删除这个自动化？',
      content: '运行日志一并删除。表里的按钮如果绑着它，点了会提示「已被删除」。',
      okText: '删除',
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await deleteAutomation(automationId);
          message.success('已删除');
          allowLeave();
          navigate('/bases/' + baseId);
          onDeleted();
        } catch (err) {
          fail('删除失败', err);
        }
      },
    });

  const startRun = async (recordId?: string, file?: AutomationFileInput, vars?: Record<string, string>) => {
    setBusy('run');
    try {
      const { runId } = await runAutomation(automationId, recordId, file, vars);
      setWatchId(runId);
      setRunsOpen(true);
    } catch (err) {
      if (file || vars) throw err;
      fail('没有运行', err);
    } finally {
      setBusy(null);
      setPicking(false);
    }
  };

  const runNow = () => {
    if (!a || !draft) return;
    if (a.trigger.type === 'file_uploaded') setFileOpen(true);
    else if (RECORD_TRIGGERS.includes(a.trigger.type)) setPicking(true);
    else if (triggerVariables(a.trigger).length) setVarsOpen(true);
    else void startRun();
  };

  const published = !!a?.publishedAt;
  const working = busy !== null;
  const publishHint = working ? '处理中…' : dirty ? '先保存，再发布' : !published || a.hasDraft ? null : '没有要发布的改动';
  const runHint = a?.trigger.type === 'record_deleted' ? '需要实际删除事件' : working ? '处理中…' : dirty ? '先保存' : !published ? '先发布，才能手动运行' : a.hasDraft ? '请先发布或丢弃草稿' : null;
  const activeHint = working ? '处理中…' : !published ? '发布后才能启用' : dirty ? '有未保存的修改，先保存' : null;

  if (res.error && !a) {
    return (
      <div className="h-full">
        <LoadError message={res.error} onRetry={() => void res.reload()} />
      </div>
    );
  }
  if (!a || !draft) {
    return (
      <div className="h-full">
        <Loading label="正在加载自动化…" />
      </div>
    );
  }

  const compact = header.width > 0 && header.width < (a.trigger.type === 'webhook_received' ? 1020 : 910);
  const actionSize = compact ? 'small' : 'middle';
  const moreItems = [
    ...(compact && a.trigger.type === 'webhook_received' ? [
      { key: 'endpoint', icon: <ApiOutlined />, label: '入站端点' },
    ] : []),
    ...(compact ? [{ key: 'runs', icon: <HistoryOutlined />, label: '运行日志' }] : []),
    { key: 'discard', label: '丢掉草稿', disabled: !a.hasDraft || working },
    { type: 'divider' as const },
    { key: 'delete', label: '删除自动化', danger: true, disabled: working },
  ];
  const tag = a.hasDraft ? (
    <span className="text-xs text-warning bg-warning-weak rounded-sm px-1.5 py-0.5">有草稿</span>
  ) : !published ? (
    <span className="text-xs text-text-3 bg-panel-3 rounded-sm px-1.5 py-0.5">未发布</span>
  ) : a.active ? (
    <span className="text-xs text-success bg-success-weak rounded-sm px-1.5 py-0.5">已启用</span>
  ) : (
    <span className="text-xs text-text-3 bg-panel-3 rounded-sm px-1.5 py-0.5">已停用</span>
  );

  return (
    <RuleFormulaDraftContext.Provider value={formulas}>
    <div className="h-full flex flex-col min-h-0 min-w-0 bg-bg">
      <div ref={header.ref} className={`shrink-0 flex gap-2 border-b border-border bg-panel whitespace-nowrap ${compact ? 'flex-col px-2 py-2' : 'h-12 items-center px-4'}`} data-automation-header>
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <Button type="text" size="small" icon={<LeftOutlined />} aria-label="返回" onClick={() => navigate('/bases/' + baseId)} />
          <Input
            variant="underlined"
            className={`min-w-0 font-semibold ${compact ? 'flex-1' : 'max-w-[clamp(120px,18vw,260px)]'}`}
            value={draft.name}
            maxLength={100}
            placeholder="自动化名字"
            status={highlight?.path === 'name' ? 'error' : undefined}
            onChange={(e) => edit({ ...draft, name: e.target.value })}
            data-automation-name
          />
          {tag}
          {dirty && <span className="text-xs text-warning bg-warning-weak rounded-sm px-1.5 py-0.5" role="status">未保存</span>}
        </div>
        <div className={compact ? 'flex items-center justify-between gap-1' : 'flex items-center gap-2'}>
          {!compact && a.trigger.type === 'webhook_received' && <Button icon={<ApiOutlined />} onClick={() => setHookOpen(true)} data-hook-endpoint-open>入站端点</Button>}
          {!compact && <Button icon={<HistoryOutlined />} onClick={() => setRunsOpen(true)} data-runs-open>运行日志</Button>}
          <Tooltip title={runHint}>
            <Button size={actionSize} icon={<PlayCircleOutlined />} disabled={!!runHint} loading={busy === 'run'} onClick={runNow} data-run-now>立即运行</Button>
          </Tooltip>
          <Tooltip title={activeHint}>
            <Switch checked={a.active} disabled={!!activeHint} loading={busy === 'toggle'} checkedChildren="启用" unCheckedChildren="停用" onChange={(v) => void toggleActive(v)} aria-label="启用" data-active={String(a.active)} />
          </Tooltip>
          <Button size={actionSize} type={dirty ? 'primary' : 'default'} loading={busy === 'save'} disabled={!dirty || working || !!invalidFormulas} onClick={() => void save()} data-save>保存</Button>
          <Tooltip title={publishHint}>
            <Button size={actionSize} color="primary" variant="solid" loading={busy === 'publish'} disabled={!!publishHint} onClick={() => void publish()} data-publish>发布</Button>
          </Tooltip>
          <Dropdown menu={{ items: moreItems, onClick: ({ key }) => {
            if (key === 'endpoint') setHookOpen(true);
            if (key === 'runs') setRunsOpen(true);
            if (key === 'discard') discard();
            if (key === 'delete') remove();
          } }} trigger={['click']}>
            <Button size={actionSize} icon={<MoreOutlined />} aria-label="更多" />
          </Dropdown>
        </div>
      </div>

      {remoteIssue && <Alert type="error" showIcon closable onClose={() => setRemoteIssue(null)} message={'服务端：' + remoteIssue.message} />}
      {!!invalidFormulas && <Alert type="warning" showIcon title={`有 ${invalidFormulas} 个规则公式需要修正，完成后才能保存。`} />}
      {showIssue && issue && <Alert type="warning" showIcon message={'还有地方没填好：' + issue.message} />}
      <div className="flex-1 min-h-0">
        <FlowCanvas baseId={baseId} draft={draft} tables={tables} models={models.data?.items ?? []} onChange={edit}
          onModels={() => setModelsOpen(true)} issue={highlight}
          nextRun={{ at: a.nextRunAt, active: a.active, hasDraft: a.hasDraft,
            stale: JSON.stringify(draft.trigger) !== JSON.stringify(a.trigger) }} focus={focus} />
      </div>

      <RecordPickerModal table={ctxTable} open={picking} processing={busy === 'run'} onCancel={() => setPicking(false)} onPick={(id) => void startRun(id)} />
      {fileOpen && <RunFileModal baseId={baseId} steps={a.steps} tables={tables} variables={triggerVariables(a.trigger)} onClose={() => setFileOpen(false)} onRun={(file) => startRun(undefined, file)} />}
      {varsOpen && <RunVarsModal variables={triggerVariables(a.trigger)} processing={busy === 'run'} onClose={() => setVarsOpen(false)}
        onRun={async (vars) => { await startRun(undefined, undefined, vars); setVarsOpen(false); }} />}
      <ModelConnectionsDrawer open={modelsOpen} onClose={() => setModelsOpen(false)} onChanged={() => void models.reload()} />
      <RunDrawer automationId={automationId} open={runsOpen || !!linkedRunId} watchId={watchId} focusRunId={linkedRunId}
        onClose={() => { setRunsOpen(false); if (linkedRunId) { const next = new URLSearchParams(searchParams); next.delete('run'); setSearchParams(next, { replace: true }); } }} onSettled={() => void res.reload()}
        onOpenChild={(childAutomationId, childRunId) => navigate(`/bases/${baseId}/automations/${encodeURIComponent(childAutomationId)}?run=${encodeURIComponent(childRunId)}`)}
        onLocateNode={(key) => setFocus({ key, seq: Date.now() })} />
      <HookEndpointModal automation={a} open={hookOpen} onClose={() => setHookOpen(false)} />
    </div>
    </RuleFormulaDraftContext.Provider>
  );
}
