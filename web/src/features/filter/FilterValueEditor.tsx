import { MemberPicker } from '@/features/members/MemberPicker';
import { useEffect, useRef, useState } from 'react';
import { DatePicker, Input, InputNumber, Select } from 'antd';
import dayjs, { type Dayjs } from 'dayjs';
import type { Field } from '@/api';
import {
  DATE_BUCKET_LABELS, DATE_BUCKETS, DAYS_KIND_LABELS, DAYS_KINDS, MAX_DAYS, NO_VALUE_OPS, ARRAY_VALUE_OPS,
  isDaysKind, isDaysValue,
  type DaysKind, type DaysValue,
} from '@/shared/filterOps';
import { browserTimeZone } from '@/shared/format';
import { daysDateRange } from '@/shared/time';
import { useTodayMs } from '@/shared/useTodayMs';
import { choiceById, fieldValueType } from '@/shared/fieldMeta';
import { isNumericType, isSelectType, isDateType } from '@/shared/fieldMeta';
import { numberDisplayOf } from '@/shared/numberFormat';
import { solidVar } from '@/theme/palette';
import { LinkFieldInput } from '@/features/link/LinkPicker';

function toNumber(v: unknown): number | null {
  const n = typeof v === 'number' ? v : typeof v === 'string' && v !== '' ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
}

/** 筛选值按原值比较（合同 F1）：输入框不缩放，只按显示格式给单位提示 */
function numberHintOf(field: Field): { prefix?: string; placeholder: string } {
  const display = numberDisplayOf(field);
  if (!display || display.format === 'number') return { placeholder: '数值' };
  switch (display.format) {
    case 'currency': return { prefix: display.symbol, placeholder: '数值' };
    case 'percent': return { placeholder: '按比例，如 0.25' };
    case 'progress': return { placeholder: `满值 ${display.max}，按比例` };
    case 'rating': return { placeholder: `满分 ${display.max}` };
    default: return { placeholder: '数值' };
  }
}

function ChoiceSelect({ field, multiple, value, onChange }: { field: Field; multiple: boolean; value: string | string[] | undefined; onChange: (v: string | string[]) => void }) {
  const choices = field.options?.choices ?? [];
  const options = choices.map((c) => ({ value: c.id, label: c.name, color: c.color }));
  return (
    <Select
      size="small"
      mode={multiple ? 'multiple' : undefined}
      options={options}
      value={value as never}
      onChange={(v) => onChange(v as string | string[])}
      placeholder={multiple ? '选择选项' : '选择选项'}
      allowClear
      style={{ width: "100%" }}
      popupMatchSelectWidth={false}
      optionRender={(opt) => {
        const c = (opt.data as { color: string | null }).color;
        return <ChoiceLabel color={c} name={String(opt.data.label)} />;
      }}
      labelRender={(pr) => {
        const c = options.find((o) => o.value === pr.value);
        return c ? <ChoiceLabel color={c.color} name={String(pr.label)} /> : <span>{pr.label}</span>;
      }}
      maxTagCount="responsive"
    />
  );
}

function ChoiceLabel({ color, name }: { color: string | null; name: string }) {
  const vars = chipVarsSafe(color);
  return (
    <span className="flex items-center gap-1.5 min-w-0">
      <span className="size-2 rounded-full shrink-0" style={{ background: vars.color }} />
      <span className="mt-ellipsis">{name}</span>
    </span>
  );
}

function chipVarsSafe(color: string | null): { color: string } {
  const base = color && color.endsWith('Light') ? color.slice(0, -5) : color;
  return { color: solidVar(base ?? 'gray') };
}

/**
 * 未来 / 过去 N 天的 N：就地输入，回车或失焦保存，Esc 恢复为上次保存的值；不是 1–1000 的整数就标红不保存（下方仍是上次保存的起止日期）。
 * 下方显示实际起止日期（按浏览器时区、不含今天），跨午夜自动重算。
 */
function DaysInput({ kind, n, onChange }: { kind: DaysKind; n: number | undefined; onChange: (v: DaysValue) => void }) {
  const timeZone = browserTimeZone();
  const now = useTodayMs(timeZone);
  const saved = n === undefined ? '' : String(n);
  const [draft, setDraft] = useState(saved);
  const [invalid, setInvalid] = useState(false);
  const skipCommit = useRef(false);
  useEffect(() => {
    setDraft(n === undefined ? '' : String(n));
    setInvalid(false);
  }, [kind, n]);
  const commit = () => {
    if (skipCommit.current) { skipCommit.current = false; return; }
    // 只认 1–4 位十进制整数：'1e2' / '0x10' / '3.0' / '+3' 这类 Number() 能解析的写法都不要，与服务端只认 JSON 整数一致
    const m = /^\d{1,4}$/.exec(draft.trim());
    const parsed = m ? Number(m[0]) : NaN;
    if (!(m && parsed >= 1 && parsed <= MAX_DAYS)) {
      setInvalid(true);
      return;
    }
    setInvalid(false);
    if (parsed !== n) onChange({ kind, n: parsed });
  };
  const valid = n !== undefined && isDaysValue({ kind, n });
  const range = valid ? daysDateRange(kind, n, now, timeZone) : null;
  return (
    <div className="flex-1 min-w-0 flex flex-col gap-0.5">
      <Input
        size="small"
        inputMode="numeric"
        aria-label="天数"
        autoFocus
        value={draft}
        status={invalid ? 'error' : undefined}
        placeholder="N"
        suffix="天"
        onChange={(e) => { setDraft(e.target.value); setInvalid(false); }}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === 'Enter') { e.preventDefault(); commit(); }
          if (e.key === 'Escape') {
            e.preventDefault();
            setDraft(saved);
            setInvalid(false);
            skipCommit.current = true;
            e.currentTarget.blur();
          }
        }}
      />
      {invalid && <span className="text-xs text-danger">N 应为 1–{MAX_DAYS} 的整数</span>}
      {range && <span className="text-xs text-text-3" data-testid="days-range">{range.startDate} ~ {range.endDate}（不含今天）</span>}
    </div>
  );
}

/** 按字段类型与算子渲染筛选值编辑器 */
export function FilterValueEditor({
  field: originalField, op, value, value2, onChange, onChange2,
}: {
  field: Field;
  op: string;
  value: unknown;
  value2: unknown;
  onChange: (v: unknown) => void;
  onChange2?: (v: unknown) => void;
}) {
  const field = originalField.type === 'formula' ? { ...originalField, type: fieldValueType(originalField) } : originalField;
  if (NO_VALUE_OPS.has(op as never)) return null;

  if (['collaborator', 'createdBy', 'updatedBy'].includes(field.type)) {
    const many = field.type === 'collaborator';
    return <MemberPicker value={value} multiple={many} dynamic={op !== 'not_contains'}
      onChange={(ids, current) => onChange(current ? { token: 'currentUser' } : many ? ids : ids[0])} />;
  }
  if (field.type === 'link') {
    return <LinkFieldInput field={{ ...field, options: { ...field.options, multiple: true } }}
      value={Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []}
      onChange={(v) => onChange(v ?? [])} />;
  }

  if (op === 'is_within') {
    const days = typeof value === 'object' && value !== null && isDaysKind((value as Partial<DaysValue>).kind) ? (value as Partial<DaysValue>) : null;
    const kind: DaysKind | undefined = days?.kind;
    // 选固定桶就是桶名（不带走 N）；选方向就是 { kind, n }，N 就地输入
    return (
      <div className="flex items-center gap-1.5 min-w-0">
        <Select
          size="small"
          value={kind ?? (typeof value === 'string' ? value : undefined)}
          onChange={(v) => onChange(isDaysKind(v) ? { kind: v } : v)}
          options={[
            ...DATE_BUCKETS.map((b) => ({ value: b, label: DATE_BUCKET_LABELS[b] })),
            ...DAYS_KINDS.map((k) => ({ value: k, label: DAYS_KIND_LABELS[k] })),
          ]}
          style={{ width: kind ? 128 : '100%', flex: kind ? 'none' : 1 }}
          popupMatchSelectWidth={false}
          placeholder="选择时间范围"
          aria-label="时间范围"
        />
        {kind && <DaysInput kind={kind} n={days?.n} onChange={(v) => onChange(v)} />}
      </div>
    );
  }

  if (field.type === 'checkbox') {
    return (
      <Select
        size="small"
        value={value === false ? false : value === true ? true : undefined}
        onChange={(v) => onChange(v)}
        options={[{ value: true, label: '是' }, { value: false, label: '否' }]}
        style={{ width: "100%" }}
        placeholder="选择"
      />
    );
  }

  if (isSelectType(field.type)) {
    const multiple = ARRAY_VALUE_OPS.has(op as never) || field.type === 'multiSelect';
    return (
      <ChoiceSelect
        field={field}
        multiple={multiple}
        value={Array.isArray(value) ? value.map((v) => String(v)) : typeof value === 'string' && choiceById(field, value) ? value : undefined}
        onChange={(v) => onChange(v)}
      />
    );
  }

  if (op === 'is_between' && onChange2) {
    const timed = isDateType(field.type) && field.type !== 'date';
    return (
      <div className={timed ? 'flex flex-col gap-1 w-full' : 'flex items-center gap-1.5 w-full'}>
        <div className="flex-1 min-w-0"><BetweenInput field={field} hintField={originalField} value={value} onChange={onChange} /></div>
        <span className="text-text-3 text-xs shrink-0">至</span>
        <div className="flex-1 min-w-0"><BetweenInput field={field} hintField={originalField} value={value2} onChange={onChange2} /></div>
      </div>
    );
  }

  if (isNumericType(field.type)) {
    if (ARRAY_VALUE_OPS.has(op as never)) {
      return (
        <Select
          size="small"
          mode="tags"
          value={Array.isArray(value) ? value.map(String) : []}
          onChange={(tags) => onChange(tags.map(Number).filter((n) => Number.isFinite(n)))}
          tokenSeparators={[',', '，']}
          style={{ width: "100%" }}
          placeholder="输入多个值，回车分隔"
          open={false}
        />
      );
    }
    return (
      <InputNumber size="small" value={toNumber(value)} onChange={(v) => onChange(v)} style={{ width: "100%" }} {...numberHintOf(originalField)} />
    );
  }

  if (isDateType(field.type)) {
    return <DateValue field={field} value={value} onChange={onChange} />;
  }

  if (ARRAY_VALUE_OPS.has(op as never)) {
    return (
      <Select
        size="small"
        mode="tags"
        value={Array.isArray(value) ? value.map(String) : []}
        onChange={(tags) => onChange(tags)}
        tokenSeparators={[',', '，']}
        style={{ width: "100%" }}
        placeholder="输入多个值，回车分隔"
        open={false}
      />
    );
  }

  return <Input size="small" value={typeof value === 'string' ? value : ''} onChange={(e) => onChange(e.target.value)} style={{ width: "100%" }} placeholder="输入值" allowClear />;
}

/** hintField 是没换成结果类型的原字段：公式列的显示格式挂在它身上 */
function BetweenInput({ field, hintField, value, onChange }: { field: Field; hintField: Field; value: unknown; onChange: (v: unknown) => void }) {
  if (isNumericType(field.type)) {
    return <InputNumber size="small" value={toNumber(value)} onChange={(v) => onChange(v)} style={{ width: "100%" }} {...numberHintOf(hintField)} />;
  }
  return <DateValue field={field} value={value} onChange={onChange} />;
}

function DateValue({ field, value, onChange }: { field: Field; value: unknown; onChange: (v: unknown) => void }) {
  if (field.type !== 'date') {
    // 时间字段的比较值必须是 RFC3339。原生输入在窄屏也能同时选日期和时间。
    return (
      <Input
        type="datetime-local"
        size="small"
        step={1}
        aria-label={field.name + '日期时间'}
        value={typeof value === 'string' && value ? dayjs(value).format('YYYY-MM-DDTHH:mm:ss') : ''}
        onChange={(event) => onChange(event.target.value ? new Date(event.target.value).toISOString() : '')}
      />
    );
  }
  return (
    <DatePicker
      size="small"
      value={typeof value === 'string' && value ? dayjs(value) : null}
      onChange={(d: Dayjs | null) => onChange(d ? d.format('YYYY-MM-DD') : '')}
      style={{ width: "100%" }}
    />
  );
}
