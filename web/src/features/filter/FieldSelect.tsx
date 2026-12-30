import { Select } from 'antd';
import type { CSSProperties } from 'react';
import type { Field } from '@/api';
import { TypeIcon } from '@/components/TypeIcon';

/** 带类型图标的字段选择器（筛选 / 排序 / 建表预置字段共用） */
export function FieldSelect({
  fields, value, onChange, width = 150, placeholder = '选择字段', exclude, disabled, size = 'small', style,
}: {
  fields: Field[];
  value?: string;
  onChange: (fieldId: string) => void;
  width?: number;
  placeholder?: string;
  exclude?: string[];
  disabled?: boolean;
  size?: 'small' | 'middle';
  style?: CSSProperties;
}) {
  const options = fields
    .filter((f) => !exclude?.includes(f.id))
    .map((f) => ({ value: f.id, label: f.name, field: f }));
  return (
    <Select
      size={size}
      showSearch
      optionFilterProp="label"
      options={options}
      value={value || undefined}
      onChange={(v) => onChange(v)}
      placeholder={placeholder}
      disabled={disabled}
      popupMatchSelectWidth={false}
      style={{ width, ...style }}
      optionRender={(opt) => {
        const f = (opt.data as { field: Field }).field;
        return (
          <span className="flex items-center gap-1.5">
            <TypeIcon type={f.type} />
            <span className="mt-ellipsis">{opt.data.label}</span>
          </span>
        );
      }}
      labelRender={(pr) => {
        const opt = options.find((o) => o.value === pr.value);
        return (
          <span className="flex items-center gap-1.5 min-w-0">
            {opt && <TypeIcon type={opt.field.type} />}
            <span className="mt-ellipsis">{pr.label}</span>
          </span>
        );
      }}
    />
  );
}
