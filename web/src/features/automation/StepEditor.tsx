import { isModelInput } from '@/shared/fieldMeta';
import { listAutomations } from '@/api/automations';
import { useResource } from '@/app/useResource';
import { useRef, useState } from 'react';
import { Button, Input, InputNumber, Segmented, Select } from 'antd';
import { DeleteOutlined, PlusOutlined, TeamOutlined } from '@ant-design/icons';
import type { BranchSource, NotificationChannel, SortItem, Step, StepType, Table } from '@/api';
import type { ModelConnection } from '@/api/importPlans';
import { WidgetFilterEditor } from '@/features/dashboard/WidgetFilterEditor';
import { FieldSelect } from '@/features/filter/FieldSelect';
import { HTTP_METHODS, MAX_FIND_LIMIT, defaultStep, insertablePaths, newStepKey, type DraftIssue, notAssignable } from './automationModel';
import { StepFieldsEditor } from './StepFieldsEditor';
import { TemplateInput, type Insertable } from './TemplateInput';
import { Label } from './TriggerEditor';
import { DataNodeEditor } from './DataNodeEditor';
import { RowNodeEditor } from './RowNodeEditor';
import type { FileSampleConfig } from './FileColumnsEditor';
import { ConfigSection } from './ConfigSection';
import { RuleFormulaScope } from '@/features/importPlan/RuleFormulaEditor';

function HeadersEditor({ value, onChange, insertable }: {
  value: Record<string, string> | null; onChange: (value: Record<string, string> | null) => void; insertable: Insertable[];
}) {
  const [rows, setRows] = useState(() => Object.entries(value ?? {}).map(([name, content], id) => ({ id, name, content })));
  const nextId = useRef(rows.length);
  const update = (next: typeof rows) => {
    setRows(next);
    const entries = next.filter((r) => r.name.trim()).map((r) => [r.name.trim(), r.content]);
    onChange(entries.length ? Object.fromEntries(entries) : null);
  };
  return <div className="flex flex-col gap-2">
    {rows.map((r, i) => <div className="flow-header-card" key={r.id}>
      <div className="flow-header-name">
        <Input aria-label={`请求头名称 ${i + 1}`} placeholder="请求头名称" value={r.name}
          onChange={(e) => update(rows.map((x) => x.id === r.id ? { ...x, name: e.target.value } : x))} />
        <Button type="text" icon={<DeleteOutlined />} aria-label="删除请求头" onClick={() => update(rows.filter((x) => x.id !== r.id))} />
      </div>
      <TemplateInput size="small" ariaLabel={`请求头值 ${i + 1}`} placeholder="请求头值" value={r.content} insertable={insertable}
        onChange={(content) => update(rows.map((x) => x.id === r.id ? { ...x, content } : x))} />
    </div>)}
    <Button type="dashed" size="small" className="self-start" icon={<PlusOutlined />} aria-label="添加请求头"
      onClick={() => update([...rows, { id: nextId.current++, name: '', content: '' }])}>添加请求头</Button>
  </div>;
}

const DIRECTIONS = [{ value: 'asc', label: '升序' }, { value: 'desc', label: '降序' }];

/** 一个步骤的配置区（类型、键、名字、排序由外面的卡片负责） */
export function StepEditor({ step, tables, ctxTable, prior, issue, onChange, models, onModels, connectedSource, rowFields, fileSample, variables, body, inLoop, loopTableId }: {
  step: Step;
  tables: Table[];
  ctxTable: Table | null;
  prior: Step[];
  /** 路径已去掉 steps[i].config. 前缀 */
  issue: DraftIssue | null;
  onChange: (next: Step) => void;
  models: ModelConnection[];
  onModels: () => void;
  connectedSource?: string | null;
  rowFields: string[];
  fileSample?: FileSampleConfig;
  /** 触发器声明的变量名，模板和条件值里可以引用 {{vars.*}} */
  variables?: string[];
  /** 触发器声明的入站字段名，模板里可以引用 {{trigger.body.*}}（合同 API-M12 §2） */
  body?: string[];
  inLoop?: boolean;
  loopTableId?: string;
}) {
  const tableOf = (id: unknown) => tables.find((t) => t.id === id) ?? null;
  const itemTable = tableOf(loopTableId) ?? ctxTable;
  const insertable = insertablePaths(ctxTable, prior, (variables ?? []).map((key) => ({ key })), body ?? []);
  if (inLoop && itemTable) insertable.push(...itemTable.fields.filter((f) => !notAssignable(f)).map((f) => ({ label: `当前循环项 · ${f.name}`, path: `item.${f.id}` })));
  const at = (path: string) => (issue?.path === path ? issue.message : null);

  const tableSelect = (value: string, path: string, onPick: (tableId: string) => void) => (
    <div>
      <Label>表</Label>
      <Select
        showSearch
        optionFilterProp="label"
        className="w-full"
        value={tableOf(value) ? value : undefined}
        options={tables.map((t) => ({ value: t.id, label: t.name }))}
        onChange={onPick}
        placeholder="选择表"
        status={at(path) ? 'error' : undefined}
      />
      {at(path) ? <div className="mt-1 text-xs text-danger">{at(path)}</div> : null}
    </div>
  );

  const fieldsIssue = issue && (issue.path === 'fields' || issue.path.startsWith('fields.')) ? issue.message : null;
  const nestedEditor = (items: Step[], update: (next: Step[]) => void, canUseItem: boolean, childItemTableId?: string) => {
    const allowed: StepType[] = ['run_automation', 'find_records', 'create_record', 'update_record', 'send_notification', 'http_request', 'branch', 'loop'];
    return <div className="flex flex-col gap-2">
      {items.map((child, index) => <div key={child.key} className="rounded-lg border border-border p-2">
        <div className="mb-2 flex items-center gap-2">
          <Select size="small" className="flex-1" value={child.type} options={allowed.map((type) => ({ value: type, label: type.replaceAll('_', ' ') }))}
            onChange={(type: StepType) => update(items.map((old, i) => i === index ? defaultStep(type, ctxTable?.id ?? tables[0]?.id ?? '', old.key, '自动化提醒', ctxTable) : old))} />
          <Button size="small" type="text" danger icon={<DeleteOutlined />} aria-label="删除容器步骤" onClick={() => update(items.filter((_, i) => i !== index))} />
        </div>
        <StepEditor step={child} tables={tables} ctxTable={ctxTable} prior={[...prior, ...items.slice(0, index)]} issue={null}
          onChange={(next) => update(items.map((old, i) => i === index ? next : old))} models={models} onModels={onModels}
          rowFields={rowFields} fileSample={fileSample} variables={variables} inLoop={canUseItem} loopTableId={childItemTableId ?? loopTableId} />
      </div>)}
      <Button type="dashed" size="small" icon={<PlusOutlined />} className="self-start" onClick={() => {
        const type: StepType = 'send_notification';
        const key = newStepKey(items, type);
        update([...items, defaultStep(type, ctxTable?.id ?? tables[0]?.id ?? '', key, '自动化提醒', ctxTable)]);
      }}>添加容器步骤</Button>
    </div>;
  };

  switch (step.type) {
    case 'branch': {
      const c = step.config;
      const findSteps = prior.filter((s) => s.type === 'find_records');
      const selectedStep = c.source.kind === 'step' ? c.source : null;
      const sourceKey = selectedStep?.stepKey;
      const sourceStep = sourceKey ? findSteps.find((s) => s.key === sourceKey) : undefined;
      const sourceTable = sourceKey && sourceStep?.type === 'find_records'
        ? tableOf(sourceStep.config.tableId)
        : c.source.kind === 'item' ? itemTable : ctxTable;
      return <div className="flow-config-sections">
        <ConfigSection title="分支条件" description="满足条件时运行 then 路径，否则运行 else 路径。">
          <div><Label>检查哪条记录</Label><Select className="w-full" value={c.source.kind === 'step' ? `step:${c.source.stepKey}` : c.source.kind}
            options={[{ value: 'trigger', label: '触发记录' }, ...(inLoop ? [{ value: 'item', label: '当前循环项' }] : []), ...findSteps.map((s) => ({ value: `step:${s.key}`, label: `查询结果 · ${s.name || s.key}` }))]}
            onChange={(value) => {
              const source: BranchSource = value.startsWith('step:')
                ? { kind: 'step', stepKey: value.slice(5), index: 0 }
                : value === 'item' ? { kind: 'item' } : { kind: 'trigger' };
              onChange({ ...step, config: { ...c, source } });
            }} /></div>
          {selectedStep && <div><Label>结果序号</Label><InputNumber min={0} max={99} value={selectedStep.index} onChange={(index) => onChange({ ...step, config: { ...c, source: { kind: 'step', stepKey: selectedStep.stepKey, index: index ?? 0 } } })} /></div>}
          <WidgetFilterEditor fields={(sourceTable?.fields ?? []).filter((f) => !notAssignable(f))} filter={c.condition} insertable={insertable}
            onChange={(condition) => condition && onChange({ ...step, config: { ...c, condition } })} />
        </ConfigSection>
        <ConfigSection title="满足条件" description="按顺序执行 then 步骤。">{nestedEditor(c.thenSteps, (thenSteps) => onChange({ ...step, config: { ...c, thenSteps } }), !!inLoop, loopTableId)}</ConfigSection>
        <ConfigSection title="否则" description="可留空；不满足条件时按顺序执行。">{nestedEditor(c.elseSteps, (elseSteps) => onChange({ ...step, config: { ...c, elseSteps } }), !!inLoop, loopTableId)}</ConfigSection>
      </div>;
    }
    case 'loop': {
      const c = step.config;
      const finds = prior.filter((s) => s.type === 'find_records');
      const loopSource = finds.find((s) => s.key === c.findStepKey);
      return <div className="flow-config-sections"><ConfigSection title="循环范围" description="按查询结果顺序逐条执行，单次最多 100 条。">
        <div><Label>使用查询结果</Label><Select className="w-full" value={c.findStepKey || undefined} options={finds.map((s) => ({ value: s.key, label: s.name || s.key }))} onChange={(findStepKey) => onChange({ ...step, config: { ...c, findStepKey } })} placeholder="选择前面的查询记录步骤" /></div>
        <div><Label>每条记录执行</Label>{nestedEditor(c.steps, (steps) => onChange({ ...step, config: { ...c, steps } }), true, loopSource?.type === 'find_records' ? loopSource.config.tableId : loopTableId)}</div>
      </ConfigSection></div>;
    }
    case 'filter_data':
    case 'join_data':
    case 'deduplicate':
    case 'drop_columns':
      return <RowNodeEditor step={step} prior={prior} fields={rowFields} tables={tables} variables={variables}
        onChange={onChange} connectedSource={connectedSource} fileSample={fileSample} />;
    case 'process_data':
    case 'import_records':
      return <RuleFormulaScope scope={step.key}>
        <DataNodeEditor step={step} tables={tables} prior={prior} fields={rowFields} variables={variables}
          models={models} onModels={onModels} onChange={onChange} connectedSource={connectedSource} />
      </RuleFormulaScope>;
    case 'update_record': {
      const c = step.config;
      const target = tableOf(c.tableId);
      const priorFinds = prior.filter((s) => s.type === 'find_records');
      const sameAsCtx = target !== null && target.id === ctxTable?.id;
      return (
        <div className="flow-config-sections">
          <ConfigSection title="更新目标" description="选择表和要更新的记录。">
            {tableSelect(c.tableId, 'tableId', (tableId) =>
              onChange({ ...step, config: { ...c, tableId, fields: {}, target: tableId === ctxTable?.id ? { kind: 'trigger' } : c.target.kind === 'trigger' ? { kind: 'record', recordId: '' } : c.target } }),
            )}
            <div>
              <Label>改哪条记录</Label>
              <Select
                className="w-full"
                value={c.target.kind}
                options={[
                  { value: 'trigger', label: '触发的那条', disabled: !sameAsCtx },
                  { value: 'record', label: '指定记录' },
                  { value: 'step', label: '查询步骤查到的每一条', disabled: priorFinds.length === 0 },
                ]}
                onChange={(kind) =>
                  onChange({ ...step, config: { ...c, target: kind === 'record' ? { kind: 'record', recordId: '' } : kind === 'step' ? { kind: 'step', stepKey: priorFinds[0]!.key } : { kind: 'trigger' } } })
                }
              />
            </div>
            {c.target.kind === 'record' ? (
              <div>
                <Label>记录 ID</Label>
                <TemplateInput value={c.target.recordId} onChange={(recordId) => onChange({ ...step, config: { ...c, target: { kind: 'record', recordId } } })} insertable={insertable} placeholder="填 id，或用 {{…}} 取" status={at('target.recordId') ? 'error' : undefined} />
                {at('target.recordId') ? <div className="mt-1 text-xs text-danger">{at('target.recordId')}</div> : null}
              </div>
            ) : null}
            {c.target.kind === 'step' ? (
              <div>
                <Label>用哪个查询步骤</Label>
                <Select className="w-full" value={c.target.stepKey} options={priorFinds.map((s) => ({ value: s.key, label: s.name || s.key }))} onChange={(stepKey) => onChange({ ...step, config: { ...c, target: { kind: 'step', stepKey } } })} status={at('target.stepKey') ? 'error' : undefined} />
                {at('target.stepKey') ? <div className="mt-1 text-xs text-danger">{at('target.stepKey')}</div> : null}
              </div>
            ) : null}
          </ConfigSection>
          <ConfigSection title="字段赋值" description="选择要修改的字段，并填写新值。">
            <div>
              <Label>改成</Label>
              <StepFieldsEditor table={target} value={c.fields} onChange={(fields) => onChange({ ...step, config: { ...c, fields } })} insertable={insertable} issue={fieldsIssue} />
            </div>
          </ConfigSection>
        </div>
      );
    }
    case 'create_record': {
      const c = step.config;
      return (
        <div className="flow-config-sections">
          <ConfigSection title="目标表" description="新记录会写入这张表。">
            {tableSelect(c.tableId, 'tableId', (tableId) => onChange({ ...step, config: { ...c, tableId, fields: {} } }))}
          </ConfigSection>
          <ConfigSection title="字段赋值" description="选择要写入的字段，并填写对应的值。">
            <div>
              <Label>填什么</Label>
              <StepFieldsEditor table={tableOf(c.tableId)} value={c.fields} onChange={(fields) => onChange({ ...step, config: { ...c, fields } })} insertable={insertable} issue={fieldsIssue} />
            </div>
          </ConfigSection>
        </div>
      );
    }
    case 'find_records': {
      const c = step.config;
      const target = tableOf(c.tableId);
      const setSort = (sort: SortItem[]) => onChange({ ...step, config: { ...c, sort } });
      return (
        <div className="flow-config-sections">
          <ConfigSection title="查询范围" description="选择要查询的表和筛选条件。">
            {tableSelect(c.tableId, 'tableId', (tableId) => onChange({ ...step, config: { ...c, tableId, filter: null, sort: [] } }))}
            <div>
              <Label optional>只找满足条件的</Label>
              <WidgetFilterEditor key={c.tableId} fields={(target?.fields ?? []).filter((f) => !notAssignable(f))} filter={c.filter} insertable={insertable} onChange={(filter) => onChange({ ...step, config: { ...c, filter } })} />
              <div className="mt-1 text-xs text-text-3">条件值可以点闪电改成模板：取变量、触发记录或前面步骤的输出；数字、日期、选项按字段类型比较，多个值用逗号分开。</div>
            </div>
          </ConfigSection>
          <ConfigSection title="结果设置" description="控制返回记录的顺序和数量。">
            <div className="grid grid-cols-1 gap-3 items-end">
              <div>
                <Label optional>排序</Label>
                <div className="flex flex-col gap-1.5">
                  {c.sort.map((s, i) => (
                    <div key={i} className="flex items-center gap-1.5">
                      <FieldSelect fields={(target?.fields ?? []).filter((f) => !notAssignable(f))} value={s.fieldId} onChange={(fieldId) => setSort(c.sort.map((x, j) => (j === i ? { ...x, fieldId } : x)))} style={{ flex: 1, minWidth: 0 }} />
                      <Segmented size="small" value={s.direction} options={DIRECTIONS} onChange={(direction) => setSort(c.sort.map((x, j) => (j === i ? { ...x, direction: direction as 'asc' | 'desc' } : x)))} />
                      <Button size="small" type="text" icon={<DeleteOutlined />} aria-label="去掉这个排序" onClick={() => setSort(c.sort.filter((_, j) => j !== i))} />
                    </div>
                  ))}
                  {target ? (
                    <Button size="small" type="text" icon={<PlusOutlined />} onClick={() => setSort([...c.sort, { fieldId: target.fields.find((f) => f.isPrimary)?.id ?? target.fields[0]!.id, direction: 'asc' }])}>
                      加一个排序
                    </Button>
                  ) : null}
                </div>
                {at('sort') ? <div className="mt-1 text-xs text-danger">{at('sort')}</div> : null}
              </div>
              <div>
                <Label>最多几条</Label>
                <InputNumber min={1} max={MAX_FIND_LIMIT} precision={0} className="w-full" value={c.limit} onChange={(v) => onChange({ ...step, config: { ...c, limit: typeof v === 'number' ? v : 10 } })} status={at('limit') ? 'error' : undefined} />
                {at('limit') ? <div className="mt-1 text-xs text-danger">{at('limit')}</div> : null}
              </div>
            </div>
          </ConfigSection>
        </div>
      );
    }
    case 'run_automation':
      return <ChildEditor baseId={ctxTable?.baseId ?? ''} step={step} onChange={onChange} insertable={insertable} />;
    case 'ai_generate': {
      const c = step.config;
      const patch = (values: Partial<typeof c>) => onChange({ ...step, config: { ...c, ...values } });
      return <div className="flex flex-col gap-2">
        <Label>模型连接</Label>
        <Select value={c.connectionId || undefined} placeholder="选择模型" options={models.map(m => ({ value: m.id, label: m.name }))} onChange={connectionId => patch({ connectionId })} />
        <Button type="link" onClick={onModels}>管理模型连接</Button>
        <Label>将发给模型的记录字段</Label>
        <Select mode="multiple" showSearch optionFilterProp="label" maxCount={20} value={c.inputFields} options={ctxTable?.fields.filter(isModelInput).map(v => ({ value: v.id, label: v.name }))} onChange={inputFields => patch({ inputFields })} />
        <Label>固定提示词</Label>
        <Input.TextArea value={c.prompt} placeholder="用一句话概括这条记录" onChange={e => patch({ prompt: e.target.value })} />
        <Label>输出键（留空生成纯文本）</Label>
        <Select mode="tags" tokenSeparators={[',','，']} value={c.outputKeys} onChange={outputKeys => patch({ outputKeys })} />
        <Label>最大输出 token 数</Label>
        <InputNumber min={1} max={2048} precision={0} value={c.maxTokens} onChange={n => patch({ maxTokens: n ?? 300 })} />
      </div>;
    }
    case 'send_notification': {
      const c = step.config;
      return (
        <div className="flow-config-sections">
          <ConfigSection title="通知内容">
            <div>
              <Label>通知渠道</Label>
              <Select mode="multiple" className="w-full" value={c.channels ?? ['in_app']} options={[
                { value: 'in_app', label: '站内' }, { value: 'email', label: '邮件' },
                { value: 'dingtalk', label: '钉钉群' }, { value: 'wecom', label: '企业微信群' },
              ]} onChange={(channels) => onChange({ ...step, config: { ...c, channels: channels as NotificationChannel[] } })} />
              <div className="mt-1 text-xs text-text-4">邮件发给所选成员；群机器人按系统设置投递。</div>
            </div>
            <div>
              <Label>发给谁</Label>
              <div className="flow-config-readonly"><TeamOutlined /> {c.to.kind === 'base' ? '数据空间的所有成员' : '指定用户'}</div>
              {c.to.kind === 'users' && <Button size="small" type="link" onClick={() => onChange({ ...step, config: { ...c, to: { kind: 'base' } } })}>改为所有成员</Button>}
            </div>
            <div>
              <Label>标题</Label>
              <TemplateInput value={c.title} onChange={(title) => onChange({ ...step, config: { ...c, title } })} insertable={insertable} placeholder="例如：{{标题}} 已经逾期" status={at('title') ? 'error' : undefined} />
              {at('title') ? <div className="mt-1 text-xs text-danger">{at('title')}</div> : null}
            </div>
            <div>
              <Label optional>正文</Label>
              <TemplateInput multiline rows={4} value={c.body ?? ''} onChange={(body) => onChange({ ...step, config: { ...c, body: body || null } })} insertable={insertable} placeholder="可以夹 {{…}}；不写就只有标题" />
            </div>
            <div>
              <Label optional>点开通知跳到哪条记录</Label>
              <TemplateInput value={c.recordId ?? ''} onChange={(recordId) => onChange({ ...step, config: { ...c, recordId: recordId || null } })} insertable={insertable} placeholder="记录 id 或 {{…}}；留空不跳转" />
            </div>
          </ConfigSection>
        </div>
      );
    }
    case 'http_request': {
      const c = step.config;
      return (
        <div className="flow-config-sections">
          <ConfigSection title="请求地址" description="设置 HTTP 方法和目标地址。">
            <div className="flow-http-address">
              <div>
                <Label>方法</Label>
                <Select className="w-full" value={c.method} options={HTTP_METHODS.map((m) => ({ value: m, label: m }))} onChange={(method) => onChange({ ...step, config: { ...c, method } })} />
              </div>
              <div>
                <Label>地址</Label>
                <TemplateInput value={c.url} onChange={(url) => onChange({ ...step, config: { ...c, url } })} insertable={insertable} placeholder="https://example.com/api" status={at('url') ? 'error' : undefined} />
                {at('url') ? <div className="mt-1 text-xs text-danger">{at('url')}</div> : <div className="mt-1 text-xs text-text-4">内网地址默认会被拒绝；超时 10 秒，不跟 3xx，不重试。</div>}
              </div>
            </div>
          </ConfigSection>
          <ConfigSection title="请求详情" description="按需填写请求头和请求体。" collapsible initiallyOpen={!!c.headers || !!c.body}>
            <div>
              <Label optional>请求头</Label>
              <HeadersEditor value={c.headers} insertable={insertable} onChange={(headers) => onChange({ ...step, config: { ...c, headers } })} />
            </div>
            <div>
              <Label optional>请求体</Label>
              <TemplateInput multiline rows={5} value={c.body ?? ''} onChange={(body) => onChange({ ...step, config: { ...c, body: body || null } })} insertable={insertable} placeholder={'可以夹 {{…}}'} />
            </div>
          </ConfigSection>
        </div>
      );
    }
  }
}

function ChildEditor({ baseId, step, insertable, onChange }: {
  baseId: string; step: Extract<Step, { type: 'run_automation' }>; insertable: Insertable[]; onChange: (next: Step) => void;
}) {
  const res = useResource(() => listAutomations(baseId), [baseId]);
  const list = (res.data?.items ?? []).filter(a => a.active && a.publishedAt && !a.hasDraft && a.trigger.type === 'manual');
  const c = step.config;
  const t = list.find(a => a.id === c.automationId)?.trigger;
  return <div className="flex flex-col gap-2">
    <Label>已启用的手动自动化</Label>
    <Select showSearch optionFilterProp="label" loading={res.loading} value={c.automationId || undefined} options={list.map(a => ({ value: a.id, label: a.name }))}
      onChange={automationId => onChange({ ...step, config: { automationId, variables: {} } })} />
    {res.error}
    {t?.type === 'manual' && t.config.variables?.map(v => <div key={v.key}>
      <Label>{v.key}</Label>
      <TemplateInput value={c.variables[v.key] ?? ''} placeholder={v.default || v.description || v.key} insertable={insertable}
        onChange={value => onChange({ ...step, config: { ...c, variables: { ...c.variables, [v.key]: value } } })} />
    </div>)}
  </div>;
}
