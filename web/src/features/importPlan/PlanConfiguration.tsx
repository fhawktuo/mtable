import { useState } from 'react';
import { Alert, Button, Checkbox, Dropdown, Input, Radio, Select, Space, Tag } from 'antd';
import { DeleteOutlined, PlusOutlined, RobotOutlined, SettingOutlined } from '@ant-design/icons';
import type { Table } from '@/api';
import type { ModelConnection, PlanConfig, ProcessingStep } from '@/api/importPlans';
import { isMappableType } from '@/shared/fieldMeta';
import { defaultPlan, newStep, sourceKeys } from './planModel';
import { StepConfiguration } from './StepConfiguration';

export type ConfigTab = 'mapping' | 'processing' | 'matching';
const sectionTitle = 'text-base font-semibold text-text';
const hint = 'text-sm text-text-3';

export function PlanConfiguration({ config, tables, models, tab, onChange, onModels }: {
  config: PlanConfig; tables: Table[]; models: ModelConnection[]; tab: ConfigTab;
  onChange: (v: PlanConfig) => void; onModels: () => void;
}) {
  const table = tables.find((t) => t.id === config.tableId);
  const fields = (table?.fields ?? []).filter((f) => isMappableType(f.type) && !f.invalidated);
  const matchFields = fields.filter((f) => !['link', 'multiSelect'].includes(f.type) && config.mappings.some((m) => m.fieldId === f.id));
  const [confirmTable, setConfirmTable] = useState<string>();
  const change = (patch: Partial<PlanConfig>) => onChange({ ...config, ...patch });
  const setStep = (index: number, step: ProcessingStep) => change({ steps: config.steps.map((s, i) => i === index ? step : s) });
  const move = (i: number, offset: number) => {
    const steps = [...config.steps];
    [steps[i], steps[i + offset]] = [steps[i + offset]!, steps[i]!];
    change({ steps });
  };
  const addStep = (type: ProcessingStep['type']) => change({ steps: [...config.steps, newStep(type, models[0]?.id)] });
  const fieldOptions = (list = fields) => list.map((f) => ({ value: f.id, label: f.name }));
  const applyTable = (id: string) => {
    const next = tables.find((t) => t.id === id);
    if (next) change({ ...defaultPlan(next), steps: config.steps });
    setConfirmTable(undefined);
  };
  if (tab === 'mapping') return <div className="flex flex-col gap-4">
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
      <div className={sectionTitle}>目标表</div>
      <div className={hint}>选择处理结果写入的表。字段映射按目标字段保存。</div>
      <Select className="w-full max-w-sm" value={config.tableId} showSearch optionFilterProp="label"
        options={tables.map((t) => ({ value: t.id, label: t.name }))}
        onChange={(id) => id === config.tableId ? undefined : setConfirmTable(id)} />
      {confirmTable && <Alert type="warning" showIcon title="切换目标表会重置字段映射和匹配设置"
        action={<Space><Button size="small" onClick={() => setConfirmTable(undefined)}>取消</Button><Button size="small" onClick={() => applyTable(confirmTable)}>切换</Button></Space>} />}
    </section>
    <section className="rounded-xl border border-border bg-panel overflow-hidden">
      <header className="px-4 py-3 border-b border-border">
        <div className={sectionTitle}>字段映射</div>
        <div className={hint}>左侧填写文件列名或步骤输出名，右侧选择目标字段。运行时可再次调整。</div>
      </header>
      <div className="mt-mapping-editor p-4 flex flex-col gap-2">
        <div className="mt-mapping-heading text-xs text-text-3">
          <span>来源列 / 输出</span><span /><span>目标字段</span><span />
        </div>
        {config.mappings.map((m, i) => <div key={m.fieldId} className="mt-mapping-row">
          <div className="mt-mapping-source"><span className="mt-mapping-label">来源列 / 输出</span>
            <Input aria-label={`来源列 ${i + 1}`} value={m.source} onChange={(e) => change({ mappings: config.mappings.map((x, j) => j === i ? { ...x, source: e.target.value } : x) })} />
          </div>
          <span className="mt-mapping-arrow text-center text-text-4">→</span>
          <div className="mt-mapping-target"><span className="mt-mapping-label">目标字段</span>
          <Select className="w-full" value={m.fieldId} showSearch optionFilterProp="label" aria-label={`目标字段 ${i + 1}`}
            options={fieldOptions(fields.filter((f) => f.id === m.fieldId || !config.mappings.some((x) => x.fieldId === f.id)))}
            onChange={(fieldId) => change({ mappings: config.mappings.map((x, j) => j === i ? { ...x, fieldId } : x),
              matchGroups: config.matchGroups.map((g) => g.filter((id) => id !== m.fieldId)).filter((g) => g.length),
              updateFields: config.updateFields.filter((id) => id !== m.fieldId) })} />
          </div>
          <Button className="mt-mapping-delete" type="text" danger icon={<DeleteOutlined />} aria-label="移除映射" onClick={() => change({
            mappings: config.mappings.filter((_, j) => i !== j),
            matchGroups: config.matchGroups.map((g) => g.filter((id) => id !== m.fieldId)).filter((g) => g.length),
            updateFields: config.updateFields.filter((id) => id !== m.fieldId),
          })} />
        </div>)}
        <Select className="w-full mt-2" value={null} showSearch optionFilterProp="label" placeholder="选择要映射的字段"
          options={fieldOptions(fields.filter((f) => !config.mappings.some((m) => m.fieldId === f.id)))}
          onChange={(fieldId: string) => {
            const f = fields.find((x) => x.id === fieldId);
            if (f) change({ mappings: [...config.mappings, { source: f.name, fieldId }] });
          }} />
      </div>
    </section>
  </div>;
  if (tab === 'processing') return <div className="flex flex-col gap-3">
    <div className="flex items-start justify-between gap-2 flex-wrap">
      <div><div className={sectionTitle}>处理步骤</div><div className={hint}>按顺序执行，可用条件控制规则和模型的调用。</div></div>
      <Button icon={<RobotOutlined />} onClick={onModels}>模型连接</Button>
    </div>
    {!config.steps.length && <div className="rounded-xl border border-dashed border-border bg-panel p-6 text-center">
      <SettingOutlined className="text-2xl text-primary" />
      <div className="font-medium text-text mt-2">还没有处理步骤</div>
      <div className="text-sm text-text-3 mt-1">添加转换、规则或 LLM 分类，也可以直接映射导入。</div>
    </div>}
    {config.steps.map((s, i) => <StepConfiguration key={s.id} step={s} index={i} total={config.steps.length} tables={tables}
      keys={sourceKeys({ ...config, steps: config.steps.slice(0, i) })} models={models}
      onChange={(next) => setStep(i, next)} onMove={(n) => move(i,n)}
      onRemove={() => change({ steps: config.steps.filter((_, j) => i !== j) })} />)}
    <Dropdown trigger={['click']} menu={{ items: [
      { key: 'transform', label: '数据转换' }, { key: 'rules', label: '规则分类' }, { key: 'llm', label: 'LLM 分类' },
    ], onClick: ({ key }) => addStep(key as ProcessingStep['type']) }}>
      <Button type="dashed" block icon={<PlusOutlined />}>添加处理步骤</Button>
    </Dropdown>
  </div>;
  return <div className="flex flex-col gap-4">
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
      <div className={sectionTitle}>匹配已有记录</div>
      <div className={hint}>同一组内字段全部相同即匹配，任意一组匹配即可。文本忽略首尾空格和大小写。</div>
      {!config.matchGroups.length && <Alert type="info" showIcon title="未设置匹配条件" description="每行将视为新记录。需要去重或更新时，请添加匹配组。" />}
      {config.matchGroups.map((g, i) => <div key={i} className="mt-match-group">
        <Tag>{i ? '或 · ' : ''}匹配组 {i + 1}</Tag>
        <Select mode="multiple" className="w-full min-w-0" showSearch optionFilterProp="label" value={g} placeholder="选择匹配字段" options={fieldOptions(matchFields)}
          onChange={(ids: string[]) => change({ matchGroups: config.matchGroups.map((x, j) => i === j ? ids : x) })} />
        <Button type="text" danger icon={<DeleteOutlined />} aria-label="删除匹配组" onClick={() => change({ matchGroups: config.matchGroups.filter((_, j) => i !== j) })} />
      </div>)}
      <Button type="dashed" className="self-start" icon={<PlusOutlined />} onClick={() => change({ matchGroups: [...config.matchGroups, []] })}>添加匹配组</Button>
    </section>
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
      <div className={sectionTitle}>写入策略</div>
      <label className="flex flex-col gap-1 text-sm text-text-2">匹配到一条记录时
        <Select value={config.onMatch} options={[{ value: 'skip', label: '跳过' }, { value: 'update', label: '更新指定字段' }, { value: 'review', label: '人工核对' }]}
          onChange={(onMatch: PlanConfig['onMatch']) => change({ onMatch })} />
      </label>
      {(config.onMatch === 'update' || config.onMatch === 'review') && <label className="flex flex-col gap-1 text-sm text-text-2">允许更新的字段
        <Select mode="multiple" value={config.updateFields} options={fieldOptions(fields.filter((f) => config.mappings.some((m) => m.fieldId === f.id)))}
          onChange={(updateFields: string[]) => change({ updateFields })} />
      </label>}
      <label className="flex flex-col gap-1 text-sm text-text-2">未匹配到记录时
        <Select value={config.onMissing} options={[{ value: 'create', label: '新增记录' }, { value: 'skip', label: '跳过' }, { value: 'review', label: '人工核对' }]}
          onChange={(onMissing: PlanConfig['onMissing']) => change({ onMissing })} />
      </label>
      <div className="text-xs text-text-3">多条匹配、缺少匹配值或分类失败时会进入待核对。</div>
      {fields.some((f) => f.type === 'link' && config.mappings.some((m) => m.fieldId === f.id)) &&
        <div className="border-t border-border pt-3 flex flex-col gap-1">
          <Checkbox checked={!!config.createLinkedRecords} onChange={(e) => change({ createLinkedRecords: e.target.checked })}>允许新增不存在的关联记录</Checkbox>
          <div className="text-xs text-text-3">运行时可单独调整。预览会列出拟新增的关联记录，确认写入时检查权限。</div>
        </div>}
    </section>
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
      <div className={sectionTitle}>执行方式</div>
      <Radio.Group value={config.executionMode} onChange={(e) => change({ executionMode: e.target.value })}>
        <Space direction="vertical">
          <Radio value="confirm">预览后确认写入</Radio>
          <Radio value="automatic">处理完成后自动写入</Radio>
        </Space>
      </Radio.Group>
      {config.executionMode === 'automatic' && <Alert type="warning" showIcon title="自动写入会直接修改目标表" description="出现待核对行时仍会暂停，等待人工确认。" />}
    </section>
  </div>;
}
