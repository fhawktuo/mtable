import { useEffect, useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router';
import { Alert, App, Button, Empty, Input, Space, Tag } from 'antd';
import {
  ApartmentOutlined, CheckCircleOutlined, DeleteOutlined, FileSyncOutlined,
  HistoryOutlined, PlayCircleOutlined, SaveOutlined, SettingOutlined,
} from '@ant-design/icons';
import type { Table } from '@/api';
import { plansApi, type ImportPlan, type PlanConfig, type PlanRun } from '@/api/importPlans';
import { errorMessage } from '@/api/client';
import { useResource } from '@/app/useResource';
import { useUnsavedChanges } from '@/app/useUnsavedChanges';
import { rebaseDraft } from './rebaseDraft';
import { Loading, LoadError } from '@/components/LoadState';
import { PlanConfiguration, type ConfigTab } from './PlanConfiguration';
import { ModelConnectionsDrawer } from './ModelConnectionsDrawer';
import { RunPlanModal } from './RunPlanModal';
import { RunResults, RunTag } from './RunResults';
import { formulaKeys, invalidFormulaCount, RuleFormulaDraftContext, useRuleFormulaDrafts } from './RuleFormulaEditor';

type PageTab = 'config' | 'runs';
const sections: { id: ConfigTab; label: string; hint: string }[] = [
  { id: 'mapping', label: '字段映射', hint: '选择目标表和来源字段' },
  { id: 'processing', label: '数据处理', hint: '组合转换、规则和模型' },
  { id: 'matching', label: '匹配与写入', hint: '配置去重及写入方式' },
];

export function ImportPlanPage({ baseId, planId, tables, onChanged }: {
  baseId: string; planId: string; tables: Table[]; onChanged: () => Promise<void>;
}) {
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const { message, modal } = App.useApp();
  const formulas = useRuleFormulaDrafts();
  const pruneFormulas = formulas.prune;
  const res = useResource(() => plansApi.get(planId), [planId]);
  const models = useResource(() => plansApi.models(), [planId]);
  const [edits, setDraft] = useState<PlanConfig | null>(null);
  const [editedName, setName] = useState<string | null>(null);
  const [tab, setTab] = useState<PageTab>(() => params.has('run') ? 'runs' : 'config');
  const [section, setSection] = useState<ConfigTab>('mapping');
  const [modelOpen, setModelOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [runsVersion, setRunsVersion] = useState(0);
  const plan = res.data;
  const draft = edits ?? plan?.draft;
  const name = editedName ?? plan?.name ?? '';
  const runId = params.get('run');
  const uploadOpen = params.get('upload') === '1';
  const runs = useResource(() => tab === 'runs' && !runId ? plansApi.runs(planId) : Promise.resolve({ items: [] }), [planId, tab, runId, runsVersion]);
  useEffect(() => {
    if (draft) pruneFormulas(formulaKeys(draft.steps));
  }, [draft, pruneFormulas]);
  const invalidFormulas = draft ? invalidFormulaCount(formulas.drafts, formulaKeys(draft.steps)) : 0;
  const dirty = !!plan && !!draft && (name !== plan.name || JSON.stringify(draft) !== JSON.stringify(plan.draft) || invalidFormulas > 0);
  const allowLeave = useUnsavedChanges(dirty);

  const persist = async (): Promise<ImportPlan | null> => {
    if (!plan || !draft) return null;
    if (invalidFormulas) { message.warning('请先修正规则公式'); return null; }
    if (!name.trim()) { message.warning('请填写方案名称'); return null; }
    if (!dirty) return plan;
    const saved = await plansApi.save(plan.id, name.trim(), draft, plan.revision);
    res.setData(saved);
    setName((current) => current === name ? null : current);
    setDraft((current) => rebaseDraft(draft, current, saved.draft));
    return saved;
  };
  const save = async (publish: boolean) => {
    setBusy(true);
    try {
      let saved = await persist();
      if (!saved) return;
      if (publish) {
        saved = await plansApi.publish(saved.id, saved.revision);
        res.setData(saved); message.success(`已发布版本 ${saved.version}`);
      } else message.success('草稿已保存');
      await onChanged();
    } catch (e) { message.error(errorMessage(e)); } finally { setBusy(false); }
  };
  const setQuery = (values: Record<string, string>) => setParams(values, { replace: true });
  const migrate = async () => {
    if (invalidFormulas) { message.warning('请先修正规则公式'); return; }
    setBusy(true);
    try {
      if (!plan?.migratedAutomationId) {
        const saved = await persist();
        if (!saved) return;
      }
      const automation = await plansApi.migrate(planId);
      await onChanged();
      if (!plan?.migratedAutomationId) message.success('已转换为自动化草稿，请检查后发布');
      navigate(`/bases/${baseId}/automations/${automation.id}`);
    } catch (e) { message.error(errorMessage(e)); } finally { setBusy(false); }
  };
  const remove = () => modal.confirm({
    title: '删除此处理方案？', content: '删除后无法再运行此方案。', okText: '删除方案', okButtonProps: { danger: true },
    onOk: async () => {
      try {
        await plansApi.remove(planId);
        await onChanged();
        allowLeave();
        navigate(`/bases/${baseId}`);
      }
      catch (e) { message.error(errorMessage(e)); }
    },
  });
  if (res.error && !plan) return <LoadError message={res.error} onRetry={() => void res.reload()} />;
  if (!plan || !draft) return <Loading />;
  const tableName = tables.find((t) => t.id === draft.tableId)?.name ?? '目标表';
  return <RuleFormulaDraftContext.Provider value={formulas}>
  <main data-import-plan-page className="h-full min-h-0 overflow-y-auto bg-bg">
    <div className="mx-auto max-w-5xl px-4 md:px-8 py-5 md:py-7 flex flex-col gap-5">
      <header className="rounded-2xl border border-border bg-panel shadow-card p-4 md:p-5 flex flex-col gap-4">
        <div className="flex items-start gap-3">
          <span className="size-11 shrink-0 rounded-xl bg-primary-weak text-primary flex items-center justify-center text-xl"><FileSyncOutlined /></span>
          <div className="min-w-0 flex-1">
            <div className="text-xs text-text-3 mb-1">自动化 / 导入处理方案</div>
            <Input variant="borderless" className="!px-0 !text-xl !font-semibold" aria-label="方案名称" value={name} maxLength={100}
              onChange={(e) => setName(e.target.value)} />
            <div className="flex flex-wrap items-center gap-2 mt-1">
              <Tag>{tableName}</Tag>
              {plan.version ? <Tag color="success">已发布 · v{plan.version}</Tag> : <Tag color="warning">尚未发布</Tag>}
              {dirty && <Tag color="warning">未保存</Tag>}
            </div>
          </div>
          <Button type="text" danger aria-label="删除方案" icon={<DeleteOutlined />} onClick={remove} />
        </div>
        <div className="flex flex-wrap gap-2">
          <Button loading={busy} disabled={!!invalidFormulas} onClick={() => void migrate()}>
            {plan.migratedAutomationId ? '打开对应自动化' : '迁移到自动化'}
          </Button>
          <Button type={plan.published && !dirty ? 'primary' : 'default'} icon={<PlayCircleOutlined />} disabled={!plan.published} onClick={() => setQuery({ upload: '1' })}>运行导入</Button>
          <Button icon={<SaveOutlined />} disabled={!dirty || !!invalidFormulas} loading={busy} onClick={() => void save(false)}>保存草稿</Button>
          <Button type={!plan.published || dirty ? 'primary' : 'default'} icon={<CheckCircleOutlined />} disabled={!!invalidFormulas} loading={busy} onClick={() => void save(true)}>发布版本</Button>
        </div>
      </header>
      {!!invalidFormulas && <Alert type="warning" showIcon title={`有 ${invalidFormulas} 个规则公式需要修正，完成后才能保存。`} />}
      <div className="flex items-center gap-1 border-b border-border">
        {([{ id: 'config', label: '方案配置', icon: <SettingOutlined /> }, { id: 'runs', label: '运行记录', icon: <HistoryOutlined /> }] as const).map((t) =>
          <button key={t.id} type="button" onClick={() => { setTab(t.id); setQuery({}); }}
            className={`px-3 py-2 flex items-center gap-2 text-sm border-b-2 cursor-pointer ${tab === t.id ? 'border-primary text-primary font-medium' : 'border-transparent text-text-3 hover:text-text'}`}>
            {t.icon}{t.label}
          </button>)}
      </div>
      {tab === 'config' ? <>
        <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
          {sections.map((s, i) => <button type="button" key={s.id} onClick={() => setSection(s.id)}
            className={`rounded-xl border p-3 text-left flex items-start gap-2.5 cursor-pointer ${section === s.id ? 'border-primary-bd bg-primary-weak' : 'border-border bg-panel hover:bg-panel-2'}`}>
            <span className={`size-6 shrink-0 rounded-full flex items-center justify-center text-xs font-semibold ${section === s.id ? 'bg-primary text-on-color' : 'bg-panel-3 text-text-3'}`}>{i + 1}</span>
            <span><span className="block font-medium text-text">{s.label}</span><span className="block text-xs text-text-3 mt-0.5">{s.hint}</span></span>
          </button>)}
        </div>
        <PlanConfiguration config={draft} tables={tables} models={models.data?.items ?? []} tab={section} onChange={setDraft} onModels={() => setModelOpen(true)} />
        <div className="flex justify-between gap-2">
          <span className="text-xs text-text-3 self-center">运行使用最近发布的版本</span>
          <Space>
            {section !== 'mapping' && <Button onClick={() => setSection(section === 'matching' ? 'processing' : 'mapping')}>上一步</Button>}
            {section !== 'matching' && <Button onClick={() => setSection(section === 'mapping' ? 'processing' : 'matching')}>下一步</Button>}
          </Space>
        </div>
      </> : runId ? <>
        <Button type="text" className="self-start" onClick={() => setQuery({})}>返回运行记录</Button>
        <RunResults key={runId} runId={runId} tables={tables} onChanged={() => setRunsVersion((n) => n + 1)} />
      </> : <section className="rounded-xl border border-border bg-panel overflow-hidden">
        <header className="border-b border-border px-4 py-3 flex items-center justify-between">
          <span className="font-semibold text-text">我的运行记录</span>
          <Button size="small" onClick={() => setQuery({ upload: '1' })} disabled={!plan.published} icon={<PlayCircleOutlined />}>运行导入</Button>
        </header>
        {runs.error && <Alert type="error" title={runs.error} />}
        {!runs.loading && !runs.data?.items.length && <Empty className="py-6" description="还没有运行记录" />}
        {(runs.data?.items ?? []).map((r) => <RunItem key={r.id} run={r} onClick={() => setQuery({ run: r.id })} />)}
      </section>}
    </div>
    <ModelConnectionsDrawer open={modelOpen} onClose={() => setModelOpen(false)} onChanged={() => void models.reload()} />
    {uploadOpen && plan.published && <RunPlanModal plan={plan} table={tables.find((t) => t.id === plan.published?.tableId)} open
      onClose={() => setQuery({})} onStarted={(run) => { setTab('runs'); setQuery({ run: run.id }); setRunsVersion((n) => n + 1); }} />}
  </main>
  </RuleFormulaDraftContext.Provider>;
}

function RunItem({ run, onClick }: { run: PlanRun; onClick: () => void }) {
  return <button type="button" onClick={onClick} className="w-full px-4 py-3 border-b border-border last:border-b-0 hover:bg-panel-2 flex items-center gap-3 text-left cursor-pointer">
    <span className="size-8 rounded-lg bg-panel-3 text-text-3 flex items-center justify-center"><ApartmentOutlined /></span>
    <span className="min-w-0 flex-1"><span className="block text-text font-medium truncate">{run.fileName}</span>
      <span className="block text-xs text-text-3">{run.sheetName} · {new Date(run.createdAt).toLocaleString('zh-CN')} · v{run.planVersion}</span></span>
    <RunTag status={run.status} />
  </button>;
}
