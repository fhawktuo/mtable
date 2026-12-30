import { Tooltip } from 'antd';
import type { FieldType } from '@/api';
import { FIELD_TYPE_LABELS, isReadOnlyType } from '@/shared/fieldMeta';
import { TypeIcon } from '@/components/TypeIcon';
import { cn } from '@/shared/cn';

export const FIELD_TYPE_GROUPS: { label: string; types: FieldType[] }[] = [
  { label: '文本与数字', types: ['singleLineText', 'longText', 'number', 'autoNumber'] },
  { label: '选项与状态', types: ['singleSelect', 'multiSelect', 'checkbox'] },
  { label: '日期与时间', types: ['date', 'dateTime', 'createdAt', 'updatedAt'] },
  { label: '关联与计算', types: ['link', 'rollup', 'conditionalRollup', 'formula'] },
  { label: '人员', types: ['collaborator', 'createdBy', 'updatedBy'] },
  { label: '其他', types: ['attachment', 'button'] },
];

export function FieldTypeGrid({ value, onChange, disabled }: { value: FieldType; onChange: (t: FieldType) => void; disabled?: boolean }) {
  if (disabled) {
    return <div className="flex items-center gap-2 rounded-md bg-panel-2 border border-border px-3 py-2 text-text-2">
      <TypeIcon type={value} /> {FIELD_TYPE_LABELS[value]} <span className="ml-auto text-xs text-text-3">创建后不可修改</span>
    </div>;
  }
  return (
    <div className="flex flex-col gap-3">
      {FIELD_TYPE_GROUPS.map((group) => (
        <div key={group.label}>
          <div className="text-xs text-text-3 mb-1.5">{group.label}</div>
          <div className="grid grid-cols-3 gap-1.5">
            {group.types.map((type) => {
              const active = type === value;
              const tip = type === 'rollup' ? '汇总关联记录的值，结果为只读' : type === 'conditionalRollup' ? '汇总目标表中满足条件的记录，结果为只读' : isReadOnlyType(type) ? '由系统维护或执行' : undefined;
              return (
                <Tooltip key={type} title={tip}>
                  <button type="button" aria-label={FIELD_TYPE_LABELS[type]} aria-pressed={active} onClick={() => onChange(type)}
                    className={cn(
                      'min-h-8 px-2 rounded-md border flex items-center gap-1.5 text-sm text-left transition-colors cursor-pointer',
                      active ? 'border-primary bg-primary-weak text-primary' : 'border-border text-text-2 hover:border-border-2 hover:bg-panel-2',
                    )}>
                    <TypeIcon type={type} /><span className="truncate">{FIELD_TYPE_LABELS[type]}</span>
                  </button>
                </Tooltip>
              );
            })}
          </div>
        </div>
      ))}
    </div>
  );
}
