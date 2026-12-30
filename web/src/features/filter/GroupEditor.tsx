import { Button, Select, Segmented } from 'antd';
import { CloseOutlined, PlusOutlined } from '@ant-design/icons';
import type { Field, FilterGroup, FilterNode } from '@/api/types';
import { operatorsForField } from '@/shared/fieldOperators';
import { countRules, operatorLabel } from '@/shared/filterOps';
import { FieldSelect } from './FieldSelect';
import { FilterValueEditor } from './FilterValueEditor';
import { initialValue, isFilterable, isRuleComplete, newRule } from './filterDraft';

export function completeGroup(group: FilterGroup, fields: Field[]): boolean {
  return group.children.length > 0 && group.children.every((r) => 'children' in r
    ? completeGroup(r, fields) : isRuleComplete({ ...r, value: r.value, value2: r.value2 }, fields));
}

interface GroupProps {
  fields: Field[];
  group: FilterGroup;
  onChange: (g: FilterGroup) => void;
}

export function GroupEditor({ fields, group, onChange }: GroupProps) {
  const available = fields.filter(isFilterable);
  return (
    <div className="mt-filter-editor px-3">
      <Conditions fields={available} group={group} depth={1} canAdd={available.length > 0 && countRules(group) < 50} onChange={onChange} />
    </div>
  );
}

function Conditions({ fields, group, onChange, depth, canAdd, onRemove }: GroupProps & {
  depth: number; canAdd: boolean; onRemove?: () => void;
}) {
  const { children } = group;
  const replace = (i: number, node: FilterNode) => onChange({ ...group, children: children.map((r, j) => i === j ? node : r) });
  const removeRule = (i: number) => onChange({ ...group, children: children.filter((_, j) => j !== i) });
  const append = (node: FilterNode) => onChange({ ...group, children: [...children, node] });
  const addRule = () => append(newRule(fields, fields.find((f) => !children.some((r) => 'fieldId' in r && r.fieldId === f.id))?.id));
  return (
    <div className={depth > 1 ? 'mt-filter-group' : 'mt-filter-root'} data-filter-depth={depth}>
      <div className="mt-filter-group-header">
        <span>匹配</span>
        <Segmented
          size="small"
          value={group.conj}
          onChange={(v) => onChange({ ...group, conj: v as 'and' | 'or' })}
          options={[
            { label: '全部条件', value: 'and' },
            { label: '任一条件', value: 'or' },
          ]}
        />
        {onRemove && <Button size="small" type="text" onClick={onRemove}>删除组</Button>}
      </div>
      <div className={depth === 1 ? 'flex flex-col gap-2 max-h-80 overflow-auto' : 'flex flex-col gap-2'}>
        {children.length === 0 && <div className="text-xs text-text-3 py-2">
          {fields.length ? '暂无筛选条件，点下方「添加条件」。' : '没有可筛选的字段。'}
        </div>}
        {children.map((rule, i) => {
          if ('children' in rule) return (
            <Conditions key={i} group={rule} fields={fields} depth={depth + 1} canAdd={canAdd}
              onChange={(g) => replace(i, g)} onRemove={() => removeRule(i)} />
          );
          const field = fields.find((f) => f.id === rule.fieldId);
          const ops = field ? operatorsForField(field) : [];
          return (
            <div key={i} className="mt-filter-rule">
              <FieldSelect fields={fields} value={field?.id} placeholder="请重新选择字段" style={{ width: '100%' }}
                onChange={(fieldId) => replace(i, newRule(fields, fieldId))} />
              <Select
                size="small"
                value={ops.includes(rule.op) ? rule.op : undefined}
                onChange={(op) => field && replace(i, { ...rule, op, value: initialValue(field, op), value2: undefined })}
                options={ops.map((op) => ({ value: op, label: operatorLabel(field?.type, op) }))}
                className="w-full"
                disabled={!field}
                popupMatchSelectWidth={false}
              />
              <div className="mt-filter-value">
                {field && <FilterValueEditor field={field} op={rule.op} value={rule.value} value2={rule.value2} onChange={(v) => replace(i, { ...rule, value: v })} onChange2={(v) => replace(i, { ...rule, value2: v })} />}
              </div>
              <button type="button" onClick={() => removeRule(i)} className="mt-filter-delete size-6 rounded flex items-center justify-center text-text-3 hover:text-danger hover:bg-danger-weak cursor-pointer" aria-label="删除条件">
                <CloseOutlined />
              </button>
            </div>
          );
        })}
      </div>
      <div className="mt-filter-actions">
        <Button size="small" type="text" icon={<PlusOutlined />} onClick={addRule} disabled={!canAdd}>添加条件</Button>
        {depth < 5 && <Button size="small" type="text" onClick={() => append({ conj: 'and', children: [newRule(fields)] })} disabled={!canAdd}>添加条件组</Button>}
      </div>
    </div>
  );
}
