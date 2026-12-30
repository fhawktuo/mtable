import { BarcodeCapture } from './BarcodeCapture';
import { renderMarkdown } from '@/features/dashboard/markdown';
import { MemberPicker } from '@/features/members/MemberPicker';
import type { ReactNode } from 'react';
import { Checkbox, DatePicker, Input, InputNumber, Select } from 'antd';
import dayjs, { type Dayjs } from 'dayjs';
import type { CellValue, FieldOptions, FieldType, FileRef } from '@/api/types';
import { solidVar } from '@/theme/palette';
import { LinkFieldInput } from '@/features/link/LinkPicker';
import { AttachmentField } from '@/features/attachment/AttachmentField';
import { editHintOf, numberDisplayOf } from '@/shared/numberFormat';
import { MAX_SHORT_TEXT_CHARS, TEXT_FORMAT_PLACEHOLDERS, inputPropsFor, isBarcodeFormat, textFormatOfField } from '@/shared/textFormat';

/** 表单式编辑器只需要字段的类型与选项：记录抽屉传 Field，公开表单页传 FormPublicField */
export interface FieldLike {
  id: string;
  /** 关联字段所在表：登录后的 link-candidates 端点路径参数。 */
  tableId?: string;
  /** 公开表单的分享 token；用来取该表单明确开放的关联候选。 */
  publicToken?: string;
  type: FieldType;
  options: FieldOptions | null;
  /** M7-A（D14）：link 的失效布尔，由服务端读时计算 */
  invalidated?: boolean;
}

function toText(v: CellValue): string {
  return typeof v === 'string' ? v : v === null || v === undefined ? '' : String(v);
}

function ChoiceLabel({ color, label }: { color: string | null; label: string }) {
  return (
    <span className="flex items-center gap-1.5 min-w-0">
      <span className="size-2 rounded-full shrink-0" style={{ background: solidVar(color) }} />
      <span className="mt-ellipsis">{label}</span>
    </span>
  );
}

interface Props {
  field: FieldLike;
  values?: Record<string, CellValue>;
  value: CellValue;
  onChange: (value: CellValue) => void;
  autoFocus?: boolean;
  disabled?: boolean;
  placeholder?: string;
  /** 手机端触控目标更大 */
  size?: 'small' | 'middle' | 'large';
  id?: string;
  prefix?: ReactNode;
  /** 附件上传要知道传到哪张表 */
  tableId?: string;
  onUploadingChange?: (uploading: boolean) => void;
  /** 同表关联里禁选的记录（记录抽屉传自己：任务不能以自己为前置） */
  excludeId?: string;
}

/**
 * 数值编辑器（合同 F1）：始终显示原值——0.125 进出编辑、保存都不缩放；不给 InputNumber 传 precision
 * （antd 会据此舍入展示与提交）；只按显示格式给单位提示（货币用前缀符号，百分比 / 进度 / 评分在输入框下说明「按比例输入」）。
 */
function NumberInput({ field, value, onChange, autoFocus, disabled, placeholder, size, id }: Omit<Props, 'values' | 'prefix'>) {
  const display = numberDisplayOf(field);
  const hint = display ? editHintOf(display) : null;
  const input = (
    <InputNumber
      id={id}
      size={size}
      autoFocus={autoFocus}
      disabled={disabled}
      className="w-full"
      value={typeof value === 'number' ? value : null}
      placeholder={placeholder ?? '0'}
      prefix={display?.format === 'currency' ? display.symbol : undefined}
      onChange={(v) => onChange(typeof v === 'number' ? v : null)}
    />
  );
  if (!hint) return input;
  return (
    <span className="flex w-full flex-col gap-0.5">
      {input}
      <span className="text-xs text-text-4" data-number-hint>{hint}</span>
    </span>
  );
}

/** 带边框的字段编辑器（记录抽屉、公开表单页共用）：值格式同 M1 合同（选项类是选项 id，dateTime 是 RFC3339） */
export function FieldInput({ field, value, onChange, autoFocus, disabled, placeholder, size = 'middle', id, prefix, tableId, values, excludeId, onUploadingChange }: Props) {
  switch (field.type) {
    case 'singleLineText': {
      // 邮箱 / 网址 / 电话（合同 F3）：按格式设 type / inputMode，移动端弹对应键盘；输入仍是文本，加号和前导零原样保留
      const format = textFormatOfField(field);
      if (format === 'markdown') return <div className="w-full">
        <Input.TextArea id={id} autoFocus={autoFocus} disabled={disabled} rows={4} value={toText(value)} maxLength={MAX_SHORT_TEXT_CHARS} placeholder={placeholder ?? TEXT_FORMAT_PLACEHOLDERS.markdown} onChange={e=>onChange(e.target.value || null)}/>
        {value && <div className="mt-2 break-words">{renderMarkdown(toText(value))}</div>}
      </div>;
      if (isBarcodeFormat(format)) return <Input
        id={id} size={size} disabled={disabled} autoFocus={autoFocus} inputMode="numeric"
        value={toText(value)} placeholder={placeholder ?? TEXT_FORMAT_PLACEHOLDERS[format]}
        onChange={e => onChange(e.target.value || null)}
        suffix={!disabled && <BarcodeCapture key={field.id + ':' + format + ':' + toText(value)} format={format} onChange={onChange}/>}
      />;
      if (format === 'location') return <Input id={id} size={size} disabled={disabled} value={toText(value)} placeholder={placeholder ?? TEXT_FORMAT_PLACEHOLDERS.location}
        onChange={e=>onChange(e.target.value || null)} suffix={!disabled && <button type="button" onClick={()=>{
          if (!navigator.geolocation) {window.alert('设备不支持定位，请手动输入');return;}
          navigator.geolocation.getCurrentPosition(({coords})=>onChange(coords.latitude+','+coords.longitude),()=>window.alert('定位失败，请手动输入'),{timeout:10000});
        }}>定位</button>}/>;
      if (format === 'ai') return <span className="whitespace-pre-wrap">{toText(value) || '在记录详情中生成'}</span>;
      return (
        <Input
          id={id}
          size={size}
          autoFocus={autoFocus}
          disabled={disabled}
          value={toText(value)}
          maxLength={MAX_SHORT_TEXT_CHARS}
          placeholder={placeholder ?? TEXT_FORMAT_PLACEHOLDERS[format]}
          prefix={prefix}
          {...inputPropsFor(format)}
          onChange={(e) => onChange(e.target.value === '' ? null : e.target.value)}
        />
      );
    }
    case 'longText':
      return (
        <Input.TextArea
          id={id}
          size={size}
          autoFocus={autoFocus}
          disabled={disabled}
          value={toText(value)}
          rows={3}
          maxLength={20000}
          placeholder={placeholder ?? '输入多行文本'}
          onChange={(e) => onChange(e.target.value === '' ? null : e.target.value)}
        />
      );
    case 'number':
      return <NumberInput field={field} value={value} onChange={onChange} autoFocus={autoFocus} disabled={disabled} placeholder={placeholder} size={size} id={id} />;
    case 'singleSelect':
    case 'multiSelect': {
      const multiple = field.type === 'multiSelect';
      const options = (field.options?.choices ?? []).map((c) => ({ value: c.id, label: c.name, color: c.color }));
      const renderOption = (opt: { data: { color: string | null; label: string } }) => <ChoiceLabel color={opt.data.color} label={opt.data.label} />;
      return (
        <Select
          id={id}
          size={size}
          autoFocus={autoFocus}
          disabled={disabled}
          className="w-full"
          mode={multiple ? 'multiple' : undefined}
          allowClear
          value={multiple ? (Array.isArray(value) ? value : []) : typeof value === 'string' ? value : undefined}
          options={options}
          optionRender={renderOption}
          labelRender={(pr) => {
            const opt = options.find((o) => o.value === pr.value);
            return opt ? <ChoiceLabel color={opt.color} label={opt.label} /> : <span>{pr.label}</span>;
          }}
          onChange={(v) => onChange((v ?? null) as CellValue)}
          popupMatchSelectWidth={false}
          maxTagCount="responsive"
          placeholder={placeholder ?? '选择'}
        />
      );
    }
    case 'checkbox':
      return <Checkbox id={id} autoFocus={autoFocus} disabled={disabled} checked={value === true} onChange={(e) => onChange(e.target.checked)} />;
    case 'date':
      return (
        <DatePicker
          id={id}
          size={size}
          autoFocus={autoFocus}
          disabled={disabled}
          className="w-full"
          format="YYYY-MM-DD"
          value={typeof value === 'string' && value ? dayjs(value) : null}
          onChange={(d: Dayjs | null) => onChange(d ? d.format('YYYY-MM-DD') : null)}
          placeholder={placeholder ?? '选择日期'}
        />
      );
    case 'dateTime':
      return (
        <DatePicker
          id={id}
          size={size}
          autoFocus={autoFocus}
          disabled={disabled}
          className="w-full"
          showTime={{ format: 'HH:mm' }}
          format="YYYY-MM-DD HH:mm"
          value={typeof value === 'string' && value ? dayjs(value) : null}
          onChange={(d: Dayjs | null) => onChange(d ? d.toISOString() : null)}
          placeholder={placeholder ?? '选择日期时间'}
        />
      );
    case 'attachment':
      // 上传要落到这张表；没有 tableId（公开表单）就只读展示——附件本来也不进表单
      return tableId ? (
        <AttachmentField
          tableId={tableId}
          onUploadingChange={onUploadingChange}
          value={Array.isArray(value) ? (value as FileRef[]) : null}
          onChange={(v) => onChange(v)}
        />
      ) : null;
    case 'collaborator':
      return <MemberPicker value={value} multiple={field.options?.multiple} disabled={disabled} onChange={onChange} />;
    case 'link':
      // 关联值是目标记录 uuid 数组（合同 API-M7 §1.2）；失效字段只读、给「已失效」提示。
      // FieldLike 的形状满足 picker 需要的 PickerField（id / options.tableId / invalidated）。
      return (
        <LinkFieldInput
          field={field}
          value={value}
          values={values}
          onChange={(v) => onChange(v)}
          disabled={disabled}
          excludeId={excludeId}
        />
      );
    default:
      return null;
  }
}
