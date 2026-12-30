import { useState } from 'react';
import { Alert, AutoComplete, Button, Dropdown, Input, Modal, Popconfirm, Select, Space, Switch } from 'antd';
import { ArrowDownOutlined, ArrowUpOutlined, CopyOutlined, DeleteOutlined, DownOutlined, PlusOutlined, RightOutlined } from '@ant-design/icons';
import { plansApi, type Condition, type ConditionOp, type Conditions, type ModelConnection, type ProcessingStep, type TransformAction } from '@/api/importPlans';
import { errorMessage } from '@/api/client';
import type { Table } from '@/api';
import { MAX_CONDITION_DEPTH, emptyConditions, emptyGroup, emptyRule, stepLabel } from './planModel';
import { CategorySourceEditor } from './CategorySourceEditor';
import { RuleFormulaEditor } from './RuleFormulaEditor';

const ops: { value: ConditionOp; label: string }[] = [
  { value: 'contains', label: '包含' }, { value: 'not_contains', label: '不包含' }, { value: 'equals', label: '等于' }, { value: 'not_equals', label: '不等于' }, { value: 'starts_with', label: '开头是' },
  { value: 'regex', label: '匹配正则' }, { value: 'empty', label: '为空' }, { value: 'not_empty', label: '不为空' },
  { value: 'greater', label: '大于' }, { value: 'less', label: '小于' },
];
const transforms: { value: TransformAction; label: string }[] = [
  { value: 'constant', label: '固定值' }, { value: 'trim', label: '去除首尾空格' }, { value: 'replace', label: '文本替换' }, { value: 'extract', label: '正则提取' },
  { value: 'number', label: '解析数字' }, { value: 'date', label: '解析日期' }, { value: 'join', label: '拼接字段' },
];

function FieldInput({ value, onChange, keys, placeholder }: {
  value: string; onChange: (v: string) => void; keys: string[]; placeholder: string;
}) {
  return <AutoComplete data-condition-field className="w-full" value={value} onChange={onChange} placeholder={placeholder}
    options={keys.map((k) => ({ value: k }))} filterOption={(v, o) => String(o?.value).toLowerCase().includes(v.toLowerCase())} />;
}

/** 输入框里的「变量」按钮：把触发器声明的 {{vars.名}} 追加到末尾（自动化里才有） */
function VarSuffix({ variables, onInsert }: { variables: string[]; onInsert: (text: string) => void }) {
  if (!variables.length) return null;
  return <Dropdown menu={{ items: variables.map((v) => ({ key: v, label: `{{vars.${v}}}` })), onClick: ({ key }) => onInsert(`{{vars.${key}}}`) }}>
    <Button type="text" size="small" className="text-text-3" data-insert-variable>变量</Button>
  </Dropdown>;
}

/** 一组条件及子分组，最多支持五层。 */
export function ConditionsEditor({ value, onChange, keys, depth = 0, onRemove, variables = [], total = conditionCount(value), collapsed = false, onToggle }: {
  value: Conditions; onChange: (v: Conditions) => void; keys: string[];
  depth?: number; onRemove?: () => void; variables?: string[]; total?: number; collapsed?: boolean; onToggle?: () => void;
}) {
  const [collapsedGroups, setCollapsedGroups] = useState<Set<number>>(() => new Set());
  const groups = value.groups ?? [];
  const setGroups = (next: Conditions[]) => onChange({ ...value, groups: next });
  const setRule = (i: number, patch: Partial<Condition>) => onChange({ ...value, rules: value.rules.map((x, j) => i === j ? { ...x, ...patch } : x) });
  const toggleGroup = (i: number) => setCollapsedGroups((old) => {
    const next = new Set(old);
    if (next.has(i)) next.delete(i); else next.add(i);
    return next;
  });
  const removeGroup = (i: number) => {
    setCollapsedGroups((old) => new Set([...old].filter((n) => n !== i).map((n) => n > i ? n - 1 : n)));
    setGroups(groups.filter((_, j) => i !== j));
  };
  return <div className="mt-condition-editor flex flex-col gap-2" data-condition-depth={depth}>
    <div className="mt-condition-group-header">
      {depth > 0 && <Button type="text" size="small" icon={collapsed ? <RightOutlined /> : <DownOutlined />}
        aria-label={collapsed ? '展开分组' : '收起分组'} title={collapsed ? '展开分组' : '收起分组'}
        aria-expanded={!collapsed} onClick={onToggle} />}
      <span>{depth ? '子分组 · 第 ' + (depth + 1) + ' 层' : '满足方式'}</span>
      {collapsed ? <span className="text-text-3">{value.any ? '任一满足' : '全部满足'} · {conditionCount(value)} 条条件</span> :
        <Select size="small" className="w-fit" aria-label="分组满足方式" value={value.any ? 'any' : 'all'}
        options={[{ value: 'all', label: '全部满足' }, { value: 'any', label: '任一满足' }]}
        onChange={(v) => onChange({ ...value, any: v === 'any' })} />}
      {depth > 0 && <Popconfirm title="删除这个分组及其条件？" okText="删除" cancelText="取消"
        okButtonProps={{ danger: true }} onConfirm={onRemove}>
        <Button className="ml-auto" type="text" size="small" danger icon={<DeleteOutlined />} aria-label="删除分组" />
      </Popconfirm>}
    </div>
    {!collapsed && <>
    {value.rules.map((r, i) => <div key={i} className="mt-condition-rule">
      <FieldInput keys={keys} value={r.field} placeholder="选择字段" onChange={(field) => setRule(i, { field })} />
      <Select className="w-full" aria-label="条件运算符" value={r.op} options={ops} onChange={(op: ConditionOp) => setRule(i, { op })} />
      {!['empty', 'not_empty'].includes(r.op) && <Input className="mt-condition-value" aria-label="比较值" value={r.value} placeholder="比较值"
        onChange={(e) => setRule(i, { value: e.target.value })}
        suffix={<VarSuffix variables={variables} onInsert={(t) => setRule(i, { value: r.value + t })} />} />}
      <Button className="mt-condition-delete" type="text" size="small" danger icon={<DeleteOutlined />} aria-label="删除条件"
        onClick={() => onChange({ ...value, rules: value.rules.filter((_, j) => i !== j) })} />
    </div>)}
    {groups.map((g, i) => <div key={'g' + i} data-condition-group className="mt-condition-group">
      <ConditionsEditor depth={depth + 1} keys={keys} value={g} variables={variables} total={total}
        collapsed={collapsedGroups.has(i)} onToggle={() => toggleGroup(i)}
        onChange={(next) => setGroups(groups.map((x, j) => i === j ? next : x))}
        onRemove={() => removeGroup(i)} />
    </div>)}
    <div className="mt-condition-actions">
      <Button type="text" size="small" icon={<PlusOutlined />} disabled={value.rules.length >= 50 || total >= 200}
        onClick={() => onChange({ ...value, rules: [...value.rules, emptyRule()] })}>添加条件</Button>
      {depth < MAX_CONDITION_DEPTH - 1 && <Button type="text" size="small" icon={<PlusOutlined />}
        disabled={groups.length >= 10 || total >= 200}
        onClick={() => setGroups([...groups, emptyGroup()])}>添加分组</Button>}
    </div>
    </>}
  </div>;
}

function conditionCount(value: Conditions): number {
  return value.rules.length + (value.groups ?? []).reduce((sum, group) => sum + conditionCount(group), 0);
}

function copyConditions(value: Conditions): Conditions {
  return { ...value, rules: value.rules.map((rule) => ({ ...rule })),
    ...(value.groups ? { groups: value.groups.map(copyConditions) } : {}) };
}

function RuleClassificationEditor({ step, keys, variables, onChange }: {
  step: Extract<ProcessingStep, { type: 'rules' }>; keys: string[]; variables: string[];
  onChange: (step: ProcessingStep) => void;
}) {
  const [collapsed, setCollapsed] = useState<Set<number>>(() => new Set());
  const toggle = (i: number) => setCollapsed((old) => {
    const next = new Set(old);
    if (next.has(i)) next.delete(i); else next.add(i);
    return next;
  });
  const move = (i: number, offset: number) => {
    const to = i + offset;
    if (to < 0 || to >= step.rules.length) return;
    const rules = [...step.rules];
    [rules[i], rules[to]] = [rules[to]!, rules[i]!];
    setCollapsed((old) => new Set([...old].map((n) => n === i ? to : n === to ? i : n)));
    onChange({ ...step, rules });
  };
  const remove = (i: number) => {
    setCollapsed((old) => new Set([...old].filter((n) => n !== i).map((n) => n > i ? n - 1 : n)));
    onChange({ ...step, rules: step.rules.filter((_, j) => i !== j) });
  };
  const duplicate = (i: number) => {
    const rule = step.rules[i];
    if (!rule || step.rules.length >= 100) return;
    const rules = [...step.rules];
    rules.splice(i + 1, 0, { ...rule, conditions: copyConditions(rule.conditions) });
    setCollapsed((old) => new Set([...old].map((n) => n > i ? n + 1 : n)));
    onChange({ ...step, rules });
  };
  const allCollapsed = step.rules.length > 0 && collapsed.size === step.rules.length;
  return <RuleFormulaEditor step={step} keys={keys} variables={variables} onChange={onChange}>
    <>
    {step.rules.length > 1 && <div className="mt-rule-list-heading">
      <span className="text-xs text-text-3">按顺序匹配</span>
      {step.rules.length > 1 && <Button type="text" size="small" onClick={() =>
        setCollapsed(allCollapsed ? new Set() : new Set(step.rules.map((_, i) => i)))}>
        {allCollapsed ? '展开全部' : '收起全部'}
      </Button>}
    </div>}
    {step.rules.map((r, i) => <section key={i} className="mt-rule-card" data-classification-rule>
      <header className="mt-rule-card-header">
        <button type="button" className="mt-rule-toggle" aria-expanded={!collapsed.has(i)}
          aria-label={(collapsed.has(i) ? '展开' : '收起') + '规则 ' + (i + 1)} onClick={() => toggle(i)}>
          {collapsed.has(i) ? <RightOutlined /> : <DownOutlined />}
          <span className="mt-rule-branch">{i === 0 ? 'IF' : 'ELSE IF'}</span>
          <span>规则 {i + 1}</span>
          <span className="mt-rule-summary">{r.value || '未填写分类'}{collapsed.has(i) && ' · ' + conditionCount(r.conditions) + ' 条条件'}</span>
        </button>
        <div className="mt-rule-actions">
          <Button type="text" size="small" icon={<CopyOutlined />} title="复制规则" aria-label={'复制规则 ' + (i + 1)}
            disabled={step.rules.length >= 100} onClick={() => duplicate(i)} />
          <Button type="text" size="small" icon={<ArrowUpOutlined />} title="上移规则" aria-label={'上移规则 ' + (i + 1)} disabled={i === 0} onClick={() => move(i, -1)} />
          <Button type="text" size="small" icon={<ArrowDownOutlined />} title="下移规则" aria-label={'下移规则 ' + (i + 1)} disabled={i === step.rules.length - 1} onClick={() => move(i, 1)} />
          <Popconfirm title={'删除规则 ' + (i + 1) + '？'} okText="删除" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={() => remove(i)}>
            <Button type="text" size="small" danger icon={<DeleteOutlined />} title="删除规则" aria-label={'删除规则 ' + (i + 1)} />
          </Popconfirm>
        </div>
      </header>
      {!collapsed.has(i) && <div className="mt-rule-card-body">
        <ConditionsEditor keys={keys} variables={variables} value={r.conditions}
          onChange={(conditions) => onChange({ ...step, rules: step.rules.map((x, j) => j === i ? { ...x, conditions } : x) })} />
        <label className="mt-rule-result">命中时输出的分类
          <Input value={r.value} placeholder="填写分类" onChange={(e) => onChange({ ...step, rules: step.rules.map((x, j) => j === i ? { ...x, value: e.target.value } : x) })}
            suffix={<VarSuffix variables={variables} onInsert={(t) => onChange({ ...step, rules: step.rules.map((x, j) => j === i ? { ...x, value: x.value + t } : x) })} />} />
        </label>
      </div>}
    </section>)}
    <Button type="dashed" block icon={<PlusOutlined />} disabled={step.rules.length >= 100} onClick={() => onChange({ ...step,
      rules: [...step.rules, { conditions: { any: false, rules: [emptyRule()] }, value: '' }] })}>添加分类规则</Button>
    <section className="mt-rule-else">
      <span className="mt-rule-branch">ELSE</span>
      <label className="mt-rule-result">未命中时的分类（可选）
        <Input value={step.fallback ?? ''} placeholder="填写兜底分类" onChange={(e) => onChange({ ...step, fallback: e.target.value || null })}
          suffix={<VarSuffix variables={variables} onInsert={(t) => onChange({ ...step, fallback: (step.fallback ?? '') + t })} />} />
      </label>
    </section>
    </>
  </RuleFormulaEditor>;
}

function ModelSample({ step }: { step: Extract<ProcessingStep, { type: 'llm' }> }) {
  const [open, setOpen] = useState(false);
  const [values, setValues] = useState<Record<string, string>>({});
  const [result, setResult] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const test = async () => {
    if (!step.connectionId) return;
    setBusy(true); setError(''); setResult('');
    try {
      const input = Object.fromEntries(step.input.map((k) => [k, values[k] ?? '']));
      const response = await plansApi.testModel(step.connectionId, input, step.instructions, step.categories);
      setResult(response.category);
    } catch (e) { setError(errorMessage(e)); } finally { setBusy(false); }
  };
  return <>
    <Button className="self-start" disabled={!step.connectionId || !step.input.length || !step.categories.length}
      onClick={() => { setOpen(true); setResult(''); setError(''); }}>测试分类样本</Button>
    {open && <Modal title="测试分类样本" open onCancel={() => setOpen(false)} onOk={() => void test()}
      okText="发送样本并测试" confirmLoading={busy} okButtonProps={{ disabled: !step.input.some((k) => values[k]?.trim()) }}>
      <div className="flex flex-col gap-3 pt-2">
        <Alert type="info" showIcon title="样本将发送到所选模型服务，可能产生费用。" />
        {[...new Set(step.input)].map((key) => <label key={key} className="flex flex-col gap-1 text-sm text-text-2">{key}
          <Input.TextArea rows={2} value={values[key] ?? ''} onChange={(e) => setValues({ ...values, [key]: e.target.value })} />
        </label>)}
        {result && <Alert type="success" showIcon title={`分类结果 · ${result}`} />}
        {error && <Alert type="error" showIcon title={error} />}
      </div>
    </Modal>}
  </>;
}

export function StepConfiguration({ step, index, total, keys, models, tables = [], onChange, onMove, onRemove, onModels, embedded = false, variables = [] }: {
  step: ProcessingStep; index: number; total: number; keys: string[]; models: ModelConnection[];
  tables?: Table[];
  onChange: (s: ProcessingStep) => void; onMove: (offset: number) => void; onRemove: () => void;
  embedded?: boolean; onModels?: () => void;
  /** 触发器声明的变量名：条件值 / 分类值 / 固定值里可以用 {{vars.*}} 引用（自动化里才有） */
  variables?: string[];
}) {
  const inputs = (value: string[], change: (v: string[]) => void, single = false) => single
    ? <FieldInput value={value[0] ?? ''} keys={keys} placeholder="选择或输入字段" onChange={(v) => change(v ? [v] : [])} />
    : <Select className="w-full" mode="tags" value={value} showSearch allowClear
      placeholder="选择或输入字段" options={keys.map((k) => ({ value: k, label: k }))}
      onChange={(v: string[]) => change(v)} />;
  return <section className="rounded-xl border border-border bg-panel shadow-card">
    {!embedded && <header className="flex flex-wrap items-center gap-2 border-b border-border px-4 py-3">
      {total > 1 && <span className="size-7 rounded-lg bg-primary-weak text-primary flex items-center justify-center font-semibold">{index + 1}</span>}
      <span className="font-semibold text-text">{stepLabel(step.type)}</span>
      <div className="ml-auto flex gap-1">
        {total > 1 && <>
          <Button size="small" type="text" aria-label="上移步骤" icon={<ArrowUpOutlined />} disabled={index === 0} onClick={() => onMove(-1)} />
          <Button size="small" type="text" aria-label="下移步骤" icon={<ArrowDownOutlined />} disabled={index === total - 1} onClick={() => onMove(1)} />
        </>}
        <Popconfirm title="删除这个处理步骤？" okText="删除" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={onRemove}>
          <Button size="small" type="text" danger aria-label="删除步骤" icon={<DeleteOutlined />} />
        </Popconfirm>
      </div>
    </header>}
    <div className="p-4 flex flex-col gap-3">
      <label className="flex flex-col gap-1 text-sm text-text-2">输出字段名
        <Input value={step.output} placeholder="例如 分类" onChange={(e) => onChange({ ...step, output: e.target.value })} />
      </label>
      {step.type === 'transform' && <>
        <label className="flex flex-col gap-1 text-sm text-text-2">转换方式
          <Select value={step.action} options={transforms} onChange={(action: TransformAction) => onChange({ ...step, action, input: action === 'constant' ? [] : action === 'join' ? step.input : step.input.slice(0, 1) })} />
        </label>
        {step.action !== 'constant' && <div className="flex flex-col gap-1 text-sm text-text-2">输入字段{inputs(step.input, (input) => onChange({ ...step, input }), step.action !== 'join')}</div>}
        {step.action === 'constant' && <label className="flex flex-col gap-1 text-sm text-text-2">固定值
          <Input value={step.argument} onChange={(e) => onChange({ ...step, argument: e.target.value })}
            suffix={<VarSuffix variables={variables} onInsert={(t) => onChange({ ...step, argument: step.argument + t })} />} />
        </label>}
        {['replace', 'extract', 'join'].includes(step.action) && <label className="flex flex-col gap-1 text-sm text-text-2">
          {step.action === 'replace' ? '要替换的文本' : step.action === 'extract' ? '正则表达式' : '拼接分隔符'}
          <Input value={step.argument} onChange={(e) => onChange({ ...step, argument: e.target.value })} />
        </label>}
        {step.action === 'replace' && <label className="flex flex-col gap-1 text-sm text-text-2">替换为<Input value={step.replacement} onChange={(e) => onChange({ ...step, replacement: e.target.value })}
          suffix={<VarSuffix variables={variables} onInsert={(t) => onChange({ ...step, replacement: step.replacement + t })} />} /></label>}
      </>}
      {step.type === 'rules' && <RuleClassificationEditor step={step} keys={keys} variables={variables} onChange={onChange} />}
      {step.type === 'llm' && <>
        <div className="flex flex-col gap-1 text-sm text-text-2"><div className="flex items-center justify-between">模型连接
          {onModels && <Button type="link" size="small" onClick={onModels}>管理连接</Button>}</div>
          <Select value={step.connectionId || undefined} placeholder="选择已配置的连接" options={models.map((m) => ({ value: m.id, label: m.name }))}
            onChange={(connectionId) => onChange({ ...step, connectionId })} />
        </div>
        <div className="flex flex-col gap-1 text-sm text-text-2">发送给模型的字段{inputs(step.input, (input) => onChange({ ...step, input }))}</div>
        <label className="flex flex-col gap-1 text-sm text-text-2">分类说明
          <Input.TextArea value={step.instructions} rows={3} placeholder="描述如何判断类别" onChange={(e) => onChange({ ...step, instructions: e.target.value })} />
        </label>
        <CategorySourceEditor step={step} tables={tables} onChange={onChange} />
        <div className="text-xs text-text-3">选定字段会发送至所选模型服务。模型调用失败的行将进入核对。</div>
        {!step.source && <ModelSample step={step} />}
      </>}
      <Space><Switch size="small" checked={!!step.when} onChange={(v) => onChange({ ...step, when: v ? { ...emptyConditions(), rules: [{ field: '', op: 'not_empty', value: '' }] } : null })} />
        <span className="text-sm text-text-2">仅在条件满足时执行</span></Space>
      {step.when && <ConditionsEditor value={step.when} keys={keys} variables={variables} onChange={(when) => onChange({ ...step, when })} />}
    </div>
  </section>;
}
