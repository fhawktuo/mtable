import { Button, Tooltip } from 'antd';
import { ArrowDownOutlined, ArrowUpOutlined, CloseOutlined, LockOutlined, PlusOutlined, SortAscendingOutlined } from '@ant-design/icons';
import type { Field, SortItem } from '@/api';
import { isSortableType } from '@/shared/fieldMeta';
import { FieldSelect } from './FieldSelect';
import { PanelFooter, ToolDropdown } from './ToolDropdown';
import { sortEquals } from './filterDraft';

/** 「排序」下拉：多条排序项（字段 + 升降），改动即时重取 */
export function SortDropdown({
  fields, value, saved, onChange, onSave, processing, open, onOpenChange, locked,
}: {
  fields: Field[];
  value: SortItem[];
  saved: SortItem[];
  onChange: (sort: SortItem[]) => void;
  onSave: () => void;
  processing: boolean;
  /** V4 视图已锁定：改动只在页面生效，不给保存入口 */
  locked?: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const dirty = !sortEquals(value, saved);
  const used = value.map((s) => s.fieldId);
  const sortable = fields.filter((f) => !f.invalidated && isSortableType(f.type));
  const remaining = sortable.filter((f) => !used.includes(f.id));
  const canAdd = remaining.length > 0 && value.length < 10;

  const update = (i: number, patch: Partial<SortItem>) => onChange(value.map((s, idx) => (idx === i ? { ...s, ...patch } : s)));
  const remove = (i: number) => onChange(value.filter((_, idx) => idx !== i));
  const add = () => {
    const field = remaining[0];
    if (field) onChange([...value, { fieldId: field.id, direction: 'asc' }]);
  };

  const panel = (
    <div>
      <div className="px-3 pb-2 text-sm font-medium text-text">排序</div>
      <div className="px-3 flex flex-col gap-1.5">
        {value.length === 0 && <div className="text-xs text-text-3 py-2">暂无排序，点下方「添加排序」。</div>}
        {value.map((item, i) => {
          const field = sortable.find((f) => f.id === item.fieldId);
          return (
            <div key={item.fieldId} className="flex items-center gap-1.5">
              <span className="w-4 text-xs text-text-3">{i + 1}</span>
              <FieldSelect
                fields={sortable}
                value={field?.id}
                placeholder="请重新选择"
                style={{ flex: 1, minWidth: 0 }}
                exclude={used.filter((id) => id !== item.fieldId)}
                onChange={(fieldId) => update(i, { fieldId })}
              />
              <Button
                size="small"
                disabled={!field}
                icon={item.direction === 'asc' ? <ArrowUpOutlined /> : <ArrowDownOutlined />}
                onClick={() => update(i, { direction: item.direction === 'asc' ? 'desc' : 'asc' })}
              >
                {item.direction === 'asc' ? '升序' : '降序'}
              </Button>
              <button type="button" onClick={() => remove(i)} className="size-6 rounded flex items-center justify-center text-text-3 hover:text-danger hover:bg-danger-weak cursor-pointer shrink-0" aria-label="移除排序">
                <CloseOutlined />
              </button>
            </div>
          );
        })}
      </div>
      <div className="px-3 pt-2">
        <Button size="small" type="text" icon={<PlusOutlined />} onClick={add} disabled={!canAdd}>
          添加排序
        </Button>
      </div>
      <PanelFooter
        left={<span>{value.length} 项 · 改动即时生效{dirty && <span className="text-warning">{locked ? ' · 视图已锁定，仅本页生效' : ' · 未保存'}</span>}</span>}
        right={
          <>
            <Button size="small" onClick={() => onChange([])} disabled={value.length === 0}>清空</Button>
            {locked ? <Tooltip title="视图已锁定：管理员解锁后才能保存为视图默认"><span className="text-xs text-text-3 inline-flex items-center gap-1"><LockOutlined />已锁定</span></Tooltip> :
              <Button size="small" type="primary" onClick={onSave} disabled={!dirty} loading={processing}>保存为视图默认</Button>}
          </>
        }
      />
    </div>
  );

  return (
    <ToolDropdown
      open={open}
      onOpenChange={onOpenChange}
      icon={<SortAscendingOutlined />}
      label="排序"
      count={value.length}
      active={dirty || value.length > 0}
      panel={panel}
      width={360}
    />
  );
}
