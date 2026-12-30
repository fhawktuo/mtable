import { useState } from 'react';
import { Button, Dropdown, Segmented, Select } from 'antd';
import { PlusOutlined } from '@ant-design/icons';
import type { Step, Table } from '@/api';
import type { ModelConnection, ProcessingStep } from '@/api/importPlans';
import { PlanConfiguration, type ConfigTab } from '@/features/importPlan/PlanConfiguration';
import { StepConfiguration } from '@/features/importPlan/StepConfiguration';
import { newStep, stepLabel } from '@/features/importPlan/planModel';
import { Label } from './TriggerEditor';
import { rowKeys } from './dataFlowModel';
import { ConfigSection } from './ConfigSection';

type DataStep = Extract<Step, { type: 'process_data' | 'import_records' }>;

export function dataSources(prior: Step[]) {
  return [
    { value: '{{trigger.rows}}', label: '触发数据 · 行' },
    ...prior.filter((s) => s.type === 'process_data' || s.type === 'filter_data' || s.type === 'join_data' || s.type === 'deduplicate' || s.type === 'drop_columns' || s.type === 'import_records' || s.type === 'find_records')
      .map((s) => ({ value: `{{steps.${s.key}.rows}}`, label: `${s.name || s.key} · 行数据` })),
  ];
}

export function DataNodeEditor({ step, prior, tables, fields, models, onModels, onChange, connectedSource, variables }: {
  step: DataStep; prior: Step[]; tables: Table[]; fields: string[];
  models: ModelConnection[]; onModels: () => void; onChange: (s: Step) => void;
  connectedSource?: string | null;
  /** 触发器声明的变量名，条件值 / 分类值 / 固定值里可以引用 */
  variables?: string[];
}) {
  const [tab, setTab] = useState<Extract<ConfigTab, 'mapping' | 'matching'>>('mapping');
  const keys = rowKeys(fields, prior, tables);
  const input = <ConfigSection title="数据来源" description="输入来自画布上连接的上游节点。"><div data-flow-input={step.key}>
    {connectedSource === undefined && <Label>选择来源</Label>}
    {connectedSource !== undefined
      ? <div className="rounded-md border border-border bg-panel-2 px-3 py-2 text-sm text-text-2">{connectedSource ?? '请在画布上连接输入端口'}</div>
      : <Select className="w-full" value={step.config.input} options={dataSources(prior)}
        onChange={(value) => onChange({ ...step, config: { ...step.config, input: value } } as DataStep)} />}
  </div></ConfigSection>;
  if (step.type === 'process_data') {
    const ops = step.config.operations;
    const kind = ops[0]?.type;
    const setOps = (operations: ProcessingStep[]) => onChange({ ...step, config: { ...step.config, operations } });
    // 后面的操作可以直接用前面操作的输出列
    const keysBefore = (j: number) => [...keys, ...ops.slice(0, j).flatMap((o) =>
      [o.output, ...(o.type === 'llm' && o.source?.type === 'linked_records' ? o.source.parentOutputs : [])])];
    const move = (j: number, offset: number) => {
      const to = j + offset;
      if (to < 0 || to >= ops.length) return;
      const next = [...ops];
      [next[j], next[to]] = [next[to]!, next[j]!];
      setOps(next);
    };
    return <div className="flow-config-sections">
      {input}
      {ops.length > 1 && <div className="text-xs text-text-3">共 {ops.length} 个操作，按顺序执行。</div>}
      {ops.map((op, j) => <StepConfiguration key={op.id} step={op} index={j} total={ops.length} keys={keysBefore(j)} models={models} tables={tables} variables={variables} onModels={onModels}
        onChange={(next) => setOps(ops.map((o, k) => k === j ? next : o))} onMove={(n) => move(j, n)}
        onRemove={() => setOps(ops.filter((_, k) => k !== j))} />)}
      {kind
        ? <Button type="dashed" block icon={<PlusOutlined />} data-add-operation onClick={() => setOps([...ops, newStep(kind, models[0]?.id ?? null)])}>添加{stepLabel(kind)}操作</Button>
        : <Dropdown trigger={['click']} menu={{ items: [
          { key: 'transform', label: '数据转换' }, { key: 'rules', label: '规则分类' }, { key: 'llm', label: 'LLM 分类' },
        ], onClick: ({ key }) => setOps([{ ...newStep(key as ProcessingStep['type'], models[0]?.id ?? null), id: step.key }]) }}>
          <Button type="dashed" block icon={<PlusOutlined />}>选择操作类型</Button>
        </Dropdown>}
    </div>;
  }
  const plan = step.config.plan;
  return <div className="flow-config-sections">
    {input}
    <div className="flow-config-subnav">
    <Segmented value={tab} options={[{ value: 'mapping', label: '目标与字段' }, { value: 'matching', label: '匹配与写入' }]}
      onChange={(v) => setTab(v as typeof tab)} />
    </div>
    <PlanConfiguration config={plan} tables={tables} models={models} tab={tab}
      onChange={(next) => onChange({ ...step, config: { ...step.config, plan: next } })} onModels={onModels} />
  </div>;
}
