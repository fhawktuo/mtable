import { useEffect, useMemo, useRef, useState } from 'react';
import { App, Button, Drawer, Input, InputNumber, Segmented, Select, Switch } from 'antd';
import type { TextAreaRef } from 'antd/es/input/TextArea';
import { DeleteOutlined } from '@ant-design/icons';
import type { FilterGroup, RecordItem, SortItem, Table } from '@/api/types';
import type { ChartColorMode, ChartSort, ChartSource, DashboardFilter, DashboardFilterState, DashGroupBy, Widget, WidgetData, WidgetSource, WidgetType } from '@/api/types-m2-dash';
import type { StatsAggregate, SummaryFn } from '@/api/types-m2-views';
import type { DateGranularity } from '@/api/types-m2-views';
import { isPaletteColorKey, type PaletteColorKey } from '@/theme/palette';
import { updateWidget } from '@/api/dashboards';
import { searchTableRecords } from '@/api/records';
import { ApiError } from '@/api/client';
import { FieldSelect } from '@/features/filter/FieldSelect';
import { fieldValueType, cellValueOf, isDateType } from '@/shared/fieldMeta';
import { ymdInZone } from '@/shared/time';
import { summaryFnsForField } from '@/shared/groupStats';
import { summaryFnHint } from '@/features/view/statFormat';
import { parseAggFormula } from '@/shared/aggFormula';
import { computeWidgetData, validateWidgetSource, WIDGET_DEFAULTS } from '@/shared/dashStats';
import { effectiveDashboardFilter, filteredWidgetSource } from '@/shared/dashboardFilters';
import { cn } from '@/shared/cn';
import { saveFormula, showFormula } from '@/features/field/formulaModel';
import { WidgetFilterEditor } from './WidgetFilterEditor';
import { WidgetBody } from './WidgetBody';
import { PaletteSwatches } from '@/components/PaletteSwatches';

/**
 * 组件配置抽屉（编辑态的「设置」）：改动先留在草稿里，右侧实时预览算出来的效果，
 * 点「保存」才 PATCH /widgets/:id。合同没有预览端点，预览在前端用与服务端同一套纯逻辑算（最多取 1000 条）。
 */

const FN_LABEL: Record<string, string> = {
  count: '计数', sum: '求和', avg: '平均值', min: '最小值', max: '最大值',
  median: '中位数', std_dev: '标准差', range: '极差',
  empty: '为空数', distinct: '去重计数', checked: '已勾选数', unchecked: '未勾选数', earliest: '最早', latest: '最晚',
};
const GRANULARITY_LABEL: Record<DateGranularity, string> = { day: '按日', week: '按周', month: '按月', quarter: '按季', year: '按年' };
const SORT_OPTIONS: { value: ChartSort; label: string }[] = [
  { value: 'value_desc', label: '按值倒序' }, { value: 'value_asc', label: '按值正序' }, { value: 'label', label: '按标签' }, { value: 'key', label: '按键' },
];
/** 单系列图表的配色模式（合同 §2.7 colorMode）；饼图的 single 与按分类一样，所以不给单色选项 */
const COLOR_MODE_OPTIONS: { value: ChartColorMode; label: string; types: WidgetType[]; hint: string }[] = [
  { value: 'single', label: '单色', types: ['bar', 'hbar'], hint: '整个系列一个色；分组字段带选项色时用选项色' },
  { value: 'category', label: '按分类', types: ['bar', 'hbar', 'pie'], hint: '分类轴每一类一个色；分组字段带选项色时用选项色' },
  { value: 'gradient', label: '深浅', types: ['bar', 'hbar'], hint: '同一个色按值深浅，值越大越深，适合排行' },
  { value: 'highlight', label: '突出最大', types: ['bar', 'hbar', 'pie'], hint: '只给最大的一类上色，其余浅灰' },
];

interface Draft {
  min: number; max: number; thresholds: number[]; stageOrder: string[];
  axisRanges: NonNullable<ChartSource['axisRanges']>;
  scatterGroupFieldId?: string;
  title: string;
  tableId: string;
  filter: FilterGroup | null;
  /** 指标卡的汇总方式：单字段，或多个汇总项的公式 */
  aggMode: 'field' | 'formula';
  /** 公式的可读写法（[字段名] 引用字段），保存时换成 {字段 ID} */
  formula: string;
  aggFieldId: string;
  fn: SummaryFn;
  groupFieldId: string;
  seriesBy: DashGroupBy[];
  additionalAggregates: StatsAggregate[];
  stacked: boolean;
  colorMode: ChartColorMode;
  /** 单色 / 深浅的主色；null 用主题色 */
  color: PaletteColorKey | null;
  granularity: DateGranularity;
  from: string;
  to: string;
  sort: ChartSort;
  limit: number | null;
  fieldIds: string[];
  sortFieldId: string | undefined;
  sortDir: 'asc' | 'desc';
  tableLimit: number | null;
  rowFieldId: string;
  colFieldId: string;
  colGranularity: DateGranularity | null;
  text: string;
}

function draftFromWidget(widget: Widget, table?: Table): Draft {
  const s = widget.source as unknown as Record<string, unknown>;
  const fields = table?.fields ?? [];
  const str = (v: unknown) => (typeof v === 'string' ? v : '');
  const strFn = (v: unknown): SummaryFn | undefined => (typeof v === 'string' ? (v as SummaryFn) : undefined);
  const aggregate = s.aggregate as { fieldId?: string; fn?: SummaryFn; expr?: string } | undefined;
  const groupBy = s.groupBy as { fieldId?: string; granularity?: DateGranularity } | undefined;
  const sort = s.sort;
  const firstSort = Array.isArray(sort) ? (sort[0] as SortItem | undefined) : undefined;
  const numeric = fields.find((f) => fieldValueType(f) === 'number');
  return {
    title: widget.title,
    min: Number(s.min ?? 0), max: Number(s.max ?? 100),
    thresholds: Array.isArray(s.thresholds) ? s.thresholds as number[] : [],
    stageOrder: Array.isArray(s.stageOrder) ? s.stageOrder as string[] : [],
    axisRanges: (widget.source as ChartSource).axisRanges ?? [],
    scatterGroupFieldId: typeof s.scatterGroupFieldId === 'string' ? s.scatterGroupFieldId : undefined,
    tableId: str(s.tableId),
    filter: (s.filter as FilterGroup | null | undefined) ?? null,
    aggMode: typeof aggregate?.expr === 'string' ? 'formula' : 'field',
    formula: typeof aggregate?.expr === 'string' ? showFormula(aggregate.expr, fields) : '',
    aggFieldId: aggregate?.fieldId ?? numeric?.id ?? fields[0]?.id ?? '',
    fn: strFn(aggregate?.fn) ?? (numeric ? 'sum' : 'count'),
    groupFieldId: groupBy?.fieldId ?? '',
    seriesBy: Array.isArray(s.seriesBy) ? s.seriesBy as DashGroupBy[] : [],
    additionalAggregates: Array.isArray(s.additionalAggregates) ? s.additionalAggregates as StatsAggregate[] : [],
    stacked: s.stacked === true,
    colorMode: (str(s.colorMode) as ChartColorMode) || 'single',
    color: isPaletteColorKey(s.color as string) ? (s.color as PaletteColorKey) : null,
    granularity: groupBy?.granularity ?? (widget.type === 'line' || widget.type === 'area' ? 'month' : 'day'),
    from: str(s.from),
    to: str(s.to),
    sort: (str(s.sort) as ChartSort) || 'value_desc',
    limit: typeof s.limit === 'number' ? s.limit : null,
    fieldIds: Array.isArray(s.fieldIds) ? (s.fieldIds as string[]) : [],
    sortFieldId: firstSort?.fieldId,
    sortDir: firstSort?.direction ?? 'asc',
    tableLimit: typeof s.limit === 'number' && widget.type === 'table' ? s.limit : null,
    rowFieldId: str(s.rowFieldId),
    colFieldId: str(s.colFieldId),
    colGranularity: (s.colGranularity as DateGranularity | undefined) ?? null,
    text: str(s.text),
  };
}

/** 草稿 → 合同形状的数据源 */
function sourceFromDraft(type: WidgetType, d: Draft, fields: Table['fields']): WidgetSource {
  const base = { tableId: d.tableId, ...(d.filter ? { filter: d.filter } : {}) };
  const aggregate: StatsAggregate = { fieldId: d.aggFieldId, fn: d.fn };
  // 配色只对单系列有意义；加了一系列后按系列配色，保存时不再带 colorMode
  const multiSeries = d.seriesBy.length > 0 || d.additionalAggregates.length > 0;
  const color = (bars: boolean) => ({
    ...(!multiSeries && d.colorMode !== 'single' ? { colorMode: d.colorMode } : {}),
    ...(bars && !multiSeries && d.color ? { color: d.color } : {}),
  });
  switch (type) {
    case 'scatter': return { ...base, fieldIds: d.fieldIds, scatterGroupFieldId: d.scatterGroupFieldId, limit: 100 };
    case 'gauge':
    case 'metric':
      return { ...base, ...(type === 'gauge' ? {min:d.min,max:d.max,thresholds:d.thresholds} : {}), aggregate: d.aggMode === 'formula' ? { expr: saveFormula(d.formula, fields).expression } : aggregate };
    case 'radar': case 'funnel': case 'bar': case 'hbar': case 'pie':
      return { ...base, ...(type === 'funnel' ? {stageOrder:d.stageOrder} : {}),
        ...(type === 'radar' && d.axisRanges.some(Boolean) ? {
          axisRanges: [aggregate, ...d.additionalAggregates].map((_, index) => d.axisRanges[index] ?? null),
        } : {}),
        groupBy: { fieldId: d.groupFieldId, ...(fields.some((f) => f.id === d.groupFieldId && isDateType(fieldValueType(f))) ? { granularity: d.granularity } : {}) }, ...(d.seriesBy.length ? { seriesBy: d.seriesBy } : {}), aggregate, ...(d.additionalAggregates.length ? { additionalAggregates: d.additionalAggregates } : {}), sort: d.sort, ...(d.limit ? { limit: d.limit } : {}), ...color(type !== 'pie') };
    case 'line': case 'area':
      return { ...base, groupBy: { fieldId: d.groupFieldId, ...(fields.some((f) => f.id === d.groupFieldId && isDateType(fieldValueType(f))) ? { granularity: d.granularity } : {}) }, ...(d.seriesBy.length ? { seriesBy: d.seriesBy } : {}), aggregate, ...(d.additionalAggregates.length ? { additionalAggregates: d.additionalAggregates } : {}), ...(d.stacked && (d.seriesBy.length || d.additionalAggregates.length) ? { stacked: true } : {}), ...(fields.some((f) => f.id === d.groupFieldId && isDateType(fieldValueType(f)))
        ? { ...(d.from.trim() ? { from: d.from.trim() } : {}), ...(d.to.trim() ? { to: d.to.trim() } : {}) }
        : { sort: d.sort, ...(d.limit ? { limit: d.limit } : {}) }) };
    case 'table': {
      const sort: SortItem[] = d.sortFieldId ? [{ fieldId: d.sortFieldId, direction: d.sortDir }] : [];
      return { ...base, ...(d.fieldIds.length ? { fieldIds: d.fieldIds } : {}), ...(sort.length ? { sort } : {}), ...(d.tableLimit ? { limit: d.tableLimit } : {}) };
    }
    case 'pivot':
      return { ...base, rowFieldId: d.rowFieldId, colFieldId: d.colFieldId, ...(d.colGranularity ? { colGranularity: d.colGranularity } : {}), aggregate };
    case 'text':
      return { text: d.text };
  }
}

export function WidgetConfigDrawer({ open, widget, tables, timeZone, filters, filterState, onClose, onSaved, onDelete }: {
  open: boolean;
  widget: Widget;
  tables: Table[];
  timeZone: string;
  filters: DashboardFilter[];
  filterState: DashboardFilterState;
  onClose: () => void;
  onSaved: (widget: Widget) => void;
  onDelete: () => void;
}) {
  const { message } = App.useApp();
  const initialTableId = (widget.source as { tableId?: string }).tableId;
  const table = tables.find((t) => t.id === initialTableId);
  const [draft, setDraft] = useState<Draft>(() => draftFromWidget(widget, table));
  const [saving, setSaving] = useState(false);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [preview, setPreview] = useState<{ source: WidgetSource; data: WidgetData } | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewNotice, setPreviewNotice] = useState<string | null>(null);
  const rowsCache = useRef(new Map<string, Promise<RecordItem[]>>());
  const anchorCache = useRef(new Map<string, Promise<string | null>>());
  const formulaRef = useRef<TextAreaRef>(null);

  const patch = (p: Partial<Draft>) => setDraft((prev) => ({ ...prev, ...p }));
  // 在光标处插入一段公式，插完光标落到插入内容之后
  const insertFormula = (snippet: string) => {
    const el = formulaRef.current?.resizableTextArea?.textArea;
    const start = el?.selectionStart ?? draft.formula.length;
    const end = el?.selectionEnd ?? start;
    patch({ formula: draft.formula.slice(0, start) + snippet + draft.formula.slice(end) });
    requestAnimationFrame(() => { el?.focus(); el?.setSelectionRange(start + snippet.length, start + snippet.length); });
  };
  const fields = tables.find((t) => t.id === draft.tableId)?.fields ?? [];
  const aggField = fields.find((f) => f.id === draft.aggFieldId);
  const colField = fields.find((f) => f.id === draft.colFieldId);
  const groupField = fields.find((f) => f.id === draft.groupFieldId);
  const nextAggregate = fields.flatMap((f) => summaryFnsForField(f).map((fn) => ({ fieldId: f.id, fn })))
    .sort((a, b) => Number(b.fn === 'sum') - Number(a.fn === 'sum') || Number(b.fn === 'count') - Number(a.fn === 'count'))
    .find((a) => ![ { fieldId: draft.aggFieldId, fn: draft.fn }, ...draft.additionalAggregates ].some((used) => used.fieldId === a.fieldId && used.fn === a.fn));
  const groupFields = fields.filter((f) => f.type !== 'button' && f.type !== 'attachment');
  const seriesDimension = (fieldId: string): DashGroupBy => {
    const existing = draft.seriesBy.find((s) => s.fieldId === fieldId);
    const field = fields.find((f) => f.id === fieldId);
    return existing ?? { fieldId, ...(field && isDateType(fieldValueType(field)) ? { granularity: 'month' as const } : {}) };
  };
  const activeGrain = filters.filter((f) => f.kind === 'timeGrain' && (f.appliesTo.mode === 'all' || f.appliesTo.widgetIds.includes(widget.id)))
    .filter((f) => {
      const value = Object.hasOwn(filterState, f.id) ? filterState[f.id] : f.value;
      return !!value && 'grain' in value;
    }).at(-1);

  const source = useMemo(() => sourceFromDraft(widget.type, draft, fields), [widget.type, draft, fields]);
  const sourceKey = JSON.stringify(source);
  // 公式里的 [字段名] 要能唯一对上字段，否则直接报在公式框下面
  const formulaSaved = useMemo(() => ((widget.type === 'metric' || widget.type === 'gauge') && draft.aggMode === 'formula' ? saveFormula(draft.formula, fields) : null), [widget.type, draft.aggMode, draft.formula, fields]);
  const formulaError = useMemo(() => {
    if (!formulaSaved) return null;
    if (formulaSaved.error) return formulaSaved.error;
    const parsed = parseAggFormula(formulaSaved.expression);
    return parsed.ok ? null : parsed.error;
  }, [formulaSaved]);
  const issue = useMemo(
    () => (formulaSaved?.error ? { field: 'source.aggregate.expr', message: formulaSaved.error } : validateWidgetSource(widget.type, source, { fieldsOf: (id) => tables.find((t) => t.id === id)?.fields })),
    [widget.type, source, tables, formulaSaved],
  );

  // 预览：数据源合法时（防抖 250ms）取这张表最多 1000 条，按服务端同一套逻辑算
  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
    setPreviewNotice(null);
    if (issue) return;
    if (widget.type === 'text') return;
    const src = source as { tableId: string };
    let cancelled = false;
    const timer = window.setTimeout(() => {
      let rows = rowsCache.current.get(src.tableId);
      if (!rows) {
        rows = searchTableRecords(src.tableId, { limit: 1000, timeZone }).then((r) => r.records);
        rowsCache.current.set(src.tableId, rows);
      }
      rows.then(async (list) => {
        if (cancelled) return;
        const t = tables.find((x) => x.id === src.tableId);
        const anchors: Record<string, string | null> = {};
        await Promise.all(filters.map(async (f) => {
          const value = Object.hasOwn(filterState, f.id) ? filterState[f.id] : f.value;
          const field = t?.fields.find((x) => x.id === f.bindings[src.tableId]);
          if (!field || !value || !('direction' in value) || value.anchor === 'today'
            || (f.appliesTo.mode === 'some' && !f.appliesTo.widgetIds.includes(widget.id))) return;
          const direction = value.anchor === 'lastDateInData' ? 'desc' as const : 'asc' as const;
          const key = [src.tableId, field.id, direction, timeZone].join(':');
          let request = anchorCache.current.get(key);
          if (!request) {
            request = searchTableRecords(src.tableId, {
              filter: { conj: 'and', children: [{ fieldId: field.id, op: 'is_not_empty' }] },
              sort: [{ fieldId: field.id, direction }], limit: 1, timeZone,
            }).then(({ records }) => {
              const row = records[0];
              const raw = row && (cellValueOf(row, field) ?? (field.type === 'createdAt' ? row.createdAt : field.type === 'updatedAt' ? row.updatedAt : null));
              if (typeof raw !== 'string') return null;
              if (fieldValueType(field) === 'date') return raw.slice(0, 10);
              const ms = Date.parse(raw);
              return Number.isNaN(ms) ? null : ymdInZone(ms, timeZone);
            });
            anchorCache.current.set(key, request);
          }
          anchors[f.id] = await request;
        }));
        if (cancelled) return;
        const effective = effectiveDashboardFilter({ filters, state: filterState, widget: { ...widget, source }, tableId: src.tableId, tables, rows: list, timeZone, anchors });
        if (effective.needsValue) { setPreviewNotice('请选择' + effective.needsValue.filterLabel); return; }
        const renderedSource = filteredWidgetSource(source, widget.type, effective);
        setPreview({ source: renderedSource, data: compute({ type: widget.type, source: renderedSource, rows: list, fields: t?.fields ?? [], timeZone }) });
      }).catch((err: unknown) => {
        if (!cancelled) setPreviewError((err as Error).message);
      });
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
    // sourceKey 代表 source 的内容；tables / timeZone 变化也要重算
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sourceKey, issue, widget, tables, timeZone, filters, filterState]);

  const save = async () => {
    if (issue) return;
    setSaving(true);
    try {
      const updated = await updateWidget(widget.id, { title: draft.title.trim() || WIDGET_DEFAULTS[widget.type].title, source });
      message.success('组件已保存');
      onSaved(updated);
      onClose();
    } catch (err) {
      const field = ApiError.is(err) ? (err.details as { field?: unknown } | undefined)?.field : undefined;
      const detail = field ? '（' + String(field) + '）' : '';
      message.error('保存失败：' + (err as Error).message + detail);
    } finally {
      setSaving(false);
    }
  };

  const label = (text: string) => <div className="text-sm font-semibold text-text">{text}</div>;
  const bucketPlaceholder = draft.granularity === 'year' ? '2026' : draft.granularity === 'quarter' ? '2026-Q4' : draft.granularity === 'month' ? '2026-11' : '2026-11-02';
  const type = widget.type;

  return (
    <Drawer
      open={open}
      onClose={onClose}
      size="min(400px, 100vw)"
      mask={false}
      destroyOnHidden
      className="shadow-drawer"
      title={<span className="text-md font-semibold">组件设置</span>}
      styles={{ body: { padding: 16, display: 'flex', flexDirection: 'column' } }}
    >
      <div className="flex-1 min-h-0 overflow-auto flex flex-col gap-4 pr-1">
        {label('标题')}
        <Input aria-label="组件标题" value={draft.title} maxLength={200} onChange={(e) => patch({ title: e.target.value })} />

        {type === 'text' ? (
          <div className="flex flex-col gap-1.5">
            {label('内容（支持 Markdown）')}
            <Input.TextArea rows={12} value={draft.text} maxLength={20000} showCount onChange={(e) => patch({ text: e.target.value })} />
            <div className="rounded-md border border-border bg-panel p-3 max-h-[220px] overflow-auto">
              <WidgetBody type="text" source={source} data={null} timeZone={timeZone} onDrill={() => {}} onDrillFilter={() => {}} />
            </div>
          </div>
        ) : (
          <>
            <button type="button" className="md:hidden self-start text-sm text-primary cursor-pointer" aria-expanded={previewOpen} onClick={() => setPreviewOpen(!previewOpen)}>{previewOpen ? '收起预览' : '展开预览'}</button>
            <div className={cn('rounded-md border border-border bg-panel relative [container-type:inline-size]', previewOpen ? 'block' : 'hidden md:block')}>
              <div className="absolute left-3 top-2 mt-section-label">预览</div>
              <div className={cn('h-[200px] p-3 pt-6', type === 'metric' && 'h-[120px]')}>
                {issue ? (
                  <div className="h-full flex items-center justify-center text-xs text-text-3">{tables.length === 0 ? '这个数据空间还没有表' : '填完数据源后显示预览'}</div>
                ) : previewNotice ? (
                  <div className="h-full flex items-center justify-center text-xs text-text-3">{previewNotice}</div>
                ) : previewError ? (
                  <div className="h-full flex items-center justify-center text-xs text-danger">预览失败：{previewError}</div>
                ) : preview ? (
                  <WidgetBody type={type} source={preview.source} data={preview.data} table={tables.find((t) => t.id === draft.tableId)} timeZone={timeZone} onDrill={() => {}} onDrillFilter={() => {}} />
                ) : (
                  <div className="h-full flex items-center justify-center text-xs text-text-3">计算中…</div>
                )}
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              {label('数据表')}
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.tableId || undefined}
                options={tables.map((t) => ({ value: t.id, label: t.name }))}
                placeholder="选择表"
                onChange={(tableId) => {
                  const t = tables.find((x) => x.id === tableId);
                  const fs = t?.fields ?? [];
                  const numeric = fs.find((f) => fieldValueType(f) === 'number');
                  const date = fs.find((f) => isDateType(fieldValueType(f)));
                  const select = fs.find((f) => f.type === 'singleSelect' || f.type === 'multiSelect');
                  patch({
                    tableId, filter: null, aggFieldId: (numeric ?? fs[0])?.id ?? '', fn: numeric ? 'sum' : 'count',
                    groupFieldId: (type === 'line' || type === 'area' ? date ?? select ?? fs[0] : select ?? fs[0])?.id ?? '',
                    rowFieldId: (select ?? fs[0])?.id ?? '', colFieldId: fs.find((f) => f.id !== (select ?? fs[0])?.id && (isDateType(fieldValueType(f)) || f.type === 'singleSelect'))?.id ?? '',
                    colGranularity: null, fieldIds: [], seriesBy: [], additionalAggregates: [], sortFieldId: undefined,
                    axisRanges: [], scatterGroupFieldId: undefined,
                  });
                }}
              />
            </div>

            {fields.length > 0 ? (
              <div className="flex flex-col gap-1.5">
                {label('筛选条件')}
                <WidgetFilterEditor
                  key={widget.id + draft.tableId}
                  fields={fields}
                  filter={draft.filter}
                  onChange={(filter) => patch({ filter })}
                />
              </div>
            ) : null}

            {type === 'funnel' || type === 'radar' || type === 'bar' || type === 'hbar' || type === 'pie' || type === 'line' || type === 'area' ? (
              <div className="flex flex-col gap-1.5" data-chart-axis-select>
                {label(type === 'pie' ? '维度一（内环）' : '维度一（坐标轴）')}
                <div className="flex gap-2">
                  <FieldSelect
                    fields={groupFields}
                    value={draft.groupFieldId}
                    width={170}
                    onChange={(groupFieldId) => patch({ groupFieldId, seriesBy: draft.seriesBy.filter((s) => s.fieldId !== groupFieldId), from: '', to: '' })}
                  />
                  {groupField && isDateType(fieldValueType(groupField)) ? (
                    <Select
                      value={draft.granularity}
                      options={(Object.keys(GRANULARITY_LABEL) as DateGranularity[]).map((g) => ({ value: g, label: GRANULARITY_LABEL[g] }))}
                      onChange={(granularity) => patch({ granularity, from: '', to: '' })}
                      style={{ width: 110 }}
                    />
                  ) : null}
                </div>
                {(type === 'line' || type === 'area') && groupField && isDateType(fieldValueType(groupField)) && activeGrain && <span className="text-xs text-text-3">当前由顶部「{activeGrain.label}」决定粒度</span>}
              </div>
            ) : null}

            {type === 'bar' || type === 'hbar' || type === 'pie' || type === 'line' || type === 'area' ? (
              <div data-chart-series-select className="flex flex-col gap-1.5">
                {label(type === 'pie' ? '维度二（外环，可选）' : '维度二（颜色和系列，可选）')}
                {draft.seriesBy.length > 1 ? (
                  <Select mode="multiple" allowClear showSearch optionFilterProp="label" maxCount={2}
                    value={draft.seriesBy.map((s) => s.fieldId)}
                    options={groupFields.filter((f) => f.id !== draft.groupFieldId).map((f) => ({ value: f.id, label: f.name }))}
                    onChange={(ids: string[]) => patch({ seriesBy: ids.map(seriesDimension) })} />
                ) : (
                  <Select allowClear showSearch optionFilterProp="label" placeholder="选择第二个字段"
                    value={draft.seriesBy[0]?.fieldId}
                    options={groupFields.filter((f) => f.id !== draft.groupFieldId).map((f) => ({ value: f.id, label: f.name }))}
                    onChange={(fieldId?: string) => patch({ seriesBy: fieldId ? [seriesDimension(fieldId)] : [] })} />
                )}
                {draft.seriesBy.map((s) => {
                  const field = fields.find((f) => f.id === s.fieldId);
                  return field && isDateType(fieldValueType(field)) ? <div key={s.fieldId} className="flex items-center gap-2 text-xs text-text-3">
                    <span>{field.name}</span><Select size="small" value={s.granularity ?? 'day'}
                      options={(Object.keys(GRANULARITY_LABEL) as DateGranularity[]).map((g) => ({ value: g, label: GRANULARITY_LABEL[g] }))}
                      onChange={(granularity) => patch({ seriesBy: draft.seriesBy.map((d) => d.fieldId === s.fieldId ? { ...d, granularity } : d) })} />
                  </div> : null;
                })}
                <span className="text-xs text-text-3">按两个维度的字段取值组合统计，最多显示 50 个系列。</span>
              </div>
            ) : null}

            {type === 'pivot' ? (
              <>
                <div className="flex flex-col gap-1.5">
                  {label('行字段')}
                  <FieldSelect fields={groupFields} value={draft.rowFieldId} width={170} onChange={(rowFieldId) => patch({ rowFieldId })} />
                </div>
                <div className="flex flex-col gap-1.5">
                  {label('列字段')}
                  <div className="flex gap-2">
                    <FieldSelect fields={groupFields.filter((f) => f.id !== draft.rowFieldId)} value={draft.colFieldId} width={170} onChange={(colFieldId) => patch({ colFieldId, colGranularity: null })} />
                    {colField && isDateType(fieldValueType(colField)) ? (
                      <Select
                        value={draft.colGranularity ?? 'month'}
                        options={(Object.keys(GRANULARITY_LABEL) as DateGranularity[]).map((g) => ({ value: g, label: GRANULARITY_LABEL[g] }))}
                        onChange={(colGranularity) => patch({ colGranularity })}
                        style={{ width: 110 }}
                      />
                    ) : null}
                  </div>
                  {activeGrain && colField && isDateType(fieldValueType(colField)) && <span className="text-xs text-text-3">当前由顶部「{activeGrain.label}」决定粒度</span>}
                </div>
              </>
            ) : null}

            {(type === 'line' || type === 'area') && groupField && isDateType(fieldValueType(groupField)) ? (
              <div className="flex flex-col gap-1.5">
                {label('范围（桶键，可留空）')}
                <div className="flex items-center gap-2">
                  <Input placeholder={'起始 ' + bucketPlaceholder} value={draft.from} onChange={(e) => patch({ from: e.target.value })} />
                  <span className="text-text-3 text-xs">至</span>
                  <Input placeholder={'结束 ' + bucketPlaceholder} value={draft.to} onChange={(e) => patch({ to: e.target.value })} />
                </div>
              </div>
            ) : null}

            {type === 'gauge' && <>
              {label('量程（最小值 / 最大值）')}
              <div className="flex gap-2"><InputNumber value={draft.min} onChange={n => patch({ min: n ?? 0 })} /><InputNumber value={draft.max} onChange={n => patch({ max: n ?? 100 })} /></div>
              {label('阈值（按升序输入，最多两个）')}
              <Select mode="tags" maxCount={2} value={draft.thresholds.map(String)} onChange={v => patch({ thresholds: v.map(Number) })} />
            </>}
            {type === 'funnel' && <>{label('阶段顺序（留空按组键）')}<Select mode="tags" value={draft.stageOrder} options={groupField?.options?.choices?.map(c=>({value:c.id,label:c.name}))} onChange={stageOrder=>patch({stageOrder})} /></>}
            {type === 'scatter' && ['横轴', '纵轴'].map((name,i) => <div key={name}>{label(name)}
              <Select className="w-full" showSearch optionFilterProp="label" value={draft.fieldIds[i]} options={fields.filter(f => summaryFnsForField(f).includes('sum')).map(f=>({value:f.id,label:f.name}))} onChange={id=>{const fieldIds=draft.fieldIds.slice(); fieldIds[i]=id;patch({fieldIds});}} /></div>)}
            {type === 'scatter' && <div>
              {label('散点分组')}
              <Select aria-label="散点分组" className="w-full" allowClear showSearch optionFilterProp="label" placeholder="不分组"
                options={groupFields.map((field) => ({ value: field.id, label: field.name }))}
                value={draft.scatterGroupFieldId} onChange={(scatterGroupFieldId) => patch({ scatterGroupFieldId })} />
            </div>}
            {type === 'metric' || type === 'gauge' ? (
              <div className="flex flex-col gap-1.5">
                {label('汇总')}
                <Segmented size="small" value={draft.aggMode} options={[{ value: 'field', label: '单字段' }, { value: 'formula', label: '公式' }]} onChange={(aggMode) => patch({ aggMode: aggMode as Draft['aggMode'] })} />
                {draft.aggMode === 'field' ? (
                  <>
                    <div className="flex gap-2">
                      <FieldSelect fields={fields.filter((f) => summaryFnsForField(f).length > 0)} value={draft.aggFieldId} width={170} onChange={(aggFieldId) => patch({ aggFieldId, fn: summaryFnsForField(fields.find((f) => f.id === aggFieldId)!)[0] ?? 'count' })} />
                      <Select
                        value={draft.fn}
                        style={{ width: 130 }}
                        options={(aggField ? summaryFnsForField(aggField) : []).map((fn) => ({ value: fn, label: FN_LABEL[fn] ?? fn }))}
                        onChange={(fn) => patch({ fn })}
                      />
                    </div>
                    {summaryFnHint(draft.fn) && <span className="text-xs text-text-4" data-agg-fn-hint>{summaryFnHint(draft.fn)}</span>}
                  </>
                ) : (
                  <>
                    <Input.TextArea
                      ref={formulaRef}
                      rows={3}
                      aria-label="聚合公式"
                      value={draft.formula}
                      status={formulaError ? 'error' : undefined}
                      placeholder="如 SUM([金额]) / COUNT()"
                      onChange={(e) => patch({ formula: e.target.value })}
                    />
                    <div className="flex items-center gap-2">
                      <span className="text-xs text-text-3">插入</span>
                      <Select
                        showSearch
                        optionFilterProp="label"
                        placeholder="汇总项"
                        value={null}
                        style={{ flex: 1, minWidth: 0 }}
                        options={fields.filter((f) => summaryFnsForField(f).length > 0).map((f) => ({ value: f.id, label: `${defaultAggFn(f)}(${fieldRef(f, fields)})` }))}
                        onChange={(id: string) => { const f = fields.find((x) => x.id === id); if (f) insertFormula(`${defaultAggFn(f)}(${fieldRef(f, fields)})`); }}
                      />
                      <Button size="small" onClick={() => insertFormula('COUNT()')}>记录数</Button>
                    </div>
                    {formulaError ? <span className="text-xs text-danger">{formulaError}</span> : (
                      <span className="text-xs text-text-3">字段只能写在 SUM / AVG / MIN / MAX / COUNT / DISTINCT 里，COUNT() 是记录数；可用 + - * /、括号与 ROUND / ABS / IF。</span>
                    )}
                  </>
                )}
              </div>
            ) : type !== 'scatter' && type !== 'table' ? (
              <div className="flex flex-col gap-1.5">
                {label('汇总')}
                <div className="flex gap-2">
                  <FieldSelect fields={fields.filter((f) => summaryFnsForField(f).length > 0)} value={draft.aggFieldId} width={170} onChange={(aggFieldId) => patch({ aggFieldId, fn: summaryFnsForField(fields.find((f) => f.id === aggFieldId)!)[0] ?? 'count' })} />
                  <Select
                    value={draft.fn}
                    style={{ width: 130 }}
                    options={(aggField ? summaryFnsForField(aggField) : []).map((fn) => ({ value: fn, label: FN_LABEL[fn] ?? fn }))}
                    onChange={(fn) => patch({ fn })}
                  />
                </div>
                {summaryFnHint(draft.fn) && <span className="text-xs text-text-4" data-agg-fn-hint>{summaryFnHint(draft.fn)}</span>}
              </div>
            ) : null}

            {type === 'radar' || type === 'bar' || type === 'hbar' || type === 'pie' || type === 'line' || type === 'area' ? (
              <div className="flex flex-col gap-2">
                {label(type === 'radar' ? '其他指标（至少两个）' : '其他指标（可选，最多三个）')}
                {draft.additionalAggregates.map((a, i) => {
                  const field = fields.find((f) => f.id === a.fieldId);
                  const update = (value: StatsAggregate) => patch({ additionalAggregates: draft.additionalAggregates.map((x, n) => n === i ? value : x) });
                  return <div key={i} className="flex items-center gap-1">
                    <FieldSelect fields={fields.filter((f) => summaryFnsForField(f).length > 0)} value={a.fieldId} width={145}
                      onChange={(fieldId) => {
                        const next = fields.find((f) => f.id === fieldId)!;
                        const fns = summaryFnsForField(next);
                        update({ fieldId, fn: fns.includes(a.fn) ? a.fn : fns[0] ?? 'count' });
                      }} />
                    <Select value={a.fn} style={{ width: 100 }} options={(field ? summaryFnsForField(field) : []).map((fn) => ({ value: fn, label: FN_LABEL[fn] ?? fn }))}
                      onChange={(fn) => update({ ...a, fn })} />
                    <Button type="text" aria-label="移除汇总项" icon={<DeleteOutlined />} onClick={() => patch({
                      additionalAggregates: draft.additionalAggregates.filter((_, n) => n !== i),
                      axisRanges: draft.axisRanges.filter((_, n) => n !== i + 1),
                    })} />
                  </div>;
                })}
                <Button size="small" className="self-start" disabled={draft.additionalAggregates.length >= 3 || !nextAggregate}
                  onClick={() => { if (nextAggregate) patch({ additionalAggregates: [...draft.additionalAggregates, nextAggregate] }); }}>添加汇总项</Button>
              </div>
            ) : null}

            {type === 'radar' && <div className="flex flex-col gap-2">
              {label('雷达轴范围')}
              {[{fieldId: draft.aggFieldId, fn: draft.fn}, ...draft.additionalAggregates].map((metric, i) => {
                const axisName = `${fields.find((field) => field.id === metric.fieldId)?.name ?? ''} · ${FN_LABEL[metric.fn]}`;
                const range = draft.axisRanges[i];
                const edit = (value: typeof range) => {
                  const axisRanges = Array.from({ length: 1 + draft.additionalAggregates.length }, (_, index) =>
                    index === i ? value ?? null : draft.axisRanges[index] ?? null);
                  patch({ axisRanges });
                };
                return <div className="flex flex-wrap items-center gap-2" key={i}>
                  <Switch aria-label={axisName + ' 自定义范围'} checked={!!range} onChange={(manual) => edit(manual ? { min: 0, max: 100 } : null)} />
                  <span className="text-sm">{axisName}</span>
                  {range && <>
                    <InputNumber aria-label={axisName + ' 最小值'} value={range.min} onChange={(min) => { if (min !== null) edit({ ...range, min }); }} />
                    <InputNumber aria-label={axisName + ' 最大值'} value={range.max} onChange={(max) => { if (max !== null) edit({ ...range, max }); }} />
                  </>}
                </div>;
              })}
            </div>}

            {(type === 'line' || type === 'area') && (draft.seriesBy.length > 0 || draft.additionalAggregates.length > 0) && (
              <div className="flex items-center gap-2" data-chart-stacked>
                {label('堆叠系列')}
                <Switch aria-label="堆叠系列" checked={draft.stacked} onChange={(stacked) => patch({ stacked })} />
              </div>
            )}

            {(type === 'bar' || type === 'hbar' || type === 'pie') && draft.seriesBy.length === 0 && draft.additionalAggregates.length === 0 ? (() => {
              // 饼图的 single 就是按分类，显示时并成一个选项
              const shown: ChartColorMode = type === 'pie' && draft.colorMode === 'single' ? 'category' : draft.colorMode;
              const options = COLOR_MODE_OPTIONS.filter((o) => o.types.includes(type));
              return (
                <div className="flex flex-col gap-1.5" data-chart-color>
                  {label('配色')}
                  <Segmented size="small" value={shown} options={options.map((o) => ({ value: o.value, label: o.label }))} onChange={(colorMode) => patch({ colorMode: colorMode as ChartColorMode })} />
                  {type !== 'pie' && (draft.colorMode === 'single' || draft.colorMode === 'gradient') ? (
                    <div className="flex items-center gap-2">
                      <span className="text-xs text-text-3 shrink-0">主色</span>
                      <PaletteSwatches size={16} value={draft.color} onChange={(color) => patch({ color: draft.color === color ? null : color })} />
                    </div>
                  ) : null}
                  <span className="text-xs text-text-3">{options.find((o) => o.value === shown)?.hint}{type !== 'pie' && draft.colorMode !== 'category' && draft.colorMode !== 'highlight' ? '；不选主色用主题色，负值统一用危险色' : ''}</span>
                </div>
              );
            })() : null}

            {(type === 'bar' || type === 'hbar' || type === 'pie' || type === 'line' || type === 'area') && groupField && isDateType(fieldValueType(groupField)) ? (
              <span className="text-xs text-text-3">日期分组按时间顺序显示。</span>
            ) : type === 'bar' || type === 'hbar' || type === 'pie' || type === 'line' || type === 'area' ? (
              <>
                <div className="flex flex-col gap-1.5">
                  {label('排序')}
                  <Segmented block size="small" value={draft.sort} options={SORT_OPTIONS} onChange={(sort) => patch({ sort: sort as ChartSort })} />
                </div>
                <div className="flex flex-col gap-1.5">
                  {label('取前 N（留空取前 50）')}
                  <InputNumber min={1} max={200} placeholder="50" value={draft.limit} onChange={(limit) => patch({ limit: typeof limit === 'number' ? limit : null })} />
                </div>
              </>
            ) : null}

            {type === 'table' ? (
              <>
                <div className="flex flex-col gap-1.5">
                  {label('显示字段（不选 = 全部）')}
                  <Select
                    mode="multiple"
                    allowClear
                    maxTagCount="responsive"
                    value={draft.fieldIds}
                    options={fields.map((f) => ({ value: f.id, label: f.name }))}
                    onChange={(fieldIds) => patch({ fieldIds })}
                    placeholder="全部字段"
                  />
                </div>
                <div className="flex flex-col gap-1.5">
                  {label('排序')}
                  <div className="flex gap-2">
                    <Select
                      allowClear
                      placeholder="不排序"
                      value={draft.sortFieldId}
                      options={fields.map((f) => ({ value: f.id, label: f.name }))}
                      onChange={(sortFieldId) => patch({ sortFieldId })}
                      style={{ width: 170 }}
                    />
                    <Segmented size="small" value={draft.sortDir} options={[{ value: 'asc', label: '升序' }, { value: 'desc', label: '降序' }]} onChange={(sortDir) => patch({ sortDir: sortDir as 'asc' | 'desc' })} />
                  </div>
                </div>
                <div className="flex flex-col gap-1.5">
                  {label('条数（留空 10 条，最多 100）')}
                  <InputNumber min={1} max={100} placeholder="10" value={draft.tableLimit} onChange={(tableLimit) => patch({ tableLimit: typeof tableLimit === 'number' ? tableLimit : null })} />
                </div>
              </>
            ) : null}
          </>
        )}
      </div>

      {issue ? <div className="text-xs text-danger pt-2">{issue.message}（{issue.field}）</div> : null}
      <div className="flex items-center justify-between pt-3 mt-2 border-t border-border">
        <Button type="text" danger icon={<DeleteOutlined />} onClick={onDelete}>删除组件</Button>
        <div className="flex items-center gap-2">
          <Button onClick={onClose}>取消</Button>
          <Button type="primary" loading={saving} disabled={!!issue} onClick={() => void save()}>保存</Button>
        </div>
      </div>
    </Drawer>
  );
}

/** 插入汇总项时默认用的函数：数字求和、日期取最早、其他计数 */
function defaultAggFn(f: Table['fields'][number]): string {
  const t = fieldValueType(f);
  if (t === 'number' || t === 'autoNumber') return 'SUM';
  return isDateType(t) ? 'MIN' : 'COUNT';
}

/** 公式框里引用字段的写法：名字唯一且不含方括号时用 [名字]，否则直接写字段 ID */
function fieldRef(f: Table['fields'][number], fields: Table['fields'] = []): string {
  return !/[\[\]]/.test(f.name) && fields.filter((x) => x.name === f.name).length === 1 ? `[${f.name}]` : `{${f.id}}`;
}

/** 抽屉里的预览与服务端同一套算法（src/shared/dashStats.ts） */
function compute(input: { type: WidgetType; source: WidgetSource; rows: RecordItem[]; fields: Table['fields']; timeZone: string }): WidgetData {
  return computeWidgetData(input);
}
