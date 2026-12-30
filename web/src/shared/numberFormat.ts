import type { DisplayOptions, Field, NumberFormat, RollupAgg, Table } from '../api/types';
import { conditionalRollupOptionsOf, fieldValueType, precisionOf, rollupOptionsOf } from './fieldMeta.js';

/**
 * 数值的显示格式（合同 F1）：解析顺序与文本形态都在这里，网格、抽屉、看板、列底、图表标签共用。
 * 只管「怎么写」：存储、输入、排序、公式和统计始终是原值，不在这里缩放。
 */

export const NUMBER_FORMATS: readonly NumberFormat[] = ['number', 'currency', 'percent', 'progress', 'rating'];

/** 公式 / 汇总能配的显示格式：不配 display 就是普通数字，所以这里没有 number */
export type DisplayFormat = DisplayOptions['format'];
export const DISPLAY_FORMATS: readonly DisplayFormat[] = ['currency', 'percent', 'progress', 'rating'];

export const NUMBER_FORMAT_LABELS: Record<NumberFormat, string> = {
  number: '数字', currency: '货币', percent: '百分比', progress: '进度', rating: '评分',
};

export const DEFAULT_CURRENCY_SYMBOL = '¥';
export const DEFAULT_PROGRESS_MAX = 1;
export const DEFAULT_RATING_MAX = 5;
/** 评分满值只允许 1–10 的整数（星星要画得下） */
export const RATING_MAX_RANGE: readonly [number, number] = [1, 10];
/** 货币符号最多 12 个 Unicode 标量 */
export const CURRENCY_SYMBOL_MAX_SCALARS = 12;
/** 结果是一个数值、可以配显示格式的聚合；count* 与 values 不在其列 */
export const NUMERIC_ROLLUP_AGGS: readonly RollupAgg[] = ['sum', 'avg', 'min', 'max'];

export interface NumberDisplay {
  format: NumberFormat;
  /** currency 的符号；其余格式不用 */
  symbol: string;
  /** progress / rating 的满值 */
  max: number;
  precision: number;
}

/** 解析显示格式只看这些：类型、选项与所在表（汇总列找来源字段用）；记录抽屉的 FieldLike 也满足 */
export type DisplayField = Pick<Field, 'type' | 'options'> & { tableId?: string };

/** 普通数字：固定 2 位小数，不带单位 */
export const PLAIN_NUMBER_DISPLAY: NumberDisplay = { format: 'number', symbol: '', max: DEFAULT_PROGRESS_MAX, precision: 2 };

export function isNumberFormat(v: unknown): v is NumberFormat {
  return typeof v === 'string' && (NUMBER_FORMATS as readonly string[]).includes(v);
}

export function isDisplayFormat(v: unknown): v is DisplayFormat {
  return typeof v === 'string' && (DISPLAY_FORMATS as readonly string[]).includes(v);
}

/** 0–8 的整数才算；其它一律回落到 fallback */
export function clampPrecision(p: unknown, fallback = 2): number {
  return typeof p === 'number' && Number.isInteger(p) && p >= 0 && p <= 8 ? p : fallback;
}

/** 默认满值：进度 1、评分 5 */
export function defaultMaxOf(format: NumberFormat): number {
  return format === 'rating' ? DEFAULT_RATING_MAX : DEFAULT_PROGRESS_MAX;
}

const CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/;

/** 货币符号是否合法：非空、不超过 12 个 Unicode 标量、没有控制字符；合法返回 null */
export function symbolIssue(symbol: unknown): string | null {
  if (typeof symbol !== 'string' || !symbol.trim()) return '货币符号不能为空';
  const scalars = Array.from(symbol);
  if (scalars.length > CURRENCY_SYMBOL_MAX_SCALARS) return `货币符号最多 ${CURRENCY_SYMBOL_MAX_SCALARS} 个字`;
  if (scalars.some((c) => CONTROL_CHARS.test(c))) return '货币符号不能包含控制字符';
  return null;
}

/** 满值是否合法：进度为正有限数，评分为 1–10 的整数；合法返回 null */
export function maxIssue(format: NumberFormat, max: unknown): string | null {
  if (format === 'progress') {
    return typeof max === 'number' && Number.isFinite(max) && max > 0 ? null : '进度满值必须是大于 0 的数字';
  }
  if (format === 'rating') {
    return typeof max === 'number' && Number.isInteger(max) && max >= RATING_MAX_RANGE[0] && max <= RATING_MAX_RANGE[1]
      ? null : `评分满分必须是 ${RATING_MAX_RANGE[0]}–${RATING_MAX_RANGE[1]} 的整数`;
  }
  return null;
}

function maxOf(format: NumberFormat, max: unknown): number {
  return maxIssue(format, max) === null ? (max as number) : defaultMaxOf(format);
}

function toFinite(value: unknown): number | null {
  const n = typeof value === 'number' ? value : typeof value === 'string' && value !== '' ? Number(value) : Number.NaN;
  return Number.isFinite(n) ? n : null;
}

/** display 配置 → 显示配置；没有或格式不认识就是普通数字 */
function displayFromOptions(display: DisplayOptions | null | undefined): NumberDisplay | null {
  if (!display || !isDisplayFormat(display.format)) return null;
  return {
    format: display.format,
    symbol: typeof display.symbol === 'string' && display.symbol ? display.symbol : DEFAULT_CURRENCY_SYMBOL,
    max: maxOf(display.format, display.max),
    precision: clampPrecision(display.precision),
  };
}

/** 字段自身的显示配置：数字列看自己的 options；公式列只认 display，不做任何推测（自动编号不在此列，格子仍是整数串） */
function ownDisplay(field: DisplayField): NumberDisplay | null {
  if (field.type === 'number') {
    const o = field.options;
    const format = isNumberFormat(o?.format) ? o.format : 'number';
    return {
      format,
      symbol: format === 'currency' && typeof o?.symbol === 'string' && o.symbol ? o.symbol : DEFAULT_CURRENCY_SYMBOL,
      max: maxOf(format, o?.max),
      precision: precisionOf(field),
    };
  }
  if (field.type === 'formula') return fieldValueType(field) === 'number' ? displayFromOptions(field.options?.display) ?? PLAIN_NUMBER_DISPLAY : null;
  return null;
}

/** 汇总 / 条件汇总的被汇总字段；schema 里没有那张表或那个字段（被行列权限隐藏）→ undefined */
export function rollupSourceField(field: DisplayField, schema?: Table[]): Field | undefined {
  if (!schema || (field.type !== 'rollup' && field.type !== 'conditionalRollup')) return undefined;
  const tableId = field.type === 'rollup'
    ? schema.find((t) => t.id === field.tableId)?.fields.find((f) => f.id === field.options?.linkFieldId && f.type === 'link')?.options?.tableId
    : field.options?.tableId;
  if (typeof tableId !== 'string') return undefined;
  const targetFieldId = field.type === 'rollup' ? rollupOptionsOf(field)?.targetFieldId : conditionalRollupOptionsOf(field)?.targetFieldId;
  return schema.find((t) => t.id === tableId)?.fields.find((f) => f.id === targetFieldId);
}

/**
 * 解析一个字段的数值显示配置（合同「前端显示规则」的解析顺序）：
 * 数字列取自身 options；公式列只认 options.display；汇总 / 条件汇总先认自己的 display，
 * 其次 agg 为 sum / avg / min / max 且来源字段在当前可见 schema 里就继承来源的格式，
 * 来源不可见降级为普通数字；count / distinct 等计数类是整数。不是数值的字段返回 null。
 */
export function numberDisplayOf(field: DisplayField, schema?: Table[]): NumberDisplay | null {
  if (field.type !== 'rollup' && field.type !== 'conditionalRollup') return ownDisplay(field);
  const explicit = displayFromOptions(field.options?.display);
  if (explicit) return explicit;
  const agg = field.type === 'rollup' ? rollupOptionsOf(field)?.agg : conditionalRollupOptionsOf(field)?.agg;
  if (!agg || !(NUMERIC_ROLLUP_AGGS as readonly string[]).includes(agg)) return { ...PLAIN_NUMBER_DISPLAY, precision: 0 };
  const source = rollupSourceField(field, schema);
  return (source && ownDisplay(source)) || PLAIN_NUMBER_DISPLAY;
}

/** 固定小数位的写法；仪表盘换成带千分位的版本，其余地方用 toFixed */
export type FixedText = (n: number, precision: number) => string;
const toFixedText: FixedText = (n, precision) => n.toFixed(precision);
export const groupedText: FixedText = (n, precision) => n.toLocaleString('zh-CN', { minimumFractionDigits: precision, maximumFractionDigits: precision });

/** 去掉末尾的 0：120.00 → 120，75.50 → 75.5（进度与评分的数值部分用） */
export function trimZeros(text: string): string {
  const t = text.includes('.') ? text.replace(/0+$/, '').replace(/\.$/, '') : text;
  return t === '-0' ? '0' : t;
}

/**
 * 按显示配置把数值写成文本：number 固定小数位；currency ¥20.00 / -¥1.50；
 * percent = value×100 加 %；progress = value/max×100（去末尾 0）加 %；rating = 值/满分；null → ''
 */
export function formatByDisplay(display: NumberDisplay, value: unknown, fixed: FixedText = toFixedText): string {
  const n = toFinite(value);
  if (n === null) return '';
  const { precision } = display;
  switch (display.format) {
    case 'currency':
      return (n < 0 ? '-' : '') + display.symbol + fixed(Math.abs(n), precision);
    case 'percent':
      return fixed(n * 100, precision) + '%';
    case 'progress':
      return trimZeros(fixed((n / display.max) * 100, precision)) + '%';
    case 'rating':
      return `${trimZeros(fixed(n, precision))}/${display.max}`;
    default:
      return fixed(n, precision);
  }
}

/** 单元格文本：按字段的显示格式写；空值 → ''。不是数值字段时退回按精度的普通数字 */
export function formatNumberValue(field: DisplayField, value: unknown, schema?: Table[]): string {
  const display = numberDisplayOf(field, schema);
  return display ? formatByDisplay(display, value) : formatByDisplay({ ...PLAIN_NUMBER_DISPLAY, precision: precisionOf(field) }, value);
}

/** 列底 / 分组统计里 sum / avg / min / max / median / std_dev / range 的精度：平均 / 中位数 / 标准差至少保留 2 位，其余跟列的精度 */
export function statDisplayOf(display: NumberDisplay, fn: string): NumberDisplay {
  return fn === 'avg' || fn === 'median' || fn === 'std_dev' ? { ...display, precision: Math.max(display.precision, 2) } : display;
}

/** 分组标题里的数值：只有配了货币 / 百分比 / 进度 / 评级的列才按格式写，普通数字保持原样文本 */
export function groupValueText(field: DisplayField | null | undefined, label: unknown, schema?: Table[]): string {
  const display = field ? numberDisplayOf(field, schema) : null;
  return display && display.format !== 'number' ? formatByDisplay(display, label) : String(label);
}

/** 进度条的填充比例 0–1：超界只截断图形，数字仍显示真实值 */
export function progressRatioOf(display: NumberDisplay, value: unknown): number {
  const n = toFinite(value);
  return n === null ? 0 : Math.min(1, Math.max(0, n / display.max));
}

/** 评分的实心星数：四舍五入后截到 0–满分 */
export function ratingFilledOf(display: NumberDisplay, value: unknown): number {
  const n = toFinite(value);
  return n === null ? 0 : Math.min(display.max, Math.max(0, Math.round(n)));
}

/** 图形的无障碍名称前缀：进度 → 「进度 120%」，评分 → 「评分 3/5」 */
export const GRAPHIC_LABELS: Partial<Record<NumberFormat, string>> = { progress: '进度', rating: '评分' };

/** 抽屉里格式联动的样例值：百分比用 0.125，进度按满值的 3/4，评分取 3（不超过满分） */
export function sampleValueOf(display: NumberDisplay): number {
  switch (display.format) {
    case 'percent': return 0.125;
    case 'progress': return Number((display.max * 0.75).toFixed(6));
    case 'rating': return Math.min(3, display.max);
    default: return 1234.5;
  }
}

/** 编辑时的单位提示：编辑器始终显示原值，这里只说明它会显示成什么；货币的前缀符号本身就是提示 */
export function editHintOf(display: NumberDisplay): string | null {
  switch (display.format) {
    case 'percent':
      return `按比例输入，0.25 显示为 ${formatByDisplay(display, 0.25)}`;
    case 'progress': {
      const half = trimZeros(String(display.max / 2));
      return `满值 ${display.max}，按比例输入：${half} 显示为 ${formatByDisplay(display, Number(half))}`;
    }
    case 'rating':
      return `满分 ${display.max}`;
    default:
      return null;
  }
}
