import { Button, Input, Select, Tag } from 'antd';
import { ArrowDownOutlined, ArrowUpOutlined } from '@ant-design/icons';
import type { Table } from '@/api';
import type { CategorySource, ProcessingStep, UnmatchedCategory } from '@/api/importPlans';

type LlmStep = Extract<ProcessingStep, { type: 'llm' }>;
const TYPES = [
  { value: 'manual', label: '手动填写类别' },
  { value: 'field_values', label: '表中已有字段值' },
  { value: 'select_options', label: '单选或多选的已有选项' },
  { value: 'linked_records', label: '关联记录与多级分类' },
];
const supported = (type: string) => ['singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'link'].includes(type);

export function CategorySourceEditor({ step, tables, onChange }: { step: LlmStep; tables: Table[]; onChange: (s: LlmStep) => void }) {
  const source = step.source;
  const type = source?.type ?? 'manual';
  const table = tables.find((t) => t.id === source?.tableId);
  const fields = (table?.fields ?? []).filter((f) => !f.invalidated && supported(f.type) && (type !== 'select_options' || ['singleSelect', 'multiSelect'].includes(f.type)));
  const levels = source?.type === 'linked_records' ? source.fieldIds : [];
  const setSource = (next: CategorySource | null) => onChange({ ...step, source: next, onUnmatched: next ? 'review' : undefined, defaultPath: undefined });
  const setLevels = (ids: string[]) => {
    if (source?.type !== 'linked_records') return;
    const oldNames = new Map(source.fieldIds.slice(0, -1).map((id, i) => [id, source.parentOutputs[i] ?? '']));
    onChange({ ...step, source: { ...source, fieldIds: ids, parentOutputs: ids.slice(0, -1).map((id) => oldNames.get(id) || fields.find((f) => f.id === id)?.name || '') }, defaultPath: undefined });
  };
  const move = (i: number, offset: number) => {
    const ids = [...levels];
    [ids[i], ids[i + offset]] = [ids[i + offset]!, ids[i]!];
    setLevels(ids);
  };
  return <div className="flex flex-col gap-3">
    <label data-category-source className="flex flex-col gap-1 text-sm text-text-2">分类候选来源
      <Select value={type} options={TYPES} onChange={(v) => {
        const tableId = source?.tableId ?? '';
        setSource(v === 'manual' ? null : v === 'linked_records'
          ? { type: v, tableId, fieldIds: [], parentOutputs: [] }
          : { type: v as 'field_values' | 'select_options', tableId, fieldId: '' });
      }} />
    </label>
    {!source ? <label className="flex flex-col gap-1 text-sm text-text-2">允许的类别
      <Select mode="tags" value={step.categories} tokenSeparators={[',', '，']} placeholder="输入类别后回车"
        onChange={(categories: string[]) => onChange({ ...step, categories })} />
    </label> : <>
      <label data-category-table className="flex flex-col gap-1 text-sm text-text-2">分类来源表
        <Select showSearch optionFilterProp="label" value={source.tableId || undefined} placeholder="选择表"
          options={tables.map((t) => ({ value: t.id, label: t.name }))}
          onChange={(tableId) => setSource(source.type === 'linked_records'
            ? { ...source, tableId, fieldIds: [], parentOutputs: [] } : { ...source, tableId, fieldId: '' })} />
      </label>
      {source.type === 'linked_records' ? <>
        <label data-category-levels className="flex flex-col gap-1 text-sm text-text-2">分类层级，从上级到下级
          <Select mode="multiple" maxCount={5} showSearch optionFilterProp="label" value={levels}
            placeholder="选择每层对应的字段" options={fields.map((f) => ({ value: f.id, label: f.name }))}
            onChange={setLevels} />
        </label>
        {levels.map((id, i) => <div key={id} className="mt-category-level" data-category-level={i + 1}>
          <div className="mt-category-level-header">
            <span>{i + 1} · {fields.find((f) => f.id === id)?.name ?? '字段'}</span>
            <Tag color={i < levels.length - 1 ? 'default' : 'processing'}>{i < levels.length - 1 ? '自动回填' : '模型判断'}</Tag>
            <div className="ml-auto flex">
              <Button size="small" type="text" aria-label="层级上移" icon={<ArrowUpOutlined />} disabled={i === 0} onClick={() => move(i, -1)} />
              <Button size="small" type="text" aria-label="层级下移" icon={<ArrowDownOutlined />} disabled={i === levels.length - 1} onClick={() => move(i, 1)} />
            </div>
          </div>
          {i < levels.length - 1 ? <label className="mt-rule-result">输出字段名
            <Input value={source.parentOutputs[i] ?? ''} placeholder="输出字段名" aria-label={`第 ${i + 1} 级输出字段名`}
              onChange={(e) => onChange({ ...step, source: { ...source, parentOutputs: source.parentOutputs.map((s, j) => j === i ? e.target.value : s) } })} />
          </label> : <span className="text-xs text-text-3">模型判断末级，写入上方的输出字段。</span>}
        </div>)}
        <div className="text-xs text-text-3">模型只看最后一级的名称，选中后按分类表的层级自动回填各上级；最后一级同名的候选以「上级/末级」区分。每行取一条完整路径，上级字段可以是关联字段，下级字段可选主字段。上级输出名默认取字段名，可映射到导入节点的对应关联字段。</div>
      </> : <label className="flex flex-col gap-1 text-sm text-text-2">分类字段
        <Select showSearch optionFilterProp="label" value={source.fieldId || undefined} placeholder="选择字段"
          options={fields.map((f) => ({ value: f.id, label: f.name }))}
          onChange={(fieldId) => setSource({ ...source, fieldId })} />
      </label>}
      <label className="flex flex-col gap-1 text-sm text-text-2">无法匹配时
        <Select value={step.onUnmatched ?? 'review'} options={[
          { value: 'review', label: '进入人工核对' }, { value: 'empty', label: '留空' }, { value: 'default', label: '使用已有默认分类' },
        ]} onChange={(onUnmatched: UnmatchedCategory) => onChange({ ...step, onUnmatched, defaultPath: undefined })} />
      </label>
      {step.onUnmatched === 'default' && Array.from({ length: source.type === 'linked_records' ? Math.max(1, levels.length) : 1 }, (_, i) =>
        <label key={i} className="flex flex-col gap-1 text-sm text-text-2">默认分类第 {i + 1} 层
          <Input value={step.defaultPath?.[i] ?? ''} placeholder="填写已有类别名称"
            onChange={(e) => { const defaultPath = Array.from({ length: source.type === 'linked_records' ? Math.max(1, levels.length) : 1 }, (_, j) => j === i ? e.target.value : step.defaultPath?.[j] ?? ''); onChange({ ...step, defaultPath }); }} />
        </label>)}
      <div className="text-xs text-text-3">运行时读取最新候选，最多 200 项。模型只能从候选里选，不会创造新类别。</div>
    </>}
  </div>;
}
