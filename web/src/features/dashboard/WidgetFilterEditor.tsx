import { operatorsForField } from '@/shared/fieldOperators';
import { useState } from 'react';
import { Button, Popconfirm, Segmented, Select } from 'antd';
import { DeleteOutlined, PlusOutlined, ThunderboltOutlined } from '@ant-design/icons';
import type { Field, FilterGroup, FilterOp } from '@/api/types';
import { TemplateInput, type Insertable } from '@/features/automation/TemplateInput';
import { FieldSelect } from '@/features/filter/FieldSelect';
import { FilterValueEditor } from '@/features/filter/FilterValueEditor';
import { draftToFilter, initialValue, type RuleDraft } from '@/features/filter/filterDraft';
import { operatorLabel } from '@/shared/filterOps';

const isTemplate = (v: unknown) => typeof v === 'string' && v.includes('{{');

/** 草稿行：ref 标记这一行的值正在用模板编辑（保存后的形状里没有它，重新打开时按值里有没有 {{ 推断） */
type DraftRule = RuleDraft & { ref?: boolean };

type DraftNode = { kind: 'rule'; rule: DraftRule } | DraftGroup;
interface DraftGroup { kind: 'group'; conj: 'and' | 'or'; children: DraftNode[]; keepEmpty?: boolean }
const MAX_GROUP_DEPTH = 5;
const MAX_FILTER_RULES = 50;

function toDraft(filter: FilterGroup | null): DraftGroup {
  return {
    kind: 'group', conj: filter?.conj ?? 'and', keepEmpty: !!filter && filter.children.length === 0,
    children: (filter?.children ?? []).map((node): DraftNode => 'children' in node
      ? toDraft(node)
      : { kind: 'rule', rule: { fieldId: node.fieldId, op: node.op, value: node.value, value2: node.value2,
        ref: isTemplate(node.value) || isTemplate(node.value2) } }),
  };
}

function toFilter(group: DraftGroup, fields: Field[]): FilterGroup | null {
  const children: FilterGroup['children'] = [];
  for (const node of group.children) {
    const filter = node.kind === 'group' ? toFilter(node, fields) : draftToFilter('and', [node.rule], fields);
    if (filter) children.push(...(node.kind === 'group' ? [filter] : filter.children));
  }
  return children.length || group.keepEmpty ? { conj: group.conj, children } : null;
}

function ruleCount(group: DraftGroup): number {
  return group.children.reduce((count, node) => count + (node.kind === 'group' ? ruleCount(node) : 1), 0);
}

/**
 * 一个条件的值：默认是固定值（按字段类型的编辑器）；点了闪电改成模板，
 * 用带插入列表的文本框写 {{vars.*}} / {{trigger.*}} / {{steps.*}}，运行时换出来再按字段类型比较。
 */
function FilterValueCell({ field, rule, insertable, onValue, onValue2, onMode }: {
  field: Field;
  rule: DraftRule;
  insertable: Insertable[];
  onValue: (v: unknown) => void;
  onValue2: (v: unknown) => void;
  onMode: (ref: boolean) => void;
}) {
  const ref = rule.ref ?? false;
  const templated = (
    rule.op === 'is_between' ? (
      <div className="flex items-start gap-1.5 w-full">
        <div className="flex-1 min-w-0"><TemplateInput size="small" value={String(rule.value ?? '')} onChange={onValue} insertable={insertable} placeholder="{{…}}" /></div>
        <span className="text-text-3 text-xs shrink-0 pt-1">至</span>
        <div className="flex-1 min-w-0"><TemplateInput size="small" value={String(rule.value2 ?? '')} onChange={onValue2} insertable={insertable} placeholder="{{…}}" /></div>
      </div>
    ) : (
      <TemplateInput size="small" value={String(rule.value ?? '')} onChange={onValue} insertable={insertable} placeholder="{{…}} 或文字里夹 {{…}}" />
    )
  );
  const constant = <FilterValueEditor field={field} op={rule.op} value={rule.value} value2={rule.value2} onChange={onValue} onChange2={onValue2} />;
  if (!insertable.length) return constant;
  return (
    <div className="flex items-start gap-1">
      <div className="flex-1 min-w-0">{ref ? templated : constant}</div>
      <Button
        size="small"
        type="text"
        icon={<ThunderboltOutlined />}
        className={ref ? 'text-primary' : 'text-text-3'}
        aria-label={ref ? '改回固定值' : '用模板取值'}
        title={ref ? '现在是模板；点一下改回固定值' : '用模板：取变量、触发记录或前面步骤的值'}
        data-filter-template={ref ? 'on' : 'off'}
        onClick={() => onMode(!ref)}
      />
    </div>
  );
}

/** 筛选条件支持嵌套分组，半填的条件只保留在本地草稿。 */
export function WidgetFilterEditor({ fields, filter, onChange, insertable = [] }: {
  fields: Field[];
  filter: FilterGroup | null;
  onChange: (next: FilterGroup | null) => void;
  insertable?: Insertable[];
}) {
  const [draft, setDraft] = useState(() => toDraft(filter));
  const selectableFields = fields.filter((field) => operatorsForField(field).length > 0);
  const canAdd = selectableFields.length > 0 && ruleCount(draft) < MAX_FILTER_RULES;
  return <div className="mt-filter-editor flex flex-col gap-2">
    <FilterGroupEditor group={draft} fields={selectableFields} insertable={insertable} depth={1} canAdd={canAdd}
      onChange={(next) => { setDraft(next); onChange(toFilter(next, fields)); }} />
  </div>;
}

function FilterGroupEditor({ group, fields, insertable, depth, canAdd, onChange, onRemove }: {
  group: DraftGroup; fields: Field[]; insertable: Insertable[]; depth: number; canAdd: boolean;
  onChange: (next: DraftGroup) => void; onRemove?: () => void;
}) {
  const fieldOf = (id: string) => fields.find((f) => f.id === id);
  const replace = (i: number, node: DraftNode) => onChange({ ...group, children: group.children.map((x, j) => i === j ? node : x) });
  const remove = (i: number) => onChange({ ...group, children: group.children.filter((_, j) => i !== j) });
  const blankRule = (): DraftNode => ({ kind: 'rule', rule: { fieldId: fields[0]?.id ?? '',
    op: fields[0] ? operatorsForField(fields[0])[0]! : 'eq', value: undefined, value2: undefined } });
  const add = (node: DraftNode) => onChange({ ...group, children: [...group.children, node] });
  return <div className={depth > 1 ? 'mt-filter-group' : 'mt-filter-root'} data-filter-depth={depth}>
    {(depth > 1 || group.children.length > 1) && <div className="mt-filter-group-header">
      <span>{depth > 1 ? '第 ' + depth + ' 层分组' : '满足方式'}</span>
      <Segmented size="small" value={group.conj} aria-label="分组满足方式"
        options={[{ value: 'and', label: '全部满足' }, { value: 'or', label: '任一满足' }]}
        onChange={(v) => onChange({ ...group, conj: v as 'and' | 'or' })} />
      {onRemove && <Popconfirm title="删除这个分组及其条件？" okText="删除" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={onRemove}>
        <Button type="text" size="small" danger icon={<DeleteOutlined />} aria-label="删除分组" />
      </Popconfirm>}
    </div>}
    {group.children.map((node, i) => {
      if (node.kind === 'group') return <FilterGroupEditor key={i} group={node} fields={fields} insertable={insertable}
        depth={depth + 1} canAdd={canAdd} onChange={(next) => replace(i, next)} onRemove={() => remove(i)} />;
      const rule = node.rule;
      const field = fieldOf(rule.fieldId);
      const changeRule = (next: DraftRule) => replace(i, { kind: 'rule', rule: next });
      return <div className="mt-filter-item" key={i}>
        {i > 0 && <div className="mt-filter-conjunction">{group.conj === 'or' ? '或' : '且'}</div>}
        <div className="mt-filter-rule">
          <FieldSelect fields={fields} value={rule.fieldId} onChange={(fieldId) => {
            const f = fieldOf(fieldId);
            const op: FilterOp = f ? operatorsForField(f)[0]! : 'eq';
            changeRule({ ...rule, fieldId, op, value: undefined, value2: undefined });
          }} style={{ width: '100%' }} />
          <Select size="small" className="w-full" value={rule.op}
            options={(field ? operatorsForField(field) : ['eq' as FilterOp]).map((op) => ({ value: op, label: operatorLabel(field?.type, op) }))}
            onChange={(op) => changeRule({ ...rule, op, value: undefined, value2: undefined })} disabled={!field} />
          <div className="mt-filter-value">
            {field && <FilterValueCell field={field} rule={rule} insertable={insertable}
              onValue={(value) => changeRule({ ...rule, value })}
              onValue2={(value2) => changeRule({ ...rule, value2 })}
              onMode={(ref) => changeRule({ ...rule, ref, value: ref ? '' : initialValue(field, rule.op),
                value2: rule.op === 'is_between' ? (ref ? '' : undefined) : undefined })} />}
          </div>
          <Button className="mt-filter-delete" type="text" size="small" icon={<DeleteOutlined />} aria-label="删除条件" onClick={() => remove(i)} />
        </div>
      </div>;
    })}
    <div className="mt-filter-actions">
      <Button size="small" type="text" icon={<PlusOutlined />} disabled={!canAdd} onClick={() => add(blankRule())}>添加条件</Button>
      {depth < MAX_GROUP_DEPTH && <Button size="small" type="text" icon={<PlusOutlined />} disabled={!canAdd}
        onClick={() => add({ kind: 'group', conj: 'and', children: [blankRule()] })}>添加分组</Button>}
    </div>
  </div>;
}
