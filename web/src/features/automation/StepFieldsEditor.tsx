import { Button, Select } from 'antd';
import { DeleteOutlined, ThunderboltOutlined } from '@ant-design/icons';
import type { Field, Table } from '@/api';
import { FilterValueEditor } from '@/features/filter/FilterValueEditor';
import { LinkFieldInput } from '@/features/link/LinkPicker';
import { notAssignable } from './automationModel';
import { TemplateInput, type Insertable } from './TemplateInput';
import { TypeIcon } from '@/components/TypeIcon';

type Fields = Record<string, unknown>;

function blankFor(field: Field): unknown {
  if (field.type === 'checkbox') return false;
  if (field.type === 'multiSelect') return [];
  if (field.type === 'link') return [];
  if (field.type === 'number') return 0;
  return '';
}

/** 「改成什么」：值可以是固定值或模板。 */
function ValueEditor({ field, value, onChange, insertable }: { field: Field; value: unknown; onChange: (v: unknown) => void; insertable: Insertable[] }) {
  const isTemplate = typeof value === 'string' && value.includes('{{');
  return (
    <div className="min-w-0">
        {isTemplate ? (
          <TemplateInput value={String(value)} onChange={onChange} insertable={insertable} placeholder="{{…}} 或文字里夹 {{…}}" />
        ) : field.type === 'link' ? (
          <LinkFieldInput field={field} value={Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string') : null}
            onChange={onChange} />
        ) : (
          <FilterValueEditor field={field} op="eq" value={value} value2={undefined} onChange={onChange} />
        )}
    </div>
  );
}

/**
 * 给记录写字段的编辑器（更新记录 / 新建记录共用）。
 * 按钮和自动编号这类没有值的字段不出现在可选列表里。
 */
export function StepFieldsEditor({ table, value, onChange, insertable, issue }: {
  table: Table | null;
  value: Fields;
  onChange: (next: Fields) => void;
  insertable: Insertable[];
  issue: string | null;
}) {
  const fields = table?.fields ?? [];
  const assignable = fields.filter((f) => !notAssignable(f));
  const assigned = Object.keys(value);
  const addable = assignable.filter((f) => !assigned.includes(f.id));
  return (
    <div className="flex flex-col gap-2">
      {assigned.map((fid) => {
        const f = assignable.find((x) => x.id === fid);
        if (!f) {
          return (
            <div key={fid} className="flex items-center gap-2 text-xs text-danger">
              <span className="flex-1">字段 {fid} 已经不在表里了</span>
              <Button size="small" type="text" icon={<DeleteOutlined />} aria-label="移除" onClick={() => onChange(Object.fromEntries(Object.entries(value).filter(([k]) => k !== fid)))} />
            </div>
          );
        }
        return (
          <div key={fid} className="rounded-lg border border-border bg-panel-2 p-2.5 flex flex-col gap-2">
            <div className="mt-field-assignment-header">
              <span className="flex items-center gap-1.5 min-w-0 text-sm font-medium text-text-2" title={f.name}><TypeIcon type={f.type} /><span className="truncate">{f.name}</span></span>
              <Button size="small" type="text" icon={<ThunderboltOutlined />}
                className={typeof value[fid] === 'string' && value[fid].includes('{{') ? 'text-primary' : 'text-text-3'}
                aria-label={typeof value[fid] === 'string' && value[fid].includes('{{') ? '改回固定值' : '用模板取值'}
                onClick={() => onChange({ ...value, [fid]: typeof value[fid] === 'string' && value[fid].includes('{{') ? blankFor(f) : '{{' })}>
                {typeof value[fid] === 'string' && value[fid].includes('{{') ? '固定值' : '动态值'}
              </Button>
              <Button size="small" type="text" icon={<DeleteOutlined />} aria-label={'不修改 ' + f.name} onClick={() => onChange(Object.fromEntries(Object.entries(value).filter(([k]) => k !== fid)))} />
            </div>
            <ValueEditor field={f} value={value[fid]} onChange={(v) => onChange({ ...value, [fid]: v })} insertable={insertable} />
          </div>
        );
      })}
      <div>
        <Select
          showSearch
          optionFilterProp="label"
          className="w-full"
          value={null}
          placeholder={assigned.length ? '再添加一个字段' : '选择要写入的字段'}
          options={addable.map((f) => ({ value: f.id, label: f.name }))}
          onChange={(id: string) => {
            const f = addable.find((x) => x.id === id);
            if (f) onChange({ ...value, [id]: blankFor(f) });
          }}
          data-step-add-field
        />
        {assignable.length === 0 ? <div className="mt-1 text-xs text-text-3">这张表没有能写的字段</div> : null}
        {issue ? <div className="mt-1 text-xs text-danger">{issue}</div> : null}
      </div>
    </div>
  );
}
