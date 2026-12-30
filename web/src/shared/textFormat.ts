import type { Field, FieldOptions, FieldType, TextFormat } from '../api/types';

/* ---------- 单行文本格式（合同 F3）：邮箱 / 网址 / 电话 ---------- */

/**
 * 规则与 crates/mt-core/src/text_format.rs 同源，两边读同一组样本（crates/mt-core/src/text_format_samples.json）：
 * Rust 单测与这里的 vitest 必须让同一组样本同时通过。只管「写进去的值合不合法」：输入仍是文本，
 * 加号、前导零原样保存，电话不数值化；plain 格式沿用旧口径（不裁空白、不校验内容）。
 */
export const TEXT_FORMATS: readonly TextFormat[] = ['plain', 'email', 'url', 'phone', 'markdown', 'location', 'barcode', 'barcode_ean8', 'barcode_upca', 'ai'];

export const TEXT_FORMAT_LABELS: Record<TextFormat, string> = { plain: '文本', email: '邮箱', url: '网址', phone: '电话', markdown:'富文本',location:'地理位置',barcode:'EAN-13 条码', barcode_ean8: 'EAN-8 条码', barcode_upca: 'UPC-A 条码', ai:'AI 生成' };

export const BARCODE_FORMATS = {
  barcode: { length: 13, detector: 'ean_13' },
  barcode_ean8: { length: 8, detector: 'ean_8' },
  barcode_upca: { length: 12, detector: 'upc_a' },
} as const;

export type BarcodeFormat = keyof typeof BARCODE_FORMATS;
export function isBarcodeFormat(format: TextFormat): format is BarcodeFormat {
  return Object.hasOwn(BARCODE_FORMATS, format);
}

/** 输入框占位：按格式给一个样子，不替代校验 */
export const TEXT_FORMAT_PLACEHOLDERS: Record<TextFormat, string> = {
  plain: '输入内容',markdown:'输入 Markdown',location:'纬度,经度,地点名称',barcode:'13 位数字',ai:'在记录详情中生成',
  barcode_ean8: '8 位数字', barcode_upca: '12 位数字',
  email: 'name@example.com',
  url: 'https://example.com',
  phone: '例如 +86 010-12345678',
};

/** 输入框的说明（抽屉 / 公开表单的帮助文案） */
export const TEXT_FORMAT_HINTS: Record<Exclude<TextFormat, 'plain'>, string> = {
  markdown:'支持受限 Markdown，不加载外部图片',location:'先纬度后经度，英文逗号分隔，名称可省略',barcode:'保留前导零并核对校验位',ai:'管理员在记录详情中手动生成，内容只读',
  barcode_ean8: '保留前导零并核对校验位', barcode_upca: '保留前导零并核对校验位',
  email: '只收单个邮箱地址',
  url: '只收 http / https 开头的完整网址',
  phone: '数字与空格、-、.、(、) 分隔符；加号和前导零原样保留',
};

export const MAX_EMAIL_CHARS = 254;
export const MAX_EMAIL_LOCAL_CHARS = 64;
export const MAX_PHONE_CHARS = 32;
export const MIN_PHONE_DIGITS = 3;
export const MAX_PHONE_DIGITS = 20;
/** 单行文本的长度上限（crates/mt-core/src/field.rs MAX_SHORT_TEXT_CHARS） */
export const MAX_SHORT_TEXT_CHARS = 10_000;

export function isTextFormat(v: unknown): v is TextFormat {
  return typeof v === 'string' && (TEXT_FORMATS as readonly string[]).includes(v);
}

/** 字段的文本格式：只有单行文本带合法的 options.format 才算；其余（含数字的 format）一律 plain */
export function textFormatOf(type: FieldType | undefined, options: FieldOptions | null | undefined): TextFormat {
  return type === 'singleLineText' && isTextFormat(options?.format) ? options.format : 'plain';
}

export function textFormatOfField(field: Pick<Field, 'type' | 'options'>): TextFormat {
  return textFormatOf(field.type, field.options);
}

/* ---------- 校验（与服务端同一顺序、同一文案） ---------- */

/** Unicode 控制字符（Cc）：C0、DEL、C1 */
const CONTROL_RE = /[\u0000-\u001F\u007F-\u009F]/;
/** 单个邮箱：@ 前是 ASCII atext 与点（点不在首尾、不连续），@ 后是至少两段的域名标签；首版只认 ASCII */
const EMAIL_RE = /^[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+)*@[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)+$/;
/** 原文必须以 http:// 或 https:// 开头且紧跟主机名的首字符（WHATWG 会把 `https:///path` 当成主机 path） */
const URL_PREFIX_RE = /^https?:\/\/[^/\\?#]/i;
/** 去掉最前的加号后，电话只许数字与空格、-、.、(、) */
const PHONE_BODY_RE = /^[0-9 .()-]+$/;

const codePoints = (s: string) => [...s].length;

export function emailIssue(s: string): string | null {
  const at = s.lastIndexOf('@');
  if (at < 0) return '应是单个邮箱地址，如 name@mail.example.com';
  if (codePoints(s.slice(0, at)) > MAX_EMAIL_LOCAL_CHARS) return `邮箱 @ 前不能超过 ${MAX_EMAIL_LOCAL_CHARS} 个字符`;
  if (codePoints(s) > MAX_EMAIL_CHARS) return `邮箱总长不能超过 ${MAX_EMAIL_CHARS} 个字符`;
  return EMAIL_RE.test(s) ? null : '应是单个邮箱地址，如 name@mail.example.com';
}

export function urlIssue(s: string): string | null {
  if (/\s/.test(s)) return '网址不能包含空白字符';
  if (!URL_PREFIX_RE.test(s)) return '只支持 http / https 开头的完整网址（需带主机名）';
  let url: URL;
  try {
    url = new URL(s);
  } catch {
    return '网址格式不正确，需为 http(s) 绝对网址';
  }
  if (!url.hostname) return '网址缺少主机名';
  return null;
}

export function phoneIssue(s: string): string | null {
  if (codePoints(s) > MAX_PHONE_CHARS) return `电话不能超过 ${MAX_PHONE_CHARS} 个字符`;
  const plus = s.startsWith('+');
  const body = plus ? s.slice(1) : s;
  if (plus && !/^[0-9]/.test(body)) return '加号后应紧跟国家码数字';
  const digits = (body.match(/[0-9]/g) ?? []).length;
  if (digits < MIN_PHONE_DIGITS || digits > MAX_PHONE_DIGITS) return `电话需包含 ${MIN_PHONE_DIGITS}–${MAX_PHONE_DIGITS} 位数字`;
  if (!PHONE_BODY_RE.test(body)) return '电话只能包含数字与空格、-、.、(、) 分隔符，加号只能在最前';
  return null;
}

export type TextValueResult = { ok: true; value: string | null } | { ok: false; issue: string };

/**
 * 写入前的最终校验（合同 F3 编码步骤 1）：先拒绝任何控制字符（含换行头、制表符），再裁首尾空白；
 * 空白串视为空值（value 为 null，交给必填规则）；按格式校验，通过时返回裁剪后的原文。原因里不带原值。
 * plain 沿用旧口径（服务端 normalize_value 的普通文本分支）：只查长度，不裁空白、不查内容，空串视为空值。
 */
export function normalizeTextValue(format: TextFormat, raw: string): TextValueResult {
  if (codePoints(raw) > MAX_SHORT_TEXT_CHARS) return { ok: false, issue: `文本不能超过 ${MAX_SHORT_TEXT_CHARS} 个字符` };
  if (format === 'plain') return { ok: true, value: raw === '' ? null : raw };
  const control = CONTROL_RE.exec(format==='markdown'||format==='ai' ? raw.replace(/[\r\n\t]/g,'') : raw)?.[0];
  if (control !== undefined) {
    const cp = control.codePointAt(0) ?? 0;
    return { ok: false, issue: `${TEXT_FORMAT_LABELS[format]}不能包含控制字符（U+${cp.toString(16).toUpperCase().padStart(4, '0')}）` };
  }
  const s = raw.trim();
  if (!s) return { ok: true, value: null };
  if (isBarcodeFormat(format) && (s.length !== BARCODE_FORMATS[format].length || !/^\d+$/.test(s) ||
    [...s].reverse().reduce((sum, digit, i) => sum + Number(digit) * (i % 2 ? 3 : 1), 0) % 10)) {
    return { ok: false, issue: '请输入校验位正确的 ' + TEXT_FORMAT_LABELS[format] };
  }
  if (format==='location') {
    const parts=s.split(',');
    if (![90,180].every((limit,i)=>{const part=parts[i]?.trim();return part && /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(part) && Math.abs(Number(part))<=limit;})) return {ok:false,issue:'请输入纬度,经度，纬度范围 ±90，经度范围 ±180'};
  }
  const issue = format === 'email' ? emailIssue(s) : format === 'url' ? urlIssue(s) : format === 'phone' ? phoneIssue(s) : null;
  return issue ? { ok: false, issue } : { ok: true, value: s };
}

/** 只问「有没有问题」（mock 的 validateValue 用）：非字符串也按格式拒 */
export function textValueIssue(format: TextFormat, raw: unknown): string | null {
  if (typeof raw !== 'string') return '应为文本';
  const r = normalizeTextValue(format, raw);
  return r.ok ? null : r.issue;
}

/* ---------- 展示 ---------- */

/**
 * 链接地址：邮箱 → mailto:，电话 → tel:（去掉空格与括号），网址 → 原文；
 * plain 或不合规的历史值 → null（只显示文本，不做链接）。
 */
export function textHref(format: TextFormat, value: string): string | null {
  if (!['phone','url','email'].includes(format) || !value) return null;
  const issue = format === 'email' ? emailIssue(value) : format === 'url' ? urlIssue(value) : phoneIssue(value);
  if (issue) return null;
  if (format === 'email') return `mailto:${value}`;
  if (format === 'phone') return `tel:${value.replace(/[ ()]/g, '')}`;
  return value;
}

/** 输入框按格式设 type / inputMode（移动端键盘、浏览器校验提示） */
export function inputPropsFor(format: TextFormat): { type?: 'email' | 'url' | 'tel'; inputMode?: 'email' | 'url' | 'tel' } {
  switch (format) {
    case 'email':
      return { type: 'email', inputMode: 'email' };
    case 'url':
      return { type: 'url', inputMode: 'url' };
    case 'phone':
      return { type: 'tel', inputMode: 'tel' };
    default:
      return {};
  }
}

/** 草稿 → options：plain 就是空对象（服务端归一成空 options） */
export function textFormatOptions(format: TextFormat): Pick<FieldOptions, 'format'> {
  return format === 'plain' ? {} : { format };
}
