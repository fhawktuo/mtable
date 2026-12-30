import { useState } from 'react';
import { ArrowDownOutlined, ArrowUpOutlined, BarChartOutlined, DeleteOutlined, FontSizeOutlined, PlusOutlined } from '@ant-design/icons';
import { Button, Input, Modal, Select } from 'antd';
import type { CalendarViewConfig, DailySummary, Field, UpdateViewInput, View } from '@/api';
import { summaryFnsForField } from '@/shared/groupStats';
import { cn } from '@/shared/cn';

type Patch = (input: UpdateViewInput) => Promise<View | null>;
const MAX_TITLE_FIELDS = 10;
const MAX_SUMMARIES = 5;

function SettingsButton({ icon, label, active, onClick }: {
  icon: React.ReactNode; label: string; active?: boolean; onClick: () => void;
}) {
  return <button type="button" data-event-settings={label === '标题' ? 'title' : 'daily'} className={cn(
    'h-8 px-2.5 rounded-md flex items-center gap-1.5 text-sm cursor-pointer text-text-2 hover:bg-panel-3 hover:text-text',
    active && 'bg-primary-weak text-primary',
  )} onClick={onClick}>{icon}<span>{label}</span></button>;
}

export function EventTitleSettings({ fields, config, patch }: { fields: Field[]; config: CalendarViewConfig; patch: Patch }) {
  const [open, setOpen] = useState(false);
  const [ids, setIds] = useState<string[]>([]);
  const [separator, setSeparator] = useState(' · ');
  const [saving, setSaving] = useState(false);
  const primary = fields.find((f) => f.isPrimary);
  const configured = config.titleFieldIds?.length ? config.titleFieldIds : [config.displayFieldId ?? primary?.id].filter((id): id is string => !!id);
  const begin = () => {
    setIds(configured);
    setSeparator(config.titleSeparator ?? ' · ');
    setOpen(true);
  };
  const move = (index: number, delta: number) => setIds((prev) => {
    const next = [...prev];
    const target = index + delta;
    if (target < 0 || target >= next.length) return prev;
    [next[index], next[target]] = [next[target]!, next[index]!];
    return next;
  });
  const save = async () => {
    setSaving(true);
    const result = await patch({ config: { titleFieldIds: ids, titleSeparator: separator, displayFieldId: null } });
    setSaving(false);
    if (result) setOpen(false);
  };
  return <>
    <SettingsButton icon={<FontSizeOutlined />} label="标题" active={!!config.titleFieldIds?.length} onClick={begin} />
    <Modal title="设置事件标题" open={open} onCancel={() => setOpen(false)} onOk={() => void save()}
      confirmLoading={saving} okText="保存" cancelText="取消" okButtonProps={{ disabled: !ids.length }}>
      <div data-event-title-editor className="flex flex-col gap-3">
        <label className="text-sm text-text-2">标题字段</label>
        <Select mode="multiple" value={ids} maxCount={MAX_TITLE_FIELDS} onChange={setIds} showSearch
          optionFilterProp="label" placeholder="选择标题字段"
          options={fields.map((f) => ({ value: f.id, label: f.name }))} />
        <div className="flex flex-col gap-1">
          {ids.map((id, i) => <div key={id} className="flex items-center gap-1 rounded bg-panel-2 px-2 py-1">
            <span className="flex-1 text-sm">{fields.find((f) => f.id === id)?.name ?? id}</span>
            <Button size="small" type="text" icon={<ArrowUpOutlined />} disabled={i === 0} aria-label="向上移动" onClick={() => move(i, -1)} />
            <Button size="small" type="text" icon={<ArrowDownOutlined />} disabled={i === ids.length - 1} aria-label="向下移动" onClick={() => move(i, 1)} />
            <Button size="small" type="text" icon={<DeleteOutlined />} aria-label="移除字段" onClick={() => setIds(ids.filter((v) => v !== id))} />
          </div>)}
        </div>
        <label className="text-sm text-text-2">字段分隔符</label>
        <Input value={separator} maxLength={20} onChange={(e) => setSeparator(e.target.value)} />
        <div className="text-xs text-text-3">预览 {ids.map((id) => fields.find((f) => f.id === id)?.name ?? '').join(separator)}</div>
      </div>
    </Modal>
  </>;
}

function summaryKey(summary: DailySummary): string {
  return summary.fn === 'count' ? 'count' : `${summary.fn}:${summary.fieldId}`;
}
function summaryOf(key: string): DailySummary {
  if (key === 'count') return { fn: 'count', fieldId: null };
  const [fn, fieldId] = key.split(':');
  return { fn: fn === 'avg' ? 'avg' : 'sum', fieldId: fieldId ?? null };
}
export function DailySummarySettings({ fields, config, patch }: { fields: Field[]; config: CalendarViewConfig; patch: Patch }) {
  const [open, setOpen] = useState(false);
  const [keys, setKeys] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const options = [
    { value: 'count', label: '记录数' },
    ...fields.filter((f) => summaryFnsForField(f).includes('sum')).flatMap((f) => [
      { value: `sum:${f.id}`, label: `${f.name} · 合计` },
      { value: `avg:${f.id}`, label: `${f.name} · 平均值` },
    ]),
  ];
  const save = async () => {
    setSaving(true);
    const result = await patch({ config: { dailySummaries: keys.map(summaryOf) } });
    setSaving(false);
    if (result) setOpen(false);
  };
  const available = options.find((o) => !keys.includes(o.value));
  return <>
    <SettingsButton icon={<BarChartOutlined />} label="每日统计" active={!!config.dailySummaries?.length}
      onClick={() => { setKeys((config.dailySummaries ?? []).map(summaryKey)); setOpen(true); }} />
    <Modal title="设置每日统计" open={open} onCancel={() => setOpen(false)} onOk={() => void save()}
      confirmLoading={saving} okText="保存" cancelText="取消">
      <div data-daily-summary-editor className="flex flex-col gap-2">
        <p className="text-sm text-text-3">跨日记录会计入覆盖的每一天。统计使用当前视图筛选条件。</p>
        {keys.map((key, index) => <div key={index} className="flex items-center gap-2">
          <Select className="flex-1" value={key} showSearch optionFilterProp="label"
            options={options.map((o) => ({ ...o, disabled: o.value !== key && keys.includes(o.value) }))}
            onChange={(next) => setKeys(keys.map((v, i) => i === index ? next : v))} />
          <Button type="text" icon={<DeleteOutlined />} aria-label="移除统计" onClick={() => setKeys(keys.filter((_, i) => i !== index))} />
        </div>)}
        <Button icon={<PlusOutlined />} disabled={keys.length >= MAX_SUMMARIES || !available}
          onClick={() => available && setKeys([...keys, available.value])}>添加统计</Button>
      </div>
    </Modal>
  </>;
}

export function dailySummaryLabels(summaries: DailySummary[], fields: Field[], values: (number | null)[] | undefined) {
  if (!values) return [];
  return summaries.map((s, i) => {
    const name = s.fn === 'count' ? '记录数' : `${fields.find((f) => f.id === s.fieldId)?.name ?? '字段'}${s.fn === 'sum' ? '合计' : '平均值'}`;
    const value = values[i];
    return `${name} ${value == null ? '—' : new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 2 }).format(value)}`;
  });
}
