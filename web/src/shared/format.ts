import { memberName } from './memberNames.js';
import type { CellValue, Field, FileRef, Table } from '../api/types';
import { choiceById, fieldValueType, precisionOf } from './fieldMeta.js';
import { formatNumberValue } from './numberFormat.js';
import { zonedParts } from './time.js';

// 数值显示格式（合同 F1）的共享入口：解析与文本形态在 numberFormat.ts，这里统一导出
export * from './numberFormat.js';
// 单行文本格式（合同 F3）：邮箱 / 网址 / 电话的校验与链接地址在 textFormat.ts
export * from './textFormat.js';

const pad2 = (n: number) => String(n).padStart(2, '0');

/** 浏览器 IANA 时区（search 请求的 timeZone） */
export function browserTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'Asia/Shanghai';
}

export function formatNumber(value: unknown, precision: number): string {
  const n = typeof value === 'number' ? value : typeof value === 'string' && value !== '' ? Number(value) : NaN;
  if (!Number.isFinite(n)) return '';
  return n.toFixed(precision);
}

/**
 * 数字原值口径（与后端导出 mt-core export.rs number_text 同一约定）：原始值 + 仅补零到 precision，
 * 绝不按显示精度舍入（0.125 precision=1 → 0.125、300 precision=2 → 300.00）；
 * 极大 / 极小值展开成普通十进制，不出科学计数法。
 */
export function rawNumber(value: unknown, precision: number): string {
  const n = typeof value === 'number' ? value : typeof value === 'string' && value !== '' ? Number(value) : NaN;
  if (!Number.isFinite(n)) return '';
  // String(n) 是最短精确表示，但极大 / 极小会带指数（1e+21、1e-7）：只挪小数点展开，不改数字。
  const neg = n < 0;
  const [m = '0', e] = String(Math.abs(n)).split(/[eE]/);
  const exp = e ? parseInt(e, 10) : 0;
  const [int = '0', frac = ''] = m.split('.');
  const digits = (int + frac).replace(/0+$/, '') || '0';
  const point = int.length + exp;
  let out: string;
  if (point <= 0) out = `0.${'0'.repeat(-point)}${digits}`;
  else if (point >= digits.length) out = digits + '0'.repeat(point - digits.length);
  else out = `${digits.slice(0, point)}.${digits.slice(point)}`;
  const fracLen = out.includes('.') ? out.length - out.indexOf('.') - 1 : 0;
  if (fracLen < precision) out += `${fracLen === 0 ? '.' : ''}${'0'.repeat(precision - fracLen)}`;
  return (neg ? '-' : '') + out;
}

/** 毫秒 → 某时区的 YYYY-MM-DD HH:mm(:ss) */
export function formatDateTimeMs(ms: number, timeZone: string, withSeconds = false): string {
  const p = zonedParts(ms, timeZone);
  const base = `${String(p.year).padStart(4, '0')}-${pad2(p.month)}-${pad2(p.day)} ${pad2(p.hour)}:${pad2(p.minute)}`;
  return withSeconds ? `${base}:${pad2(p.second)}` : base;
}

export function formatDateTime(value: unknown, timeZone: string, withSeconds = false): string {
  if (typeof value !== 'string' || !value) return '';
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? value : formatDateTimeMs(ms, timeZone, withSeconds);
}

/** 附件清单里的文件名（合同 §1.4：多个用「, 」连接） */
export function fileNames(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.map((v) => (typeof v === 'object' && v !== null && typeof (v as FileRef).name === 'string' ? (v as FileRef).name : String(v)));
}

export function formatRelativeDay(value: string, timeZone: string): string {
  const ms = Date.parse(value);
  if (Number.isNaN(ms)) return value;
  const p = zonedParts(ms, timeZone);
  return `${p.month}-${pad2(p.day)}`;
}

type NumberText = (field: Field, value: unknown, schema?: Table[]) => string;

/** 机器口径的数字文本：数字 / 公式原值 + 仅补零到 precision（不按显示精度舍入）；汇总类保持原来的原样文本 */
const rawNumberText: NumberText = (field, value) => (field.type === 'number' || field.type === 'formula' ? rawNumber(value, precisionOf(field)) : String(value));

function cellText(field: Field, value: CellValue, timeZone: string, schema: Table[] | undefined, numberText: NumberText, members?: ReadonlyMap<string, string>): string {
  if (value === null || value === undefined || value === '') return '';
  if (field.type === 'formula') {
    // 公式列的数值结果只认 options.display：先按公式解析，不能换成数字列再读它的 precision
    if (fieldValueType(field) === 'number') return numberText(field, value, schema);
    return cellText({ ...field, type: fieldValueType(field) }, value, timeZone, schema, numberText, members);
  }
  switch (field.type) {
    case 'collaborator':
    case 'createdBy':
    case 'updatedBy':
      return (Array.isArray(value) ? value : [value]).map((id) => memberName(String(id), members)).join('、');
    case 'number':
      return numberText(field, value, schema);
    case 'autoNumber':
      return String(value);
    case 'singleSelect': {
      const c = choiceById(field, value);
      return c ? c.name : '选项不可用';
    }
    case 'multiSelect': {
      if (!Array.isArray(value)) return '';
      return value.map((id) => choiceById(field, id)?.name ?? '选项不可用').join(', ');
    }
    case 'checkbox':
      return value ? '是' : '否';
    case 'attachment':
      return fileNames(value).join(', ');
    case 'date':
      return String(value).slice(0, 10);
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt':
      return formatDateTime(value, timeZone);
    case 'rollup':
    case 'conditionalRollup':
      // 汇总 / 条件汇总（合同 API-M7 §2.2 / §3）：数值结果按列的显示格式写（合同 F1）；values 是值清单用「, 」拼接；
      // 日期类的 min/max 是 ISO 文本原样；失效恒 null → 上面的空串
      if (Array.isArray(value)) return value.map((v) => String(v)).join(', ');
      return typeof value === 'number' ? numberText(field, value, schema) : String(value);
    default:
      return String(value);
  }
}

/**
 * 单元格纯文本展示（任何类型都能降级成字符串）。数字 / 公式 / 汇总按显示格式写（货币、百分比等）；
 * schema 是当前可见的全部表，汇总列继承来源格式时要靠它找到被汇总字段。
 */
export function displayText(field: Field, value: CellValue, timeZone: string, schema?: Table[], members?: ReadonlyMap<string, string>): string {
  return cellText(field, value, timeZone, schema, formatNumberValue, members);
}

/**
 * 机器口径的文本（复制、导出、自动化匹配键）：与 displayText 同一套类型规则，但数字不带货币 / 百分比等单位，
 * 保持原值口径。
 */
export function machineText(field: Field, value: CellValue, timeZone: string): string {
  return cellText(field, value, timeZone, undefined, rawNumberText);
}
