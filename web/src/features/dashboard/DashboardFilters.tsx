import { useRef, useState, type TouchEvent } from 'react';
import dayjs from 'dayjs';
import { App, Button, Checkbox, DatePicker, Drawer, Input, InputNumber, Select, Space, Tooltip } from 'antd';
import { DeleteOutlined, EditOutlined, FilterOutlined, LeftOutlined, PlusOutlined, RightOutlined } from '@ant-design/icons';
import type { Table } from '@/api/types';
import type {
  DashboardFilter, DashboardFilterInput, DashboardFilterKind, DashboardFilterState, DashboardFilterValue,
  DatePreset, RelativeUnit, Widget,
} from '@/api/types-m2-dash';
import type { DateGranularity } from '@/api/types-m2-views';
import { createDashboardFilter, deleteDashboardFilter, updateDashboardFilter } from '@/api/dashboards';
import {
  defaultFilterOptions, filterOptionKey, filterSummary, filterValueAllowed, GRAIN_LABELS, localToday, periodLabel, periodOf, periodRange,
  periodShifted, PRESET_LABELS, shiftPeriod, stripPeriodOffset, UNIT_LABELS,
} from '@/shared/dashboardFilters';
import { fieldValueType, isDateType, isSelectType } from '@/shared/fieldMeta';

const KIND_LABELS: Record<DashboardFilterKind, string> = { date: '日期范围', select: '选项', timeGrain: '时间粒度' };
const grainOptions = Object.entries(GRAIN_LABELS).map(([value, label]) => ({ value, label: '按' + label }));
const relativeDefault = { direction: 'last' as const, count: 30, unit: 'day' as const, anchor: 'today' as const, includeToday: true };

function initialDateMode(value: DashboardFilterValue | null): string {
  if (!value) return 'empty';
  if ('from' in value) return 'range';
  if ('preset' in value) return value.preset;
  if ('direction' in value) {
    if (value.direction === 'last' && value.anchor === 'today' && value.includeToday) {
      if (value.unit === 'day' && value.count === 7) return 'recent7';
      if (value.unit === 'day' && value.count === 30) return 'recent30';
      if (value.unit === 'month' && value.count === 1) return 'recentMonth';
    }
    return 'relative';
  }
  return 'empty';
}

function choicesFor(bindings: Record<string, string>, tables: Table[]) {
  const seen = new Set<string>();
  return tables.flatMap((t) => t.fields.filter((f) => f.id === bindings[t.id]).flatMap((f) => f.options?.choices ?? []))
    .filter((c) => { if (seen.has(c.name)) return false; seen.add(c.name); return true; });
}

/** 筛选值编辑器在顶栏和默认值配置中共用。 */
function ValueEditor({ kind, value, bindings, tables, onChange }: {
  kind: DashboardFilterKind; value: DashboardFilterValue | null; bindings: Record<string, string>;
  tables: Table[]; onChange: (value: DashboardFilterValue | null) => void;
}) {
  const [mode, setMode] = useState(() => initialDateMode(value));
  const [range, setRange] = useState<[string, string] | null>(value && 'from' in value ? [value.from, value.to] : null);
  const [relative, setRelative] = useState(value && 'direction' in value ? stripPeriodOffset(value) : relativeDefault);
  if (kind === 'select') {
    const choices = choicesFor(bindings, tables);
    const current = value && 'values' in value ? value.values : [];
    const all = tables.flatMap((t) => t.fields.filter((f) => f.id === bindings[t.id]).flatMap((f) => f.options?.choices ?? []));
    const selectedNames = current.map((id) => all.find((c) => c.id === id)?.name);
    const selected = choices.filter((c) => selectedNames.includes(c.name)).map((c) => c.id);
    return <Select mode="multiple" allowClear showSearch optionFilterProp="label" style={{ width: '100%' }}
      placeholder="选择选项" value={selected} options={choices.map((c) => ({ value: c.id, label: c.name }))}
      onChange={(values: string[]) => onChange(values.length ? { values } : null)} />;
  }
  if (kind === 'timeGrain') {
    return <Select allowClear style={{ width: '100%' }} placeholder="使用组件原有粒度"
      value={value && 'grain' in value ? value.grain : undefined} options={grainOptions}
      onChange={(grain: DateGranularity | undefined) => onChange(grain ? { grain } : null)} />;
  }
  const dateMode = (key: string) => {
    setMode(key);
    if (key === 'empty') onChange(null);
    else if (key === 'range') onChange(range ? { from: range[0], to: range[1] } : null);
    else if (key === 'relative') onChange(relative);
    else if (key === 'recent7' || key === 'recent30' || key === 'recentMonth') {
      const v = { ...relativeDefault, count: key === 'recent7' ? 7 : key === 'recent30' ? 30 : 1, unit: key === 'recentMonth' ? 'month' as const : 'day' as const };
      setRelative(v); onChange(v);
    } else onChange({ preset: key as DatePreset });
  };
  const updateRelative = (patch: Partial<typeof relativeDefault> | { direction?: 'last' | 'next' | 'this'; unit?: RelativeUnit; anchor?: 'today' | 'lastDateInData' | 'firstDateInData'; count?: number; includeToday?: boolean }) => {
    const next = stripPeriodOffset({ ...relative, ...patch });
    if (next.direction === 'this') next.count = 1;
    setRelative(next); onChange(next);
  };
  return <div className="flex flex-col gap-3 w-[270px] max-w-[75vw]">
    <Select style={{ width: '100%' }} value={mode} onChange={dateMode} options={[
      { value: 'empty', label: '全部时间' },
      { value: 'recent7', label: '最近 7 天' }, { value: 'recent30', label: '最近 30 天' }, { value: 'recentMonth', label: '最近 1 个月' },
      { value: 'this_month', label: '本月' }, { value: 'last_month', label: '上月' },
      ...Object.entries(PRESET_LABELS).filter(([value]) => value !== 'this_month' && value !== 'last_month').map(([value, label]) => ({ value, label })),
      { value: 'range', label: '自定义日期' }, { value: 'relative', label: '自定义相对时间' },
    ]} />
    {mode === 'range' && <DatePicker.RangePicker style={{ width: '100%' }}
      value={range ? [dayjs(range[0]), dayjs(range[1])] : null}
      onChange={(dates) => {
        const next: [string, string] | null = dates?.[0] && dates[1] ? [dates[0].format('YYYY-MM-DD'), dates[1].format('YYYY-MM-DD')] : null;
        setRange(next); if (next) onChange({ from: next[0], to: next[1] }); else onChange(null);
      }} />}
    {mode === 'relative' && <>
      <Space.Compact block>
        <Select value={relative.direction} style={{ width: '35%' }} options={[{ value: 'last', label: '最近' }, { value: 'next', label: '未来' }, { value: 'this', label: '本' }]}
          onChange={(direction: 'last' | 'next' | 'this') => updateRelative({ direction })} />
        <InputNumber min={1} max={1000} disabled={relative.direction === 'this'} value={relative.count}
          onChange={(count) => { if (count) updateRelative({ count }); }} style={{ width: '25%' }} />
        <Select value={relative.unit} style={{ width: '40%' }} options={Object.entries(UNIT_LABELS).map(([value, label]) => ({ value, label }))}
          onChange={(unit: RelativeUnit) => updateRelative({ unit })} />
      </Space.Compact>
      <Select value={relative.anchor} style={{ width: '100%' }} options={[
        { value: 'today', label: '以今天为起点' }, { value: 'lastDateInData', label: '以每张表最后一天为起点' },
        { value: 'firstDateInData', label: '以每张表第一天为起点' },
      ]} onChange={(anchor: 'today' | 'lastDateInData' | 'firstDateInData') => updateRelative({ anchor })} />
      {relative.direction === 'last' && <Checkbox checked={relative.includeToday} onChange={(e) => updateRelative({ includeToday: e.target.checked })}>包含锚点当天</Checkbox>}
    </>}
  </div>;
}

function optionsFor(filter: DashboardFilter, tables: Table[], current: DashboardFilterValue | null): DashboardFilterValue[] {
  if (filter.options) return filter.options;
  const options = defaultFilterOptions(filter.kind, filter.bindings, tables);
  if (filter.kind === 'date') {
    for (const value of [filter.value, current]) {
      if (value && !options.some((o) => filterOptionKey(o) === filterOptionKey(value))) options.push(value);
    }
  }
  return options;
}

function selectIds(value: DashboardFilterValue | null, options: DashboardFilterValue[], bindings: Record<string, string>, tables: Table[]): string[] {
  if (!value || !('values' in value)) return [];
  const choices = tables.flatMap((t) => t.fields.filter((f) => f.id === bindings[t.id]).flatMap((f) => f.options?.choices ?? []));
  return options.flatMap((o) => {
    if (!('values' in o)) return [];
    const id = o.values[0];
    const name = choices.find((c) => c.id === id)?.name;
    return id && value.values.some((v) => v === id || (name !== undefined && choices.find((c) => c.id === v)?.name === name)) ? [id] : [];
  });
}

function FilterValueSelect({ filter, value, tables, options, onChange, open, onOpenChange }: {
  filter: Pick<DashboardFilter, 'kind' | 'bindings' | 'required'>; value: DashboardFilterValue | null; tables: Table[]; options: DashboardFilterValue[];
  onChange: (value: DashboardFilterValue | null) => void; open?: boolean; onOpenChange?: (open: boolean) => void;
}) {
  const choices = options.map((o) => ({ value: filterOptionKey(o), label: filterSummary(o, filter, tables) }));
  if (filter.kind === 'select') {
    const ids = selectIds(value, options, filter.bindings, tables);
    return <Select mode="multiple" allowClear={!filter.required} showSearch optionFilterProp="label" style={{ minWidth: 150 }}
      placeholder="请选择" value={ids} open={open} onOpenChange={onOpenChange}
      options={options.flatMap((o) => 'values' in o && o.values[0] ? [{ value: o.values[0], label: filterSummary(o, filter, tables) }] : [])}
      onChange={(values: string[]) => onChange(values.length ? { values } : null)} />;
  }
  // 翻页后的值不在选项里：补一项显示解析出的具体周期（2026年10月），重新选中它等于保持不动
  const period = value && filter.kind === 'date' && periodShifted(value) ? periodOf(value) : null;
  const navigated = period && value ? { value: filterOptionKey(value) + '#' + period.offset, label: periodLabel(period, localToday()) } : null;
  return <Select allowClear={!filter.required} showSearch optionFilterProp="label" style={{ minWidth: 130 }}
    placeholder={filter.required ? '请选择' : filter.kind === 'date' ? '全部时间' : '使用组件原有粒度'}
    value={navigated ? navigated.value : value ? filterOptionKey(value) : undefined} options={navigated ? [navigated, ...choices] : choices}
    open={open} onOpenChange={onOpenChange}
    onChange={(key: string | undefined) => onChange(key !== undefined && key === navigated?.value ? value : options.find((o) => filterOptionKey(o) === key) ?? null)} />;
}

/** 日期筛选的 ‹ ›：按自然周期翻页，只改查看者的临时值；不可翻页的值置灰并提示。 */
function PeriodArrow({ delta, value, open, onStep }: { delta: -1 | 1; value: DashboardFilterValue | null; open: boolean; onStep: (delta: number) => void }) {
  const period = value ? periodOf(value) : null;
  return <Tooltip title={period ? periodRange(period, localToday()).join(' ~ ') : '切换到本周 / 本月 / 本年后可按周期翻页'}>
    <Button size="small" type="text" className="px-1 text-text-2" disabled={!period} aria-label={delta < 0 ? '上一周期' : '下一周期'}
      data-period-step={delta} icon={delta < 0 ? <LeftOutlined /> : <RightOutlined />}
      onClick={() => { if (period && !open) onStep(delta); }} />
  </Tooltip>;
}

export function DashboardFilterBar({ filters, candidates, state, tables, widgets, editing, onChange, onEdit, onAdd, openId, setOpenId }: {
  candidates?: Record<string, string[]>; filters: DashboardFilter[]; state: DashboardFilterState; tables: Table[]; widgets: Widget[]; editing: boolean;
  onChange: (id: string, value: DashboardFilterValue | null) => void;
  onEdit: (f: DashboardFilter) => void; onAdd: () => void;
  openId: string | null; setOpenId: (id: string | null) => void;
}) {
  const swipeX = useRef<number | null>(null);
  if (!filters.length && !editing) return null;
  return <div className="shrink-0 flex items-center gap-2 flex-wrap px-4 py-2 border-b border-border bg-panel">
    <span className="mt-section-label inline-flex items-center gap-1.5 pr-1"><FilterOutlined /> 筛选</span>
    {filters.map((f) => {
      const requested = Object.hasOwn(state, f.id) ? state[f.id] ?? null : f.value;
      const value = filterValueAllowed(f.kind, f.options, requested) ? requested : f.value;
      const used = widgets.some((w) => {
        if (w.type === 'text' || (f.appliesTo.mode === 'some' && !f.appliesTo.widgetIds.includes(w.id))) return false;
        if (f.kind === 'timeGrain') {
          const s = w.source as { tableId?: string; colFieldId?: string; groupBy?: { fieldId: string } };
          const fieldId = w.type === 'pivot' ? s.colFieldId : s.groupBy?.fieldId;
          const field = tables.find((t) => t.id === s.tableId)?.fields.find((x) => x.id === fieldId);
          return (w.type === 'line' || w.type === 'area' || w.type === 'pivot') && !!field && isDateType(fieldValueType(field));
        }
        return !!f.bindings[(w.source as { tableId: string }).tableId];
      });
      const dateValue = f.kind === 'date' ? value : null;
      const period = dateValue ? periodOf(dateValue) : null;
      // 翻页只改会话里的临时值，不碰保存的默认值；←/→ 在下拉打开时留给选项导航，触屏在 chip 上左右滑动
      const step = (delta: number) => { if (dateValue) onChange(f.id, shiftPeriod(dateValue, delta)); };
      const onTouchEnd = (e: TouchEvent) => {
        const x = e.changedTouches[0]?.clientX;
        const start = swipeX.current;
        swipeX.current = null;
        if (x !== undefined && start !== null && Math.abs(x - start) >= 40) step(x < start ? 1 : -1);
      };
      return <div key={f.id} className="flex items-center gap-1.5 rounded-lg bg-panel-2 border border-border px-2 py-1" data-dashboard-filter={f.id}
        data-period={period?.unit}
        onKeyDown={(e) => {
          if (!period || openId === f.id || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return;
          e.preventDefault(); step(e.key === 'ArrowLeft' ? -1 : 1);
        }}
        onTouchStart={(e) => { swipeX.current = e.touches[0]?.clientX ?? null; }} onTouchEnd={onTouchEnd}>
        <span className="text-sm font-medium text-text-2">{f.label}</span>
        {f.kind === 'date' && <PeriodArrow delta={-1} value={dateValue} open={openId === f.id} onStep={step} />}
        <FilterValueSelect filter={f} value={value} tables={tables} options={optionsFor(f, tables, value).filter(o => !f.parentId || ('values' in o && candidates?.[f.id]?.includes(o.values[0]!)))}
          open={openId === f.id} onOpenChange={(open) => setOpenId(open ? f.id : null)} onChange={(v) => onChange(f.id, v)} />
        {f.kind === 'date' && <PeriodArrow delta={1} value={dateValue} open={openId === f.id} onStep={step} />}
        {dateValue && period && periodShifted(dateValue) && <Button size="small" type="link" className="px-1" data-period-reset
          onClick={() => onChange(f.id, stripPeriodOffset(dateValue))}>回到{filterSummary(stripPeriodOffset(dateValue), f, tables)}</Button>}
        {editing && <Button size="small" type="text" aria-label={'配置' + f.label} icon={<EditOutlined />}
          onClick={() => { setOpenId(null); onEdit(f); }} />}
        {!used && editing && <span className="text-xs text-text-3">还没有组件使用此筛选</span>}
      </div>;
    })}
    {editing && <Button size="small" data-dashboard-filter-add icon={<PlusOutlined />} onClick={onAdd}>添加筛选</Button>}
  </div>;
}

export function DashboardFilterDrawer({ dashboardId, filters = [], filter, tables, widgets, onClose, onSaved }: {
  filters?: DashboardFilter[]; dashboardId: string; filter: DashboardFilter | null; tables: Table[]; widgets: Widget[];
  onClose: () => void; onSaved: () => void;
}) {
  const { message, modal } = App.useApp();
  const initialBindings = (kind: DashboardFilterKind) => {
    const table = tables.find((t) => t.fields.some((f) => kind === 'select' ? isSelectType(f.type) : isDateType(fieldValueType(f))));
    const field = table?.fields.find((f) => kind === 'select' ? isSelectType(f.type) : isDateType(fieldValueType(f)));
    return table && field && kind !== 'timeGrain' ? { [table.id]: field.id } : {};
  };
  const [draft, setDraft] = useState<DashboardFilterInput>(() => {
    if (!filter) return { label: '日期范围', kind: 'date', bindings: initialBindings('date'), value: null,
      options: defaultFilterOptions('date', {}, tables), appliesTo: { mode: 'all' }, required: false };
    const options = optionsFor(filter, tables, filter.value);
    const ids = filter.kind === 'select' && !filter.options ? selectIds(filter.value, options, filter.bindings, tables) : null;
    return { parentId: filter.parentId, label: filter.label, kind: filter.kind, bindings: { ...filter.bindings },
      value: ids ? (ids.length ? { values: ids } : null) : filter.value, options,
      appliesTo: filter.appliesTo, required: filter.required, position: filter.position };
  });
  const [extraOptions, setExtraOptions] = useState<DashboardFilterValue[]>(() => draft.kind === 'date'
    ? (draft.options ?? []).filter((o) => !defaultFilterOptions('date', {}, tables).some((d) => filterOptionKey(d) === filterOptionKey(o))) : []);
  const [customOpen, setCustomOpen] = useState(false);
  const [customValue, setCustomValue] = useState<DashboardFilterValue | null>(null);
  const [saving, setSaving] = useState(false);
  const patch = (v: Partial<DashboardFilterInput>) => setDraft((prev) => ({ ...prev, ...v }));
  const setOptions = (options: DashboardFilterValue[]) => setDraft((prev) => ({ ...prev, options,
    value: filterValueAllowed(prev.kind, options, prev.value) ? prev.value : null }));
  const candidates = [...defaultFilterOptions(draft.kind, draft.bindings, tables), ...extraOptions];
  for (const option of draft.options ?? []) {
    if (!candidates.some((c) => filterOptionKey(c) === filterOptionKey(option))) candidates.push(option);
  }
  const save = async () => {
    setSaving(true);
    try {
      // 翻页偏移只属于查看态：默认值和选项落库前去掉 offset
      const payload: DashboardFilterInput = { ...draft, value: draft.value ? stripPeriodOffset(draft.value) : draft.value,
        options: draft.options?.map((o) => stripPeriodOffset(o)) };
      if (filter) await updateDashboardFilter(filter.id, payload); else await createDashboardFilter(dashboardId, payload);
      message.success('筛选已保存'); onSaved(); onClose();
    } catch (err) { message.error('保存失败：' + (err as Error).message); }
    finally { setSaving(false); }
  };
  const remove = () => modal.confirm({
    title: '删除筛选', content: '删除后组件将不再使用此筛选。', okText: '删除', okButtonProps: { danger: true }, cancelText: '取消',
    onOk: async () => {
      try { await deleteDashboardFilter(filter!.id); message.success('筛选已删除'); onSaved(); onClose(); }
      catch (err) { message.error('删除失败：' + (err as Error).message); }
    },
  });
  const valid = !!draft.label.trim() && !!draft.options?.length && (draft.kind === 'timeGrain' || Object.keys(draft.bindings).length > 0);
  return <Drawer open onClose={onClose} title={filter ? '配置筛选' : '添加筛选'} size="min(440px, 100vw)" destroyOnHidden
    footer={<div className="flex items-center justify-between">
      {filter ? <Button danger type="text" icon={<DeleteOutlined />} onClick={remove}>删除</Button> : <span />}
      <Space><Button onClick={onClose}>取消</Button><Button type="primary" disabled={!valid} loading={saving} onClick={() => void save()}>保存</Button></Space>
    </div>}>
    <div className="flex flex-col gap-4">
      <label className="flex flex-col gap-1">名称<Input value={draft.label} maxLength={100} onChange={(e) => patch({ label: e.target.value })} /></label>
      <label className="flex flex-col gap-1">类型<Select value={draft.kind} options={Object.entries(KIND_LABELS).map(([value, label]) => ({ value, label }))}
        onChange={(kind: DashboardFilterKind) => {
          const bindings = initialBindings(kind);
          setExtraOptions([]); setCustomOpen(false); setCustomValue(null);
          patch({ kind, parentId: null, label: KIND_LABELS[kind], bindings, value: null, options: defaultFilterOptions(kind, bindings, tables) });
        }} /></label>
      {draft.kind === 'select' && <label className="flex flex-col gap-1">上级筛选
        <Select allowClear placeholder="无上级" value={draft.parentId ?? undefined} options={filters.filter(f => f.kind === 'select' && f.id !== filter?.id && Object.keys(f.bindings).some(id => draft.bindings[id])).map(f=>({value:f.id,label:f.label}))} onChange={id => patch({parentId:id ?? null})} />
      </label>}
      {draft.kind !== 'timeGrain' && <div className="flex flex-col gap-2">
        <div>绑定字段</div>
        <div className="text-xs text-text-3">为需要筛选的表选择字段。没有绑定的组件会显示提示。</div>
        {tables.map((t) => {
          const fields = t.fields.filter((f) => draft.kind === 'date' ? isDateType(fieldValueType(f)) : isSelectType(f.type));
          if (!fields.length) return null;
          return <label key={t.id} className="flex flex-col gap-1 text-sm">{t.name}
            <Select allowClear showSearch optionFilterProp="label" placeholder="不绑定" value={draft.bindings[t.id]}
              options={fields.map((f) => ({ value: f.id, label: f.name }))}
              onChange={(id: string | undefined) => {
                const bindings = { ...draft.bindings };
                if (id) bindings[t.id] = id; else delete bindings[t.id];
                patch(draft.kind === 'select' ? { bindings, value: null, options: defaultFilterOptions('select', bindings, tables) } : { bindings });
              }} />
          </label>;
        })}
      </div>}
      <label className="flex flex-col gap-1">作用范围
        <Select value={draft.appliesTo.mode} options={[{ value: 'all', label: '全部组件' }, { value: 'some', label: '指定组件' }]}
          onChange={(mode: 'all' | 'some') => patch({ appliesTo: mode === 'all' ? { mode } : { mode, widgetIds: [] } })} />
      </label>
      {draft.appliesTo.mode === 'some' && <Select mode="multiple" value={draft.appliesTo.widgetIds} placeholder="选择组件"
        options={widgets.filter((w) => w.type !== 'text').map((w) => ({ value: w.id, label: w.title }))}
        onChange={(widgetIds: string[]) => patch({ appliesTo: { mode: 'some', widgetIds } })} />}
      <Checkbox checked={draft.required} onChange={(e) => patch({ required: e.target.checked })}>必须选择值</Checkbox>
      <div className="flex flex-col gap-2" data-filter-options-config>
        <div className="flex items-center justify-between"><span>下拉选项</span>
          <Button type="text" size="small" onClick={() => setOptions([])}>清空选项</Button>
        </div>
        <Select mode="multiple" allowClear showSearch optionFilterProp="label" placeholder="选择查看时显示的选项"
          value={(draft.options ?? []).map(filterOptionKey)}
          options={candidates.map((o) => ({ value: filterOptionKey(o), label: filterSummary(o, draft, tables) }))}
          onChange={(keys: string[]) => setOptions(keys.flatMap((key) => {
            const option = candidates.find((o) => filterOptionKey(o) === key);
            return option ? [option] : [];
          }))} />
        {draft.kind === 'date' && <>
          <Button size="small" className="self-start" onClick={() => { setCustomOpen(!customOpen); setCustomValue(null); }}>添加自定义时间</Button>
          {customOpen && <div className="flex flex-col gap-2">
            <ValueEditor kind="date" value={customValue} bindings={draft.bindings} tables={tables} onChange={setCustomValue} />
            <Button size="small" disabled={!customValue} onClick={() => {
              if (!customValue) return;
              const key = filterOptionKey(customValue);
              if (!candidates.some((o) => filterOptionKey(o) === key)) setExtraOptions((prev) => [...prev, customValue]);
              if (!(draft.options ?? []).some((o) => filterOptionKey(o) === key)) setOptions([...(draft.options ?? []), customValue]);
              setCustomOpen(false); setCustomValue(null);
            }}>加入选项</Button>
          </div>}
        </>}
      </div>
      <div className="flex flex-col gap-2"><div>默认值</div>
        <FilterValueSelect filter={draft} value={draft.value} tables={tables} options={draft.options ?? []} onChange={(value) => patch({ value })} />
      </div>
      <label className="flex flex-col gap-1">排序位置
        <InputNumber value={draft.position ?? null} onChange={(position) => patch({ position: position ?? undefined })} placeholder="自动排在最后" style={{ width: '100%' }} />
      </label>
    </div>
  </Drawer>;
}
