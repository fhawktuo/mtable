import type { CellValue, Field, RecordData } from '@/api/types';
import type { FormGroupField, FormPublic, ViewFormConfig } from '@/api/types-m2-views';
import type { FieldLike } from '@/features/record/FieldInput';
import { isEmptyValue } from '@/shared/filterEval';
import { textFormatOfField } from '@/shared/textFormat';

/**
 * 表单视图搭建器与公开表单页共用的纯逻辑（合同 §1.3、§2.6）：
 * 必填性的合并、label / help 的回退、提交前的必填校验与提交数据的裁剪。
 */

export type FormStatus = 'open' | 'closed' | 'expired';

/** 关闭或过了截止时间都算停收 */
export function formStatus(form: Pick<ViewFormConfig, 'closed' | 'expiresAt'>, nowMs = Date.now()): FormStatus {
  if (form.closed) return 'closed';
  if (form.expiresAt) {
    const ms = Date.parse(form.expiresAt);
    if (!Number.isNaN(ms) && ms <= nowMs) return 'expired';
  }
  return 'open';
}

/** 字段本身必填的，表单里必然必填：只能收紧不能放宽 */
export function effectiveRequired(fieldRequired: boolean, groupRequired: boolean): boolean {
  return fieldRequired || groupRequired;
}

/** 预览 / 公开页共用的一行字段：已算好 label、help、required */
export interface ShellField {
  field: FieldLike;
  label: string;
  help: string | null;
  required: boolean;
}

const groupOf = (form: ViewFormConfig, fieldId: string) => form.fields.find((g) => g.fieldId === fieldId);

/** 搭建器预览：按表单里的顺序列出仍然存在且可写的字段（被删掉的跳过） */
export function shellFieldsOf(form: ViewFormConfig, fields: Field[], onlySelected: boolean): ShellField[] {
  const out: ShellField[] = [];
  const seen = new Set<string>();
  for (const g of form.fields) {
    const field = fields.find((f) => f.id === g.fieldId);
    if (!field) continue;
    seen.add(field.id);
    out.push({ field, label: g.label ?? field.name, help: g.help ?? field.description, required: effectiveRequired(field.isRequired, g.required) });
  }
  if (!onlySelected) {
    for (const field of fields) {
      if (seen.has(field.id)) continue;
      out.push({ field, label: field.name, help: field.description, required: field.isRequired });
    }
  }
  return out;
}

export function shellFieldsOfPublic(pub: FormPublic, publicToken: string): ShellField[] {
  return pub.fields.map((f) => ({
    field: { id: f.fieldId, tableId: pub.table.id, publicToken, type: f.type, options: f.options, invalidated: f.invalidated },
    label: f.label ?? f.name,
    help: f.help,
    required: f.required,
  }));
}

/** 提交前的必填校验：返回 fieldId → 错误文案；空值口径与服务端一致（null / '' / 空数组） */
export function validateRequired(items: readonly ShellField[], values: Record<string, CellValue | undefined>): Record<string, string> {
  const errors: Record<string, string> = {};
  for (const { field, label, required } of items) {
    if (!required) continue;
    if (isEmptyValue(values[field.id])) errors[field.id] = `请填写${label}`;
  }
  return errors;
}

/** 只带填了的值：null / '' 丢掉，false、0、[] 原样保留 */
export function submitDataOf(items: readonly ShellField[], values: Record<string, CellValue | undefined>): RecordData {
  const data: RecordData = {};
  for (const { field } of items) {
    const v = values[field.id];
    if (v === undefined || v === null || v === '') continue;
    data[field.id] = v;
  }
  return data;
}

export const blankGroupField = (fieldId: string): FormGroupField => ({ fieldId, label: null, help: null, required: false });

/** 把字段加进表单（已存在则原样返回）；必填字段加进来时直接置为必填 */
export function withGroupField(form: ViewFormConfig, field: Pick<Field, 'id' | 'isRequired'>): ViewFormConfig {
  if (groupOf(form, field.id)) return form;
  return { ...form, fields: [...form.fields, { ...blankGroupField(field.id), required: field.isRequired }] };
}

export function withoutGroupField(form: ViewFormConfig, fieldId: string): ViewFormConfig {
  const next: ViewFormConfig = { ...form, fields: form.fields.filter((g) => g.fieldId !== fieldId) };
  // X2：回执字段被拿出表单 → 回执一并解除（服务端要求回执字段必须还在表单里）
  return next.receiptEmailFieldId === fieldId ? { ...next, receiptEmailFieldId: null } : next;
}

/* ---------- X2：品牌图 / 跳转 / 回执 ---------- */

/** 与服务端 mt-core::file::MAX_BRAND_IMAGE_BYTES 一致 */
export const BRAND_IMAGE_MAX_BYTES = 2 * 1024 * 1024;
export const BRAND_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'];
/** 成功页有跳转时的倒计时（秒） */
export const REDIRECT_COUNTDOWN_S = 5;
/** 点名通知的成员上限（与服务端 mt-core::meta::MAX_FORM_NOTIFY_MEMBERS 一致） */
export const MAX_FORM_NOTIFY_MEMBERS = 20;

/** 上传前预检品牌图；返回问题文案，null = 可以上传 */
export function brandImageProblem(file: Pick<File, 'type' | 'size'>): string | null {
  if (!BRAND_IMAGE_TYPES.includes(file.type)) return '品牌图只能是 PNG、JPEG、WebP 或 GIF';
  if (file.size > BRAND_IMAGE_MAX_BYTES) return '品牌图不能超过 2 MB';
  return null;
}

/** 能放进回执的字段：表单里已放入、邮箱格式的单行文本 */
export function receiptCandidates(form: ViewFormConfig, fields: readonly Field[]): Field[] {
  return form.fields.flatMap((g) => {
    const field = fields.find((f) => f.id === g.fieldId);
    if (!field || field.type !== 'singleLineText' || textFormatOfField(field) !== 'email') return [];
    return [field];
  });
}

export { redirectHostOf, redirectUrlProblem, safeRedirectTarget } from '@/shared/formRedirect';


export function updateGroupField(form: ViewFormConfig, fieldId: string, patch: Partial<Omit<FormGroupField, 'fieldId'>>): ViewFormConfig {
  return { ...form, fields: form.fields.map((g) => (g.fieldId === fieldId ? { ...g, ...patch } : g)) };
}

/** 按新的顺序重排（order 里没列到的保持原相对顺序跟在后面） */
export function reorderGroupFields(form: ViewFormConfig, order: readonly string[]): ViewFormConfig {
  const rank = new Map(order.map((id, i) => [id, i] as const));
  const fields = [...form.fields].sort((a, b) => (rank.get(a.fieldId) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.fieldId) ?? Number.MAX_SAFE_INTEGER));
  return { ...form, fields };
}

/** 把数组里的第 from 项挪到第 to 项 */
export function moveItem<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  const [item] = next.splice(from, 1);
  if (item !== undefined) next.splice(to, 0, item);
  return next;
}
