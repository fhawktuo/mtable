import { policyOf } from './permissions.js';
import type { IncomingMessage } from 'node:http';
import type { Choice, Field, FieldType, LinkFilter } from '../src/api/types.js';
import type { ImportColumn, ImportJobDetail, ImportJobResult, ImportSheet, MappingTo, NewFieldSpec } from '../src/api/imports.js';
import type { PlanRowResult } from '../src/api/importPlans.js';
import { PALETTE_COLOR_KEYS, type PaletteColorKey } from '../src/theme/palette.js';
import { createTableEntity, isDeleted, isLinkFieldInvalidated, liveFields, liveRecords, liveTables, liveViews, newField, STEP, type MockDb, type RawOptions } from './db.js';
import { emitJobs, emitMeta, emitNotifications } from './live.js';
import { requestUser, type AuthedRequest } from './handlers-auth.js';
import { notificationsOf } from './handlers-automations.js';
import type { MockJob } from './handlers-jobs.js';
import { settingsOf } from './handlers-settings.js';
import { decodeChoices, decodeLinkNames, detectDelimiter } from './import-codec.js';
import { createRecord, type WriteContext } from './handlers-records.js';
import { isImportableType, isMappableType, LINK_MAX_ITEMS } from '../src/shared/fieldMeta.js';
import type { Router } from './router.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, shortId, uuid7, type MultipartPart } from './util.js';

/**
 * 导入（合同 API-M5 §1）的内存实现：上传 → 分析（类型推断）→ 提交（建表 / 加字段、逐行写入）。
 * 只看 CSV / TSV（mock 里不解析 XLSX）；源文件放在 job.content 里（输出时被 toJob 摘掉）。
 */

export type MockImportJob = MockJob & ImportJobDetail;

const MAX_BYTES = 50 * 1024 * 1024;
const MAX_ROWS = 500_000;
const INFER_ROWS = 200;
const MAX_ERRORS = 100;
const MAX_CHOICES = 50;

/** 一行：文件行号（表头是 1）+ 原始格子 */
interface Line {
  line: number;
  cells: string[];
}

export interface SheetData {
  index: number;
  name: string;
  header: string[];
  rows: Line[];
}

/* ---------- 读文件 ---------- */

function decodeText(buf: Buffer): { text: string; encoding: string } {
  let b = buf;
  if (b.length >= 3 && b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf) b = b.subarray(3);
  const utf8 = b.toString('utf8');
  if (!utf8.includes('\uFFFD')) return { text: utf8, encoding: 'utf-8' };
  return { text: new TextDecoder('gb18030').decode(b), encoding: 'gb18030' };
}

/** 切成记录：引号里换行不切断、双引号转义；没有内容的行不收，但占行号 */
function splitRecords(text: string, delim: string): Line[] {
  const out: Line[] = [];
  let cells: string[] = [];
  let cell = '';
  let started = false;
  let inQ = false;
  let line = 1;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (inQ) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          cell += '"';
          i += 1;
        } else inQ = false;
      } else cell += ch;
      continue;
    }
    if (ch === '"' && !cell) {
      inQ = true;
      started = true;
      continue;
    }
    if (ch === delim) {
      cells.push(cell);
      cell = '';
      started = true;
      continue;
    }
    if (ch === '\r' || ch === '\n') {
      if (ch === '\r' && text[i + 1] === '\n') i += 1;
      if (started) {
        cells.push(cell);
        out.push({ line, cells });
      }
      cells = [];
      cell = '';
      started = false;
      line += 1;
      continue;
    }
    cell += ch;
    started = true;
  }
  if (started || cell.trim()) {
    cells.push(cell);
    out.push({ line, cells });
  }
  return out;
}

function cleanHeaders(raw: string[]): string[] {
  const out: string[] = [];
  const seen = new Map<string, number>();
  raw.forEach((h, i) => {
    let name = h.trim();
    if (!name) name = `列 ${i + 1}`;
    const n = seen.get(name) ?? 0;
    if (n > 0) name = `${name} (${n + 1})`;
    seen.set(h.trim() || name, n + 1);
    out.push(name);
  });
  return out;
}

/* ---------- 类型推断 ---------- */

const NUM_RE = /^[\d\s,]+(\.\d+)?$/;
function parseNumber(raw: string): { value: number; decimals: number } | null {
  const s = raw.replace(/[¥￥$€£₩\s]/g, '');
  if (!s || !NUM_RE.test(s)) return null;
  // 千分位：整数部分首组 1–3 位、其余正好三位
  const dot = s.indexOf('.');
  const intPart = dot === -1 ? s : s.slice(0, dot);
  const groups = intPart.split(',');
  if (groups[0]!.length < 1 || groups[0]!.length > 3 || groups.slice(1).some((g) => g.length !== 3)) return null;
  const value = Number(s.replace(/,/g, ''));
  if (!Number.isFinite(value)) return null;
  const decimals = dot === -1 ? 0 : s.length - dot - 1;
  return decimals > 8 ? null : { value, decimals };
}

const TRUE_WORDS = new Set(['true', '1', '是', '✓', '√']);
const FALSE_WORDS = new Set(['false', '0', '否', '✗', '×']);
const checkboxOf = (raw: string): boolean | null => {
  const s = raw.trim().toLowerCase();
  if (TRUE_WORDS.has(s)) return true;
  if (FALSE_WORDS.has(s)) return false;
  return null;
};

const DATE_RE = /^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})$/;
function normalizeDate(raw: string): string | null {
  const m = DATE_RE.exec(raw.trim());
  if (!m) return null;
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const d = Number(m[3]);
  const dt = new Date(Date.UTC(y, mo - 1, d));
  if (dt.getUTCFullYear() !== y || dt.getUTCMonth() !== mo - 1 || dt.getUTCDate() !== d) return null;
  return `${String(y).padStart(4, '0')}-${String(mo).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
}

const NAIVE_DT_RE = /^(\d{4}-\d{2}-\d{2}) (\d{2}:\d{2})(:\d{2})?$/;
const isDateTime = (raw: string): boolean => {
  const s = raw.trim();
  if (NAIVE_DT_RE.test(s)) return true;
  return /T\d{2}:\d{2}/.test(s) && !Number.isNaN(Date.parse(s));
};

function inferColumn(values: string[]): { type: FieldType; precision?: number; choices?: string[] } {
  const nonEmpty = values.map((v) => v.trim()).filter(Boolean).slice(0, INFER_ROWS);
  if (nonEmpty.length === 0) return { type: 'singleLineText' };
  const numbers = nonEmpty.map(parseNumber);
  if (numbers.every((n) => n !== null)) return { type: 'number', precision: Math.max(...numbers.map((n) => n!.decimals)) };
  if (nonEmpty.every((v) => checkboxOf(v) !== null)) return { type: 'checkbox' };
  if (nonEmpty.every((v) => normalizeDate(v) !== null)) return { type: 'date' };
  if (nonEmpty.every(isDateTime)) return { type: 'dateTime' };
  const count = new Map<string, number>();
  for (const v of nonEmpty) count.set(v, (count.get(v) ?? 0) + 1);
  if (count.size <= 30 && nonEmpty.length >= 20 && count.size < nonEmpty.length) {
    return {
      type: 'singleSelect',
      choices: [...count.entries()]
        .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
        .slice(0, MAX_CHOICES)
        .map(([name]) => name),
    };
  }
  return { type: 'singleLineText' };
}

function analyzeSheet(sheet: SheetData): ImportSheet {
  const columns: ImportColumn[] = sheet.header.map((name, index) => {
    const raw = sheet.rows.map((r) => r.cells[index] ?? '').filter(Boolean);
    const values = raw.map((v) => v.trim()).filter(Boolean);
    const nonEmpty = values.slice(0, INFER_ROWS);
    const inferred = inferColumn(values);
    const distinct = new Set(nonEmpty).size;
    const col: ImportColumn = {
      index,
      name,
      suggestedType: inferred.type,
      sample: raw.slice(0, 5),
      distinct: Math.min(31, distinct),
      suggestedChoices: inferred.choices ?? [],
    };
    if (inferred.precision !== undefined) col.suggestedPrecision = inferred.precision;
    return col;
  });
  return { index: sheet.index, name: sheet.name, rows: sheet.rows.length, columns };
}

/* ---------- 读源文件成 sheet ---------- */

export function readSheets(job: MockImportJob, maxRows: number): SheetData[] {
  // 常规导入、处理方案和文件触发器都必须在读源文件时确认它仍有效。
  if (job.status !== 'analyzed' || job.fileDeletedAt || (job.expiresAt && Date.parse(job.expiresAt) <= Date.now())) throw new HttpError(409, 'IMPORT_NOT_READY', '这个导入任务已经提交过或已过期');
  const delim = job.delimiter ?? ',';
  const records = splitRecords(job.content ?? '', delim);
  const first = records.findIndex((r) => r.cells.some((c) => c.trim()));
  const header = cleanHeaders(records[first]?.cells ?? []);
  const rows = first < 0 ? [] : records.slice(first + 1).filter((r) => r.cells.some(Boolean));
  if (rows.length > maxRows) throw new HttpError(413, 'IMPORT_TOO_LARGE', `行数超过上限 ${maxRows} 行`, { rows: null, limit: maxRows, kind: 'rows' });
  const width = header.length;
  return [
    {
      index: 0,
      name: job.fileName.replace(/\.[^.]+$/, ''),
      header,
      rows: rows.map((r) => ({ line: r.line, cells: Array.from({ length: width }, (_, i) => r.cells[i] ?? '') })),
    },
  ];
}

/* ---------- 提交 ---------- */

interface PlannedColumn {
  index: number;
  name: string;
  fieldId: string | null;
  spec: NewFieldSpec | null;
  /** 前面的 sheet 已经建了同名字段：这一列合并过去，不再新建 */
  merged?: boolean;
}

interface PlannedTarget {
  sheet: SheetData;
  tableId: string;
  name: string;
  created: boolean;
  columns: PlannedColumn[];
  createdFields: number;
}

const importable = (f: Field): boolean => isMappableType(f.type) && !f.invalidated;
const importInvalid = (reason: string, sheet: number, message: string) =>
  new HttpError(422, 'IMPORT_INVALID', message, { reason, sheet });

/**
 * 多个 sheet 导进同一张表时，同名同类型的「新建字段」是同一个字段（真后端也这样合并），
 * 不合并就会撞「同一表内字段不能重名」。claimed 按表 id 记「名字 → 类型」。
 */
function planTarget(db: MockDb, job: MockImportJob, sheets: SheetData[], raw: unknown, ti: number, claimed: Map<string, Map<string, string>>): PlannedTarget {
  if (!isObject(raw)) throw badRequest(`targets[${ti}] 必须是对象`, { field: `targets[${ti}]` });
  const sheet = sheets[raw.sheet as number];
  if (!sheet) throw badRequest(`targets[${ti}].sheet 不在这个文件里`, { field: `targets[${ti}].sheet` });
  const mapping = raw.mapping;
  if (!Array.isArray(mapping)) throw badRequest(`targets[${ti}].mapping 必须是数组`, { field: `targets[${ti}].mapping` });
  const isNew = !raw.tableId;
  const existing = raw.tableId ? db.tables.get(String(raw.tableId)) : null;
  if (existing && policyOf(db,existing.id)?.allowImport===false) throw new HttpError(403,'FORBIDDEN','当前角色不可导入此表');
  if (raw.tableId && (!existing || existing.baseId !== job.baseId || isDeleted(db, existing.id))) throw badRequest(`targets[${ti}].tableId 指向的表不在这个数据空间里`, { field: `targets[${ti}].tableId` });
  let newName = '';
  if (isNew) {
    const nt = raw.newTable;
    newName = isObject(nt) && typeof nt.name === 'string' ? nt.name.trim() : '';
    if (!newName) throw badRequest('新表要有名字', { field: `targets[${ti}].newTable.name` });
    if (liveTables(db, job.baseId).some((t) => t.name === newName)) throw badRequest(`已经有叫「${newName}」的表了`, { field: `targets[${ti}].newTable.name` });
  }

  const fields = existing ? liveFields(db, existing.id) : [];
  const fieldNames = new Set(fields.map((f) => f.name));
  const used = new Set<string>();
  const newNames = new Set<string>();
  // 同一张表上前面几个 sheet 已经要新建的字段；新表各自独立，不跨 sheet 合并
  const shared = existing ? (claimed.get(existing.id) ?? (claimed.set(existing.id, new Map()), claimed.get(existing.id)!)) : new Map<string, string>();
  const columns: PlannedColumn[] = [];
  let primaries = 0;
  for (const m of mapping as unknown[]) {
    if (!isObject(m) || !Number.isInteger(m.column)) throw badRequest(`targets[${ti}].mapping 里每一项要有 column`, { field: `targets[${ti}].mapping` });
    const index = m.column as number;
    const name = sheet.header[index] ?? `列 ${index + 1}`;
    const to = m.to as MappingTo | null | undefined;
    if (to === null || to === undefined) {
      columns.push({ index, name, fieldId: null, spec: null });
      continue;
    }
    if ('fieldId' in to) {
      const field = fields.find((f) => f.id === to.fieldId);
      if (!field) throw importInvalid('field_unknown', sheet.index, `${name}：表里没有这个字段`);
      if (!importable(field)) throw importInvalid('field_readonly', sheet.index, `${name}：${field.name} 是 ${field.type}，不能导入`);
      if (used.has(field.id)) throw importInvalid('field_twice', sheet.index, `${field.name} 对了两列`);
      used.add(field.id);
      columns.push({ index, name, fieldId: field.id, spec: null });
      continue;
    }
    const spec = (to as { newField?: unknown }).newField as NewFieldSpec | undefined;
    if (!isObject(spec) || typeof spec.name !== 'string' || !spec.name.trim()) throw badRequest('新建字段要有名字', { field: `targets[${ti}].mapping` });
    if (!isImportableType(spec.type)) throw importInvalid('field_readonly', sheet.index, `字段「${spec.name}」不能新建导入`);
    if (spec.isPrimary) {
      if (!isNew) throw importInvalid('unexpected_primary', sheet.index, `${spec.name}：已有的表里不能再设主字段`);
      if (spec.type !== 'singleLineText') throw importInvalid('primary_not_text', sheet.index, `${spec.name}：主字段必须是单行文本`);
      primaries += 1;
    }
    const fname = spec.name.trim();
    if (fieldNames.has(fname) || newNames.has(fname)) throw importInvalid('field_twice', sheet.index, `表里已经有字段「${fname}」了`);
    // 前面 sheet 建过同名字段：数据同类，就是同一个字段，这一列合并过去（不再另建一列）
    if (shared.has(fname)) {
      columns.push({ index, name, fieldId: null, spec: { ...spec, name: fname }, merged: true } as PlannedColumn);
      continue;
    }
    newNames.add(fname);
    shared.set(fname, spec.type);
    columns.push({ index, name, fieldId: null, spec: { ...spec, name: fname } });
  }
  for (const field of fields.filter((f) => used.has(f.id) && f.type === 'link')) {
    const filter = field.options?.filter;
    if (filter && 'sourceFieldId' in filter && !used.has(filter.sourceFieldId)) {
      throw importInvalid('link_parent', sheet.index, `导入「${field.name}」时也要映射上级关联字段`);
    }
  }
  if (isNew) {
    if (primaries === 0) throw importInvalid('no_primary', sheet.index, `${newName}：新表要有一列设成主字段（单行文本）`);
    if (primaries > 1) throw importInvalid('two_primary', sheet.index, `${newName}：只能有一列是主字段`);
  }
  return { sheet, tableId: existing?.id ?? '', name: existing?.name ?? newName, created: isNew, columns, createdFields: 0 };
}

function addField(db: MockDb, tableId: string, spec: NewFieldSpec, isPrimary: boolean): Field {
  const fields = liveFields(db, tableId);
  const field = newField(tableId, { name: spec.name, type: spec.type, options: spec.options as RawOptions, isRequired: spec.isRequired === true }, (fields.at(-1)?.position ?? 0) + STEP, isPrimary, db.clock());
  db.fields.set(field.id, field);
  for (const view of liveViews(db, tableId)) if (view.type === 'grid') view.config.fieldOrder.push(field.id);
  return field;
}

const nextColor = (n: number): PaletteColorKey => PALETTE_COLOR_KEYS[n % PALETTE_COLOR_KEYS.length]!;

type Converted = { value: unknown } | { error: string };

export function convert(field: Field, raw: string, newChoices: boolean, timeZone: string, counters: { choices: number }): Converted {
  switch (field.type) {
    case 'singleLineText':
    case 'longText':
      return { value: raw };
    case 'number': {
      const n = parseNumber(raw);
      return n ? { value: n.value } : { error: '不是合法的数字' };
    }
    case 'checkbox': {
      const b = checkboxOf(raw);
      return b === null ? { error: '不是合法的勾选（true / false）' } : { value: b };
    }
    case 'date': {
      const d = normalizeDate(raw);
      return d ? { value: d } : { error: '不是合法的日期（YYYY-MM-DD）' };
    }
    case 'dateTime': {
      const s = raw.trim();
      const naive = NAIVE_DT_RE.exec(s);
      if (naive) {
        const utc = Date.parse(`${naive[1]}T${naive[2]}${naive[3] ?? ':00'}Z`);
        const offset = tzOffsetMinutes(new Date(utc), timeZone);
        return { value: new Date(utc - offset * 60_000).toISOString() };
      }
      return Number.isNaN(Date.parse(s)) ? { error: '不是合法的日期时间' } : { value: new Date(s).toISOString() };
    }
    case 'singleSelect':
    case 'multiSelect': {
      const choices = (field.options?.choices ?? []) as Choice[];
      const names = field.type === 'multiSelect' ? decodeChoices(choices, raw.trim()) : [raw.trim()];
      const ids: string[] = [];
      for (const name of names) {
        let hit = choices.find((c) => c.name === name);
        if (!hit) {
          if (!newChoices) return { error: `没有这个选项：${name}` };
          hit = { id: shortId(), name, color: nextColor(counters.choices) };
          counters.choices += 1;
          choices.push(hit);
        }
        ids.push(hit.id);
      }
      return { value: field.type === 'multiSelect' ? [...new Set(ids)] : ids[0] };
    }
    default:
      return { error: '这个类型的字段不能导入' };
  }
}

const tzValid = (timeZone: string): boolean => {
  try {
    new Intl.DateTimeFormat('en-US', { timeZone });
    return true;
  } catch {
    return false;
  }
};

function tzOffsetMinutes(date: Date, timeZone: string): number {
  try {
    const dtf = new Intl.DateTimeFormat('en-US', { timeZone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' });
    const parts = Object.fromEntries(dtf.formatToParts(date).map((p) => [p.type, p.value]));
    const asUTC = Date.UTC(Number(parts.year), Number(parts.month) - 1, Number(parts.day), Number(parts.hour), Number(parts.minute), Number(parts.second));
    return (asUTC - date.getTime()) / 60_000;
  } catch {
    return 0;
  }
}

class LinkImportError extends Error {
  constructor(readonly fieldId: string, message: string) { super(message); }
}

/** 从直接上级开始，列出新增关联实际要回填的字段。预览摘要与写入共用这一条路径。 */
export function creationPath(db: MockDb, fields: Field[], id: string) {
  const options = fields.find((f) => f.id === id)?.options;
  const path: { sourceId: string; target: Field }[] = [];
  if (!options?.tableId) throw new LinkImportError(id, '关联字段不可用');
  let rule: LinkFilter | null = options.filter && 'sourceFieldId' in options.filter ? options.filter : null;
  const seen = new Set<string>();
  while (rule) {
    const { sourceFieldId, targetFieldId } = rule;
    if (seen.has(targetFieldId)) throw new LinkImportError(id, '关联筛选存在循环');
    seen.add(targetFieldId);
    const target = liveFields(db, options.tableId).find((f) => f.id === targetFieldId);
    if (!target) throw new LinkImportError(id, '上级关联字段不存在');
    path.push({ sourceId: sourceFieldId, target });
    const nextTarget = target.options?.filter;
    if (!nextTarget || !('sourceFieldId' in nextTarget)) break;
    const nextSource = fields.find((f) => f.id === sourceFieldId)?.options?.filter;
    if (!nextSource || !('sourceFieldId' in nextSource) || nextSource.targetFieldId !== nextTarget.targetFieldId) {
      throw new LinkImportError(id, '目标表的上级关联需要来源表配置对应的级联');
    }
    rule = { sourceFieldId: nextSource.sourceFieldId, targetFieldId: nextTarget.sourceFieldId };
  }
  return path;
}

/** 与真实导入一致，先解析上级，再按名称和上级交集查找下级。 */
export function resolveImportLinks(
  db: MockDb, fields: Field[], raws: Map<string, string>,
  createMissing = false, onCreated?: (fieldId: string, targetTableId: string, name: string) => void,
  ctx: WriteContext = {}, parentsByField: Map<string, string[]> = new Map(),
  preview?: Pick<PlanRowResult, 'data' | 'plannedLinks'>,
): Map<string, string[]> {
  const resolved = new Map<string, string[]>();
  const visiting = new Set<string>();
  // 同一行的多个字段可能复用同一条预览中新增的记录。
  const replacements = new Map<string, string>();
  const resolve = (id: string): string[] => {
    const cached = resolved.get(id);
    if (cached) return cached;
    const raw = raws.get(id)?.trim() ?? '';
    if (!raw) return parentsByField.get(id) ?? [];
    const field = fields.find((f) => f.id === id && f.type === 'link');
    const options = field?.options;
    if (!field || !options?.tableId || isLinkFieldInvalidated(db, field)) throw new LinkImportError(id, '关联字段不可用');
    if (visiting.has(id)) throw new LinkImportError(id, '关联筛选存在循环');
    visiting.add(id);
    const filter = options.filter && 'sourceFieldId' in options.filter ? options.filter : null;
    const parents = filter ? resolve(filter.sourceFieldId) : null;
    if (parents && !parents.length) throw new LinkImportError(id, '请先填写上级关联');
    const primary = liveFields(db, options.tableId).find((f) => f.isPrimary);
    if (!primary) throw new LinkImportError(id, '关联目标表没有主字段');
    // 每个旧格式单元格可能要核对多个连续片段，只扫描一次当前上级范围内的候选。
    const byName = new Map<string, string[]>();
    for (const r of liveRecords(db, options.tableId)) {
      if (filter && parents) {
        const refs = r.data[filter.targetFieldId];
        if (!Array.isArray(refs) || !refs.some((p) => parents.includes(String(p)))) continue;
      }
      const name = String(r.data[primary.id] ?? '');
      const hits = byName.get(name);
      if (hits) hits.push(r.id);
      else byName.set(name, [r.id]);
    }
    let names: string[];
    try {
      names = decodeLinkNames(raw, options.multiple !== false, (name) => byName.has(name));
    } catch (err) {
      throw new LinkImportError(id, err instanceof Error ? err.message : '关联名称列表格式无效');
    }
    if (names.length > LINK_MAX_ITEMS) throw new LinkImportError(id, `最多关联 ${LINK_MAX_ITEMS} 条记录`);
    const expected = preview?.data[id];
    if (preview) {
      const planned = new Set(preview.plannedLinks.filter((p) => p.fieldId === id).map((p) => p.name));
      if (!Array.isArray(expected) || expected.length !== names.length || names.some((name, i) => {
        const hits = byName.get(name);
        return !planned.has(name) && (hits?.length !== 1 || hits[0] !== (replacements.get(expected[i]) ?? expected[i]));
      })) {
        throw new LinkImportError(id, '关联匹配结果已变化，请重新核对');
      }
    }
    const result: string[] = [];
    for (const name of names) {
      const hits = byName.get(name) ?? [];
      if (!hits.length) {
        if (!createMissing) throw new LinkImportError(id, `找不到符合条件的关联记录：${name}`);
        if (primary.type === 'autoNumber') throw new LinkImportError(id, '自动编号由系统生成，无法按指定编号新增');
        const data: Record<string, unknown> = { [primary.id]: name };
        for (const { sourceId, target } of creationPath(db, fields, id)) {
          const parent = resolved.get(sourceId) ?? parentsByField.get(sourceId);
          if (!parent?.length) throw new LinkImportError(id, '请先填写上级关联');
          data[target.id] = parent;
        }
        try {
          const record = createRecord(db, options.tableId, data, ctx);
          byName.set(name, [record.id]);
          if (!result.includes(record.id)) result.push(record.id);
          onCreated?.(id, options.tableId, name);
          continue;
        } catch (err) {
          throw new LinkImportError(id, `关联记录新增失败：${err instanceof Error ? err.message : String(err)}`);
        }
      }
      if (hits.length > 1) throw new LinkImportError(id, `关联名称不唯一：${name}`);
      if (!result.includes(hits[0]!)) result.push(hits[0]!);
    }
    visiting.delete(id);
    if (Array.isArray(expected)) result.forEach((value, i) => replacements.set(expected[i], value));
    resolved.set(id, result);
    return result;
  };
  for (const field of fields) if (field.type === 'link' && raws.has(field.id)) resolve(field.id);
  return resolved;
}

/** 预览或导入回滚时一并丢弃通知。整表导入可能在单行上再建一层快照。 */
export function snapshotRecords(db: MockDb) {
  // 历史按记录追加时替换数组，快照只需复制索引。
  const saved = { records: structuredClone(db.records), history: new Map(db.history), autoCounters: new Map(db.autoCounters) };
  const parent = db.afterCommit;
  const pending: (() => void)[] = [];
  db.afterCommit = pending;
  return {
    rollback() {
      Object.assign(db, saved);
      db.afterCommit = parent;
    },
    commit() {
      db.afterCommit = parent;
      if (parent) parent.push(...pending);
      else for (const publish of pending) publish();
    },
  };
}

function writeTarget(db: MockDb, job: MockImportJob, target: PlannedTarget, onError: 'skip' | 'abort', newChoices: boolean, newLinkedRecords: boolean, timeZone: string, result: ImportJobResult, ti: number): boolean {
  const counters = { choices: 0 };
  const ctx: WriteContext = { actorKind: 'user', bulkId: job.id, source: { importJobId: job.id } };
  const fields = liveFields(db, target.tableId);
  let createdLinks = 0;
  let aborted = false;
  for (const row of target.sheet.rows) {
    const data: Record<string, unknown> = {};
    let problem: { column: string; reason: string; raw: string } | null = null;
    const linkRaws = new Map<string, string>();
    for (const col of target.columns) {
      const raw = row.cells[col.index] ?? '';
      if (!col.fieldId || !raw) continue;
      const field = fields.find((f) => f.id === col.fieldId)!;
      if (field.type !== 'singleLineText' && field.type !== 'longText' && !raw.trim()) continue;
      if (field.type === 'link') {
        linkRaws.set(field.id, raw);
        continue;
      }
      const conv = convert(field, raw, newChoices, timeZone, counters);
      if ('error' in conv) {
        problem = { column: col.name, reason: conv.error, raw };
        break;
      }
      data[field.id] = conv.value;
    }
    const rowSnapshot = newLinkedRecords && linkRaws.size ? snapshotRecords(db) : null;
    let rowCreated = 0;
    if (!problem && linkRaws.size) {
      try {
        for (const [id, ids] of resolveImportLinks(db, fields, linkRaws, newLinkedRecords, () => { rowCreated += 1; }, ctx)) data[id] = ids;
      } catch (err) {
        if (!(err instanceof LinkImportError)) throw err;
        const col = target.columns.find((c) => c.fieldId === err.fieldId);
        problem = { column: col?.name ?? '', reason: err.message, raw: linkRaws.get(err.fieldId) ?? '' };
      }
    }
    if (!problem) {
      try {
        createRecord(db, target.tableId, data, ctx);
      } catch (err) {
        problem = { column: '', reason: err instanceof HttpError ? err.message : String(err), raw: '' };
        const field = err instanceof HttpError && isObject(err.details) && typeof err.details.field === 'string'
          ? err.details.field.replace(/^data\./, '') : null;
        const mapped = field ? target.columns.find((c) => c.fieldId === field ||
          fields.find((f) => f.id === c.fieldId)?.options?.reverseFieldId === field) : null;
        if (mapped) {
          problem.column = mapped.name;
          problem.raw = row.cells[mapped.index] ?? '';
        }
        if (problem.reason.includes('必填')) {
          const missing = err instanceof HttpError && isObject(err.details) ? err.details.fieldIds : null;
          const id = Array.isArray(missing) ? (missing[0] as string) : null;
          const f = id ? liveFields(db, target.tableId).find((x) => x.id === id) : null;
          const col = f ? target.columns.find((c) => c.fieldId === f!.id) : null;
          if (col) {
            problem.column = col.name;
            problem.raw = row.cells[col.index] ?? '';
          }
        }
      }
    }
    if (problem) {
      rowSnapshot?.rollback();
      if (result.errors.length < MAX_ERRORS) result.errors.push({ sheet: target.sheet.index, row: row.line, column: problem.column, reason: problem.reason, raw: problem.raw });
      else result.errorsTruncated = true;
      if (onError === 'abort') {
        aborted = true;
        break;
      }
      result.tables[ti]!.skipped += 1;
    } else {
      rowSnapshot?.commit();
      result.tables[ti]!.inserted += 1;
      createdLinks += rowCreated;
    }
    if (job.progress) {
      job.progress.processed++;
      if (job.progress.processed % 1000 === 0) emitJobs(db, job);
    }
  }
  result.tables[ti]!.createdChoices += counters.choices;
  result.tables[ti]!.createdLinkedRecords = createdLinks;
  result.aborted = aborted;
  return aborted;
}

function notifyImport(db: MockDb, job: MockImportJob, ok: boolean, body: string): void {
  notificationsOf(db).push({
    id: uuid7(db.clock()),
    userId: job.requestedBy.id ?? 'u-owner',
    baseId: job.baseId,
    automationId: '',
    runId: '',
    title: `${ok ? '导入完成' : '导入失败'}：${job.fileName}`,
    body,
    tableId: null,
    recordId: null,
    kind: 'import_finished',
    actor: null,
    commentId: null,
    readAt: null,
    createdAt: nowIso(),
  });
  emitNotifications(db);
}

function summary(result: ImportJobResult): string {
  return result.tables.map((t) => `${t.name}：导入 ${t.inserted} 行${t.skipped ? `，跳过 ${t.skipped} 行` : ''}`).join('；');
}

/** 建表 / 加字段已经做完；这里逐行写（同步当场做，异步 setTimeout 里做） */
function runImport(db: MockDb, job: MockImportJob, sheets: SheetData[], targets: PlannedTarget[], onError: 'skip' | 'abort', newChoices: boolean, newLinkedRecords: boolean, timeZone: string, sync: boolean): void {
  const doRun = () => {
    if (!sync) {
      if (job.status !== 'queued') return;
      job.status = 'running';
      job.startedAt = nowIso();
      job.progress = { processed: 0, total: sheets.reduce((n, s) => n + s.rows.length, 0) };
      emitJobs(db, job);
    }
    const result: ImportJobResult = { tables: targets.map((t) => ({ tableId: t.tableId, name: t.name, inserted: 0, skipped: 0, createdFields: t.createdFields, createdChoices: 0, createdLinkedRecords: 0 })), errors: [], errorsTruncated: false };
    for (let i = 0; i < targets.length;) {
      const first = i;
      const tableId = targets[i]!.tableId;
      const snapshot = onError === 'abort' ? snapshotRecords(db) : null;
      const fields = snapshot ? liveFields(db, tableId).map((f) => ({ field: f, options: structuredClone(f.options) })) : [];
      while (i < targets.length && targets[i]!.tableId === tableId) {
        const aborted = writeTarget(db, job, targets[i]!, onError, newChoices, newLinkedRecords, timeZone, result, i);
        i++;
        if (aborted && snapshot) {
          snapshot.rollback();
          for (const { field, options } of fields) field.options = options;
          for (const t of result.tables.slice(first, i)) {
            t.rolledBack = t.inserted;
            t.inserted = 0;
            t.createdLinkedRecords = 0;
            t.createdChoices = 0;
          }
          result.tables.length = i;
          break;
        }
      }
      if (result.aborted) break;
      snapshot?.commit();
    }
    if (job.progress && job.progress.processed % 1000) emitJobs(db, job);
    Object.assign(job, {
      status: 'done',
      result,
      rows: result.tables.reduce((n, t) => n + t.inserted, 0),
      progress: { processed: result.tables.reduce((n, t) => n + t.inserted + t.skipped, 0), total: sheets.reduce((n, s) => n + s.rows.length, 0) },
      finishedAt: nowIso(),
      content: null,
      fileDeletedAt: nowIso(),
    });
    emitJobs(db, job);
    if (!sync) notifyImport(db, job, true, summary(result));
  };
  if (sync) doRun();
  else setTimeout(doRun, 800);
}

/** 先导入被引用的表，保证后续关联可以按名称找到新记录。 */
function orderLinkedTargets(db: MockDb, targets: PlannedTarget[]): PlannedTarget[] {
  const tables = new Set(targets.map((t) => t.tableId));
  const deps = new Map<string, Set<string>>();
  for (const target of targets) {
    const needed = deps.get(target.tableId) ?? new Set<string>();
    const fields = liveFields(db, target.tableId);
    for (const col of target.columns) {
      const field = fields.find((f) => f.id === col.fieldId);
      const linked = field?.type === 'link' ? field.options?.tableId : null;
      if (linked && linked !== target.tableId && tables.has(linked)) needed.add(linked);
    }
    deps.set(target.tableId, needed);
  }
  const pending = [...targets];
  const ordered: PlannedTarget[] = [];
  const done = new Set<string>();
  while (pending.length) {
    const next = pending.find((t) => [...(deps.get(t.tableId) ?? [])].every((id) => done.has(id)));
    if (!next) throw importInvalid('link_cycle', pending[0]!.sheet.index, '导入的表之间存在循环关联，请分次导入');
    ordered.push(...pending.filter((t) => t.tableId === next.tableId));
    for (let i = pending.length - 1; i >= 0; i--) if (pending[i]!.tableId === next.tableId) pending.splice(i, 1);
    done.add(next.tableId);
  }
  return ordered;
}

const toJob = (job: MockImportJob): ImportJobDetail & Omit<MockJob, 'content'> => {
  const { content: _c, ...rest } = job;
  return rest;
};

const findImport = (db: MockDb, id: string): MockImportJob => {
  const job = db.jobs.find((j) => j.id === id && j.jobType === 'import') as MockImportJob | undefined;
  if (!job) throw notFound('导入任务');
  return job;
};

const inProgress = (job: MockJob): boolean => job.status === 'queued' || job.status === 'running'
  || (job.status === 'analyzed' && !job.fileDeletedAt && (!job.expiresAt || Date.parse(job.expiresAt) > Date.now()));

export function registerImportRoutes(r: Router, db: MockDb): void {
  r.post('/imports', async (req: IncomingMessage, res, _p, _q, body) => {
    if (!Array.isArray(body)) throw new HttpError(415, 'UNSUPPORTED_MEDIA_TYPE', '要用 multipart/form-data 上传，文件放在 file 字段');
    const parts = body as MultipartPart[];
    const file = parts.find((p) => p.name === 'file');
    const basePart = parts.find((p) => p.name === 'baseId');
    if (!basePart?.data.length) throw badRequest('baseId 必填', { field: 'baseId' });
    const baseId = basePart.data.toString('utf8').trim();
    const base = db.bases.get(baseId);
    if (!base || isDeleted(db, base.id)) throw notFound('数据空间');
    if (!file) throw badRequest('缺文件', { field: 'file' });
    if (file.data.length > MAX_BYTES) throw new HttpError(413, 'IMPORT_TOO_LARGE', '文件超过上限 50 MB', { bytes: file.data.length, limit: MAX_BYTES, kind: 'bytes' });
    const fileName = file.fileName || '导入文件';
    const lower = fileName.toLowerCase();
    if (/\.(xls|xlsb|ods)$/.test(lower)) throw badRequest('只支持 CSV / TSV / XLSX', { field: 'file' });
    if (lower.endsWith('.xlsx') || (file.data[0] === 0x50 && file.data[1] === 0x4b)) throw badRequest('mock 里只支持 CSV / TSV（真后端支持 XLSX）', { field: 'file' });
    if (!file.data.length) throw badRequest('文件是空的', { field: 'file' });
    const user = requestUser(req as AuthedRequest, db);
    const pending = db.jobs.find((j) => j.jobType === 'import' && j.baseId === base.id && inProgress(j));
    if (pending && (pending.status !== 'analyzed' || pending.requestedBy.id !== user.id)) throw new HttpError(409, 'JOB_IN_PROGRESS', '这个数据空间已有一个导入还没完成，先处理它再传新的', { jobId: pending.id, status: pending.status });

    let { text, encoding } = decodeText(file.data);
    const jsonFile = /\.(json|ndjson|jsonl)$/.test(lower);
    if (jsonFile) {
      try {
        const values: unknown = lower.endsWith('.json') ? JSON.parse(text) : text.split(/\r?\n/).filter(s=>s.trim()).map(s=>JSON.parse(s));
        if (!Array.isArray(values) || values.some(v=>!v || typeof v !== 'object' || Array.isArray(v))) throw new Error();
        const objects = values.map(value=>{
          const row: Record<string,unknown> = Object.create(null);
          function flatten(v:unknown,path:string) {
            if (Array.isArray(v)) throw new Error();
            if (v && typeof v === 'object') {
              for (const [k,child] of Object.entries(v)) {
                if (!k || k !== k.trim()) throw new Error();
                flatten(child,path ? path+'.'+k : k);
              }
            } else {
              if (Object.hasOwn(row,path)) throw new Error();
              row[path] = v;
            }
          }
          flatten(value,'');
          return row;
        });
        const headers = [...new Set(objects.flatMap(v=>Object.keys(v).sort()))];
        if (!headers.length || headers.length>500 || headers.length*values.length>5000000) throw new Error();
        const escape = (v:unknown) => {
          if (v !== null && typeof v === 'object') throw new Error();
          return '"' + String(v??'').replaceAll('"','""') + '"';
        };
        text = [headers,...objects.map(v=>headers.map(h=>v[h]))].map(row=>row.map(escape).join(',')).join('\n');
      } catch {throw badRequest('JSON 需要对象数组或逐行对象，不支持数组单元格或重名列');}
    }
    const override = parts.find((p) => p.name === 'delimiter')?.data.toString('utf8');
    if (override != null && (jsonFile || ![',', '\t', ';'].includes(override))) throw badRequest('分隔符无效', { field: 'delimiter' });
    const delimiter = jsonFile ? null : override ?? detectDelimiter(text);
    const clock = db.clock();
    const job: MockImportJob = {
      id: uuid7(clock),
      jobType: 'import',
      baseId: base.id,
      tableId: null,
      viewId: null,
      fileName,
      requestedBy: { id: user.id, kind: 'user', name: user.name },
      status: 'analyzed',
      rows: null,
      progress: null,
      size: file.data.length,
      error: null,
      createdAt: nowIso(),
      startedAt: null,
      finishedAt: null,
      expiresAt: nowIso(Date.now() + 24 * 60 * 60 * 1000),
      content: text,
      encoding,
      delimiter,
      syncRows: settingsOf(db).doc.importExport.importSyncRows,
      sheets: [],
      result: null,
    };
    const sheets = readSheets(job, MAX_ROWS);
    if (!sheets[0]!.header.length) throw badRequest('文件里没有表头', { field: 'file' });
    job.sheets = sheets.map(analyzeSheet);
    if (pending) {
      Object.assign(pending, { status: 'discarded', finishedAt: nowIso(), content: null, fileDeletedAt: nowIso() });
    }
    db.jobs.push(job);
    emitJobs(db, job);
    sendJson(res, 201, toJob(job));
  });

  r.post('/imports/:id/commit', async (_req, res, params, _q, body) => {
    const job = findImport(db, params.id!);
    const input = isObject(body) ? body : {};
    const onError = input.onError === undefined ? 'skip' : input.onError;
    if (onError !== 'skip' && onError !== 'abort') throw badRequest('onError 只能是 skip 或 abort', { field: 'onError' });
    const newChoices = input.newChoices === undefined ? true : input.newChoices;
    if (typeof newChoices !== 'boolean') throw badRequest('newChoices 必须是布尔值', { field: 'newChoices' });
    const newLinkedRecords = input.newLinkedRecords === undefined ? false : input.newLinkedRecords;
    if (typeof newLinkedRecords !== 'boolean') throw badRequest('newLinkedRecords 必须是布尔值', { field: 'newLinkedRecords' });
    const timeZone = input.timeZone === undefined || input.timeZone === null ? 'Asia/Shanghai' : input.timeZone;
    if (typeof timeZone !== 'string' || !tzValid(timeZone)) throw badRequest('timeZone 不是合法的 IANA 时区名', { field: 'timeZone' });
    if (!Array.isArray(input.targets) || input.targets.length === 0) throw badRequest('targets 不能为空', { field: 'targets' });
    for (const key of Object.keys(input)) if (!['onError', 'newChoices', 'newLinkedRecords', 'timeZone', 'targets'].includes(key)) throw badRequest(`未知字段：${key}`, { field: key });

    const sheets = readSheets(job, MAX_ROWS);
    // 先把每个目标的映射校验一遍，再去建表 / 加字段（合同：校验通过那一刻就建好）
    const claimed = new Map<string, Map<string, string>>();
    const targets = (input.targets as unknown[]).map((t, ti) => planTarget(db, job, sheets, t, ti, claimed));
    const total = targets.reduce((n, t) => n + t.sheet.rows.length, 0);
    const syncRows = settingsOf(db).doc.importExport.importSyncRows;
    const sync = total <= syncRows;
    if (!sync && onError === 'abort') throw importInvalid('abort_requires_sync', 0, '超过同步上限。请改选跳过错误行，或拆分文件后再导入');
    const taken = new Set<string>();
    for (const t of targets) {
      if (!t.created) continue;
      if (taken.has(t.name)) throw badRequest(`两个 sheet 都要建成「${t.name}」`, { field: 'targets' });
      taken.add(t.name);
      const primary = t.columns.find((c) => c.spec?.isPrimary)!;
      const meta = createTableEntity(db, job.baseId, { name: t.name, description: null, primaryFieldName: primary.spec!.name, fields: [], rows: [] }, db.clock);
      t.tableId = meta.id;
      t.createdFields = 1;
      for (const col of t.columns) {
        if (col === primary || !col.spec) continue;
        col.fieldId = addField(db, meta.id, col.spec, false).id;
        t.createdFields += 1;
      }
      primary.fieldId = meta.primaryFieldId;
      for (const col of t.columns) if (col.spec && col !== primary) emitMeta(db, 'field', 'create', col.fieldId!, job.baseId, meta.id);
      emitMeta(db, 'table', 'create', meta.id, job.baseId, meta.id);
    }
    for (const t of targets) {
      if (t.created) continue;
      for (const col of t.columns) {
        if (!col.spec) continue;
        if (col.merged) {
          // 合并：前面那个 sheet 已经建好了同名字段，这里只把列对上去
          const hit = liveFields(db, t.tableId).find((f) => f.name === col.spec!.name);
          if (!hit) throw new HttpError(422, 'IMPORT_INVALID', `要合并的字段「${col.spec.name}」不在了`, { reason: 'field_twice', sheet: t.sheet.index });
          col.fieldId = hit.id;
          continue;
        }
        col.fieldId = addField(db, t.tableId, col.spec, false).id;
        t.createdFields += 1;
        emitMeta(db, 'field', 'create', col.fieldId, job.baseId, t.tableId);
      }
    }

    const ordered = orderLinkedTargets(db, targets);
    Object.assign(job, { syncRows, onError, newChoices, newLinkedRecords, timeZone, status: sync ? 'running' : 'queued', startedAt: sync ? nowIso() : null });
    emitJobs(db, job);
    if (sync) runImport(db, job, sheets, ordered, onError, newChoices, newLinkedRecords, timeZone, true);
    else runImport(db, job, sheets, ordered, onError, newChoices, newLinkedRecords, timeZone, false);
    sendJson(res, sync ? 200 : 202, toJob(job));
  });

  r.get('/imports/:id', async (_req, res, params) => {
    const job = toJob(findImport(db, params.id!));
    if (job.status === 'analyzed') job.syncRows = settingsOf(db).doc.importExport.importSyncRows;
    sendJson(res, 200, job);
  });

  r.delete('/imports/:id', async (_req, res, params, query) => {
    const job = findImport(db, params.id!);
    if (query.get('onlyAnalyzed') === 'true' && job.status !== 'analyzed') return sendNoContent(res);
    if (job.status === 'analyzed') {
      db.jobs.splice(db.jobs.indexOf(job), 1);
      sendNoContent(res);
      return;
    }
    if (job.status === 'queued' || job.status === 'running') {
      job.status = 'cancelled';
      job.error = '已取消';
      job.finishedAt = nowIso();
      job.content = null;
      job.fileDeletedAt = nowIso();
    } else {
      job.content = null;
      job.fileDeletedAt = nowIso();
    }
    emitJobs(db, job);
    sendNoContent(res);
  });
}
