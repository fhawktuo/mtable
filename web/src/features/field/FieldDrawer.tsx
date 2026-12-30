import { useEffect, useRef, useState } from 'react';
import { Alert, App, Button, Drawer, Input, InputNumber, Select, Switch } from 'antd';
import { createField, listAutomations, listTables, updateField, type Automation, type CreateFieldInput, type Field, type FormulaSource, type Table } from '@/api';
import { useUiStore } from '@/store/ui';
import { DisplayFormatSection } from './DisplayFormatSection';
import { CURRENCY_SYMBOL_MAX_SCALARS, NUMBER_FORMATS, NUMBER_FORMAT_LABELS, formatByDisplay, sampleValueOf, trimZeros } from '@/shared/numberFormat';
import { emptyDisplay, hasDisplayAgg, numberDisplayOfDraft, withNumberFormat, type DisplayDraft } from './fieldDraft';
import { TEXT_FORMATS, TEXT_FORMAT_HINTS, TEXT_FORMAT_LABELS } from '@/shared/textFormat';
import { COND_ROLLUP_SOURCE_TYPES, FIELD_TYPE_LABELS, isSelectType, ROLLUP_AGG_LABELS, ROLLUP_AGG_ORDER, rollupAggsForTargetType, type RollupAgg } from '@/shared/fieldMeta';
import { ChoiceEditor } from './ChoiceEditor';
import { FieldTypeGrid } from './FieldTypeGrid';
import { ConditionalFilterEditor } from './ConditionalFilterEditor';
import { saveFormula, showFormula } from './formulaModel';
import { FormulaFunctionReference } from './FormulaFunctionReference';
import { BUTTON_COLORS, BUTTON_COLOR_LABELS, condFilterFromDraft, condFilterIssue, condFilterToDraft, draftFromField, draftOptions, emptyDraft, newChoice, validateDraft, type FieldDraft } from './fieldDraft';

type NamedSource = FormulaSource & { name: string; draftFilter: ReturnType<typeof condFilterToDraft> };

// 只比较保存时会写回的配置。调整列位置、刷新时间戳等不影响当前草稿。
function fieldSettings(field: Field | null) {
  return field && JSON.stringify([field.name, field.type, field.options, field.isRequired, field.isUnique, field.description]);
}

/** 字段抽屉（右侧 416px）：新建 / 编辑字段 */
export function FieldDrawer({ table, onSaved }: { table: Table; onSaved: (field: Field) => Promise<void> }) {
  const { message } = App.useApp();
  const { fieldDrawer, closeFieldDrawer } = useUiStore();
  const field = fieldDrawer.fieldId ? table.fields.find((f) => f.id === fieldDrawer.fieldId) ?? null : null;
  const editing = fieldDrawer.mode === 'edit' && field !== null;
  const missing = fieldDrawer.mode === 'edit' && !field;
  const [originalSettings, setOriginalSettings] = useState<string | null>(null);
  const changed = editing && originalSettings !== null && originalSettings !== fieldSettings(field);
  const [draft, setDraft] = useState<FieldDraft>(emptyDraft);
  const [namedSources, setNamedSources] = useState<NamedSource[]>([]);
  const [saving, setSaving] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const configRef = useRef<HTMLDivElement>(null);
  const validationIssue = submitted ? validateDraft(draft) : null;
  // 按钮要绑定的自动化：同一个数据空间下的（只在抽屉打开且类型是按钮时取）
  const [automations, setAutomations] = useState<Automation[]>([]);
  useEffect(() => {
    if (!fieldDrawer.open || draft.type !== 'button') return;
    const ctl = new AbortController();
    listAutomations(table.baseId, ctl.signal).then((res) => setAutomations(res.items)).catch(() => undefined);
    return () => ctl.abort();
  }, [fieldDrawer.open, draft.type, table.baseId]);
  // link 的目标表 / rollup / conditionalRollup 要引用的目标表：同一个数据空间下的表（只在抽屉打开且类型是关联 / 汇总时取）
  const [tables, setTables] = useState<Table[]>([]);
  useEffect(() => {
    if (!fieldDrawer.open || (draft.type !== 'link' && draft.type !== 'rollup' && draft.type !== 'formula' && draft.type !== 'conditionalRollup')) return;
    const ctl = new AbortController();
    listTables(table.baseId, ctl.signal).then((res) => setTables(res.items)).catch(() => undefined);
    return () => ctl.abort();
  }, [fieldDrawer.open, draft.type, table.baseId]);
  const linkLocked = editing; // 合同 §1.1：link 的目标表与方向建好后不可改（后端 400，前端直接禁用）
  const sourceLink = table.fields.find((f) => f.id === draft.linkSourceFieldId && f.type === 'link');
  const filterTarget = tables.find((t) => t.id === draft.linkTargetTableId);
  const filterTargets = (filterTarget?.fields ?? []).filter((f) => f.type === 'link' && !f.invalidated &&
    f.options?.tableId === sourceLink?.options?.tableId && !!sourceLink);
  const rollupLocked = editing; // 合同 §2.1：rollup 的链路与聚合方式建好后同样不可改
  const condLocked = editing; // 已有字段锁定目标表、被汇总字段和聚合方式，筛选可调整。
  const nestedCondFilter = editing && field?.type === 'conditionalRollup' && field.options?.filter
    && 'children' in field.options.filter && field.options.filter.children.some((node) => 'children' in node);

  const loadDraft = () => {
    setSubmitted(false);
    setOriginalSettings(fieldSettings(field));
    const next = field ? draftFromField(field) : emptyDraft(fieldDrawer.presetType);
    if (next.type === 'formula') next.formulaExpression = showFormula(next.formulaExpression, table.fields);
    setDraft(next);
    setNamedSources(Object.entries(field?.options?.sources ?? {}).map(([name, source]) => ({
      name, ...source, draftFilter: condFilterToDraft(source.filter),
    })));
  };
  useEffect(() => {
    if (fieldDrawer.open) loadDraft();
    // 同一张表的 SSE 重取会替换整个 fields 数组，只有重新打开或换目标才初始化。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fieldDrawer.open, fieldDrawer.mode, fieldDrawer.fieldId, fieldDrawer.presetType, table.id]);

  const close = () => {
    if (!saving) closeFieldDrawer();
  };

  const save = async () => {
    if (saving || changed || missing) return;
    const issue = validateDraft(draft);
    if (issue) {
      setSubmitted(true);
      if (configRef.current) configRef.current.scrollTop = 0;
      if (issue.field === 'name') document.getElementById('field-drawer-name')?.focus();
      return;
    }
    if (['conditionalRollup','formula'].includes(draft.type) && draft.condTargetTableId && !nestedCondFilter) {
      const targetFields = tables.find((t) => t.id === draft.condTargetTableId)?.fields ?? [];
      const condIssue = condFilterIssue(draft.condFilter, targetFields);
      if (condIssue) {
        message.warning(condIssue);
        return;
      }
    }
    const condTargetFields = draft.condTargetTableId ? tables.find((t) => t.id === draft.condTargetTableId)?.fields ?? [] : [];
    const formula = draft.type === 'formula' ? saveFormula(draft.formulaExpression, table.fields) : null;
    if (formula?.error) {
      message.warning(formula.error);
      return;
    }
    const options = draftOptions(formula ? { ...draft, formulaExpression: formula.expression } : draft, condTargetFields);
    if (formula && options && namedSources.length > 0) {
      const names = namedSources.map(({ name }) => name.trim());
      if (new Set(names).size !== names.length || namedSources.some(({ tableId, targetFieldId }, index) => !names[index] || !tableId || !targetFieldId)) {
        message.warning('请为每组条件聚合填写不同的名称、来源表和字段');
        return;
      }
      const sources: [string, FormulaSource][] = [];
      for (const { name, tableId, targetFieldId, filter, draftFilter } of namedSources) {
        const fields = tables.find((item) => item.id === tableId)?.fields ?? [];
        const nested = filter?.children.some((node) => 'children' in node);
        const issue = nested ? null : condFilterIssue(draftFilter, fields);
        if (issue) { message.warning(name.trim() + ' · ' + issue); return; }
        sources.push([name.trim(), { tableId, targetFieldId, filter: nested ? filter : condFilterFromDraft(draftFilter, fields) }]);
      }
      options.sources = Object.fromEntries(sources);
    }
    // 当前编辑器只展示平铺规则，保留已有嵌套筛选，避免改名时丢失分组。
    if (options?.source && field?.options?.source?.filter?.children.some(n=>'children' in n) && options.source.tableId===field.options.source.tableId) options.source.filter=field.options.source.filter;
    if (nestedCondFilter && options) options.filter = field!.options!.filter;
    const payload: CreateFieldInput = {
      name: draft.name.trim(),
      type: draft.type,
      options,
      isRequired: draft.isRequired && !['createdBy', 'updatedBy', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula'].includes(draft.type),
      isUnique: draft.isUnique && !['createdBy', 'updatedBy', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula', 'collaborator', 'autoNumber', 'createdAt', 'updatedAt'].includes(draft.type),
      description: draft.description.trim() || null,
    };
    setSaving(true);
    try {
      let saved: Field;
      if (editing && field) {
        const { type: _type, ...rest } = payload;
        saved = await updateField(field.id, rest);
      } else {
        saved = await createField(table.id, payload);
      }
      await onSaved(saved);
      message.success(editing ? '字段已更新' : '字段已创建');
      closeFieldDrawer();
    } catch (err) {
      message.error(`保存失败：${(err as Error).message}`);
    } finally {
      setSaving(false);
    }
  };

  const existingIds = new Set((field?.options?.choices ?? []).map((c) => c.id));

  // rollup 表单的数据源：本表 link 字段 → 目标表 → 目标表原值字段 → 按类型可用的 agg（合同 §2.1）
  const linkFieldOptions = table.fields
    .filter((f) => f.type === 'link')
    .map((f) => ({ value: f.id, label: f.name, disabled: f.invalidated === true }));
  const rollupLink = table.fields.find((f) => f.id === draft.rollupLinkFieldId && f.type === 'link') ?? null;
  const rollupTargetTableId = rollupLink && typeof rollupLink.options?.tableId === 'string' ? rollupLink.options.tableId : null;
  const rollupTargetTable = tables.find((t) => t.id === rollupTargetTableId) ?? null;
  const rollupTargetCandidates = (rollupTargetTable?.fields ?? [])
    .filter((f) => rollupAggsForTargetType(f.type).length > 0)
    .map((f) => ({ value: f.id, label: `${f.name}（${FIELD_TYPE_LABELS[f.type]}）` }));
  const rollupTargetField = rollupTargetTable?.fields.find((f) => f.id === draft.rollupTargetFieldId) ?? null;
  const rollupAllowedAggs = rollupTargetField ? rollupAggsForTargetType(rollupTargetField.type) : [];
  const rollupAggOptions = ROLLUP_AGG_ORDER.map((agg) => ({ value: agg, label: ROLLUP_AGG_LABELS[agg], disabled: !rollupAllowedAggs.includes(agg) }));

  // conditionalRollup 表单的数据源：直接选目标表（不能是本表）→ 原值字段 → 按类型可用的 agg（合同 §3）
  const condTargetTable = tables.find((t) => t.id === draft.condTargetTableId) ?? null;
  const condTargetCandidates = (condTargetTable?.fields ?? [])
    .filter((f) => (COND_ROLLUP_SOURCE_TYPES as readonly string[]).includes(f.type))
    .map((f) => ({ value: f.id, label: `${f.name}（${FIELD_TYPE_LABELS[f.type]}）` }));
  const condTargetField = condTargetTable?.fields.find((f) => f.id === draft.condTargetFieldId) ?? null;
  const condAllowedAggs = condTargetField ? rollupAggsForTargetType(condTargetField.type) : [];
  const condAggOptions = ROLLUP_AGG_ORDER.map((agg) => ({ value: agg, label: ROLLUP_AGG_LABELS[agg], disabled: !condAllowedAggs.includes(agg) }));

  // 存量汇总字段可能带非法 display（日期类被汇总字段的 min / max 配了数字格式，后端与 mock 已拒绝）：
  // 目标字段就绪后按目标类型清掉，避免保存 400（合同 F1 §3）。正常草稿在这个状态下 display 本就是空的，
  // 这里只兜存量载入。
  useEffect(() => {
    if (!fieldDrawer.open || !draft.display.format) return;
    if (draft.type === 'rollup' && !hasDisplayAgg(draft.rollupAgg, rollupTargetField?.type)) {
      setDraft((d) => ({ ...d, display: emptyDisplay() }));
    } else if (draft.type === 'conditionalRollup' && !hasDisplayAgg(draft.condAgg, condTargetField?.type)) {
      setDraft((d) => ({ ...d, display: emptyDisplay() }));
    }
  }, [fieldDrawer.open, draft.type, draft.display.format, draft.rollupAgg, draft.condAgg, rollupTargetField, condTargetField]);
  // 数字区块的实时样例：随格式、符号、满值、小数位一起变（如 0.125 → 12.5%）
  const numberSampleDisplay = numberDisplayOfDraft(draft.numberFormat, draft.precision);
  const numberSample = sampleValueOf(numberSampleDisplay);

  return (
    <Drawer
      open={fieldDrawer.open}
      onClose={close}
      size="min(440px, 100vw)"
      placement="right"
      mask={false}
      destroyOnHidden
      title={editing ? `编辑字段：${field.name}` : missing ? '字段不可用' : '新建字段'}
      className="shadow-drawer"
      styles={{ body: { padding: 16, display: 'flex', flexDirection: 'column' } }}
    >
      <div ref={configRef} className="flex flex-col gap-5 flex-1 min-h-0 overflow-auto pr-1" data-field-config>
        {missing && <Alert type="warning" showIcon title="字段已删除或不可访问，无法保存。请先复制需要保留的草稿。" />}
        {changed && <Alert type="warning" showIcon title="该字段已在别处修改。重新载入会放弃当前草稿，请先复制需要保留的内容。"
          action={<Button size="small" onClick={loadDraft} data-field-reload>重新载入</Button>} />}
        {validationIssue && <Alert type="error" showIcon title={validationIssue.message} />}
        <div>
          <label className="mt-config-label" htmlFor="field-drawer-name">字段名称</label>
          <Input
            id="field-drawer-name"
            value={draft.name}
            maxLength={100}
            placeholder={editing ? '' : '例如：金额、状态'}
            onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
            onPressEnter={() => void save()}
          />
        </div>

        <div>
          <div className="mt-config-label">字段类型</div>
          <FieldTypeGrid value={draft.type} onChange={(t) => setDraft((d) => ({ ...d, type: t }))} disabled={editing} />
        </div>
        {(draft.type === 'link' || draft.type === 'rollup' || draft.type === 'conditionalRollup') && (
          <div data-field-preview aria-live="polite">
            <div className="text-xs font-medium text-text-3">配置预览</div>
            <div className="flex flex-wrap items-center gap-1.5 mt-2">
              <span data-field-chip>{draft.type === 'link' ? '关联' : draft.type === 'rollup' ? '关联汇总' : '条件汇总'}</span>
              <span data-field-step><span aria-hidden="true">→</span><span data-field-chip>{draft.type === 'link' ? filterTarget?.name ?? '选择目标表' : draft.type === 'rollup' ? rollupLink?.name ?? '选择关联字段' : condTargetTable?.name ?? '选择目标表'}</span></span>
              {draft.type !== 'link' && <>
                <span data-field-step><span aria-hidden="true">→</span><span data-field-chip>{(draft.type === 'rollup' ? rollupTargetField : condTargetField)?.name ?? '选择字段'}</span></span>
                <span data-field-step><span aria-hidden="true">→</span><span data-field-chip>{draft.type === 'rollup' ? draft.rollupAgg ? ROLLUP_AGG_LABELS[draft.rollupAgg] : '选择聚合方式' : draft.condAgg ? ROLLUP_AGG_LABELS[draft.condAgg] : '选择聚合方式'}</span></span>
              </>}
            </div>
          </div>
        )}
        {draft.type === 'formula' && (
          <div className="flex flex-col gap-2">
            <label className="mt-config-label" htmlFor="formula-expression">公式</label>
            <Input.TextArea id="formula-expression" rows={4} value={draft.formulaExpression}
              placeholder="[单价] * [数量]" onChange={(e) => setDraft((d) => ({ ...d, formulaExpression: e.target.value }))} />
            <Select showSearch optionFilterProp="label" value={undefined} placeholder="插入字段"
              options={table.fields.filter((f) => f.id !== field?.id && !['link', 'attachment', 'button'].includes(f.type))
                .map((f) => ({ value: f.id, label: f.name }))}
              onChange={(id) => {
                const f = table.fields.find((item) => item.id === id);
                if (f) setDraft((d) => ({ ...d, formulaExpression: d.formulaExpression + showFormula(`{${f.id}}`, table.fields) }));
              }} />
            <label className="mt-config-label">结果类型</label>
            <Select value={draft.formulaResultType} options={[
              { value: 'number', label: '数字' }, { value: 'text', label: '文本' },
              { value: 'boolean', label: '布尔值' }, { value: 'date', label: '日期' },
            ]} onChange={(formulaResultType) => setDraft((d) => ({ ...d, formulaResultType }))} />
            {(/(COUNTIF|SUMIF|AVERAGEIF)\s*\(/i.test(draft.formulaExpression) || draft.condTargetTableId) && <>
              <label className="mt-config-label">默认条件聚合来源</label>
              <Select showSearch={{optionFilterProp:'label'}} allowClear value={draft.condTargetTableId ?? undefined} placeholder="选择来源表"
                options={tables.filter(t=>t.id!==table.id).map(t=>({value:t.id,label:t.name}))}
                onChange={id=>setDraft(d=>({...d,condTargetTableId:id ?? null,condTargetFieldId:null,condFilter:{conj:'and',rules:[]}}))}/>
              <Select showSearch={{optionFilterProp:'label'}} value={draft.condTargetFieldId ?? undefined} placeholder="选择聚合字段" options={condTargetCandidates}
                onChange={id=>setDraft(d=>({...d,condTargetFieldId:id}))}/>
              {condTargetTable && (field?.options?.source?.filter?.children.some(n=>'children' in n) && draft.condTargetTableId===field.options.source.tableId ? <p>保存时将保留已有嵌套筛选。</p> :
                <ConditionalFilterEditor targetFields={condTargetTable.fields} ownFields={table.fields} ownTableId={table.id} draft={draft.condFilter} onChange={condFilter=>setDraft(d=>({...d,condFilter}))}/>)}
            </>}
            {namedSources.map((source, index) => {
              const target = tables.find((item) => item.id === source.tableId);
              const update = (patch: Partial<NamedSource>) => setNamedSources((items) =>
                items.map((item, i) => i === index ? { ...item, ...patch } : item));
              return <div key={index} className="flex flex-col gap-2 rounded border border-line p-2">
                <div className="flex items-center gap-2">
                  <Input aria-label="来源名称" value={source.name} maxLength={40} onChange={(event) => update({ name: event.target.value })} />
                  <Button size="small" danger onClick={() => setNamedSources((items) => items.filter((_, i) => i !== index))}>移除来源</Button>
                </div>
                <Select aria-label="命名来源表" showSearch optionFilterProp="label" placeholder="选择来源表"
                  value={source.tableId || undefined} options={tables.filter((item) => item.id !== table.id).map((item) => ({ value: item.id, label: item.name }))}
                  onChange={(tableId) => update({ tableId, targetFieldId: '', filter: null, draftFilter: condFilterToDraft(null) })} />
                <Select aria-label="命名来源聚合字段" showSearch optionFilterProp="label" placeholder="选择聚合字段"
                  value={source.targetFieldId || undefined} options={target?.fields.filter((field) => COND_ROLLUP_SOURCE_TYPES.includes(field.type))
                    .map((field) => ({ value: field.id, label: field.name }))}
                  onChange={(targetFieldId) => update({ targetFieldId })} />
                {target && (source.filter?.children.some((node) => 'children' in node)
                  ? <span className="text-xs text-text-3">保存时保留已有嵌套筛选。</span>
                  : <ConditionalFilterEditor targetFields={target.fields} ownFields={table.fields} ownTableId={table.id}
                    draft={source.draftFilter} onChange={(draftFilter) => update({ draftFilter })} />)}
              </div>;
            })}
            <div className="flex items-center gap-2">
              <Button size="small" disabled={namedSources.length >= 8} onClick={() => setNamedSources((items) =>
                [...items, { name: '', tableId: '', targetFieldId: '', draftFilter: condFilterToDraft(null) }])}>添加命名来源</Button>
              {namedSources.length > 0 && <code className="text-xs text-text-3">SUMIF("来源名称")</code>}
            </div>
            <FormulaFunctionReference expression={draft.formulaExpression} onExpressionChange={(formulaExpression) => setDraft((d) => ({ ...d, formulaExpression }))} />
          </div>
        )}
        {draft.type === 'formula' && draft.formulaResultType === 'number' && (
          <DisplayFormatSection draft={draft.display} onChange={(display: DisplayDraft) => setDraft((d) => ({ ...d, display }))} />
        )}
        {draft.type === 'number' && (
          <div className="flex flex-col gap-3" data-number-format-block>
            <div>
              <div className="text-xs text-text-3 mb-1.5">格式</div>
              <Select
                value={draft.numberFormat.format}
                options={NUMBER_FORMATS.map((f) => ({ value: f, label: NUMBER_FORMAT_LABELS[f] }))}
                data-number-format
                onChange={(numberFormat) => setDraft((d) => withNumberFormat(d, numberFormat))}
                style={{ width: '100%' }}
              />
            </div>
            {draft.numberFormat.format === 'currency' && (
              <div>
                <div className="text-xs text-text-3 mb-1.5">符号</div>
                <Input
                  value={draft.numberFormat.symbol}
                  maxLength={CURRENCY_SYMBOL_MAX_SCALARS * 2}
                  data-number-symbol
                  onChange={(e) => setDraft((d) => ({ ...d, numberFormat: { ...d.numberFormat, symbol: e.target.value } }))}
                />
              </div>
            )}
            {(draft.numberFormat.format === 'progress' || draft.numberFormat.format === 'rating') && (
              <div>
                <div className="text-xs text-text-3 mb-1.5">{draft.numberFormat.format === 'progress' ? '满值' : '满分'}</div>
                <InputNumber
                  min={draft.numberFormat.format === 'rating' ? 1 : undefined}
                  max={draft.numberFormat.format === 'rating' ? 10 : undefined}
                  precision={draft.numberFormat.format === 'rating' ? 0 : undefined}
                  value={draft.numberFormat.max}
                  data-number-max
                  onChange={(v) => setDraft((d) => ({ ...d, numberFormat: { ...d.numberFormat, max: typeof v === 'number' ? v : null } }))}
                  style={{ width: 120 }}
                />
              </div>
            )}
            <div>
              <div className="text-xs text-text-3 mb-1.5">小数位数</div>
              <InputNumber min={0} max={8} precision={0} value={draft.precision} data-number-precision onChange={(v) => setDraft((d) => ({ ...d, precision: typeof v === 'number' ? v : 2 }))} style={{ width: 120 }} />
            </div>
            <div className="text-xs text-text-3" data-number-sample>样例：{trimZeros(String(numberSample))} → {formatByDisplay(numberSampleDisplay, numberSample)}</div>
          </div>
        )}
        {draft.type === 'singleLineText' && (
          <div className="flex flex-col gap-2" data-text-format-block>
            <div>
              <div className="text-xs text-text-3 mb-1.5">格式</div>
              <Select
                value={draft.textFormat}
                options={TEXT_FORMATS.map((f) => ({ value: f, label: TEXT_FORMAT_LABELS[f] }))}
                data-text-format
                onChange={(textFormat) => setDraft((d) => ({ ...d, textFormat }))}
                style={{ width: '100%' }}
              />
            </div>
            {draft.textFormat !== 'plain' && (
              <div className="text-xs text-text-3" data-text-format-hint>
                {TEXT_FORMAT_HINTS[draft.textFormat]}。
                {editing && ' 已有值都要符合新格式才能切换；不符合时会指出条数与记录，数据不会被改动。切回「文本」只放宽校验，历史值原样保留。'}
              </div>
            )}
          </div>
        )}

        {isSelectType(draft.type) && (
          <div>
            <div className="text-xs text-text-3 mb-1.5">选项</div>
            <ChoiceEditor
              choices={draft.choices}
              existingIds={existingIds}
              onChange={(choices) => setDraft((d) => ({ ...d, choices }))}
            />
            {draft.choices.length === 0 && (
              <Button size="small" type="link" className="px-0 mt-1" onClick={() => setDraft((d) => ({ ...d, choices: [newChoice(0)] }))}>
                添加第一个选项
              </Button>
            )}
          </div>
        )}

        {draft.type === 'button' && (
          <>
            <div>
              <div className="text-xs text-text-3 mb-1.5">按钮文字</div>
              <Input
                value={draft.buttonLabel}
                maxLength={20}
                placeholder="例如：完成、退款、发货"
                data-button-label
                onChange={(e) => setDraft((d) => ({ ...d, buttonLabel: e.target.value }))}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">颜色</div>
              <Select
                value={draft.buttonColor}
                options={BUTTON_COLORS.map((c) => ({ value: c, label: BUTTON_COLOR_LABELS[c] }))}
                onChange={(v) => setDraft((d) => ({ ...d, buttonColor: v }))}
                style={{ width: 120 }}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">点击时运行</div>
              <Select
                showSearch
                allowClear
                optionFilterProp="label"
                value={draft.automationId ?? undefined}
                options={automations.map((a) => ({ value: a.id, label: a.name }))}
                placeholder="选择这个数据空间里的自动化"
                data-button-automation
                onChange={(v) => setDraft((d) => ({ ...d, automationId: v ?? null }))}
                notFoundContent={<span className="text-xs text-text-3">还没有自动化：先在左侧「自动化」里建一个（触发器选「按钮被点击」）</span>}
              />
              {automations.length > 0 && (
                <div className="text-xs text-text-4 mt-1">自动化要已发布并启用，点击才会运行。</div>
              )}
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">点击前确认</div>
              <Input
                value={draft.buttonConfirm}
                maxLength={200}
                placeholder="可选，例如：确定要标记完成吗？"
                onChange={(e) => setDraft((d) => ({ ...d, buttonConfirm: e.target.value }))}
              />
            </div>
          </>
        )}

        {draft.type === 'attachment' && (
          <div className="text-xs text-text-3 leading-5">
            附件在记录抽屉里上传：单个最大 200 MB，一格最多 20 个；不能筛选、排序、分组，也不会进对外表单。
          </div>
        )}

        {draft.type === 'collaborator' && (
          <label className="flex items-center justify-between">允许选择多名成员
            <Switch checked={draft.memberMultiple} onChange={(memberMultiple) => setDraft((d) => ({ ...d, memberMultiple }))} />
          </label>
        )}
        {draft.type === 'link' && (
          <>
            <div>
              <div className="text-xs text-text-3 mb-1.5">目标表</div>
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.linkTargetTableId ?? undefined}
                options={tables
                  .filter((t) => !(draft.linkBidirectional && t.id === table.id))
                  .map((t) => ({ value: t.id, label: t.name }))}
                placeholder="选择同一个数据空间里的表"
                data-link-target
                disabled={linkLocked}
                onChange={(v) => setDraft((d) => ({ ...d, linkTargetTableId: v ?? null, linkTargetFieldId: null }))}
                notFoundContent={<span className="text-xs text-text-3">这个数据空间里还没有别的表{draft.linkBidirectional ? '（双向关联不能指向本表）' : ''}</span>}
              />
            </div>
            <div className="flex items-start justify-between">
              <div>
                <div className="text-sm text-text">双向关联</div>
                <div className="text-xs text-text-3 mt-0.5">开启后会在对方表自动建一个反向字段（默认名 = 本表名，可改名）；删除任意一端时，对端会变成单向关联。</div>
              </div>
              <Switch
                checked={draft.linkBidirectional}
                disabled={linkLocked}
                data-link-bidirectional
                onChange={(v) => {
                  setDraft((d) => ({ ...d, linkBidirectional: v, linkTargetTableId: v && d.linkTargetTableId === table.id ? null : d.linkTargetTableId }));
                }}
              />
            </div>
            <div>
              <div className="text-sm text-text">筛选可关联的记录</div>
              <div className="text-xs text-text-3 mt-0.5 mb-2">根据当前记录的另一个关联字段缩小候选范围。上级未选择时不显示候选。</div>
              <Switch checked={draft.linkSourceFieldId !== null} disabled={!draft.linkTargetTableId}
                onChange={(enabled) => setDraft((d) => ({ ...d, linkSourceFieldId: enabled ? '' : null, linkTargetFieldId: null }))} />
              {draft.linkSourceFieldId !== null && (
                <div className="flex flex-col gap-2 mt-2">
                  <Select showSearch optionFilterProp="label" placeholder="选择当前表的上级关联字段"
                    value={draft.linkSourceFieldId || undefined}
                    options={table.fields.filter((f) => f.type === 'link' && !f.invalidated && f.id !== field?.id)
                      .map((f) => ({ value: f.id, label: f.name }))}
                    onChange={(v) => setDraft((d) => ({ ...d, linkSourceFieldId: v, linkTargetFieldId: null }))} />
                  <Select showSearch optionFilterProp="label" placeholder="选择目标表中指向同一张表的关联字段"
                    disabled={!sourceLink} value={draft.linkTargetFieldId ?? undefined}
                    options={filterTargets.map((f) => ({ value: f.id, label: f.name }))}
                    onChange={(v) => setDraft((d) => ({ ...d, linkTargetFieldId: v }))} />
                  <div className="text-xs text-text-4">候选记录须与上级字段至少关联一条相同记录。此设置只影响选择列表。</div>
                </div>
              )}
            </div>
            <div className="flex items-start justify-between">
              <div>
                <div className="text-sm text-text">允许关联多条记录</div>
                <div className="text-xs text-text-3 mt-0.5">关闭后，每条记录最多关联一条；已有多条关联时需先清理。</div>
              </div>
              <Switch
                checked={draft.linkMultiple}
                data-link-multiple
                onChange={(v) => setDraft((d) => ({ ...d, linkMultiple: v }))}
              />
            </div>
            {linkLocked && (
              <div className="text-xs text-text-3" data-link-locked>
                目标表与双向方向不能修改；单条 / 多条设置可以调整。
              </div>
            )}
            {editing && field?.invalidated && (
              <Alert
                type="warning"
                showIcon
                title="目标表已删除，该字段已失效"
                description="值恒为空，不能写入；目标表从回收站恢复后字段自动复活。"
                data-link-invalidated
              />
            )}
            <div className="text-xs text-text-3 leading-5">
              格子里存目标记录；单条关联保存一条引用，多条关联保存引用清单。导入时按目标记录的主字段名称匹配。
            </div>
          </>
        )}

        {draft.type === 'rollup' && (
          <>
            <div>
              <div className="text-xs text-text-3 mb-1.5">关联字段</div>
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.rollupLinkFieldId ?? undefined}
                options={linkFieldOptions}
                placeholder="选择本表的关联字段"
                data-rollup-link
                disabled={rollupLocked}
                onChange={(v) => setDraft((d) => ({ ...d, rollupLinkFieldId: v ?? null, rollupTargetFieldId: null, rollupAgg: null }))}
                notFoundContent={<span className="text-xs text-text-3">这张表还没有关联字段：先建一个「关联」字段</span>}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">被汇总字段</div>
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.rollupTargetFieldId ?? undefined}
                options={rollupTargetCandidates}
                placeholder={rollupLink ? '选择目标表里的原值字段' : '先选上面的关联字段'}
                data-rollup-target
                disabled={rollupLocked || !rollupLink}
                onChange={(v) => {
                  const next = rollupTargetTable?.fields.find((f) => f.id === v);
                  const allowed = next ? rollupAggsForTargetType(next.type) : [];
                  setDraft((d) => {
                    const agg = d.rollupAgg && allowed.includes(d.rollupAgg) ? d.rollupAgg : null;
                    // 日期类目标的 min / max 没有数值 display：换被汇总字段时一并清掉（合同 F1 §3）
                    return { ...d, rollupTargetFieldId: (v as string | null) ?? null, rollupAgg: agg, display: hasDisplayAgg(agg, next?.type) ? d.display : emptyDisplay() };
                  });
                }}
                notFoundContent={<span className="text-xs text-text-3">目标表里没有能被汇总的原值字段（关联 / 汇总 / 附件 / 按钮除外）</span>}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">聚合方式</div>
              <Select
                value={draft.rollupAgg ?? undefined}
                options={rollupAggOptions}
                placeholder={rollupTargetField ? '选择聚合方式' : '先选被汇总字段'}
                data-rollup-agg
                disabled={rollupLocked || !rollupTargetField}
                onChange={(v) => setDraft((d) => {
                  const agg = (v as RollupAgg | undefined) ?? null;
                  return { ...d, rollupAgg: agg, display: hasDisplayAgg(agg, rollupTargetField?.type) ? d.display : emptyDisplay() };
                })}
              />
              {rollupTargetField && (
                <div className="text-xs text-text-4 mt-1">按「{FIELD_TYPE_LABELS[rollupTargetField.type]}」字段可用的聚合方式过滤，不匹配的置灰。</div>
              )}
            </div>
            {rollupTargetField && hasDisplayAgg(draft.rollupAgg, rollupTargetField.type) && (
              <DisplayFormatSection draft={draft.display} source={rollupTargetField} onChange={(display: DisplayDraft) => setDraft((d) => ({ ...d, display }))} />
            )}
            {rollupLocked && (
              <div className="text-xs text-text-3" data-rollup-locked>
                汇总的关联字段、被汇总字段与聚合方式不能修改，要调整请删除后重建。
              </div>
            )}
            {editing && field?.invalidated && (
              <Alert
                type="warning"
                showIcon
                title="汇总引用的表或字段已失效"
                description="当前值为空。请检查关联字段、汇总目标和筛选条件，恢复缺失的表或字段。"
                data-rollup-invalidated
              />
            )}
            <div className="text-xs text-text-3 leading-5">
              格子里的值由关联记录现算，只读；agg=「查找引用」时列出被汇总字段的值（最多 100 个）。不能筛选、排序、分组，也不能导入。
            </div>
          </>
        )}

        {draft.type === 'conditionalRollup' && (
          <>
            <div>
              <div className="text-xs text-text-3 mb-1.5">目标表</div>
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.condTargetTableId ?? undefined}
                options={tables.filter((t) => t.id !== table.id).map((t) => ({ value: t.id, label: t.name }))}
                placeholder="选择同一个数据空间里的表"
                data-cond-target
                disabled={condLocked}
                onChange={(v) => setDraft((d) => ({ ...d, condTargetTableId: v ?? null, condTargetFieldId: null, condAgg: null, condFilter: { conj: 'and', rules: [] } }))}
                notFoundContent={<span className="text-xs text-text-3">这个数据空间里还没有别的表</span>}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">被汇总字段</div>
              <Select
                showSearch
                optionFilterProp="label"
                value={draft.condTargetFieldId ?? undefined}
                options={condTargetCandidates}
                placeholder={condTargetTable ? '选择目标表里的原值字段' : '先选上面的目标表'}
                data-cond-target-field
                disabled={condLocked || !condTargetTable}
                onChange={(v) => {
                  const next = condTargetTable?.fields.find((f) => f.id === v);
                  const allowed = next ? rollupAggsForTargetType(next.type) : [];
                  setDraft((d) => {
                    const agg = d.condAgg && allowed.includes(d.condAgg) ? d.condAgg : null;
                    // 日期类目标的 min / max 没有数值 display：换被汇总字段时一并清掉（合同 F1 §3）
                    return { ...d, condTargetFieldId: (v as string | null) ?? null, condAgg: agg, display: hasDisplayAgg(agg, next?.type) ? d.display : emptyDisplay() };
                  });
                }}
                notFoundContent={<span className="text-xs text-text-3">目标表里没有能被汇总的原值字段（关联 / 汇总 / 附件 / 按钮除外）</span>}
              />
            </div>
            <div>
              <div className="text-xs text-text-3 mb-1.5">聚合方式</div>
              <Select
                value={draft.condAgg ?? undefined}
                options={condAggOptions}
                placeholder={condTargetField ? '选择聚合方式' : '先选被汇总字段'}
                data-cond-agg
                disabled={condLocked || !condTargetField}
                onChange={(v) => setDraft((d) => {
                  const agg = (v as RollupAgg | undefined) ?? null;
                  return { ...d, condAgg: agg, display: hasDisplayAgg(agg, condTargetField?.type) ? d.display : emptyDisplay() };
                })}
              />
              {condTargetField && (
                <div className="text-xs text-text-4 mt-1">按「{FIELD_TYPE_LABELS[condTargetField.type]}」字段可用的聚合方式过滤，不匹配的置灰。</div>
              )}
            </div>
            {condTargetField && hasDisplayAgg(draft.condAgg, condTargetField.type) && (
              <DisplayFormatSection draft={draft.display} source={condTargetField} onChange={(display: DisplayDraft) => setDraft((d) => ({ ...d, display }))} />
            )}
            <div>
              <div className="text-xs text-text-3 mb-1.5">筛选条件（可选）</div>
              {nestedCondFilter ? (
                <div className="text-xs text-text-3">此筛选包含嵌套条件，请通过 API 修改。保存其他字段设置会保留原筛选。</div>
              ) : condTargetTable ? (
                <ConditionalFilterEditor
                  targetFields={condTargetTable.fields}
                  ownFields={table.fields}
                  ownTableId={table.id}
                  draft={draft.condFilter}
                  onChange={(condFilter) => setDraft((d) => ({ ...d, condFilter }))}
                />
              ) : (
                <div className="text-xs text-text-3">先选目标表再配筛选。</div>
              )}
            </div>
            {condLocked && (
              <div className="text-xs text-text-3" data-cond-locked>
                目标表、被汇总字段和聚合方式建好后不能修改，筛选条件可以调整。
              </div>
            )}
            {editing && field?.invalidated && (
              <Alert
                type="warning"
                showIcon
                title="条件汇总引用的表或字段已失效"
                description="当前值为空。请恢复缺失的表或字段，或调整失效的筛选条件。"
                data-cond-invalidated
              />
            )}
            <div className="text-xs text-text-3 leading-5">
              对目标表中满足筛选的记录实时聚合。目标表的关联指向本表时，选择「本行记录」即可反向汇总。
            </div>
          </>
        )}

        {!['createdBy', 'updatedBy', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula'].includes(draft.type) && (
        <div className="flex items-center justify-between">
          <div>
            <div className="text-sm text-text">必填</div>
            <div className="text-xs text-text-3">记录中该字段不能为空</div>
          </div>
          <Switch aria-label="必填" checked={draft.isRequired} onChange={(v) => setDraft((d) => ({ ...d, isRequired: v }))} />
        </div>
        )}

        {!['createdBy', 'updatedBy', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula', 'collaborator', 'autoNumber', 'createdAt', 'updatedAt'].includes(draft.type) && (
          <div className="flex items-center justify-between">
            <div>
              <div className="text-sm text-text">唯一值</div>
              <div className="text-xs text-text-3">同一张表中，非空值不能重复</div>
            </div>
            <Switch aria-label="唯一值" checked={draft.isUnique} onChange={(v) => setDraft((d) => ({ ...d, isUnique: v }))} />
          </div>
        )}

        <div>
          <div className="mt-config-label">字段描述</div>
          <Input.TextArea
            value={draft.description}
            rows={3}
            maxLength={500}
            placeholder="可选，说明这个字段的用途"
            onChange={(e) => setDraft((d) => ({ ...d, description: e.target.value }))}
          />
        </div>
      </div>

      <div className="flex items-center justify-between pt-3 mt-3 border-t border-border">
        <span className="text-xs text-text-3">{FIELD_TYPE_LABELS[draft.type]}</span>
        <div className="flex items-center gap-2">
          <Button onClick={close} disabled={saving}>取消</Button>
          <Button type="primary" loading={saving} disabled={missing || changed} onClick={() => void save()}>{fieldDrawer.mode === 'edit' ? '保存' : '创建字段'}</Button>
        </div>
      </div>
    </Drawer>
  );
}
