import type { CellValue, Choice, CreateTableFieldType, Field, FieldType, FilterGroup, RecordItem, RollupAgg } from '../api/types';
import { isFilterGroup } from './filterOps.js';

export type { RollupAgg };

export const FIELD_TYPE_LIST: readonly FieldType[] = [
  'singleLineText', 'longText', 'number', 'autoNumber',
  'singleSelect', 'multiSelect', 'checkbox', 'date', 'dateTime', 'createdAt', 'updatedAt', 'collaborator', 'createdBy', 'updatedBy', 'attachment', 'button', 'link', 'rollup', 'conditionalRollup', 'formula',
];

/** 建表预置字段能完整配置的类型；按钮、关联、汇总需建表后用字段设置配置。 */
export const TABLE_PRESET_FIELD_TYPES: readonly CreateTableFieldType[] = [
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'collaborator', 'createdBy', 'updatedBy', 'attachment',
] as const;

export function isCreateTableFieldType(type: FieldType): type is CreateTableFieldType {
  return (TABLE_PRESET_FIELD_TYPES as readonly FieldType[]).includes(type);
}

export const FIELD_TYPE_LABELS: Record<FieldType, string> = {
  singleLineText: '单行文本',
  longText: '多行文本',
  number: '数字',
  autoNumber: '自动编号',
  singleSelect: '单选',
  multiSelect: '多选',
  checkbox: '复选框',
  date: '日期',
  dateTime: '日期时间',
  createdAt: '创建时间',
  updatedAt: '更新时间',
  attachment: '附件',
  button: '按钮',
  collaborator: '成员', createdBy: '创建人', updatedBy: '修改人',
  link: '关联',
  rollup: '汇总',
  conditionalRollup: '条件汇总',
  formula: '公式',
};

// rollup / conditionalRollup 与后端 is_read_only 同口径（crates/mt-core/src/field.rs）：值由系统现算，不能写
const READONLY_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['autoNumber', 'createdBy', 'updatedBy', 'createdAt', 'updatedAt', 'button', 'rollup', 'conditionalRollup', 'formula']);
const SELECT_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['singleSelect', 'multiSelect']);
const NUMERIC_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['number', 'autoNumber']);
const DATE_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['date', 'dateTime', 'createdAt', 'updatedAt']);
const TEXT_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['singleLineText', 'longText']);
/** 附件：值是文件清单；格子里不编辑，在记录抽屉里上传 */
const FILE_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['attachment']);
/** 跨表派生类型（合同 API-M7 §0.1）：link / rollup / conditionalRollup 全部开放（M7-C） */
const LINK_TYPES: ReadonlySet<FieldType> = new Set<FieldType>(['link', 'rollup', 'conditionalRollup']);

export function isMemberType(type: FieldType): boolean {
  return ['collaborator', 'createdBy', 'updatedBy'].includes(type);
}
export function isReadOnlyType(type: FieldType): boolean {
  return READONLY_TYPES.has(type);
}
export function isSelectType(type: FieldType): boolean {
  return SELECT_TYPES.has(type);
}
export function isNumericType(type: FieldType): boolean {
  return NUMERIC_TYPES.has(type);
}
export function isDateType(type: FieldType): boolean {
  return DATE_TYPES.has(type);
}
export function isTextType(type: FieldType): boolean {
  return TEXT_TYPES.has(type);
}
export function isFileType(type: FieldType): boolean {
  return FILE_TYPES.has(type);
}
export function isLinkType(type: FieldType): boolean {
  return LINK_TYPES.has(type);
}
/** link 字段的目标表 id（非 link 恒 null） */
export function linkTargetTableId(field: Field): string | null {
  return field.type === 'link' && typeof field.options?.tableId === 'string' ? field.options.tableId : null;
}
/** 读时判定的失效布尔（合同 API-M7 D14 由服务端计算，前端只展示） */
export function isFieldInvalidated(field: Field): boolean {
  return field.invalidated === true;
}
/** 关系、成员、按钮与附件都没有可排序的键。公式按结果类型排序。 */
export function isSortableType(type: FieldType): boolean {
  return type !== 'button' && !isFileType(type) && !isMemberType(type) && !LINK_TYPES.has(type);
}
/** 导入时能新建的字段类型。关联需先配置目标表。 */
export function isImportableType(type: FieldType): boolean {
  return !READONLY_TYPES.has(type) && !FILE_TYPES.has(type) && !LINK_TYPES.has(type);
}

/** 已配置目标表的关联字段也可以接收导入的记录名称。 */
export function isMappableType(type: FieldType): boolean {
  return isImportableType(type) || type === 'link';
}

/** 公开表单不提供成员名册、附件或只读字段。 */
export function isFormWritableType(type: FieldType): boolean {
  return type !== 'collaborator' && !READONLY_TYPES.has(type) && !FILE_TYPES.has(type);
}

export function isFormWritable(field: Pick<Field, 'type' | 'options'>): boolean {
  return isFormWritableType(field.type) && field.options?.format !== 'ai';
}

export function isModelInput(field: Pick<Field, 'type' | 'options'>): boolean {
  return isFormWritable(field) && field.type !== 'link';
}

/* ---------- 关联值（合同 API-M7 §1.2 / D13） ---------- */

/** 单元格里最多关联的记录数（与后端 MAX_LINK_ITEMS 一致，合同 §0.3） */
export const LINK_MAX_ITEMS = 1000;

/**
 * 关联值归一（D13）：uuid 字符串数组去重保序（重复 id 折叠、保留首次出现的顺序）；
 * 不是数组 / 元素不是字符串 → null（调用方先做形状校验，这里只认合法输入）；空数组 → null（= 清空）。
 */
export function normalizeLinkIds(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  const out: string[] = [];
  for (const v of value) {
    if (typeof v !== 'string') return null;
    if (!out.includes(v)) out.push(v);
  }
  return out.length ? out : null;
}

/** 展示用的宽松取值：拿到 id 数组，坏值直接丢弃（格子显示层不做报错） */
export function linkIdsOf(value: CellValue): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((v): v is string => typeof v === 'string');
}

/* ---------- rollup / 汇总（合同 API-M7 §2） ---------- */

/** rollup 的聚合函数展示名（D6 顺序见 ROLLUP_AGG_ORDER；values = 查找引用 Lookup） */
export const ROLLUP_AGG_LABELS: Record<RollupAgg, string> = {
  sum: '求和',
  avg: '平均',
  max: '最大',
  min: '最小',
  count: '计数',
  countFilled: '非空计数',
  countEmpty: '空计数',
  countUnique: '去重计数',
  values: '查找引用',
};

/** 字段抽屉里 agg 下拉的顺序与取值白名单（合同 §2.1） */
export const ROLLUP_AGG_ORDER: readonly RollupAgg[] = ['sum', 'avg', 'max', 'min', 'count', 'countFilled', 'countEmpty', 'countUnique', 'values'];

/** 能当被汇总字段的原值类型：排除 link / rollup / conditionalRollup / attachment / button（合同 §2.1） */
export const ROLLUP_SOURCE_TYPES: readonly FieldType[] = [
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox', 'date', 'dateTime', 'createdAt', 'updatedAt',
];

/** conditionalRollup 可被汇总的原值字段（合同 §3：附件 / 按钮 / 系统列 / 关联 / 派生都不行，与 prepare_conditional_rollup 同口径） */
export const COND_ROLLUP_SOURCE_TYPES: readonly FieldType[] = [
  'singleLineText', 'longText', 'number', 'singleSelect', 'multiSelect', 'checkbox', 'date', 'dateTime',
];

/** values 上限（合同 §0.3 MAX_ROLLUP_VALUES）：按目标表 position 排序后截 100 */
export const ROLLUP_VALUES_MAX = 100;

export function isRollupType(type: FieldType): boolean {
  return type === 'rollup' || type === 'conditionalRollup';
}

/** 公式结果在筛选、统计和展示时使用配置的值类型。 */
export function fieldValueType(field: Pick<Field, 'type' | 'options'>): FieldType {
  if (field.type !== 'formula') return field.type;
  return ({ number: 'number', text: 'singleLineText', boolean: 'checkbox', date: 'date' } as const)[field.options?.resultType ?? 'number'];
}

/**
 * D6 的 agg 白名单：sum/avg 只准 number/autoNumber，min/max 另允许日期类（合同 D6「日期的 min/max 指日期类」）；
 * count* 与 values 对任意原值字段都可用。不在白名单里的类型（link / rollup / attachment / button）返回 []。
 */
export function rollupAggsForTargetType(type: FieldType): RollupAgg[] {
  if (!(ROLLUP_SOURCE_TYPES as readonly string[]).includes(type)) return [];
  if (type === 'number' || type === 'autoNumber') return [...ROLLUP_AGG_ORDER];
  if (type === 'date' || type === 'dateTime' || type === 'createdAt' || type === 'updatedAt') {
    return ROLLUP_AGG_ORDER.filter((a) => a !== 'sum' && a !== 'avg');
  }
  return ROLLUP_AGG_ORDER.filter((a) => a === 'count' || a === 'countFilled' || a === 'countEmpty' || a === 'countUnique' || a === 'values');
}

/** rollup 字段的配置三元组（非 rollup / 形状不完整恒 null） */
export function rollupOptionsOf(field: Pick<Field, 'type' | 'options'>): { linkFieldId: string; targetFieldId: string; agg: RollupAgg } | null {
  if (field.type !== 'rollup') return null;
  const o = field.options;
  if (!o || typeof o.linkFieldId !== 'string' || !o.linkFieldId || typeof o.targetFieldId !== 'string' || !o.targetFieldId) return null;
  if (typeof o.agg !== 'string' || !(ROLLUP_AGG_ORDER as readonly string[]).includes(o.agg)) return null;
  return { linkFieldId: o.linkFieldId, targetFieldId: o.targetFieldId, agg: o.agg as RollupAgg };
}

/* ---------- conditionalRollup / 条件汇总（合同 API-M7 §3） ---------- */

/**
 * 条件汇总的 options 四元组（非条件汇总 / 形状不完整恒 null）。filter 原样保存
 * （形状在创建时已校验），{{本表字段Id}} 模板在读取时按本行数据求值（mock 与后端 rollup.rs 同口径）。
 */
export function conditionalRollupOptionsOf(field: Pick<Field, 'type' | 'options'>): { tableId: string; targetFieldId: string; agg: RollupAgg; filter: FilterGroup | null } | null {
  if (field.type !== 'conditionalRollup') return null;
  const o = field.options;
  if (!o || typeof o.tableId !== 'string' || !o.tableId || typeof o.targetFieldId !== 'string' || !o.targetFieldId) return null;
  if (typeof o.agg !== 'string' || !(ROLLUP_AGG_ORDER as readonly string[]).includes(o.agg)) return null;
  const filter = o.filter ?? null;
  if (filter !== null && (!('children' in filter) || !isFilterGroup(filter))) return null;
  return { tableId: o.tableId, targetFieldId: o.targetFieldId, agg: o.agg as RollupAgg, filter };
}

/** 数值类聚合（格子右对齐展示用）；只有 values 是文本清单 */
export function isNumericRollupAgg(agg: RollupAgg): boolean {
  return agg !== 'values';
}

/** 单元格取值：rollup / conditionalRollup 读顶层 derived（D8，键同 data），其余读 data */
export function cellValueOf(record: Pick<RecordItem, 'data' | 'derived'>, field: Field): CellValue {
  if (isRollupType(field.type) || field.type === 'formula') {
    const v = record.derived?.[field.id];
    return (v === undefined ? null : v) as CellValue;
  }
  return record.data[field.id] ?? null;
}

export function precisionOf(field: Pick<Field, 'type' | 'options'>): number {
  const p = field.options?.precision;
  return typeof p === 'number' ? Math.min(8, Math.max(0, p)) : 2;
}

export function choiceById(field: Field, id: unknown): Choice | undefined {
  if (typeof id !== 'string') return undefined;
  return field.options?.choices?.find((c) => c.id === id);
}

/** 清单里的一项是不是同一个文件（附件按 id 比） */
function sameItem(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a === 'object' && a !== null && typeof b === 'object' && b !== null) {
    const ia = (a as { id?: unknown }).id;
    return ia !== undefined && ia === (b as { id?: unknown }).id;
  }
  return false;
}

/** 判断两条记录里某字段的值是否相同（用于只发改动的字段） */
export function cellEquals(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((v, i) => sameItem(v, b[i]));
  }
  return a === b || (a == null && b == null);
}
