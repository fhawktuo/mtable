import { allowed, policyOf, identity, withActors } from './permissions.js';
import { usableAsPredecessor } from '../src/shared/dependencies.js';
import type { Revision } from '../src/api/history.js';
import type { Base, ButtonColor, CellValue, Choice, DisplayOptions, Field, FieldOptions, FieldType, FilterGroup, FilterNode, FormulaType, LinkFilter, NumberFormat, RecordData, RecordItem, RollupAgg, Table, View } from '../src/api/types.js';
import type { AnyViewConfig, DailySummary, FormGroupField, RowHeight, SummaryFn, ViewCopyPart, ViewFormConfig, ViewType } from '../src/api/types-m2-views.js';
import type { PaletteColorKey } from '../src/theme/palette.js';
import { redirectUrlProblem } from '../src/shared/formRedirect.js';
import { matchesFilter, validateFilter } from '../src/shared/filterEval.js';
import { isFilterGroup } from '../src/shared/filterOps.js';
import { conditionalRollupOptionsOf, isDateType, isFormWritable, normalizeLinkIds, rollupOptionsOf, ROLLUP_AGG_ORDER, ROLLUP_VALUES_MAX } from '../src/shared/fieldMeta.js';
import { DEFAULT_CURRENCY_SYMBOL, NUMERIC_ROLLUP_AGGS, defaultMaxOf, isDisplayFormat, isNumberFormat, maxIssue, symbolIssue } from '../src/shared/numberFormat.js';
import { TEXT_FORMATS, isTextFormat } from '../src/shared/textFormat.js';
import { isSummaryFn, summaryFnsForField } from '../src/shared/groupStats.js';
import { validateSort } from '../src/shared/sortEval.js';
import { VIEW_COPY_PARTS, VIEW_COPY_PART_LABELS, VIEW_TYPE_LABELS, viewCopyPartAppliesTo } from '../src/shared/viewCopy.js';
import { createAuth, type MockAuth } from './handlers-auth.js';
import type { MockPublicLink, MockShareGrant } from './handlers-shares.js';
import type { CommentsStore } from './handlers-comments.js';
import type { MockFile } from './handlers-files.js';
import type { MockJob } from './handlers-jobs.js';
import type { MockUndoAction } from './handlers-records.js';
import { createLive, type MockLive } from './live.js';
import { SEED_BASE, SEED_TABLES, type SeedTable } from './seed-data.js';
import { conditionalSourceKey, evalFormula, isCalendarDateIso, isConditionalCall, parseFormula, parseFormulaCached, type FormulaEvalContext, type FormulaExpr, type FormulaOutcome } from './formulaEval.js';
import { badRequest, HttpError, isObject, nowIso, shortId, uuid7 } from './util.js';

export interface TableMeta {
  id: string;
  baseId: string;
  name: string;
  description: string | null;
  primaryFieldId: string;
  position: number;
  createdAt: string;
  updatedAt: string;
}

export interface RecordRow extends RecordItem {
  position: number;
}

export interface MockRevision extends Revision {
  event: { before: RecordItem | null; after: RecordItem | null; source: unknown };
}

export interface MockDb {
  bases: Map<string, Base>;
  tables: Map<string, TableMeta>;
  fields: Map<string, Field>;
  views: Map<string, View>;
  records: Map<string, RecordRow>;
  orderVersions: Map<string, number>;
  /** 软删除的 id（任何类型） */
  deleted: Set<string>;
  /** tableId → autoNumber 计数 */
  autoCounters: Map<string, number>;
  /** recordId → 变更历史（写入时直接落；真后端是异步的） */
  history: Map<string, readonly MockRevision[]>;
  /** 导入的实时通知和自动化等到对应快照提交后再发 */
  afterCommit?: (() => void)[];
  /** 单调递增的时钟（保证 id / createdAt 顺序一致） */
  clock(): number;
  /** M4：账号、会话、令牌 */
  auth: MockAuth;
  /** M4：实时总线（内存；GET /events 挂成 SSE） */
  live: MockLive;
  /** M4：评论与关注记录（合同 API-M4 §5、§6.1） */
  comments: CommentsStore;
  /** recordId → 关注的人 */
  watches: Map<string, Set<string>>;
  /** M5：导入 / 导出任务（新的在后；做完的文件内容放在 content 里） */
  jobs: MockJob[];
  /** M5：附件登记（id → 文件；内容不存，GET /files/:id 现造一张 PNG） */
  files: Map<string, MockFile>;
  /** M5-D：回收站（id → 删除时记下的一笔；恢复 / 彻底删除都走它，合同 API-M5 §4） */
  trash: Map<string, TrashEntry>;
  /** M6：MCP key（每个绑一个数据空间；合同 API-M6 §1.3） */
  mcpKeys: Map<string, MockKey>;
  /** S1：视图公开链接（id → 链接；只存摘要）与访客授权（授权串 → 短期票据） */
  publicShares: Map<string, MockPublicLink>;
  shareGrants: Map<string, MockShareGrant>;
  /** C1：可撤销的写入（事务 id → 明细；只记登录会话的记录写入，合同 API-M1 §2.6） */
  undoActions: Map<string, MockUndoAction>;
}

/** MCP key：明文只在创建那一次返回（真后端库里只存摘要） */
export interface MockKey {
  id: string;
  baseId: string;
  name: string;
  scopes: string[];
  userId: string;
  userName: string;
  createdAt: string;
  lastUsedAt: string | null;
  expiresAt: string;
  revokedAt: string | null;
  token: string;
}
export type { MockFile };

/** 回收站里记下「谁删的、什么时候、原名叫什么、挂在哪」；kind 与合同 §4.0 一致 */
export interface TrashEntry {
  /** 独立删除字段时暂存原值，恢复前不返回给记录列表。 */
  fieldValues?: Map<string, CellValue>;
  kind: 'base' | 'table' | 'field' | 'view' | 'record';
  /** 删除时的名字；记录是主字段的值，恢复列表里显示用 */
  name: string;
  baseId: string;
  tableId?: string | null;
  deletedAt: string;
  deletedBy: string | null;
}

export const STEP = 1024;

export function liveTables(db: MockDb, baseId: string): TableMeta[] {
  return [...db.tables.values()]
    .filter((t) => t.baseId === baseId && !db.deleted.has(t.id))
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

export function liveFields(db: MockDb, tableId: string): Field[] {
  return [...db.fields.values()]
    .filter((f) => f.tableId === tableId && !db.deleted.has(f.id))
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

export function liveViews(db: MockDb, tableId: string): View[] {
  return [...db.views.values()]
    .filter((v) => v.tableId === tableId && !db.deleted.has(v.id))
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

export function viewVisibleToCurrentUser(db: MockDb, view: View): boolean {
  if (view.visibleRoles == null) return true;
  const userId = identity.getStore();
  const role = userId ? db.auth.members.get(userId)?.role : undefined;
  return role === 'admin' || role === 'owner' || (!!role && (view.visibleRoles as string[]).includes(role));
}

export function requireVisibleView(db: MockDb, view: View): void {
  if (!viewVisibleToCurrentUser(db, view)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '视图不存在');
}

/** V4：锁着的视图不能改配置 / 改名 / 删除 / 移动 / 改分享，管理员先解锁（服务端 409 VIEW_LOCKED） */
export function assertViewUnlocked(view: View): void {
  if (view.lock?.mode === 'locked') throw new HttpError(409, 'VIEW_LOCKED', `视图「${view.name}」已锁定，请先解锁再修改`);
}

export function liveRecords(db: MockDb, tableId: string): RecordRow[] {
  const p = policyOf(db, tableId);
  const fields = p ? liveFields(db, tableId) : [];
  return [...db.records.values()].filter((r) => r.tableId === tableId && !db.deleted.has(r.id) && allowed(fields, r, p));
}

export function assembleTable(db: MockDb, meta: TableMeta): Table {
  const p = policyOf(db, meta.id);
  return {
    ...meta, restricted: !!p && (p.hiddenFieldIds.length>0 || p.readOnlyFieldIds.length>0 || p.rowMode !== 'all'),
    ...(p?.allowImport===false ? {allowImport:false}:{}), ...(p?.allowExport===false ? {allowExport:false}:{}),
    fields: liveFields(db, meta.id).filter((f) => !p?.hiddenFieldIds.includes(f.id))
      .map((f) => ({ ...decorateField(db, f), readOnly: p?.readOnlyFieldIds.includes(f.id) })),
    views: liveViews(db, meta.id).filter((view) => viewVisibleToCurrentUser(db, view)),
  };
}

/**
 * D14（合同 API-M7 §0.2）：失效是读时判定，不落库——link 的目标表在回收站时 invalidated = true；
 * rollup 的 link 字段失效时也失效；其余字段恒 false。mock 与真后端一样在组装响应时算。
 */
export function decorateField(db: MockDb, f: Field): Field {
  const invalidated = (f.type === 'link' && typeof f.options?.tableId === 'string' && isDeleted(db, f.options.tableId)) || isRollupFieldInvalidated(db, f);
  return { ...f, invalidated };
}

/** link 字段是否已失效（写路径用：对失效字段写值 → FIELD_INVALIDATED） */
export function isLinkFieldInvalidated(db: MockDb, f: Field): boolean {
  return f.type === 'link' && typeof f.options?.tableId === 'string' && isDeleted(db, f.options.tableId);
}

/**
 * 汇总类字段的失效判定（合同 API-M7 D14）：rollup 是 link 字段缺失 / 已删 / 不是 link，或该 link
 * 字段失效（目标表在回收站）；conditionalRollup 是目标表在回收站（M7-C）。失效字段的 derived 恒 null。
 */
export function isRollupFieldInvalidated(db: MockDb, f: Field): boolean {
  if (f.type !== 'conditionalRollup' && f.type !== 'rollup') return false;
  const options = f.type === 'rollup' ? rollupOptionsOf(f) : conditionalRollupOptionsOf(f);
  if (!options) return true;
  const target = db.fields.get(options.targetFieldId);
  if (!target || db.deleted.has(target.id) || db.deleted.has(target.tableId)) return true;
  if ('linkFieldId' in options) {
    const link = db.fields.get(options.linkFieldId);
    if (!link || db.deleted.has(link.id) || link.type !== 'link' || link.options?.tableId !== target.tableId) return true;
  } else if (target.tableId !== options.tableId) return true;
  const invalidRule = (group: FilterGroup): boolean => group.children.some((node) => {
    if (isFilterGroup(node)) return invalidRule(node);
    if (db.deleted.has(node.fieldId) || db.fields.get(node.fieldId)?.tableId !== target.tableId) return true;
    for (const [, id] of JSON.stringify([node.value, node.value2]).matchAll(/\{\{\s*([0-9a-fA-F-]{36})\s*\}\}/g)) {
      if (id && (db.deleted.has(id) || db.fields.get(id)?.tableId !== f.tableId)) return true;
    }
    return false;
  });
  return !!('filter' in options && options.filter && invalidRule(options.filter));
}

/* ---------- rollup 读时计算（合同 API-M7 §2.2；mock 与真后端一样读时直算，不落库） ---------- */

/** 空值口径（countFilled / countEmpty / values 过滤共用）：null / undefined / 空串 / 空数组 */
function isEmptyRollupValue(v: unknown): boolean {
  return v === null || v === undefined || v === '' || (Array.isArray(v) && v.length === 0);
}

/** 数值脏数据按 NULL 跳过（合同 §2.2）：不是有限数字（字符串等）一律当 null */
function numericOrNull(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

/** 非空值去重计数（countUnique）：值可能是数组（多选），JSON 序列化后比 */
function uniqueCount(values: unknown[]): number {
  return new Set(values.map((v) => JSON.stringify(v ?? null))).size;
}

/**
 * 九个 agg 的共同求值（rollup 的关联路径 / conditionalRollup 的整表路径共用，合同 §2.2）：
 * rows = 参与聚合的行数（count 的结果），values = 按行序对齐的被汇总字段值。
 */
function aggregateValues(agg: RollupAgg, rows: number, values: unknown[], targetField: Field | null | undefined): unknown {
  switch (agg) {
    case 'count':
      return rows; // 空关联 / 空表 = 0（合同 §2.2）
    case 'countFilled':
      return values.filter((v) => !isEmptyRollupValue(v)).length;
    case 'countEmpty':
      return values.length - values.filter((v) => !isEmptyRollupValue(v)).length;
    case 'countUnique':
      return uniqueCount(values.filter((v) => !isEmptyRollupValue(v)));
    case 'sum': {
      // 空集 / 全脏 = 0（合同 §2.2）；脏值按 null 跳过
      let total = 0;
      for (const v of values) {
        const n = numericOrNull(v);
        if (n !== null) total += n;
      }
      return total;
    }
    case 'avg': {
      const nums = values.map(numericOrNull).filter((n): n is number => n !== null);
      return nums.length ? nums.reduce((a, b) => a + b, 0) / nums.length : null;
    }
    case 'min':
    case 'max': {
      // 日期类按 ISO 字符串字典序比（合同 D6「日期的 min/max 指日期类」）；数值类只认有限数字，脏值跳过
      if (targetField && isDateType(targetField.type)) {
        const strs = values.filter((v): v is string => typeof v === 'string' && v !== '');
        if (!strs.length) return null;
        return agg === 'min' ? strs.reduce((a, b) => (b < a ? b : a)) : strs.reduce((a, b) => (b > a ? b : a));
      }
      const nums = values.map(numericOrNull).filter((n): n is number => n !== null);
      if (!nums.length) return null;
      return agg === 'min' ? Math.min(...nums) : Math.max(...nums);
    }
    case 'values': {
      // 查找引用：按行序（= 目标表 position 序）的非空值清单，最多 100 个（合同 §0.3）；空集 = []
      return values.filter((v) => !isEmptyRollupValue(v)).slice(0, ROLLUP_VALUES_MAX);
    }
    default:
      return null;
  }
}

/** rollup 单字段在本行的读时计算值；字段形状不完整或已失效恒 null（合同 §2.2） */
export function rollupValueOf(db: MockDb, field: Field, row: RecordRow): unknown {
  const o = rollupOptionsOf(field);
  if (!o || isRollupFieldInvalidated(db, field)) return null;
  const link = db.fields.get(o.linkFieldId);
  if (!link || link.type !== 'link') return null;
  const targetField = db.fields.get(o.targetFieldId);
  const targetTableId = (link.options as FieldOptions | null)?.tableId;
  const ids = normalizeLinkIds(row.data[link.id]) ?? [];
  const targets = ids
    .map((id) => db.records.get(id))
    .filter((r): r is RecordRow => !!r && !db.deleted.has(r.id) && r.tableId === targetTableId)
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)); // 目标表 position 顺序（values 用，§0.3）
  const values = targets.map((r) => (targetField ? r.data[targetField.id] ?? null : null));
  return aggregateValues(o.agg, targets.length, values, targetField);
}

/* ---------- conditionalRollup 读时计算（合同 §3，M7-C；rollup.rs for_conditional_field 同口径） ---------- */

const UUID_RE = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

/** 整值 {{uuid}} 模板（前后不许有别的字符，内层可带空白）；捕获组 = 字段 id */
const COND_WHOLE_RE = /^\{\{\s*([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\s*\}\}$/;

/**
 * 筛选值的 {{字段Id}} 模板按本行求值（rollup.rs substitute_filter 同口径）：
 * 整值模板 → 带类型代入，模板非法或字段缺失 → null；嵌入文本 → 逐个把 {{...}} 换成显示文本
 * （字符串原样、数字 / 布尔转文本，其他 → 空串）；其余原样。
 */
function substituteCondValue(v: unknown, row: RecordRow): unknown {
  if (Array.isArray(v)) return v.map((x) => substituteCondValue(x, row));
  if (typeof v !== 'string') return v;
  if (v.startsWith('{{') && v.endsWith('}}')) {
    const m = COND_WHOLE_RE.exec(v);
    if (!m?.[1]) return null;
    return row.data[m[1]] ?? null;
  }
  if (!v.includes('{{')) return v;
  return v.replace(/\{\{([^{}]*)\}\}/g, (_, inner: string) => {
    const key = inner.trim();
    const val = UUID_RE.test(key) ? row.data[key] : undefined;
    if (typeof val === 'string') return val;
    if (typeof val === 'number') return String(val);
    if (typeof val === 'boolean') return val ? 'true' : 'false';
    return '';
  });
}

/** 把 filter 各规则的 value / value2 按本行代入模板；组形状原样保留 */
function substituteCondFilter(db: MockDb, filter: FilterGroup, row: RecordRow): FilterGroup {
  return {
    conj: filter.conj,
    children: filter.children.map((node) => {
      if (isFilterGroup(node)) return substituteCondFilter(db, node, row);
      const target = db.fields.get(node.fieldId);
      const primary = db.tables.get(row.tableId)?.primaryFieldId;
      const pointsHere = target?.type === 'link' && target.options?.tableId === row.tableId;
      const recordRef = node.value === '{{record.id}}' || (primary && node.value === '{{' + primary + '}}');
      return { ...node, value: pointsHere && recordRef ? [row.id] : substituteCondValue(node.value, row),
        value2: substituteCondValue(node.value2, row) };
    }),
  };
}

/**
 * conditionalRollup 单字段在本行的读时计算值（合同 §3；crates rollup.rs for_conditional_field 同口径）：
 * 目标表全部在册记录（软删除外，按 position 序）先过「筛选值按本行模板代入」的条件再聚合；
 * 无 filter = 全表聚合。字段形状不完整或已失效、被汇总字段没了（后端 target_field_info None）恒 null。
 * 代入后只做结构校验（serde 反序列化语义；值不校验类型——null / 跨类型值交给筛选求值判不匹配）。
 */
export function conditionalRollupValueOf(db: MockDb, field: Field, row: RecordRow): unknown {
  const o = conditionalRollupOptionsOf(field);
  if (!o || isRollupFieldInvalidated(db, field)) return null;
  const targetField = db.fields.get(o.targetFieldId);
  if (!targetField || db.deleted.has(targetField.id)) return null;
  const targetFields = liveFields(db, o.tableId);
  const targets = liveRecords(db, o.tableId).sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
  const substituted = o.filter ? substituteCondFilter(db, o.filter, row) : null;
  if (substituted && (!isFilterGroup(substituted) || (substituted.conj !== 'and' && substituted.conj !== 'or'))) {
    throw new HttpError(400, 'VALIDATION_FAILED', '条件汇总的筛选代入后不合法', { field: field.id });
  }
  const ctx = { fields: targetFields, timeZone: 'Asia/Shanghai', nowMs: Date.now() };
  const matched = substituted ? targets.filter((r) => matchesFilter(r, substituted, ctx)) : targets;
  const values = matched.map((r) => r.data[targetField.id] ?? null);
  return aggregateValues(o.agg, matched.length, values, targetField);
}

/* ---------- formula 读时计算（crates/mt-core/src/formula.rs attach_at 同口径） ---------- */

/** 结果类型判定（crates typed）：null 恒过；其余按 resultType 形状核对，不符 → 单元格错误。 */
function typedFormulaValue(value: unknown, resultType: FormulaType): FormulaOutcome {
  if (value === null || value === undefined) return { ok: true, value: null };
  const valid =
    resultType === 'number' ? typeof value === 'number'
    : resultType === 'text' ? typeof value === 'string'
    : resultType === 'boolean' ? typeof value === 'boolean'
    : isCalendarDateIso(value);
  return valid ? { ok: true, value } : { ok: false, error: '结果与设置的类型不一致' };
}

/** 选择类字段引用进公式时用选项名（attach 的 label 同口径）；其余字段值原样。 */
function selectLabelOf(field: Field, value: unknown): unknown {
  const label = (v: unknown): unknown => {
    const choice = typeof v === 'string' ? field.options?.choices?.find((c) => c.id === v) : undefined;
    return choice ? choice.name : v;
  };
  if (field.type === 'singleSelect') return label(value);
  if (field.type === 'multiSelect') return Array.isArray(value) ? value.map(label) : value;
  return value;
}

export function validateFormulaField(field: Field, fields: Field[]): void {
  const byId = new Map(fields.map((item) => [item.id, item]));
  byId.set(field.id, field);
  const active = new Set<string>();
  const checked = new Set<string>();
  const reject = (code: string, reason: string): never => {
    throw new HttpError(422, code, reason, { field: 'options.expression', reason });
  };
  function walkExpr(expr: FormulaExpr, item: Field): void {
    switch (expr.kind) {
      case 'field': walkField(expr.id); break;
      case 'unary': walkExpr(expr.arg, item); break;
      case 'binary': walkExpr(expr.left, item); walkExpr(expr.right, item); break;
      case 'call': {
        if (!isConditionalCall(expr.name)) {
          expr.args.forEach((arg) => walkExpr(arg, item));
          break;
        }
        try {
          const key = conditionalSourceKey(expr.args);
          if (key === undefined ? !item.options?.source : !Object.hasOwn(item.options?.sources ?? {}, key)) {
            throw new Error('请选择有效的条件聚合来源');
          }
        } catch (error) {
          reject('FORMULA_PARSE_ERROR', (error as Error).message);
        }
        break;
      }
    }
  }
  function walkField(id: string): void {
    if (checked.has(id)) return;
    if (active.has(id)) reject('FORMULA_CYCLE', '公式字段存在循环引用');
    if (active.size >= 32) reject('FORMULA_PARSE_ERROR', '公式引用层级不能超过 32 层');
    const item = byId.get(id) ?? reject('FORMULA_REF_UNKNOWN', '引用的字段不存在');
    if (item.type === 'link' || item.type === 'attachment' || item.type === 'button') {
      reject('FORMULA_PARSE_ERROR', `不能引用字段 ${item.name}`);
    }
    if (item.type === 'formula') {
      const parsed = parseFormulaCached(item.options?.expression ?? '');
      if (!parsed.ok) return reject('FORMULA_PARSE_ERROR', parsed.error);
      active.add(id);
      walkExpr(parsed.expr, item);
      active.delete(id);
    }
    checked.add(id);
  }
  walkField(field.id);
}

interface ParsedFormula {
  conditional?: FormulaEvalContext['conditional'];
  expr: FormulaExpr;
  resultType: FormulaType;
}

/**
 * 一行内按依赖序递归求值（crates attach_at 的 field_value 同口径）：解析结果整表共享一份，
 * 每行一个缓存 + visiting 环保护；引用的字段不存在 / 循环 → 该列进单元格错误（值 null）。
 */
function formulaValueOf(
  fields: Field[], formulas: Map<string, ParsedFormula>, row: RecordRow, out: Record<string, unknown>,
  id: string, cache: Map<string, FormulaOutcome>, visiting: Set<string>, ctx: FormulaEvalContext,
): FormulaOutcome {
  const cached = cache.get(id);
  if (cached) return cached;
  const field = fields.find((f) => f.id === id);
  if (!field) return { ok: false, error: '引用的字段不存在' };
  const parsed = formulas.get(id);
  if (!parsed) {
    // 非公式字段：优先取本次已算出的派生值（rollup），否则本行 data；选择类换成选项名
    return { ok: true, value: selectLabelOf(field, out[id] ?? row.data[id] ?? null) };
  }
  if (visiting.has(id)) return { ok: false, error: '循环引用' };
  visiting.add(id);
  const evaluated = evalFormula(parsed.expr, (dep) => formulaValueOf(fields, formulas, row, out, dep, cache, visiting, ctx), {...ctx, conditional:parsed.conditional});
  const result = evaluated.ok ? typedFormulaValue(evaluated.value, parsed.resultType) : evaluated;
  visiting.delete(id);
  cache.set(id, result);
  return result;
}

function attachFormulaValues(db:MockDb, fields: Field[], row: RecordRow, out: RecordData, ctx: FormulaEvalContext): Record<string, string> {
  const formulas = new Map<string, ParsedFormula>();
  for (const f of fields) {
    if (f.type !== 'formula') continue;
    const expression = f.options?.expression;
    // 解析失败的公式列不参与计算（保存时已拦；这里的静默跳过与 attach 的 filter_map 同口径）
    const parsed = typeof expression === 'string' ? parseFormulaCached(expression) : { ok: false as const, error: '公式配置缺失' };
    const conditional: FormulaEvalContext['conditional'] = (name, key) => {
      const sources = f.options?.sources ?? {};
      const source = key === undefined ? f.options?.source : Object.hasOwn(sources, key) ? sources[key] : undefined;
      if (!source) throw new Error('请选择有效的条件聚合来源');
      return conditionalRollupValueOf(db, { ...f, type: 'conditionalRollup',
        options: { ...source, agg: name === 'COUNTIF' ? 'count' : name === 'SUMIF' ? 'sum' : 'avg' } }, row);
    };
    if (parsed.ok) formulas.set(f.id, { conditional,expr: parsed.expr, resultType: f.options?.resultType ?? 'number' });
  }
  const errors: Record<string, string> = {};
  const cache = new Map<string, FormulaOutcome>();
  for (const id of formulas.keys()) {
    const result = formulaValueOf(fields, formulas, row, out, id, cache, new Set(), ctx);
    out[id] = result.ok ? result.value as CellValue : null;
    if (!result.ok) errors[id] = result.error;
  }
  return errors;
}

export function deriveRecordData(
  db: MockDb, tableId: string, row: RecordRow,
  ctx: FormulaEvalContext = { timeZone: 'Asia/Shanghai', nowMs: Date.now() },
): { derived?: RecordData; formulaErrors?: Record<string, string> } {
  const hidden = policyOf(db, tableId)?.hiddenFieldIds ?? [];
  const fields = liveFields(db, tableId).filter((field) => !hidden.includes(field.id));
  const derived: RecordData = {};
  for (const field of fields) {
    if (field.type === 'rollup') derived[field.id] = rollupValueOf(db, field, row) as CellValue;
    if (field.type === 'conditionalRollup') derived[field.id] = conditionalRollupValueOf(db, field, row) as CellValue;
  }
  const formulaErrors = attachFormulaValues(db,fields, row, derived, ctx);
  for (const field of fields) {
    if (isRollupFieldInvalidated(db, field)) formulaErrors[field.id] = '汇总引用的表或字段已失效';
  }
  return {
    ...(Object.keys(derived).length ? { derived } : {}),
    ...(Object.keys(formulaErrors).length ? { formulaErrors } : {}),
  };
}

export function deriveRecord(db: MockDb, tableId: string, row: RecordRow): RecordData | undefined {
  return deriveRecordData(db, tableId, row).derived;
}

/** 筛选、分组和展示使用同一份读值。失效关联只在副本中清空，恢复目标表后原值仍在。
 * 普通列表没有公式时可省略 ctx，等选出这一页后再算汇总。 */
export function rowForRead(db: MockDb, fields: Field[], row: RecordRow, ctx?: FormulaEvalContext): RecordRow {
  const result = withActors(fields, row);
  const hidden = policyOf(db, row.tableId)?.hiddenFieldIds ?? [];
  for (const f of fields) {
    if (isLinkFieldInvalidated(db, f)) result.data[f.id] = [];
    if ((f.type === 'createdBy' || f.type === 'updatedBy') && hidden.includes(f.id)) result[f.type] = '';
  }
  for (const id of hidden) delete result.data[id];
  return !ctx || row.derived ? result : { ...result, ...deriveRecordData(db, row.tableId, result, ctx) };
}

/**
 * D4 摘链（合同 API-M7 §1.4）：一条记录被删（软删 / 彻底删）时，所有指向它所在表的
 * link 字段（不论方向）都从各行数组里摘掉这个 id；空数组删键。放在 db.ts 是让 purge
 * （handlers-trash）也能静默调用；对端不 bump version（级联摘链不动乐观锁）。
 * 每次摘链后立即交给调用方记录历史，避免同一行的多个关联字段共用最后一次的快照。
 */
export function unlinkLinkRefs(
  db: MockDb, tableId: string, recordId: string,
  onUnlink?: (row: RecordRow, fieldId: string, before: RecordData) => void,
): void {
  for (const f of db.fields.values()) {
    if (db.deleted.has(f.id) || f.type !== 'link') continue;
    const o = f.options;
    if (!o || o.tableId !== tableId) continue;
    for (const row of db.records.values()) {
      if (row.tableId !== f.tableId || isDeleted(db, row.id)) continue;
      const ids = normalizeLinkIds(row.data[f.id]);
      if (!ids || !ids.includes(recordId)) continue;
      const before = { ...row.data };
      const next = ids.filter((id) => id !== recordId);
      if (next.length) row.data[f.id] = next;
      else delete row.data[f.id];
      onUnlink?.(row, f.id, before);
    }
  }
}

export function isDeleted(db: MockDb, id: string): boolean {
  return db.deleted.has(id);
}

/* ---------- 字段 / 视图构造 ---------- */

export const FIELD_TYPES: readonly FieldType[] = [
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect',
  'checkbox', 'date', 'dateTime', 'createdAt', 'updatedAt', 'collaborator', 'createdBy', 'updatedBy', 'attachment', 'button', 'link', 'rollup', 'conditionalRollup', 'formula',
];

/** 公式的合法结果类型（crates/mt-core/src/formula.rs FormulaType） */
const FORMULA_RESULT_TYPES: readonly FormulaType[] = ['number', 'text', 'boolean', 'date'];

export function normalizeOptions(type: FieldType, options: RawOptions, existing: Choice[] = []): FieldOptions | null {
  // 文本格式（合同 F3）只属于单行文本（数字字段的 format 是另一套取值，在下面单独处理）：挂到别的类型上按类型不匹配报 options
  if (type !== 'singleLineText' && type !== 'number' && isTextFormat((options as Record<string, unknown> | null | undefined)?.format)) {
    throw badRequest(`${type} 类型的字段不接受这种 options`, { field: 'options' });
  }
  if (type === 'collaborator') return { multiple: options?.multiple === true };
  if (type === 'number') {
    // 数字显示格式（合同 F1 §1）：只输出非默认键——number 只带 precision（旧 {"precision":0} 往返字节级不变），
    // currency 带 format + symbol，percent 只多 format，progress / rating 带 format + max；
    // 格式与参数不匹配、非法 max、过长符号、控制字符 → 400 VALIDATION_FAILED，定位到 options.*
    const p = options?.precision;
    const precision = typeof p === 'number' && Number.isInteger(p) ? Math.min(8, Math.max(0, p)) : 2;
    const raw: Record<string, unknown> = options ?? {};
    const format = raw.format;
    if (format !== undefined && format !== null && !isNumberFormat(format)) {
      // 文本格式的取值（plain / email / url / phone）与数字格式不重叠：挂到数字字段上按类型不匹配报 options（与真后端一致）
      if (isTextFormat(format)) throw badRequest('number 类型的字段不接受这种 options', { field: 'options' });
      throw badRequest('format 只能是 number / currency / percent / progress / rating', { field: 'options.format' });
    }
    if (!format || format === 'number') {
      // number 是默认格式：只输出 precision；带了只属于其它格式的参数同样算不匹配
      if (raw.symbol !== undefined && raw.symbol !== null) throw badRequest('symbol 只用于货币格式', { field: 'options.symbol' });
      if (raw.max !== undefined && raw.max !== null) throw badRequest('max 只用于进度 / 评分格式', { field: 'options.max' });
      return { precision };
    }
    const out: FieldOptions = { precision, format };
    if (format === 'currency') out.symbol = normalizeSymbol(raw.symbol, 'options.symbol');
    else if (raw.symbol !== undefined && raw.symbol !== null) throw badRequest('symbol 只用于货币格式', { field: 'options.symbol' });
    if (format === 'progress' || format === 'rating') out.max = normalizeMax(format, raw.max, 'options.max');
    else if (raw.max !== undefined && raw.max !== null) throw badRequest('max 只用于进度 / 评分格式', { field: 'options.max' });
    return out;
  }
  if (type === 'singleSelect' || type === 'multiSelect') {
    const raw = Array.isArray(options?.choices) ? options!.choices : [];
    const used = new Set<string>();
    return {
      choices: raw.map((c, i) => {
        let id = typeof c.id === 'string' && c.id ? c.id : shortId();
        while (used.has(id)) id = shortId();
        used.add(id);
        const prev = existing.find((e) => e.id === id);
        return { id, name: String(c.name ?? prev?.name ?? `选项${i + 1}`).trim().slice(0, 100), color: c.color ?? prev?.color ?? null };
      }),
    };
  }
  if (type === 'attachment') {
    if (options && Object.keys(options).length > 0) throw badRequest('附件字段没有选项', { field: 'options' });
    return null;
  }
  if (type === 'rollup') {
    // 汇总的 options（合同 API-M7 §2.1，四个键恒在）：形状在这里认；link 字段存在且未失效、
    // 被汇总字段合法、agg 与类型匹配这些跨字段事实由 handlers-schema 的事务补验（prepareRollup）。
    const linkFieldId = options?.linkFieldId;
    if (typeof linkFieldId !== 'string' || !linkFieldId) throw badRequest('汇总字段必须选择本表的关联字段', { field: 'options.linkFieldId' });
    const targetFieldId = options?.targetFieldId;
    if (typeof targetFieldId !== 'string' || !targetFieldId) throw badRequest('汇总字段必须选择被汇总的字段', { field: 'options.targetFieldId' });
    const agg = options?.agg;
    if (typeof agg !== 'string' || !(ROLLUP_AGG_ORDER as readonly string[]).includes(agg)) {
      throw badRequest('agg 不是受支持的聚合函数', { field: 'options.agg' });
    }
    if (options?.filter !== undefined && options?.filter !== null) {
      throw badRequest('filter 首版不支持，传了会 400', { field: 'options.filter' });
    }
    const display = normalizeDisplay(options?.display, agg, 'options.display');
    return display ? { linkFieldId, targetFieldId, agg: agg as RollupAgg, filter: null, display } : { linkFieldId, targetFieldId, agg: agg as RollupAgg, filter: null };
  }
  if (type === 'conditionalRollup') {
    // 条件汇总的 options（合同 API-M7 §3，M7-C）：形状在这里认；目标表存在 / 同 Base / 不指向本表、
    // 被汇总字段合法、agg 与类型匹配这些跨表事实由 handlers-schema 的事务补验（prepareConditionalRollup，
    // 与 crates/mt-db prepare_conditional_rollup 同口径）。filter 只认形状，值里的 {{本表字段Id}} 模板
    // 原样收下，读时按本行求值；代入后不合法会 400（与真后端读路径报错同口径）。
    const tableId = options?.tableId;
    if (typeof tableId !== 'string' || !tableId) throw badRequest('条件汇总字段必须指向一个目标表', { field: 'options.tableId' });
    const targetFieldId = options?.targetFieldId;
    if (typeof targetFieldId !== 'string' || !targetFieldId) throw badRequest('条件汇总字段必须选择被汇总的字段', { field: 'options.targetFieldId' });
    const agg = options?.agg;
    if (typeof agg !== 'string' || !(ROLLUP_AGG_ORDER as readonly string[]).includes(agg)) {
      throw badRequest('agg 不是受支持的聚合函数', { field: 'options.agg' });
    }
    const filter = options?.filter ?? null;
    if (filter !== null && !isCondFilterShape(filter)) {
      throw badRequest('filter 必须是 {conj, children} 形状（或 null 表示全表聚合）', { field: 'options.filter' });
    }
    const display = normalizeDisplay(options?.display, agg, 'options.display');
    return display
      ? { tableId, targetFieldId, agg: agg as RollupAgg, filter: filter as FilterGroup | null, display }
      : { tableId, targetFieldId, agg: agg as RollupAgg, filter: filter as FilterGroup | null };
  }
  if (type === 'formula') {
    // 公式的 options（crates/mt-core field.rs FieldOptions::Formula { expression, resultType, display }）：
    // 表达式非空、≤ 4096 字节、可解析（未知函数 / 实参个数 / {uuid} 引用形状，报错文案同 crates formula.rs），
    // resultType 必填（后端 serde 必需字段），display 只给结果为数字的公式（normalizeDisplay 共用）。
    // 引用字段存在 / 循环 / 可引用类型这些跨字段事实（后端保存时 validate）没有字段上下文无法在此校验，
    // 由读路径 deriveRecord 的环保护兜底（attach 同口径：引用缺失 / 循环 → 该列 derived null）。
    const expression = options?.expression;
    if (typeof expression !== 'string' || !expression.trim() || new TextEncoder().encode(expression).length > 4096) {
      throw badRequest('请填写不超过 4096 字节的公式', { field: 'options.expression' });
    }
    const parsed = parseFormula(expression);
    if (!parsed.ok) throw new HttpError(422, 'FORMULA_PARSE_ERROR', parsed.error, { field: 'options.expression', reason: parsed.error });
    const rawResultType = options?.resultType;
    if (rawResultType === undefined || rawResultType === null) {
      throw badRequest('公式字段必须设置公式和结果类型', { field: 'options.resultType' });
    }
    if (!(FORMULA_RESULT_TYPES as readonly string[]).includes(rawResultType)) {
      throw badRequest('resultType 只能是 number / text / boolean / date', { field: 'options.resultType' });
    }
    const resultType = rawResultType as FormulaType;
    const display = options?.display;
    if (display !== undefined && display !== null && resultType !== 'number') {
      throw badRequest('只有结果为数字的公式可以配置显示格式', { field: 'options.display' });
    }
    const normalizedDisplay = display !== undefined && display !== null ? normalizeDisplay(display, 'sum', 'options.display') : undefined;
    return {expression,resultType,...(normalizedDisplay ? {display:normalizedDisplay}:{}),...(options?.source ? {source:options.source}:{})};
  }
  if (type === 'link') {
    // 关联的 options：旧字段未保存 multiple 时保持原有多选行为。
    // 双向自表这些跨表事实由 handlers-schema 的事务补验（与 crates/mt-db prepare_link 同口径）。
    const tableId = options?.tableId;
    if (typeof tableId !== 'string' || !tableId) throw badRequest('关联字段必须指向同一数据空间里的一张表', { field: 'options.tableId' });
    const rawBi = options?.bidirectional;
    const bidirectional = rawBi === undefined || rawBi === null ? false : rawBi;
    if (typeof bidirectional !== 'boolean') throw badRequest('bidirectional 必须是布尔值', { field: 'options.bidirectional' });
    const rawMultiple = options?.multiple;
    const multiple = rawMultiple === undefined || rawMultiple === null ? true : rawMultiple;
    if (typeof multiple !== 'boolean') throw badRequest('multiple 必须是布尔值', { field: 'options.multiple' });
    const reverse = options?.reverseFieldId;
    // reverseFieldId 只在两种情况出现：服务端建双向字段时回填，或从库里读出来
    if (reverse !== undefined && reverse !== null && typeof reverse !== 'string') {
      throw badRequest('reverseFieldId 必须是 UUID 或 null', { field: 'options.reverseFieldId' });
    }
    const filter = options?.filter ?? null;
    if (filter !== null && (!isObject(filter) || Object.keys(filter).length !== 2 ||
      typeof filter.sourceFieldId !== 'string' || !UUID_RE.test(filter.sourceFieldId) ||
      typeof filter.targetFieldId !== 'string' || !UUID_RE.test(filter.targetFieldId))) {
      throw badRequest('筛选条件需要两个关联字段', { field: 'options.filter' });
    }
    return { tableId, multiple, bidirectional, reverseFieldId: typeof reverse === 'string' ? reverse : null, filter: filter as LinkFilter | null };
  }
  if (type === 'singleLineText') {
    // 文本格式（合同 F3 §1）：只认 format 一个键；plain 与空选项等价，归一成 null（服务端同一口径）
    const raw: Record<string, unknown> = options ?? {};
    const format = raw.format;
    if (format !== undefined && format !== null && !isTextFormat(format)) {
      throw badRequest(`format 只能是 ${TEXT_FORMATS.join(' / ')}`, { field: 'options.format' });
    }
    if (Object.keys(raw).some((k) => k !== 'format') || (format !== undefined && format !== null && Object.keys(raw).length !== 1)) {
      throw badRequest('options 只支持 {"format":"plain|email|url|phone"}，不带其它键', { field: 'options' });
    }
    if (format === undefined || format === null || format === 'plain') return null;
    return { format };
  }
  if (type === 'button') {
    const label = typeof options?.label === 'string' ? options.label.trim().slice(0, 20) : '';
    if (!label) throw badRequest('按钮文字不能为空', { field: 'options.label' });
    const color = options?.color;
    const automationId = typeof options?.automationId === 'string' && options.automationId ? options.automationId : null;
    const confirm = typeof options?.confirm === 'string' && options.confirm.trim() ? options.confirm.trim().slice(0, 200) : null;
    return { label, color: BUTTON_COLORS.includes(color as string) ? (color as ButtonColor) : 'blue', automationId, confirm };
  }
  return null;
}

const BUTTON_COLORS: readonly string[] = ['blue', 'green', 'red', 'yellow', 'purple', 'gray'];

/* ---------- 数字显示格式（合同 F1） ---------- */

/** 货币符号：缺省 ¥；非空、不超过 12 个 Unicode 标量、没有控制字符 */
function normalizeSymbol(symbol: unknown, field: string): string {
  if (symbol !== undefined && symbol !== null && typeof symbol !== 'string') throw badRequest('symbol 必须是字符串', { field });
  const text = typeof symbol === 'string' ? symbol.trim() : DEFAULT_CURRENCY_SYMBOL;
  const issue = symbolIssue(text);
  if (issue) throw badRequest(issue, { field });
  return text;
}

/** 满值：进度默认 1（正有限数），评分默认 5（1–10 的整数） */
function normalizeMax(format: NumberFormat, max: unknown, field: string): number {
  if (max === undefined || max === null) return defaultMaxOf(format);
  const issue = maxIssue(format, max);
  if (issue) throw badRequest(issue, { field });
  return max as number;
}

/** 公式 / 汇总的 display（合同 F1 §3）：只有数值结果（agg 为 sum / avg / min / max）能配；问题一律定位到 options.display */
function normalizeDisplay(display: unknown, agg: string, field: string): DisplayOptions | undefined {
  if (display === undefined || display === null) return undefined;
  if (!isObject(display)) throw badRequest('display 必须是对象', { field });
  if (!(NUMERIC_ROLLUP_AGGS as readonly string[]).includes(agg)) throw badRequest('只有 sum / avg / min / max 的结果可以配置显示格式', { field });
  const format = display.format;
  if (!isDisplayFormat(format)) throw badRequest('display.format 只能是 currency / percent / progress / rating', { field });
  const out: DisplayOptions = { format };
  if (format === 'currency') out.symbol = normalizeSymbol(display.symbol, field);
  else if (display.symbol !== undefined && display.symbol !== null) throw badRequest('display.symbol 只用于货币格式', { field });
  if (format === 'progress' || format === 'rating') out.max = normalizeMax(format, display.max, field);
  else if (display.max !== undefined && display.max !== null) throw badRequest('display.max 只用于进度 / 评分格式', { field });
  const { precision } = display;
  if (precision !== undefined && precision !== null) {
    if (typeof precision !== 'number' || !Number.isInteger(precision) || precision < 0 || precision > 8) throw badRequest('display.precision 必须是 0–8 的整数', { field });
    out.precision = precision;
  }
  return out;
}

/** conditionalRollup 的 filter 顶层形状（conj + children 数组；规则内部形状由读时校验兜底） */
function isCondFilterShape(v: unknown): boolean {
  if (!isObject(v)) return false;
  const conj = (v as { conj?: unknown }).conj;
  const children = (v as { children?: unknown }).children;
  return (conj === 'and' || conj === 'or') && Array.isArray(children) && children.every((c) => isObject(c));
}

export function newField(
  tableId: string, input: FieldSpec, position: number, isPrimary: boolean, clock: number,
): Field {
  const ts = nowIso(clock);
  return {
    id: uuid7(clock),
    tableId,
    name: input.name,
    type: input.type,
    options: normalizeOptions(input.type, input.options),
    isPrimary,
    isRequired: input.isRequired ?? false,
    isUnique: input.isUnique ?? false,
    defaultValue: null,
    description: input.description ?? null,
    position,
    createdAt: ts,
    updatedAt: ts,
  };
}

/** 建表自带的网格视图「表格」 */
export function newView(tableId: string, fieldIds: string[], clock: number): View {
  const ts = nowIso(clock);
  return {
    id: uuid7(clock),
    tableId,
    type: 'grid',
    name: '表格',
    position: STEP,
    config: { fieldOrder: [...fieldIds], hiddenFieldIds: [], columnWidth: {}, filter: null, sort: [], rowHeight: 36, groupFieldId: null, summaries: {} },
    lock: { mode: 'collaborative' },
    configVersion: 1,
    createdAt: ts,
    updatedAt: ts,
  };
}

/* ---------- 视图配置（合同 M2 §1） ---------- */

export const ROW_HEIGHTS: readonly RowHeight[] = [36, 56, 88];
const KANBAN_GROUP_TYPES: readonly FieldType[] = ['singleSelect', 'multiSelect', 'checkbox'];
const DATE_TYPES: readonly FieldType[] = ['date', 'dateTime', 'createdAt', 'updatedAt'];
const VIEW_TYPES: readonly ViewType[] = ['grid', 'kanban', 'gallery', 'calendar', 'gantt', 'form'];
const MAX_CARD_FIELDS = 10;

function fieldRef(fields: Field[], id: unknown, label: string, types?: readonly FieldType[]): string | null {
  if (id === null || id === undefined) return null;
  if (typeof id !== 'string' || !id) throw badRequest(`${label} 必须是字段 id 或 null`, { field: label });
  const field = fields.find((f) => f.id === id);
  if (!field) throw badRequest(`${label} 引用了这张表没有的字段：${id}`, { field: label });
  if (types && !types.includes(field.type)) throw badRequest(`${label} 只能是 ${types.join(' / ')} 类型的字段`, { field: label });
  return field.id;
}

function nullableText(v: unknown, label: string, max: number): string | null {
  if (v === undefined || v === null) return null;
  if (typeof v !== 'string') throw badRequest(`${label} 必须是字符串或 null`, { field: label });
  if (v.length > max) throw badRequest(`${label} 不能超过 ${max} 字`, { field: label });
  return v;
}

function booleanOf(v: unknown, label: string): boolean {
  if (typeof v !== 'boolean') throw badRequest(`${label} 必须是布尔值`, { field: label });
  return v;
}

/** 合同 §1.2：建视图没传的键由服务端补全；没有可用的分组 / 日期字段 → 400 */
export function defaultViewConfig(type: ViewType, fields: Field[], name: string): AnyViewConfig {
  switch (type) {
    case 'grid':
      return {
        fieldOrder: fields.map((f) => f.id), hiddenFieldIds: [], columnWidth: {}, filter: null, sort: [],
        rowHeight: 36, groupFieldId: null, summaries: {},
      };
    case 'kanban': {
      const group = fields.find((f) => f.type === 'singleSelect') ?? fields.find((f) => f.type === 'multiSelect') ?? fields.find((f) => f.type === 'checkbox');
      if (!group) throw badRequest('这张表没有可以分组的字段（单选 / 多选 / 复选框）', { field: 'type' });
      return { filter: null, sort: [], groupFieldId: group.id, cardFieldIds: [], stackFieldId: null, stackFn: null, hideEmptyStacks: false };
    }
    case 'gallery':
      return { filter: null, sort: [], coverFieldId: fields.find((f) => f.type === 'attachment')?.id ?? null, cardFieldIds: [] };
    case 'calendar':
    case 'gantt': {
      const start = fields.find((f) => DATE_TYPES.includes(f.type));
      if (!start) throw badRequest('这张表没有日期类字段', { field: 'type' });
      return { filter: null, sort: [], startFieldId: start.id, endFieldId: null, displayFieldId: null, ...(type === 'gantt' ? { includeWeekends: true } : {}) };
    }
    case 'form':
      return {
        filter: null, sort: [],
        form: {
          title: name, description: null,
          fields: fields.filter(isFormWritable).map((f) => ({ fieldId: f.id, label: null, help: null, required: f.isRequired })),
          successMessage: null, submitAnother: false, closed: false, expiresAt: null as string | null,
          logoAssetId: null, bannerAssetId: null, redirectUrl: null, receiptEmailFieldId: null, notifyMemberIds: [],
        },
      };
    default:
      throw badRequest(`不支持的视图类型：${String(type)}`, { field: 'type' });
  }
}

function applyCommonConfig(cfg: Record<string, unknown>, c: { filter: unknown; sort: unknown }, fields: Field[]): void {
  if (cfg.filter !== undefined) {
    if (cfg.filter !== null) {
      const err = validateFilter(cfg.filter as Parameters<typeof validateFilter>[0], fields);
      if (err) throw new HttpError(400, err, err === 'FILTER_FIELD_UNKNOWN' ? '筛选引用了这张表没有的字段' : '筛选条件不合法', { filter: cfg.filter });
    }
    c.filter = cfg.filter;
  }
  if (cfg.sort !== undefined) {
    const err = validateSort(cfg.sort as Parameters<typeof validateSort>[0], fields);
    if (err) throw new HttpError(400, err, err === 'SORT_FIELD_UNKNOWN' ? '排序引用了这张表没有的字段' : '排序不合法', { sort: cfg.sort });
    c.sort = cfg.sort;
  }
}

/* ---------- X2：品牌图 / 跳转 / 回执（合同 §2.6） ---------- */

export const BRAND_IMAGE_MIMES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif']);
const BRAND_IMAGE_MAX_BYTES = 2 * 1024 * 1024;

/** 跳转地址规则与服务端一致（与搭建器预检共用 web/src/shared/formRedirect.ts）；mock 不查管理员允许名单 */
export function redirectUrlIssue(raw: string): string | null {
  return redirectUrlProblem(raw);
}

/** 品牌图归属：本表上传、未挂到记录、类型与体积合规；换图时旧图解除绑定 */
function brandAssetOf(db: MockDb | undefined, viewId: string | undefined, raw: unknown, field: string, tableId: string): string | null {
  if (raw === undefined || raw === null) return null;
  if (typeof raw !== 'string' || !raw) throw badRequest(`${field} 必须是文件 id 或 null`, { field });
  if (!db) return raw;
  const f = db.files.get(raw);
  if (!f || f.deletedAt) throw badRequest('品牌图不存在，请先上传', { field });
  if (f.tableId !== tableId) throw badRequest(`${f.name} 不属于这张表，请在这张表里重新上传`, { field });
  if (f.attachedRecordId) throw badRequest('记录附件不能当品牌图', { field });
  if (!BRAND_IMAGE_MIMES.has(f.mimeType)) throw badRequest('品牌图只能是 PNG、JPEG、WebP 或 GIF', { field });
  if (f.size > BRAND_IMAGE_MAX_BYTES) throw badRequest('品牌图不能超过 2 MB', { field });
  if (viewId && f.formViewId && f.formViewId !== viewId) throw badRequest('这张图正被另一个表单使用，请重新上传', { field });
  return raw;
}

function formConfigOf(raw: unknown, fields: Field[], current: FormGroupField[] | null, ctx?: { db: MockDb; viewId: string }): ViewFormParts {
  if (!isObject(raw)) throw badRequest('config.form 必须是对象', { field: 'config.form' });
  const seen = new Set<string>();
  const list = raw.fields;
  if (list !== undefined && !Array.isArray(list)) throw badRequest('config.form.fields 必须是数组', { field: 'config.form.fields' });
  const formFields: FormGroupField[] = (list ?? current ?? []).map((item, i) => {
    const label = `config.form.fields[${i}]`;
    if (list === undefined) {
      // 没传 fields：沿用现有的
      return item as FormGroupField;
    }
    if (!isObject(item)) throw badRequest(`${label} 必须是对象`, { field: label });
    const fieldId = fieldRef(fields, item.fieldId, `${label}.fieldId`);
    if (!fieldId) throw badRequest(`${label}.fieldId 必填`, { field: `${label}.fieldId` });
    if (seen.has(fieldId)) throw badRequest(`${label}.fieldId 重复：${fieldId}`, { field: `${label}.fieldId` });
    seen.add(fieldId);
    const field = fields.find((f) => f.id === fieldId)!;
    if (!isFormWritable(field)) {
      const reason = field.type === 'attachment'
        ? `字段「${field.name}」不能放进对外表单（不支持上传附件）`
        : `字段「${field.name}」是只读的，不能放进表单`;
      throw badRequest(reason, { field: `${label}.fieldId` });
    }
    const required = item.required === undefined ? field.isRequired : booleanOf(item.required, `${label}.required`);
    // required 只能收紧不能放宽
    if (field.isRequired && !required) throw badRequest(`字段「${field.name}」本身是必填的，表单里不能取消必填`, { field: `${label}.required` });
    return {
      fieldId,
      label: nullableText(item.label, `${label}.label`, 100),
      help: nullableText(item.help, `${label}.help`, 500),
      required,
    };
  });
  let expiresAt: string | null = null;
  if (raw.expiresAt !== undefined && raw.expiresAt !== null) {
    if (typeof raw.expiresAt !== 'string' || Number.isNaN(Date.parse(raw.expiresAt))) throw badRequest('config.form.expiresAt 必须是 RFC3339 时刻或 null', { field: 'config.form.expiresAt' });
    expiresAt = raw.expiresAt;
  }
  // X2：品牌图 / 跳转 / 回执字段 / 点名通知
  const tableId = fields[0]?.tableId ?? '';
  const logoAssetId = brandAssetOf(ctx?.db, ctx?.viewId, raw.logoAssetId, 'config.form.logoAssetId', tableId);
  const bannerAssetId = brandAssetOf(ctx?.db, ctx?.viewId, raw.bannerAssetId, 'config.form.bannerAssetId', tableId);
  let redirectUrl: string | null = null;
  if (raw.redirectUrl !== undefined && raw.redirectUrl !== null) {
    if (typeof raw.redirectUrl !== 'string') throw badRequest('config.form.redirectUrl 必须是字符串或 null', { field: 'config.form.redirectUrl' });
    const issue = redirectUrlIssue(raw.redirectUrl.trim());
    if (issue) throw badRequest(issue, { field: 'config.form.redirectUrl' });
    redirectUrl = raw.redirectUrl.trim();
  }
  let receiptEmailFieldId: string | null = null;
  if (raw.receiptEmailFieldId !== undefined && raw.receiptEmailFieldId !== null) {
    if (typeof raw.receiptEmailFieldId !== 'string') throw badRequest('config.form.receiptEmailFieldId 必须是字段 id 或 null', { field: 'config.form.receiptEmailFieldId' });
    const field = formFields.find((g) => g.fieldId === raw.receiptEmailFieldId);
    if (!field) throw badRequest('回执邮箱字段必须先放进表单', { field: 'config.form.receiptEmailFieldId' });
    const def = fields.find((f) => f.id === field.fieldId)!;
    if (def.type !== 'singleLineText' || !('format' in (def.options ?? {}) && (def.options as { format?: string }).format === 'email')) {
      throw badRequest('回执邮箱字段必须是邮箱格式的单行文本字段', { field: 'config.form.receiptEmailFieldId' });
    }
    receiptEmailFieldId = raw.receiptEmailFieldId;
  }
  let notifyMemberIds: string[] = [];
  if (raw.notifyMemberIds !== undefined && raw.notifyMemberIds !== null) {
    if (!Array.isArray(raw.notifyMemberIds) || !raw.notifyMemberIds.every((id) => typeof id === 'string')) throw badRequest('config.form.notifyMemberIds 必须是字符串数组', { field: 'config.form.notifyMemberIds' });
    notifyMemberIds = [...new Set(raw.notifyMemberIds as string[])];
    for (const id of notifyMemberIds) {
      if (!ctx?.db.auth.members.has(id)) throw badRequest('只能通知空间里账号正常的成员', { field: 'config.form.notifyMemberIds' });
    }
    if (notifyMemberIds.length > 20) throw badRequest('最多通知 20 位成员', { field: 'config.form.notifyMemberIds' });
  }
  // 换图 / 撤销：旧图解除绑定（公开端点随之 404）
  if (ctx?.db) {
    for (const f of ctx.db.files.values()) {
      if (f.formViewId === ctx.viewId && f.id !== logoAssetId && f.id !== bannerAssetId) f.formViewId = null;
    }
    for (const id of [logoAssetId, bannerAssetId]) {
      const f = id ? ctx.db.files.get(id) : undefined;
      if (f) f.formViewId = ctx.viewId;
    }
  }
  return {
    form: {
      title: raw.title === undefined ? '' : nullableText(raw.title, 'config.form.title', 200) ?? '',
      description: nullableText(raw.description, 'config.form.description', 1000),
      fields: formFields,
      successMessage: nullableText(raw.successMessage, 'config.form.successMessage', 200),
      submitAnother: raw.submitAnother === undefined ? false : booleanOf(raw.submitAnother, 'config.form.submitAnother'),
      closed: raw.closed === undefined ? false : booleanOf(raw.closed, 'config.form.closed'),
      expiresAt,
      logoAssetId,
      bannerAssetId,
      redirectUrl,
      receiptEmailFieldId,
      notifyMemberIds,
    },
  };
}

interface ViewFormParts {
  form: {
    title: string;
    description: string | null;
    fields: FormGroupField[];
    successMessage: string | null;
    submitAnother: boolean;
    closed: boolean;
    expiresAt: string | null;
    logoAssetId: string | null;
    bannerAssetId: string | null;
    redirectUrl: string | null;
    receiptEmailFieldId: string | null;
    notifyMemberIds: string[];
  };
}

/**
 * 校验并合并视图配置（合同 §1.1）：只替换请求里出现的键（顶层部分合并），嵌套对象（form）整体替换。
 * base 是当前配置（新建时是默认配置）。按视图类型做字段类型硬约束，不满足 → 400 VALIDATION_FAILED，details.field 指出键。
 */
export function mergeViewConfig(type: ViewType, input: unknown, fields: Field[], base: AnyViewConfig, ctx?: { db: MockDb; viewId: string }): AnyViewConfig {
  if (!isObject(input)) throw badRequest('config 必须是对象', { field: 'config' });
  const cfg = input;
  const c: Record<string, unknown> = { ...base };
  const primary = fields.find((f) => f.isPrimary);
  applyCommonConfig(cfg, c as { filter: unknown; sort: unknown }, fields);

  const stringList = (key: string, max?: number): string[] | null => {
    const v = cfg[key];
    if (v === undefined) return null;
    if (!Array.isArray(v) || !v.every((id) => typeof id === 'string')) throw badRequest(`${key} 必须是字符串数组`, { field: `config.${key}` });
    const ids = [...new Set(v as string[])];
    for (const id of ids) if (!fields.some((f) => f.id === id)) throw badRequest(`${key} 引用了这张表没有的字段：${id}`, { field: `config.${key}` });
    if (max && ids.length > max) throw badRequest(`${key} 最多 ${max} 项`, { field: `config.${key}` });
    return ids;
  };

  switch (type) {
    case 'grid': {
      if (cfg.fieldOrder !== undefined) {
        const ids = stringList('fieldOrder');
        if (ids) c.fieldOrder = ids;
      }
      if (cfg.hiddenFieldIds !== undefined) {
        const ids = stringList('hiddenFieldIds');
        // 主字段不可隐藏：服务端自动移出
        if (ids) c.hiddenFieldIds = ids.filter((id) => id !== primary?.id);
      }
      if (cfg.columnWidth !== undefined) {
        if (!isObject(cfg.columnWidth)) throw badRequest('columnWidth 必须是对象', { field: 'config.columnWidth' });
        const widths: Record<string, number> = {};
        for (const [id, w] of Object.entries(cfg.columnWidth)) {
          if (!fields.some((f) => f.id === id)) throw badRequest(`columnWidth 引用了这张表没有的字段：${id}`, { field: `config.columnWidth.${id}` });
          if (typeof w !== 'number' || !(w > 0)) throw badRequest(`columnWidth.${id} 必须是正数`, { field: `config.columnWidth.${id}` });
          widths[id] = Math.round(w);
        }
        c.columnWidth = widths;
      }
      if (cfg.rowHeight !== undefined) {
        if (!ROW_HEIGHTS.includes(cfg.rowHeight as RowHeight)) throw badRequest('rowHeight 只能是 36 / 56 / 88', { field: 'config.rowHeight' });
        c.rowHeight = cfg.rowHeight;
      }
      if (cfg.groupFieldId !== undefined) c.groupFieldId = fieldRef(fields, cfg.groupFieldId, 'config.groupFieldId');
      if (!c.groupFieldId) delete c.groupOrder;
      else if (cfg.groupOrder === 'count_desc' || cfg.groupOrder === 'count_asc' || cfg.groupOrder === 'default') c.groupOrder = cfg.groupOrder;
      if (cfg.summaries !== undefined) {
        if (!isObject(cfg.summaries)) throw badRequest('summaries 必须是 { 字段id: 函数 }', { field: 'config.summaries' });
        const summaries: Record<string, SummaryFn> = {};
        for (const [id, fn] of Object.entries(cfg.summaries)) {
          const field = fields.find((f) => f.id === id);
          if (!field) throw badRequest(`summaries 引用了这张表没有的字段：${id}`, { field: `config.summaries.${id}` });
          if (!isSummaryFn(fn) || !summaryFnsForField(field).includes(fn)) throw badRequest(`字段「${field.name}」不支持汇总函数 ${String(fn)}`, { field: `config.summaries.${id}` });
          summaries[id] = fn;
        }
        c.summaries = summaries;
      }
      return c as unknown as AnyViewConfig;
    }
    case 'kanban': {
      if (cfg.groupFieldId !== undefined) c.groupFieldId = fieldRef(fields, cfg.groupFieldId, 'config.groupFieldId', KANBAN_GROUP_TYPES);
      if (!c.groupFieldId) throw badRequest('看板视图必须配置分组字段（单选 / 多选 / 复选框）', { field: 'config.groupFieldId' });
      if (cfg.cardFieldIds !== undefined) {
        const ids = stringList('cardFieldIds');
        // 主字段永远显示，不必列
        c.cardFieldIds = (ids ?? []).filter((id) => id !== primary?.id).slice(0, MAX_CARD_FIELDS);
      }
      if (cfg.stackFieldId !== undefined) c.stackFieldId = fieldRef(fields, cfg.stackFieldId, 'config.stackFieldId');
      if (cfg.stackFn !== undefined) {
        if (cfg.stackFn !== null && !isSummaryFn(cfg.stackFn)) throw badRequest('stackFn 不是受支持的汇总函数', { field: 'config.stackFn' });
        c.stackFn = cfg.stackFn ?? null;
      }
      if (c.stackFieldId && c.stackFn) {
        const sf = fields.find((f) => f.id === c.stackFieldId)!;
        if (!summaryFnsForField(sf).includes(c.stackFn as SummaryFn)) throw badRequest(`字段「${sf.name}」不支持汇总函数 ${String(c.stackFn)}`, { field: 'config.stackFn' });
      }
      if (cfg.hideEmptyStacks !== undefined) c.hideEmptyStacks = booleanOf(cfg.hideEmptyStacks, 'config.hideEmptyStacks');
      return c as unknown as AnyViewConfig;
    }
    case 'gallery': {
      if (cfg.coverFieldId !== undefined) c.coverFieldId = fieldRef(fields, cfg.coverFieldId, 'config.coverFieldId', ['attachment']);
      if (cfg.cardFieldIds !== undefined) {
        const ids = stringList('cardFieldIds', MAX_CARD_FIELDS);
        c.cardFieldIds = (ids ?? []).filter((id) => id !== primary?.id);
      }
      return c as unknown as AnyViewConfig;
    }
    case 'calendar':
    case 'gantt': {
      if (cfg.startFieldId !== undefined) c.startFieldId = fieldRef(fields, cfg.startFieldId, 'config.startFieldId', DATE_TYPES);
      if (!c.startFieldId) throw badRequest('日历 / 甘特视图必须配置开始日期字段', { field: 'config.startFieldId' });
      if (cfg.endFieldId !== undefined) c.endFieldId = fieldRef(fields, cfg.endFieldId, 'config.endFieldId', DATE_TYPES);
      if (cfg.displayFieldId !== undefined) c.displayFieldId = fieldRef(fields, cfg.displayFieldId, 'config.displayFieldId');
      if (cfg.titleFieldIds !== undefined) {
        c.titleFieldIds = cfg.titleFieldIds === null ? null : stringList('titleFieldIds', 10);
      }
      if (cfg.titleSeparator !== undefined) c.titleSeparator = nullableText(cfg.titleSeparator, 'config.titleSeparator', 20);
      if (cfg.dailySummaries !== undefined) {
        if (type !== 'calendar') throw badRequest('只有日历视图支持每日统计', { field: 'config.dailySummaries' });
        if (cfg.dailySummaries === null) c.dailySummaries = null;
        else {
          if (!Array.isArray(cfg.dailySummaries) || cfg.dailySummaries.length > 5) {
            throw badRequest('每日最多配置 5 项统计', { field: 'config.dailySummaries' });
          }
          c.dailySummaries = cfg.dailySummaries.map((item): DailySummary => {
            if (!isObject(item) || !['count', 'sum', 'avg'].includes(String(item.fn))) {
              throw badRequest('每日统计函数不合法', { field: 'config.dailySummaries' });
            }
            const fieldId = fieldRef(fields, item.fieldId, 'config.dailySummaries');
            if (item.fn === 'count') {
              if (fieldId) throw badRequest('记录数无需指定字段', { field: 'config.dailySummaries' });
              return { fn: 'count', fieldId: null };
            }
            const field = fields.find((f) => f.id === fieldId);
            if (!field || !summaryFnsForField(field).includes('sum')) {
              throw badRequest('统计需要数值字段', { field: 'config.dailySummaries' });
            }
            return { fn: item.fn as 'sum' | 'avg', fieldId };
          });
        }
      }
      if (type === 'gantt' && cfg.includeWeekends !== undefined) c.includeWeekends = booleanOf(cfg.includeWeekends, 'config.includeWeekends');
      // V2：前置字段只能是本表、多条、单向的关联字段（既有边成环与否在路由里扫）
      if (type === 'gantt' && cfg.predecessorFieldId !== undefined) {
        if (cfg.predecessorFieldId === null) c.predecessorFieldId = null;
        else {
          const id = fieldRef(fields, cfg.predecessorFieldId, 'config.predecessorFieldId');
          const field = fields.find((f) => f.id === id);
          if (!field || !usableAsPredecessor(field, field.tableId)) throw badRequest('前置字段必须是本表的多条单向关联', { field: 'config.predecessorFieldId' });
          c.predecessorFieldId = id;
        }
      } else if (type !== 'gantt' && cfg.predecessorFieldId !== undefined) {
        throw badRequest('只有甘特视图支持前置字段', { field: 'config.predecessorFieldId' });
      }
      return c as unknown as AnyViewConfig;
    }
    case 'form': {
      // 没传 fields 时沿用现有的字段列表（base.form 是整个表单配置，字段在它的 fields 里）
      const current = (base as { form?: { fields?: FormGroupField[] } }).form?.fields ?? null;
      if (cfg.form !== undefined) c.form = formConfigOf(cfg.form, fields, current, ctx).form;
      return c as unknown as AnyViewConfig;
    }
    default:
      throw badRequest(`不支持的视图类型：${String(type)}`, { field: 'type' });
  }
}

export interface CreateViewSpec {
  type: ViewType;
  name: string;
  config?: unknown;
}

export function cleanViewName(v: unknown): string {
  if (typeof v !== 'string') throw badRequest('视图名必须是字符串', { field: 'name' });
  const name = v.trim();
  if (!name || name.length > 100) throw badRequest('视图名长度必须是 1–100 字', { field: 'name' });
  return name;
}

/** 建视图：默认配置（§1.2）+ 请求里出现的键；排在最后 */
export function createViewEntity(db: MockDb, tableId: string, spec: CreateViewSpec, clock: () => number): View {
  if (!VIEW_TYPES.includes(spec.type)) throw badRequest(`不支持的视图类型：${String(spec.type)}`, { field: 'type' });
  const fields = liveFields(db, tableId);
  const base = defaultViewConfig(spec.type, fields, spec.name);
  const config = spec.config === undefined ? base : mergeViewConfig(spec.type, spec.config, fields, base);
  const views = liveViews(db, tableId);
  const position = views.length ? Math.max(...views.map((v) => v.position)) + STEP : STEP;
  const ts = nowIso(clock());
  const view = { id: uuid7(clock()), tableId, type: spec.type, name: spec.name, position, config, lock: { mode: 'collaborative' }, configVersion: 1, createdAt: ts, updatedAt: ts } as View;
  db.views.set(view.id, view);
  return view;
}

/* ---------- V3 复制视图（合同 API-M2 §2.1.1；规则同 mt-core ViewConfig::duplicate_from） ---------- */

/** 解析 name / parts：维度去重保序；对这类视图没有的维度 → 400 */
function parseDuplicateInput(input: Record<string, unknown>, type: ViewType): { name: string; parts: ViewCopyPart[] } {
  const name = cleanViewName(input.name);
  const raw = input.parts ?? [];
  if (!Array.isArray(raw)) throw badRequest('parts 必须是数组', { field: 'parts' });
  const parts: ViewCopyPart[] = [];
  for (const item of raw) {
    const part = item as ViewCopyPart;
    if (!VIEW_COPY_PARTS.includes(part)) throw badRequest(`不认识的复制维度：${String(item)}`, { field: 'parts' });
    if (!viewCopyPartAppliesTo(part, type)) throw badRequest(`${VIEW_TYPE_LABELS[type]}视图没有「${VIEW_COPY_PART_LABELS[part]}」可复制`, { field: 'parts' });
    if (!parts.includes(part)) parts.push(part);
  }
  return { name, parts };
}

/** 删掉引用了已不存在字段的规则；空组整个摘掉 */
function stripUnknownFilterFields(node: FilterNode, known: Set<string>): FilterNode | null {
  if (!isFilterGroup(node)) return known.has(node.fieldId) ? node : null;
  const children = node.children.map((child) => stripUnknownFilterFields(child, known)).filter((child): child is FilterNode => child !== null);
  return children.length ? { ...node, children } : null;
}

/** 按勾选的维度从源配置里挑键；相依字段成套（看板分列 + 列底汇总、日期起止 + 标题、表单布局），失效引用先摘掉 */
function collectCopyParts(source: View, parts: ViewCopyPart[], known: Set<string>): Record<string, unknown> {
  const src = source.config as unknown as Record<string, unknown>;
  const want = (part: ViewCopyPart) => parts.includes(part);
  const ids = (v: unknown): string[] | undefined =>
    Array.isArray(v) ? v.filter((id): id is string => typeof id === 'string' && known.has(id)) : undefined;
  const pick = (v: unknown): Record<string, unknown> | undefined =>
    isObject(v) ? Object.fromEntries(Object.entries(v).filter(([id]) => known.has(id))) : undefined;
  const ref = (v: unknown): string | null => (typeof v === 'string' && known.has(v) ? v : null);
  const picked: Record<string, unknown> = {};
  if (want('filter')) picked.filter = src.filter ? stripUnknownFilterFields(src.filter as FilterNode, known) : null;
  if (want('sort')) picked.sort = Array.isArray(src.sort) ? src.sort.filter((s) => known.has((s as { fieldId: string }).fieldId)) : [];
  switch (source.type) {
    case 'grid':
      if (want('fieldVisibility')) picked.hiddenFieldIds = ids(src.hiddenFieldIds) ?? [];
      if (want('fieldOrder')) picked.fieldOrder = ids(src.fieldOrder) ?? [];
      if (want('columnWidth')) picked.columnWidth = pick(src.columnWidth) ?? {};
      if (want('rowHeight')) picked.rowHeight = src.rowHeight;
      if (want('grouping')) {
        const group = ref(src.groupFieldId);
        // 源的分组字段已删 → 不传，保留默认分组
        if (group) picked.groupFieldId = group;
      }
      if (want('summaries')) picked.summaries = pick(src.summaries) ?? {};
      break;
    case 'kanban':
      if (want('grouping')) {
        const group = ref(src.groupFieldId);
        if (group) picked.groupFieldId = group;
        const stack = ref(src.stackFieldId);
        picked.stackFieldId = stack;
        picked.stackFn = stack ? src.stackFn : null;
        if (src.hideEmptyStacks !== undefined) picked.hideEmptyStacks = src.hideEmptyStacks;
      }
      if (want('typeSpecific') && src.cardFieldIds !== undefined) picked.cardFieldIds = ids(src.cardFieldIds) ?? [];
      break;
    case 'gallery':
      if (want('typeSpecific')) {
        const cover = ref(src.coverFieldId);
        if (cover && known.has(cover)) picked.coverFieldId = cover;
        if (src.cardFieldIds !== undefined) picked.cardFieldIds = ids(src.cardFieldIds) ?? [];
      }
      break;
    case 'calendar':
    case 'gantt':
      if (source.type === 'calendar' && want('summaries') && src.dailySummaries !== undefined) {
        const summaries = src.dailySummaries as DailySummary[] | null;
        picked.dailySummaries = Array.isArray(summaries)
          ? summaries.filter((d) => d.fn === 'count' || (typeof d.fieldId === 'string' && known.has(d.fieldId)))
          : null;
      }
      if (want('typeSpecific')) {
        // 开始字段已删 → 不传，保留默认日期字段
        const start = ref(src.startFieldId);
        if (start) picked.startFieldId = start;
        picked.endFieldId = ref(src.endFieldId);
        picked.displayFieldId = ref(src.displayFieldId);
        if (src.titleFieldIds !== undefined) picked.titleFieldIds = Array.isArray(src.titleFieldIds) ? ids(src.titleFieldIds) : src.titleFieldIds;
        if (src.titleSeparator !== undefined) picked.titleSeparator = src.titleSeparator;
        if (source.type === 'gantt') {
          if (src.includeWeekends !== undefined) picked.includeWeekends = src.includeWeekends;
          picked.predecessorFieldId = ref(src.predecessorFieldId);
        }
      }
      break;
    case 'form':
      if (want('typeSpecific')) {
        // 布局与文案复制；品牌图 / 跳转 / 回执 / 点名通知是投递设置，不跟副本走
        const form = src.form as ViewFormConfig;
        picked.form = {
          ...form,
          fields: form.fields.filter((g) => known.has(g.fieldId)),
          logoAssetId: null, bannerAssetId: null, redirectUrl: null, receiptEmailFieldId: null, notifyMemberIds: [],
        };
      }
      break;
  }
  return picked;
}

/**
 * 复制视图：从默认配置起步按白名单复制所选维度，再走 mergeViewConfig 校验；
 * 新 ID、位置排末，不继承 shareToken。
 */
export function duplicateViewEntity(db: MockDb, source: View, input: Record<string, unknown>, clock: () => number): View {
  const { name, parts } = parseDuplicateInput(input, source.type);
  const fields = liveFields(db, source.tableId);
  const base = defaultViewConfig(source.type, fields, name);
  const picked = collectCopyParts(source, parts, new Set(fields.map((f) => f.id)));
  const config = mergeViewConfig(source.type, picked, fields, base);
  const views = liveViews(db, source.tableId);
  const position = views.length ? Math.max(...views.map((v) => v.position)) + STEP : STEP;
  const ts = nowIso(clock());
  // V4：副本是快照，不带锁
  const copy = { id: uuid7(clock()), tableId: source.tableId, type: source.type, name, position, config, visibleRoles: source.visibleRoles ? [...source.visibleRoles] : source.visibleRoles, lock: { mode: 'collaborative' }, configVersion: 1, createdAt: ts, updatedAt: ts } as View;
  db.views.set(copy.id, copy);
  return copy;
}

/** 合同 §1.4：删字段时清理这张表所有视图里的引用 */
export function dropFieldFromViews(db: MockDb, tableId: string, fieldId: string): void {
  for (const view of liveViews(db, tableId)) {
    const c = view.config as unknown as Record<string, unknown>;
    if (view.type === 'grid') {
      c.fieldOrder = (c.fieldOrder as string[]).filter((id) => id !== fieldId);
      c.hiddenFieldIds = (c.hiddenFieldIds as string[]).filter((id) => id !== fieldId);
      delete (c.columnWidth as Record<string, number>)[fieldId];
      delete (c.summaries as Record<string, string>)[fieldId];
    }
    if (view.type === 'kanban' || view.type === 'gallery') c.cardFieldIds = (c.cardFieldIds as string[]).filter((id) => id !== fieldId);
    if (Array.isArray(c.titleFieldIds)) c.titleFieldIds = c.titleFieldIds.filter((id) => id !== fieldId);
    if (Array.isArray(c.dailySummaries)) c.dailySummaries = (c.dailySummaries as DailySummary[]).filter((s) => s.fieldId !== fieldId);
    if (view.type === 'form') {
      const form = c.form as unknown as ViewFormConfig;
      // 回执字段被删 → 回执一并解除（合同 X2-1）
      c.form = { ...form, fields: (form.fields ?? []).filter((f) => f.fieldId !== fieldId), receiptEmailFieldId: form.receiptEmailFieldId === fieldId ? null : form.receiptEmailFieldId ?? null };
    }
    for (const key of ['groupFieldId', 'stackFieldId', 'coverFieldId', 'startFieldId', 'endFieldId', 'displayFieldId']) {
      if (c[key] === fieldId) c[key] = null;
    }
    if (view.type === 'kanban' && c.stackFieldId === null) c.stackFn = null;
    if (c.filter) c.filter = stripFieldFromFilter(c.filter as View['config']['filter'], fieldId);
    c.sort = (c.sort as { fieldId: string }[]).filter((s) => s.fieldId !== fieldId);
    view.updatedAt = nowIso(db.clock());
  }
}

type FilterTree = View['config']['filter'];

export function stripFieldFromFilter(node: FilterTree, fieldId: string): FilterTree {
  if (!node) return null;
  const children: FilterNode[] = [];
  for (const c of node.children) {
    if ('conj' in c) {
      const group = stripFieldFromFilter(c, fieldId);
      if (group) children.push(group);
    } else if (c.fieldId !== fieldId) {
      children.push(c);
    }
  }
  return { conj: node.conj, children };
}

/** 种子里用字段名引用字段（id 在 seed 时才生成）：把配置里的字段名换成 id */
export function resolveFieldNames(value: unknown, byName: Map<string, Field>, key = ''): unknown {
  const refKeys = new Set(['fieldId', 'groupFieldId', 'stackFieldId', 'coverFieldId', 'startFieldId', 'endFieldId', 'displayFieldId']);
  const listKeys = new Set(['fieldOrder', 'hiddenFieldIds', 'cardFieldIds']);
  const idOf = (name: unknown): unknown => {
    const field = typeof name === 'string' ? byName.get(name) : undefined;
    return field ? field.id : name;
  };
  if (Array.isArray(value)) {
    if (listKeys.has(key)) return value.map(idOf);
    return value.map((v) => resolveFieldNames(v, byName));
  }
  if (isObject(value)) {
    if (key === 'summaries') {
      const out: Record<string, unknown> = {};
      for (const [name, fn] of Object.entries(value)) out[idOf(name) as string] = fn;
      return out;
    }
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) out[k] = refKeys.has(k) ? idOf(v) : resolveFieldNames(v, byName, k);
    return out;
  }
  return value;
}

/** 建表：主字段 + 预置字段 + 默认网格视图 */
export function createTableEntity(db: MockDb, baseId: string, seed: SeedTable, clock: () => number): TableMeta {
  const ts = nowIso(clock());
  const tableId = uuid7(clock());
  const meta: TableMeta = {
    id: tableId, baseId, name: seed.name, description: seed.description ?? null, primaryFieldId: '',
    position: STEP * (liveTables(db, baseId).length + 1), createdAt: ts, updatedAt: ts,
  };
  const primary = newField(tableId, { name: seed.primaryFieldName, type: seed.primaryFieldType ?? 'singleLineText' }, STEP, true, clock());
  meta.primaryFieldId = primary.id;
  db.tables.set(tableId, meta);
  db.fields.set(primary.id, primary);
  seed.fields.forEach((f, i) => {
    const field = newField(tableId, f, STEP * (i + 2), false, clock());
    // 种子里的默认值：选项类按名字换成选项 id
    if (f.defaultValue !== undefined && f.defaultValue !== null) {
      const choices = field.options?.choices ?? [];
      const toId = (name: unknown): string | null => choices.find((c) => c.name === name)?.id ?? null;
      if (field.type === 'singleSelect') field.defaultValue = toId(f.defaultValue);
      else if (field.type === 'multiSelect') field.defaultValue = Array.isArray(f.defaultValue) ? f.defaultValue.map(toId).filter((x): x is string => x !== null) : [];
      else field.defaultValue = f.defaultValue;
    }
    db.fields.set(field.id, field);
  });
  const view = newView(tableId, liveFields(db, tableId).map((f) => f.id), clock());
  db.views.set(view.id, view);
  db.autoCounters.set(tableId, 0);
  return meta;
}

/* ---------- 记录 ---------- */

export function nextPosition(db: MockDb, tableId: string): number {
  const rows = liveRecords(db, tableId);
  return rows.length ? Math.max(...rows.map((r) => r.position)) + STEP : STEP;
}

/** 写入只读字段的值（autoNumber 自增、createdAt/updatedAt 取记录时间）。 */
export function applyReadonlyFields(db: MockDb, tableId: string, fields: Field[], data: RecordData, ts: string): void {
  for (const field of fields) {
    if (field.type === 'autoNumber') {
      const n = (db.autoCounters.get(tableId) ?? 0) + 1;
      db.autoCounters.set(tableId, n);
      data[field.id] = n;
    } else if (field.type === 'createdAt' || field.type === 'updatedAt') {
      data[field.id] = ts;
    }
  }
}

export function insertRecordRow(db: MockDb, tableId: string, data: RecordData, clock: number): RecordRow {
  const ts = nowIso(clock);
  const row: RecordRow = {
    id: uuid7(clock), tableId, version: 1, data: { ...data },
    createdAt: ts, updatedAt: ts, createdBy: identity.getStore() ?? 'u-mock', updatedBy: identity.getStore() ?? 'u-mock',
    position: nextPosition(db, tableId),
  };
  applyReadonlyFields(db, tableId, liveFields(db, tableId), row.data, ts);
  db.records.set(row.id, row);
  return row;
}

export function toRecord(row: RecordRow): RecordItem {
  const { position: _position, ...rest } = row;
  return rest;
}

/* ---------- 种子 ---------- */

export function createDb(): MockDb {
  let tick = Date.UTC(2026, 10, 20, 8, 0, 0); // 2026-11-20 起单调递增，保证 id / 时间有序
  const clock = () => { tick += 1000; return tick; };
  const db: MockDb = {
    bases: new Map(), tables: new Map(), fields: new Map(), views: new Map(), records: new Map(),
    orderVersions: new Map(), deleted: new Set(), autoCounters: new Map(), history: new Map(), clock,
    auth: createAuth(),
    live: createLive(),
    comments: { comments: new Map(), watches: new Map() },
    watches: new Map(),
    jobs: [],
    files: new Map(),
  trash: new Map(),
  mcpKeys: new Map(),
  publicShares: new Map(),
  shareGrants: new Map(),
  undoActions: new Map(),
  };

  const baseId = uuid7(clock());
  const baseTs = nowIso(clock());
  db.bases.set(baseId, { id: baseId, ...SEED_BASE, createdAt: baseTs, updatedAt: baseTs });

  for (const seed of SEED_TABLES) {
    const meta = createTableEntity(db, baseId, seed, clock);
    const fields = liveFields(db, meta.id);
    const byName = new Map(fields.map((f) => [f.name, f]));
    for (const v of seed.views ?? []) {
      createViewEntity(db, meta.id, { type: v.type, name: v.name, config: v.config === undefined ? undefined : resolveFieldNames(v.config, byName) }, clock);
    }
    const choiceId = (field: Field | undefined, name: unknown): string | null => {
      const c = field?.options?.choices?.find((x) => x.name === name);
      return c ? c.id : null;
    };
    for (const row of seed.rows) {
      const data: RecordData = {};
      for (const [name, value] of Object.entries(row)) {
        const field = byName.get(name);
        if (!field) continue;
        if (field.type === 'singleSelect') data[field.id] = choiceId(field, value);
        else if (field.type === 'multiSelect') data[field.id] = Array.isArray(value) ? value.map((v) => choiceId(field, v)).filter((v): v is string => v !== null) : [];
        else data[field.id] = value;
      }
      insertRecordRow(db, meta.id, data, clock());
    }
  }
  return db;
}

/** 建字段时的输入（选项可以没有 id，由服务端生成） */
export interface FieldSpec {
  name: string;
  type: FieldType;
  options?: RawOptions;
  isRequired?: boolean;
  isUnique?: boolean;
  description?: string | null;
  /** 默认值；选项类可以直接写选项名字 */
  defaultValue?: CellValue;
}
export type RawOptions = {
  source?:FieldOptions['source'];
  precision?: number;
  choices?: Array<{ id?: string; name: string; color?: PaletteColorKey | null }>;
  label?: string;
  color?: string;
  automationId?: string | null;
  confirm?: string | null;
  tableId?: string;
  multiple?: boolean;
  bidirectional?: boolean;
  reverseFieldId?: string | null;
  filter?: unknown;
  /** rollup（合同 API-M7 §2.1） */
  linkFieldId?: string;
  targetFieldId?: string;
  agg?: string;
  /** formula（crates field.rs FieldOptions::Formula）：表达式与结果类型 */
  expression?: string;
  resultType?: string;
  /** 数字显示格式与公式 / 汇总的显示配置（合同 F1） */
  format?: string;
  symbol?: string;
  max?: number;
  display?: DisplayOptions;
} | null | undefined;
