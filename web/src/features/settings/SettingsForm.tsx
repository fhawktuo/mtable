import { AutoComplete, Input, InputNumber, Select, Switch } from 'antd';
import type { ReactNode } from 'react';
import type { SettingsDoc } from '@/api/settings';
import { cn } from '@/shared/cn';
import { fromDisplay, getPath, toDisplay } from './settingsModel';
import type { FieldDef, SectionDef } from './settingsSchema';

/** 常用时区，输入框可以选也可以手填（IANA 名） */
export const COMMON_TZ = ['Asia/Shanghai', 'Asia/Tokyo', 'Asia/Hong_Kong', 'Asia/Taipei', 'Asia/Singapore', 'Asia/Seoul', 'UTC', 'America/Los_Angeles', 'America/New_York', 'Europe/London', 'Europe/Berlin', 'Australia/Sydney'];

export interface SettingsFormProps {
  sections: SectionDef[];
  draft: SettingsDoc;
  /** 哪些密钥已经设了（路径 → true）：密码框留空就保留 */
  secrets: Record<string, boolean>;
  /** 接口按路径回的错 */
  issues: Record<string, string[]>;
  readOnly: boolean;
  onChange: (path: string, value: unknown) => void;
}

/** 一个字段：标签 + 控件 + 说明 + 接口回的错。控件上带 data-setting-path，测试和排错用 */
function FieldControl({ f, value, secrets, readOnly, onChange }: { f: FieldDef; value: unknown; secrets: Record<string, boolean>; readOnly: boolean; onChange: (path: string, value: unknown) => void }) {
  const common = { disabled: readOnly, 'data-setting-path': f.path, className: 'w-full' } as const;
  switch (f.kind) {
    case 'password':
      return <Input.Password {...common} value={typeof value === 'string' ? value : ''} autoComplete="new-password" placeholder={secrets[f.path] ? '已设置，留空保持不变' : f.placeholder} onChange={(e) => onChange(f.path, e.target.value)} />;
    case 'number':
      return (
        <InputNumber
          {...common}
          value={toDisplay(value, f.factor)}
          min={f.min}
          max={f.max}
          step={f.step ?? 1}
          suffix={f.unit}
          onChange={(n) => onChange(f.path, n === null ? (f.min ?? 0) * (f.factor ?? 1) : fromDisplay(n, f.factor))}
        />
      );
    case 'switch':
      return <Switch {...common} className={undefined} checked={value === true} data-setting-path={f.path} disabled={readOnly} onChange={(v) => onChange(f.path, v)} />;
    case 'select':
      return <Select {...common} value={value as string | number | boolean | undefined} options={f.options} onChange={(v) => onChange(f.path, v)} />;
    case 'tags':
      return <Select {...common} mode="tags" open={false} tokenSeparators={[',', ' ']} value={Array.isArray(value) ? (value as string[]) : []} placeholder={f.placeholder} onChange={(v) => onChange(f.path, v)} />;
    case 'tz':
      return <AutoComplete {...common} value={typeof value === 'string' ? value : ''} options={COMMON_TZ.map((z) => ({ value: z }))} placeholder={f.placeholder} filterOption={(input, opt) => String(opt?.value ?? '').toLowerCase().includes(input.toLowerCase())} onChange={(v) => onChange(f.path, v)} />;
    default:
      return <Input {...common} value={typeof value === 'string' ? value : ''} placeholder={f.placeholder} onChange={(e) => onChange(f.path, e.target.value)} />;
  }
}

function Field({ f, draft, secrets, issues, readOnly, onChange }: { f: FieldDef; draft: SettingsDoc; secrets: Record<string, boolean>; issues: Record<string, string[]>; readOnly: boolean; onChange: (path: string, value: unknown) => void }) {
  const errors = issues[f.path];
  const wide = f.kind === 'tags' || f.kind === 'tz' || (f.kind === 'text' && !f.narrow) || f.kind === 'select';
  const control = <FieldControl f={f} value={getPath(draft, f.path)} secrets={secrets} readOnly={readOnly} onChange={onChange} />;
  return (
    <div className={cn('flex flex-col gap-1 text-sm text-text-2', f.kind === 'switch' || wide ? 'sm:col-span-2' : 'sm:col-span-1')} data-setting={f.path} data-invalid={errors ? 'true' : undefined}>
      {f.kind === 'switch' ? (
        <label className="flex items-center justify-between gap-4 min-h-8">
          <span className="text-text">{f.label}</span>
          {control}
        </label>
      ) : (
        <label className="flex flex-col gap-1">
          <span>{f.label}</span>
          {control}
        </label>
      )}
      {errors ? (
        <ul className="text-xs text-danger list-disc pl-4">
          {errors.map((e) => (
            <li key={e}>{e}</li>
          ))}
        </ul>
      ) : (
        f.hint && <span className="text-xs text-text-3">{f.hint}</span>
      )}
    </div>
  );
}

/** 一个页签的表单：按 settingsSchema 的段落和字段画 */
export function SettingsForm({ sections, draft, secrets, issues, readOnly, onChange }: SettingsFormProps) {
  return (
    <div className="flex flex-col gap-5">
      {sections
        .filter((s) => !s.showIf || s.showIf(draft))
        .map((section, i) => {
          const fields = section.fields.filter((f) => !f.showIf || f.showIf(draft));
          if (fields.length === 0) return null;
          const head: ReactNode = (
            (section.title || section.description) && (
              <div>
                {section.title && <h3 className="text-sm font-medium text-text">{section.title}</h3>}
                {section.description && <p className="text-xs text-text-3 mt-1">{section.description}</p>}
              </div>
            )
          );
          return (
            <section key={section.title ?? i} className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-4" data-settings-section>
              {head}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-6 gap-y-4">
                {fields.map((f) => (
                  <Field key={f.path} f={f} draft={draft} secrets={secrets} issues={issues} readOnly={readOnly} onChange={onChange} />
                ))}
              </div>
            </section>
          );
        })}
    </div>
  );
}
