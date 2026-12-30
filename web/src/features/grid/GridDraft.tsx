import type { KeyboardEvent } from 'react';
import { Button } from 'antd';
import type { CellValue, Field, RecordData } from '@/api/types';
import { FieldInput } from '@/features/record/FieldInput';
import { isReadOnlyType } from '@/shared/fieldMeta';
import { cn } from '@/shared/cn';
import type { GridColumn } from './columnModel';

export function isDraftEditable(field: Field): boolean {
  return field.options?.format !== 'ai' && !field.readOnly && !isReadOnlyType(field.type) && !field.invalidated;
}

export function emptyDraftValue(value: CellValue | undefined): boolean {
  return value == null || value === '' || (Array.isArray(value) && value.length === 0);
}

export function initialDraft(fields: Field[]): RecordData {
  const values: RecordData = {};
  for (const field of fields) {
    if (!isDraftEditable(field)) continue;
    if (field.defaultValue != null) values[field.id] = field.defaultValue as CellValue;
    else if (field.type === 'checkbox' && field.isRequired) values[field.id] = false;
  }
  return values;
}

export function missingDraftFields(fields: Field[], values: RecordData): Field[] {
  return fields.filter((field) => isDraftEditable(field) && field.isRequired && emptyDraftValue(values[field.id]));
}

interface Props {
  columns: GridColumn[];
  fields: Field[];
  tableId: string;
  values: RecordData;
  missing: Set<string>;
  saving: boolean;
  uploading?: boolean;
  reportUpload?: (fieldId: string, active: boolean) => void;
  mobile?: boolean;
  onChange: (fieldId: string, value: CellValue) => void;
  onSubmit: () => void;
  onCancel: () => void;
}

/** 新增时保留整行草稿，所有可写字段在同一次请求中提交。 */
export function GridDraft({ columns, fields, tableId, values, missing, saving, uploading, reportUpload, mobile, onChange, onSubmit, onCancel }: Props) {
  const visibleIds = new Set(columns.map(({ field }) => field.id));
  const hidden = fields.filter((field) => !visibleIds.has(field.id) && isDraftEditable(field));
  const renderInput = (field: Field) => (
    <div
      role="group"
      aria-label={field.name}
      aria-invalid={missing.has(field.id) || undefined}
      data-draft-field={field.id}
      data-draft-field-type={field.type}
      className={cn('min-w-0 rounded', missing.has(field.id) && 'ring-1 ring-danger')}
      title={missing.has(field.id) ? `${field.name}为必填字段` : undefined}
    >
      <FieldInput
        field={field}
        values={values}
        tableId={tableId}
        value={values[field.id] ?? null}
        onChange={(value) => onChange(field.id, value)}
        onUploadingChange={(active) => reportUpload?.(field.id, active)}
        disabled={saving}
        size="small"
        placeholder={field.name}
      />
      {missing.has(field.id) && <span className="text-xs text-danger">必填</span>}
    </div>
  );
  const labeledInput = (field: Field) => (
    <div key={field.id} className="flex flex-col gap-1 min-w-0">
      <span className="text-xs text-text-2">{field.name}{field.isRequired && <span className="text-danger"> *</span>}</span>
      {renderInput(field)}
    </div>
  );
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation();
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    const target = event.target as HTMLElement;
    const type = target.closest<HTMLElement>('[data-draft-field-type]')?.dataset.draftFieldType;
    const plainInput = (type === 'singleLineText' || type === 'number' || type === 'checkbox') && target.tagName === 'INPUT';
    if (event.key === 'Enter' && (plainInput || (type === 'longText' && !event.shiftKey))) {
      event.preventDefault();
      if (!saving && !uploading) onSubmit();
    } else if (event.key === 'Escape' && plainInput && !saving && !uploading) {
      event.preventDefault();
      onCancel();
    }
  };

  return (
    <div data-grid-draft onKeyDown={onKeyDown} className="bg-primary-weak/30 border-y border-primary/30">
      {mobile ? (
        <div className="p-3 flex flex-col gap-3">
          <div className="text-sm font-medium text-text">新增记录</div>
          {fields.filter(isDraftEditable).map(labeledInput)}
        </div>
      ) : (
        <>
          <div className="flex items-stretch">
            {columns.map(({ field, width }) => (
              <div key={field.id} style={{ width }} className="shrink-0 min-w-0 border-r border-line p-1">
                {isDraftEditable(field) ? renderInput(field) : <span className="px-1 text-text-4">—</span>}
              </div>
            ))}
          </div>
          {hidden.length > 0 && (
            <div className="flex flex-wrap gap-3 p-2 border-t border-line">
              <span className="w-full text-xs text-text-3">当前视图隐藏的字段</span>
              {hidden.map((field) => <div key={field.id} className="w-44">{labeledInput(field)}</div>)}
            </div>
          )}
        </>
      )}
      <div className="sticky left-0 flex items-center gap-2 p-2 w-fit">
        <Button type="primary" size="small" loading={saving} disabled={uploading} onClick={onSubmit}>{uploading ? '附件上传中' : '新增记录'}</Button>
        <Button size="small" disabled={saving || uploading} onClick={onCancel}>取消</Button>
        {!mobile && <span className="text-xs text-text-3">回车新增 · 多行文本用 Shift+Enter 换行</span>}
      </div>
    </div>
  );
}
