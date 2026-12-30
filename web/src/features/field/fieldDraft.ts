import { operatorsForField } from '@/shared/fieldOperators';
import type { ButtonColor, ChoiceInput, DisplayOptions, Field, FieldOptions, FieldOptionsInput, FieldType, FilterConj, FilterGroup, FilterOp, FormulaType, NumberFormat, RollupAgg, TextFormat } from '@/api/types';
import { textFormatOf, textFormatOptions } from '@/shared/textFormat';
import { ARRAY_VALUE_OPS, NO_VALUE_OPS } from '@/shared/filterOps';
import {
  DEFAULT_CURRENCY_SYMBOL, NUMERIC_ROLLUP_AGGS, defaultMaxOf, isDisplayFormat, isNumberFormat, maxIssue, symbolIssue, type DisplayFormat, type NumberDisplay,
} from '@/shared/numberFormat';
import { isPaletteColorKey, PALETTE_BASE_KEYS, type PaletteColorKey } from '@/theme/palette';

export interface ChoiceDraft {
  /** 已有选项的 id；新建的为 null（服务端生成） */
  id: string | null;
  key: string;
  name: string;
  color: PaletteColorKey | null;
}

/** 数字字段的显示格式草稿（合同 F1 §1）：货币才有符号，进度 / 评分才有满值；切换格式时不相关的键清掉 */
export interface NumberFormatDraft {
  format: NumberFormat;
  /** 仅 currency；默认 ¥ */
  symbol: string;
  /** 仅 progress / rating 的满值；null = 还没填（保存时按该格式的默认） */
  max: number | null;
}

/** 公式 / 汇总 / 条件汇总的显示配置草稿（合同 F1 §3）：format 为空串 = 默认（普通数字，汇总列跟随来源字段） */
export interface DisplayDraft {
  format: DisplayFormat | '';
  symbol: string;
  max: number | null;
  /** 0–8，默认 2；只在该格式下有效 */
  precision: number;
}

export interface FieldDraft {
  name: string;
  type: FieldType;
  description: string;
  isRequired: boolean;
  isUnique: boolean;
  precision: number;
  /** 数字字段的显示格式 */
  numberFormat: NumberFormatDraft;
  /** 单行文本的格式（合同 F3）：邮箱 / 网址 / 电话；plain 就是空 options */
  textFormat: TextFormat;
  /** 公式（结果为数字）/ 汇总 / 条件汇总的显示配置 */
  display: DisplayDraft;
  formulaExpression: string;
  formulaResultType: FormulaType;
  choices: ChoiceDraft[];
  /* ---------- button（合同 API-M3 §5） ---------- */
  buttonLabel: string;
  buttonColor: ButtonColor;
  /** 绑定的自动化；null = 没绑 */
  automationId: string | null;
  buttonConfirm: string;
  /* ---------- link（合同 API-M7 §1.1） ---------- */
  /** 目标表 id；null = 还没选 */
  linkTargetTableId: string | null;
  /** 双向开关；默认开（会在对方表自动建一个反向字段） */
  linkBidirectional: boolean;
  /** 每条记录允许关联多个目标；默认 true 以保持当前行为 */
  memberMultiple: boolean;
  linkMultiple: boolean;
  linkSourceFieldId: string | null;
  linkTargetFieldId: string | null;
  /* ---------- rollup（合同 API-M7 §2.1） ---------- */
  /** 本表 link 字段 id；null = 还没选 */
  rollupLinkFieldId: string | null;
  /** 目标表里被汇总的字段 id；null = 还没选（先选关联字段再选它） */
  rollupTargetFieldId: string | null;
  /** 聚合函数；null = 还没选 */
  rollupAgg: RollupAgg | null;
  /* ---------- conditionalRollup（合同 API-M7 §3） ---------- */
  /** 直接汇总的目标表 id；null = 还没选 */
  condTargetTableId: string | null;
  /** 目标表里被汇总的字段 id；null = 还没选 */
  condTargetFieldId: string | null;
  /** 聚合函数；null = 还没选 */
  condAgg: RollupAgg | null;
  /** 筛选规则草稿；rules 空 = 无筛选（全表聚合） */
  condFilter: CondFilterDraft;
}

export const BUTTON_COLORS: readonly ButtonColor[] = ['blue', 'green', 'red', 'yellow', 'purple', 'gray'];

export const BUTTON_COLOR_LABELS: Record<ButtonColor, string> = {
  blue: '蓝', green: '绿', red: '红', yellow: '黄', purple: '紫', gray: '灰',
};

/* ---------- conditionalRollup 的筛选草稿（合同 API-M7 §3，M7-C） ---------- */

/** 条件汇总筛选规则草稿：refFieldId 非空 = 值引用本行字段（{{字段id}} 整值代入，优先于常量） */
export interface CondRuleDraft {
  /** 目标表字段 id */
  fieldId: string;
  op: FilterOp;
  /** 常量值 */
  value: unknown;
  /** is_between 的第二值 */
  value2: unknown;
  /** 本表字段 id；null = 用常量 */
  refFieldId: string | null;
}

export interface CondFilterDraft {
  conj: FilterConj;
  rules: CondRuleDraft[];
}

/** 整值 {{uuid}} 模板（前后不许有别的字符，内层可带空白）；其余原样保留 */
const WHOLE_TEMPLATE_RE = /^\{\{\s*([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\s*\}\}$/;

function refOfValue(value: unknown): string | null {
  if (typeof value === 'string' && value === '{{record.id}}') return 'record.id';
  return typeof value === 'string' ? (WHOLE_TEMPLATE_RE.exec(value)?.[1] ?? null) : null;
}

function isEmptyCondValue(v: unknown): boolean {
  return v === undefined || v === null || v === '' || (Array.isArray(v) && v.length === 0);
}

/** 已保存的 filter → 草稿（嵌套组按 M1 口径拍平；整值模板识别为本行字段引用） */
export function condFilterToDraft(filter: FilterGroup | null | undefined): CondFilterDraft {
  const rules: CondRuleDraft[] = [];
  const walk = (group: FilterGroup) => {
    for (const node of group.children) {
      if ('children' in node) walk(node);
      else rules.push({ fieldId: node.fieldId, op: node.op, value: node.value, value2: node.value2, refFieldId: refOfValue(node.value) });
    }
  };
  if (filter) walk(filter);
  return { conj: filter?.conj ?? 'and', rules };
}

/** 规则是否填完整（引用优先于常量；不需要值的算子恒完整） */
export function isCondRuleComplete(rule: CondRuleDraft, fields: Field[]): boolean {
  const field = fields.find((f) => f.id === rule.fieldId);
  if (!field) return false;
  if (!operatorsForField(field).includes(rule.op)) return false;
  if (NO_VALUE_OPS.has(rule.op)) return true;
  if (rule.refFieldId) return true;
  if (isEmptyCondValue(rule.value)) return false;
  if (rule.op === 'is_between' && isEmptyCondValue(rule.value2)) return false;
  return true;
}

/** 草稿 → 合同 FilterGroup：只保留完整规则；没有完整规则 → null（= 无筛选，全表聚合） */
export function condFilterFromDraft(draft: CondFilterDraft, fields: Field[]): FilterGroup | null {
  const children: { fieldId: string; op: FilterOp; value?: unknown; value2?: unknown }[] = [];
  for (const r of draft.rules) {
    if (!isCondRuleComplete(r, fields)) continue;
    const rule: { fieldId: string; op: FilterOp; value?: unknown; value2?: unknown } = { fieldId: r.fieldId, op: r.op };
    if (!NO_VALUE_OPS.has(r.op)) rule.value = r.refFieldId ? '{{' + r.refFieldId + '}}' : r.value;
    if (r.op === 'is_between') rule.value2 = r.value2;
    children.push(rule);
  }
  return children.length ? { conj: draft.conj, children } : null;
}

/** 保存前的规则级校验：返回第一条问题的提示文案，没有问题 → null */
export function condFilterIssue(draft: CondFilterDraft, fields: Field[]): string | null {
  for (const r of draft.rules) {
    const field = fields.find((f) => f.id === r.fieldId);
    if (!field) return '筛选规则还没选字段';
    if (!operatorsForField(field).includes(r.op)) return '字段「' + field.name + '」不支持该筛选算子';
    if (NO_VALUE_OPS.has(r.op)) continue;
    if (r.op === 'is_between') {
      if (r.refFieldId || isEmptyCondValue(r.value) || isEmptyCondValue(r.value2)) return '「介于」要填两个常量值（不支持引用本行字段）';
      continue;
    }
    if (ARRAY_VALUE_OPS.has(r.op)) {
      if (r.refFieldId || isEmptyCondValue(r.value)) return '该算子的值要填常量清单（不支持引用本行字段）';
      continue;
    }
    if (!r.refFieldId && isEmptyCondValue(r.value)) return '筛选条件要么填常量值，要么选本行字段引用';
  }
  return null;
}

let seq = 0;
export function draftKey(): string {
  seq += 1;
  return `c${seq}`;
}

export function emptyNumberFormat(): NumberFormatDraft {
  return { format: 'number', symbol: DEFAULT_CURRENCY_SYMBOL, max: null };
}

export function emptyDisplay(): DisplayDraft {
  return { format: '', symbol: DEFAULT_CURRENCY_SYMBOL, max: null, precision: 2 };
}

export function emptyDraft(type: FieldType = 'singleLineText'): FieldDraft {
  return { name: '', type, description: '', isRequired: false, isUnique: false, precision: 2, numberFormat: emptyNumberFormat(), textFormat: 'plain', display: emptyDisplay(), formulaExpression: '', formulaResultType: 'number', choices: [], buttonLabel: '', buttonColor: 'blue', automationId: null, buttonConfirm: '', linkTargetTableId: null, linkBidirectional: true, memberMultiple: false, linkMultiple: true, linkSourceFieldId: null, linkTargetFieldId: null, rollupLinkFieldId: null, rollupTargetFieldId: null, rollupAgg: null, condTargetTableId: null, condTargetFieldId: null, condAgg: null, condFilter: { conj: 'and', rules: [] } };
}

/* ---------- 显示格式（合同 F1） ---------- */

/** 已保存的数字选项 → 草稿；满值缺省落到该格式的默认（进度 1、评分 5） */
export function numberFormatFromOptions(o: FieldOptions | null | undefined): NumberFormatDraft {
  const format = isNumberFormat(o?.format) ? o.format : 'number';
  return {
    format,
    symbol: typeof o?.symbol === 'string' && o.symbol ? o.symbol : DEFAULT_CURRENCY_SYMBOL,
    max: typeof o?.max === 'number' ? o.max : defaultMaxOrNone(format),
  };
}

/** 已保存的 display → 草稿；没有或格式不认识 = 默认（普通数字） */
export function displayFromOptions(o: FieldOptions | null | undefined): DisplayDraft {
  const d = o?.display;
  const format = d && isDisplayFormat(d.format) ? d.format : '';
  return {
    format,
    symbol: typeof d?.symbol === 'string' && d.symbol ? d.symbol : DEFAULT_CURRENCY_SYMBOL,
    max: typeof d?.max === 'number' ? d.max : defaultMaxOrNone(format),
    precision: typeof d?.precision === 'number' ? d.precision : 2,
  };
}

/** 满值只属于进度 / 评分；'' 按数字处理（没有满值） */
function defaultMaxOrNone(format: NumberFormat | ''): number | null {
  return format === 'progress' || format === 'rating' ? defaultMaxOf(format) : null;
}

/** 切换数字格式：只保留新格式用得上的参数，满值落到该格式的默认 */
export function withNumberFormat(d: FieldDraft, format: NumberFormat): FieldDraft {
  return { ...d, numberFormat: { format, symbol: DEFAULT_CURRENCY_SYMBOL, max: defaultMaxOrNone(format) } };
}

/** 切换公式 / 汇总的显示格式；'' = 默认（普通数字，汇总列跟随来源字段）。小数位保留，符号 / 满值按新格式重来 */
export function withDisplayFormat(d: DisplayDraft, format: DisplayFormat | ''): DisplayDraft {
  return { ...d, format, symbol: DEFAULT_CURRENCY_SYMBOL, max: defaultMaxOrNone(format) };
}

/** 草稿 → 解析器用的显示配置（样例用）：没填的满值按该格式的默认 */
export function numberDisplayOfDraft(n: NumberFormatDraft, precision: number): NumberDisplay {
  return { format: n.format, symbol: n.symbol.trim() || DEFAULT_CURRENCY_SYMBOL, max: n.max ?? defaultMaxOf(n.format), precision };
}

export function displayOfDraft(d: DisplayDraft): NumberDisplay | null {
  if (!d.format) return null;
  return { format: d.format, symbol: d.symbol.trim() || DEFAULT_CURRENCY_SYMBOL, max: displayMax(d), precision: d.precision };
}

function displayMax(d: DisplayDraft): number {
  return d.max ?? defaultMaxOf(d.format || 'number');
}

/** 符号 / 满值的问题：数字字段定位到 symbol / max，display 定位到 display */
function formatParamIssue(format: NumberFormat, symbol: string, max: number | null, where: 'number' | 'display'): DraftIssue | null {
  if (format === 'currency') {
    const issue = symbolIssue(symbol.trim());
    if (issue) return { field: where === 'number' ? 'symbol' : 'display', message: issue };
  }
  if ((format === 'progress' || format === 'rating') && max !== null) {
    // 没填满值（null）保存时按该格式的默认，不算错
    const issue = maxIssue(format, max);
    if (issue) return { field: where === 'number' ? 'max' : 'display', message: issue };
  }
  return null;
}

/** 数字字段的 options：只带该格式用得上的键；number 只带 precision（旧 {"precision":0} 载荷不变） */
function numberFormatOptions(n: NumberFormatDraft, precision: number): FieldOptionsInput {
  switch (n.format) {
    case 'currency':
      return { precision, format: 'currency', symbol: n.symbol.trim() || DEFAULT_CURRENCY_SYMBOL };
    case 'percent':
      return { precision, format: 'percent' };
    case 'progress':
    case 'rating':
      return { precision, format: n.format, max: n.max ?? defaultMaxOf(n.format) };
    default:
      return { precision };
  }
}

/** 公式 / 汇总的 options.display（合同 F1 §3）；默认（普通数字）不带这个键，precision 为默认 2 时也不带 */
function displayOptions(d: DisplayDraft): Pick<FieldOptionsInput, 'display'> {
  if (!d.format) return {};
  const display: DisplayOptions = { format: d.format };
  if (d.format === 'currency') display.symbol = d.symbol.trim() || DEFAULT_CURRENCY_SYMBOL;
  if (d.format === 'progress' || d.format === 'rating') display.max = displayMax(d);
  if (d.precision !== 2) display.precision = d.precision;
  return { display };
}

/**
 * 汇总的 agg 是否可以配显示格式（合同 F1 §3）：sum / avg / min / max 才是数值聚合；
 * 日期类（date / dateTime）被汇总字段的 min / max 结果还是日期字符串，同样不算数值。目标
 * 字段类型未知（undefined / null）时按旧口径只看 agg。
 */
export function hasDisplayAgg(agg: RollupAgg | null, targetTy?: FieldType | null): boolean {
  if (!agg || !(NUMERIC_ROLLUP_AGGS as readonly string[]).includes(agg)) return false;
  const dateTarget = targetTy === 'date' || targetTy === 'dateTime';
  return !(dateTarget && (agg === 'min' || agg === 'max'));
}

export function draftFromField(field: Field): FieldDraft {
  const choices = (field.options?.choices ?? []).map((c) => ({ id: c.id, key: draftKey(), name: c.name, color: c.color }));
  const o = field.options;
  return {
    name: field.name,
    type: field.type,
    description: field.description ?? '',
    isRequired: field.isRequired,
    isUnique: field.isUnique,
    precision: typeof o?.precision === 'number' ? o.precision : 2,
    numberFormat: numberFormatFromOptions(field.type === 'number' ? o : null),
    textFormat: textFormatOf(field.type, o),
    display: displayFromOptions(o),
    formulaExpression: o?.expression ?? '',
    formulaResultType: o?.resultType ?? 'number',
    choices,
    buttonLabel: o?.label ?? '',
    buttonColor: o?.color ?? 'blue',
    automationId: o?.automationId ?? null,
    buttonConfirm: o?.confirm ?? '',
    linkTargetTableId: field.type === 'link' && typeof o?.tableId === 'string' ? o.tableId : null,
    linkBidirectional: o?.bidirectional !== false,
    memberMultiple: o?.multiple === true,
    linkMultiple: o?.multiple !== false,
    linkSourceFieldId: field.type === 'link' && o?.filter && 'sourceFieldId' in o.filter ? o.filter.sourceFieldId : null,
    linkTargetFieldId: field.type === 'link' && o?.filter && 'targetFieldId' in o.filter ? o.filter.targetFieldId : null,
    rollupLinkFieldId: field.type === 'rollup' && typeof o?.linkFieldId === 'string' ? o.linkFieldId : null,
    rollupTargetFieldId: field.type === 'rollup' && typeof o?.targetFieldId === 'string' ? o.targetFieldId : null,
    rollupAgg: field.type === 'rollup' && typeof o?.agg === 'string' ? (o.agg as RollupAgg) : null,
    condTargetTableId: o?.source ? o.source.tableId : field.type === 'conditionalRollup' && typeof o?.tableId === 'string' ? o.tableId : null,
    condTargetFieldId: o?.source ? o.source.targetFieldId : field.type === 'conditionalRollup' && typeof o?.targetFieldId === 'string' ? o.targetFieldId : null,
    condAgg: field.type === 'conditionalRollup' && typeof o?.agg === 'string' ? (o.agg as RollupAgg) : null,
    condFilter: o?.source ? condFilterToDraft(o.source.filter) : field.type === 'conditionalRollup' && o?.filter && 'children' in o.filter ? condFilterToDraft(o.filter) : { conj: 'and', rules: [] },
  };
}

export function defaultColorFor(index: number): PaletteColorKey {
  return PALETTE_BASE_KEYS[(index + 1) % PALETTE_BASE_KEYS.length] ?? 'gray';
}

export function newChoice(index: number, name = ''): ChoiceDraft {
  return { id: null, key: draftKey(), name, color: defaultColorFor(index) };
}

export interface DraftIssue {
  /** symbol / max = 数字格式的符号 / 满值；display = 公式 / 汇总的显示配置 */
  field: 'name' | 'choices' | 'precision' | 'symbol' | 'max' | 'display' | 'type' | 'buttonLabel' | 'linkTarget' | 'rollupLink' | 'rollupTarget' | 'rollupAgg' | 'condTarget' | 'condTargetField' | 'condAgg';
  message: string;
}

export function validateDraft(d: FieldDraft): DraftIssue | null {
  if (!d.name.trim()) return { field: 'name', message: '请输入字段名称' };
  if (d.type === 'formula' && !d.formulaExpression.trim()) return { field: 'type', message: '请输入公式' };
  if (d.type === 'number') {
    if (!Number.isInteger(d.precision) || d.precision < 0 || d.precision > 8) {
      return { field: 'precision', message: '小数位数需在 0–8 之间' };
    }
    const issue = formatParamIssue(d.numberFormat.format, d.numberFormat.symbol, d.numberFormat.max, 'number');
    if (issue) return issue;
  }
  // 显示配置只在数值结果上有意义：公式的结果类型是数字、汇总的 agg 是 sum / avg / min / max
  const displayApplies =
    (d.type === 'formula' && d.formulaResultType === 'number') ||
    (d.type === 'rollup' && hasDisplayAgg(d.rollupAgg)) ||
    (d.type === 'conditionalRollup' && hasDisplayAgg(d.condAgg));
  if (displayApplies && d.display.format) {
    if (!Number.isInteger(d.display.precision) || d.display.precision < 0 || d.display.precision > 8) {
      return { field: 'display', message: '显示格式的小数位数需在 0–8 之间' };
    }
    const issue = formatParamIssue(d.display.format, d.display.symbol, d.display.max, 'display');
    if (issue) return issue;
  }
  if (d.type === 'singleSelect' || d.type === 'multiSelect') {
    const names = new Set<string>();
    for (const c of d.choices) {
      const n = c.name.trim();
      if (!n) return { field: 'choices', message: '选项名称不能为空' };
      if (names.has(n)) return { field: 'choices', message: `选项「${n}」重复` };
      names.add(n);
    }
  }
  if (d.type === 'button') {
    const label = d.buttonLabel.trim();
    if (!label) return { field: 'buttonLabel', message: '请输入按钮文字' };
    if (Array.from(label).length > 20) return { field: 'buttonLabel', message: '按钮文字最多 20 个字' };
  }
  if (d.type === 'link' && !d.linkTargetTableId) {
    return { field: 'linkTarget', message: '请选择要关联的目标表' };
  }
  if (d.type === 'link' && d.linkSourceFieldId !== null && (!d.linkSourceFieldId || !d.linkTargetFieldId)) {
    return { field: 'linkTarget', message: '请选择筛选条件两端的关联字段' };
  }
  if (d.type === 'rollup') {
    if (!d.rollupLinkFieldId) return { field: 'rollupLink', message: '请选择本表的关联字段' };
    if (!d.rollupTargetFieldId) return { field: 'rollupTarget', message: '请选择被汇总的字段' };
    if (!d.rollupAgg) return { field: 'rollupAgg', message: '请选择聚合方式' };
  }
  if (d.type === 'conditionalRollup') {
    if (!d.condTargetTableId) return { field: 'condTarget', message: '请选择要汇总的目标表' };
    if (!d.condTargetFieldId) return { field: 'condTargetField', message: '请选择被汇总的字段' };
    if (!d.condAgg) return { field: 'condAgg', message: '请选择聚合方式' };
  }
  return null;
}

/** 选项序列化；conditionalRollup 的筛选序列化要按目标表字段挑算子，所以要多传一份目标表字段 */
export function draftOptions(d: FieldDraft, condTargetFields: Field[] = []): FieldOptionsInput | null {
  if (d.type === 'formula') return { ...(d.condTargetTableId && d.condTargetFieldId ? {source:{tableId:d.condTargetTableId,targetFieldId:d.condTargetFieldId,filter:condFilterFromDraft(d.condFilter,condTargetFields)}} : {}), expression: d.formulaExpression.trim(), resultType: d.formulaResultType, ...(d.formulaResultType === 'number' ? displayOptions(d.display) : {}) };
  if (d.type === 'number') return numberFormatOptions(d.numberFormat, d.precision);
  // 单行文本：plain 发空对象（服务端归一成空 options，等于放宽校验、不重写历史值）
  if (d.type === 'singleLineText') return textFormatOptions(d.textFormat);
  if (d.type === 'button') {
    // 合同：四个键恒在
    return { label: d.buttonLabel.trim(), color: d.buttonColor, automationId: d.automationId, confirm: d.buttonConfirm.trim() || null };
  }
  if (d.type === 'singleSelect' || d.type === 'multiSelect') {
    return {
      choices: d.choices.map((c) => {
        const choice: ChoiceInput = { name: c.name.trim(), color: c.color && isPaletteColorKey(c.color) ? c.color : null };
        // 已有选项保留 id；新选项不带 id，由服务端生成
        if (c.id) choice.id = c.id;
        return choice;
      }),
    };
  }
  if (d.type === 'collaborator') return { multiple: d.memberMultiple };
  if (d.type === 'link') {
    // reverseFieldId 由服务端维护；multiple 是当前字段的基数设置。
    if (!d.linkTargetTableId) return null;
    return { tableId: d.linkTargetTableId, ...(d.linkMultiple ? {} : { multiple: false }), bidirectional: d.linkBidirectional,
      filter: d.linkSourceFieldId && d.linkTargetFieldId ? { sourceFieldId: d.linkSourceFieldId, targetFieldId: d.linkTargetFieldId } : null };
  }
  if (d.type === 'rollup') {
    // 合同 §2.1：前端发三键；filter 首版不做
    if (!d.rollupLinkFieldId || !d.rollupTargetFieldId || !d.rollupAgg) return null;
    return { linkFieldId: d.rollupLinkFieldId, targetFieldId: d.rollupTargetFieldId, agg: d.rollupAgg, ...(hasDisplayAgg(d.rollupAgg) ? displayOptions(d.display) : {}) };
  }
  if (d.type === 'conditionalRollup') {
    // 合同 §3：前端发三键 + 可选 filter；不完整规则丢弃，全部不完整 = 无筛选（全表聚合）
    if (!d.condTargetTableId || !d.condTargetFieldId || !d.condAgg) return null;
    return { tableId: d.condTargetTableId, targetFieldId: d.condTargetFieldId, agg: d.condAgg, filter: condFilterFromDraft(d.condFilter, condTargetFields), ...(hasDisplayAgg(d.condAgg) ? displayOptions(d.display) : {}) };
  }
  return null;
}
