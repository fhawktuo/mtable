import type { CellValue } from '@/api/types';
import { Button } from 'antd';
import { FieldInput } from '@/features/record/FieldInput';
import { cn } from '@/shared/cn';
import type { ShellField } from './formModel';

export interface FormShellProps {
  title: string;
  description: string | null;
  fields: ShellField[];
  values: Record<string, CellValue>;
  onChange: (fieldId: string, value: CellValue) => void;
  /** fieldId → 错误文案 */
  errors?: Record<string, string>;
  /** 不传 = 预览模式：输入全部禁用，提交按钮只做样子 */
  onSubmit?: () => void;
  submitting?: boolean;
  submitLabel?: string;
  /** 输入框 id 前缀（label 的 htmlFor 用），避免同页多个表单撞 id */
  idPrefix?: string;
  size?: 'middle' | 'large';
  className?: string;
  /** X2 品牌图：预览与公开页共用同一份标记，比例一致 */
  logoUrl?: string | null;
  bannerUrl?: string | null;
}

/** 表单的「样子」：搭建器左侧预览与公开页共用同一份渲染，保证所见即所得 */
export function FormShell({
  title, description, fields, values, onChange, errors, onSubmit, submitting, submitLabel = '提交', idPrefix = 'f', size = 'large', className, logoUrl, bannerUrl,
}: FormShellProps) {
  const interactive = !!onSubmit;
  return (
    <form
      className={cn('w-full', className)}
      data-form-shell={interactive ? 'public' : 'preview'}
      // 邮箱 / 网址 / 电话输入框带 type（合同 F3，给移动端选键盘）；校验走与服务端一致的规则，不用浏览器自己的气泡
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        onSubmit?.();
      }}
    >
      {bannerUrl ? (
        <img src={bannerUrl} alt="" data-form-banner className="w-full aspect-[3/1] object-cover rounded-lg mb-4" />
      ) : null}
      {logoUrl ? <img src={logoUrl} alt="" data-form-logo className="h-12 w-auto max-w-full object-contain mb-3" /> : null}
      <h1 className="text-xl font-semibold text-text break-words">{title}</h1>
      {description ? <p className="mt-2 text-sm text-text-2 whitespace-pre-wrap break-words">{description}</p> : null}
      {interactive && fields.some((item) => item.required) && <p className="mt-3 text-xs text-text-3"><span className="text-danger">*</span> 为必填项</p>}
      {fields.length === 0 ? <p className="mt-6 text-sm text-text-3">这个表单还没有字段</p> : null}
      <div className="mt-6 flex flex-col gap-5">
        {fields.map(({ field, label, help, required }) => {
          const id = `${idPrefix}-${field.id}`;
          const error = errors?.[field.id];
          const labelNode = (
            <>
              {label}
              {required ? <span className="text-danger ml-0.5" aria-hidden>*</span> : null}
            </>
          );
          return (
            <div key={field.id} className="flex flex-col gap-1.5" data-form-field={field.id} data-invalid={error ? 'true' : undefined}>
              {field.type === 'checkbox' ? (
                <div className="flex items-center gap-2">
                  <FieldInput id={id} field={field} values={values} value={values[field.id] ?? null} onChange={(v) => onChange(field.id, v)} disabled={!interactive} />
                  <label htmlFor={id} className="text-sm text-text cursor-pointer select-none">{labelNode}</label>
                </div>
              ) : (
                <>
                  <label htmlFor={id} className="text-sm text-text font-medium select-none">{labelNode}</label>
                  <FieldInput id={id} field={field} values={values} size={size} value={values[field.id] ?? null} onChange={(v) => onChange(field.id, v)} disabled={!interactive} />
                </>
              )}
              {help ? <div className="text-xs text-text-3 whitespace-pre-wrap">{help}</div> : null}
              {error ? (
                <div className="text-xs text-danger" role="alert">
                  {error}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
      <Button
        type="primary"
        htmlType={interactive ? 'submit' : 'button'}
        size="large"
        block
        className="mt-8"
        loading={submitting}
        disabled={!interactive}
      >
        {submitLabel}
      </Button>
    </form>
  );
}
