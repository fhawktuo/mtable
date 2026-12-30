import type { Field, FieldType, Table } from '@/api/types';
import type { ImportColumn, ImportJob, ImportJobResult, ImportMapping, ImportSheet, ImportTarget, MappingTo, NewFieldSpec } from '@/api/imports';
import { FIELD_TYPE_LABELS, FIELD_TYPE_LIST, isImportableType, isMappableType } from '@/shared/fieldMeta';

/** 导入向导的纯逻辑：从分析结果生成默认映射、校验、拼请求（合同 API-M5 §1.2） */

/** 能导入的字段类型（只读的 autoNumber / createdAt / updatedAt / button 不行） */
export const IMPORTABLE_TYPES: readonly FieldType[] = FIELD_TYPE_LIST.filter(isImportableType);

/** 每一列的去向 */
export type RowTarget = { kind: 'skip' } | { kind: 'field'; fieldId: string } | { kind: 'new'; spec: NewFieldSpec };

export interface SheetTargetDraft {
  sheet: number;
  mode: 'new' | 'existing';
  newTableName: string;
  tableId: string | null;
  rows: RowTarget[];
}

/** 按分析结果给一个新建字段的规格：类型用建议的，数字带小数位，单选带建议的选项 */
export function defaultSpec(col: ImportColumn): NewFieldSpec {
  const spec: NewFieldSpec = { name: col.name, type: col.suggestedType };
  if (col.suggestedType === 'number' && col.suggestedPrecision != null) spec.options = { precision: col.suggestedPrecision };
  if (col.suggestedType === 'singleSelect' && col.suggestedChoices.length > 0) {
    spec.options = { choices: col.suggestedChoices.map((name) => ({ name, color: null })) };
  }
  return spec;
}

const sameName = (a: string, b: string): boolean => a.trim() === b.trim();

/**
 * 默认草稿：新表（名字 = sheet 名，重名加 (2)）或导入到指定的已有表（同名字段自动对上）。
 *
 * 多个 sheet 都导进**同一张表**时意味着数据同类：同名字段就是同一个字段，沿用同一个名字
 * （提交时后端按名字合并，类型以第一个 sheet 为准）。类型不一样的那几列要人自己拍板，
 * 见 {@link findNameClashes}——这里一律按各自的建议类型生成，不做改名也不强行统一。
 */
export function draftFromJob(job: Pick<ImportJob, 'sheets'>, tables: Table[], preferredTableId?: string | null): SheetTargetDraft[] {
  const taken = new Set(tables.map((t) => t.name.trim()));
  const preferred = preferredTableId ? tables.find((t) => t.id === preferredTableId) ?? null : null;
  return job.sheets.map((sheet) => {
    if (preferred) {
      const fields = preferred.fields.filter((f) => isMappableType(f.type) && !f.invalidated);
      return {
        sheet: sheet.index,
        mode: 'existing',
        newTableName: sheet.name,
        tableId: preferred.id,
        rows: sheet.columns.map((col) => {
          const hit = fields.find((f) => sameName(f.name, col.name));
          return hit ? { kind: 'field' as const, fieldId: hit.id } : { kind: 'new' as const, spec: defaultSpec(col) };
        }),
      };
    }
    let name = sheet.name.trim() || '导入的表';
    for (let n = 2; taken.has(name); n += 1) name = `${sheet.name.trim() || '导入的表'} (${n})`;
    taken.add(name);
    const firstText = sheet.columns.find((c) => c.suggestedType === 'singleLineText');
    return {
      sheet: sheet.index,
      mode: 'new',
      newTableName: name,
      tableId: null,
      rows: sheet.columns.map((col) => {
        const spec = defaultSpec(col);
        if (firstText && col.index === firstText.index) spec.isPrimary = true;
        return { kind: 'new', spec };
      }),
    };
  });
}

/** 某一列（sheet + 列号） */
export interface ClashSide {
  sheet: number;
  column: number;
  type: FieldType;
}

/** 同一张表上同名、但两个 sheet 建议的类型不一样：要人来定合不合并、不合怎么改名 */
export interface NameClash {
  /** 导到哪张表（已有表的 id） */
  tableId: string;
  /** 撞在一起的名字 */
  name: string;
  /** 第一个用这个名字的列 */
  first: ClashSide;
  /** 后面同样叫这个名字、但类型不同的列 */
  others: ClashSide[];
}

/** 这一列在哪个冲突里（`sheet:column` → 冲突），界面按行显示提示用 */
export function rowClashes(drafts: SheetTargetDraft[]): Map<string, NameClash> {
  const out = new Map<string, NameClash>();
  for (const c of findNameClashes(drafts)) {
    for (const o of c.others) out.set(`${o.sheet}:${o.column}`, c);
  }
  return out;
}

/**
 * 找出「同一张表上同名字段类型不一致」的地方。
 *
 * 多个 sheet 导进同一张表时同名列就是同一个字段，类型一致当然直接复用；类型不一样时
 * 由程序替你决定（改成「名字 (2)」或者硬按第一个的类型塞进去）都不合适——交给
 * {@link mergeClash} / {@link renameClash} 让用户自己选。
 */
export function findNameClashes(drafts: SheetTargetDraft[]): NameClash[] {
  const out: NameClash[] = [];
  const groups = new Map<string, SheetTargetDraft[]>();
  for (const d of drafts) {
    if (d.mode !== 'existing' || !d.tableId) continue;
    const list = groups.get(d.tableId) ?? [];
    list.push(d);
    groups.set(d.tableId, list);
  }
  for (const [tableId, list] of groups) {
    /** 名字 → 第一个用它的列 */
    const firsts = new Map<string, ClashSide>();
    const clashes = new Map<string, NameClash>();
    for (const d of [...list].sort((a, b) => a.sheet - b.sheet)) {
      d.rows.forEach((r, column) => {
        if (r.kind !== 'new') return;
        const name = r.spec.name.trim();
        if (!name) return;
        const first = firsts.get(name);
        if (!first) {
          firsts.set(name, { sheet: d.sheet, column, type: r.spec.type });
          return;
        }
        if (first.type === r.spec.type) return;
        const clash = clashes.get(name) ?? { tableId, name, first, others: [] };
        if (!clash.others.some((o) => o.sheet === d.sheet && o.column === column)) clash.others.push({ sheet: d.sheet, column, type: r.spec.type });
        clashes.set(name, clash);
      });
    }
    out.push(...clashes.values());
  }
  return out;
}

/** 用户选「就是同一个字段」：后来那些 sheet 的列改成第一个 sheet 那一列的规格（类型、小数位、选项都跟着） */
export function mergeClash(drafts: SheetTargetDraft[], clash: NameClash): SheetTargetDraft[] {
  const firstDraft = drafts.find((d) => d.sheet === clash.first.sheet);
  const firstRow = firstDraft?.rows[clash.first.column];
  const firstSpec = firstRow?.kind === 'new' ? firstRow.spec : null;
  const spec: NewFieldSpec = firstSpec ? { ...firstSpec, isPrimary: false } : { name: clash.name, type: clash.first.type };
  return drafts.map((d) =>
    d.mode === 'existing' && d.tableId === clash.tableId
      ? { ...d, rows: d.rows.map((r) => (r.kind === 'new' && r.spec.name.trim() === clash.name ? { kind: 'new', spec: { ...spec, isPrimary: r.spec.isPrimary } } : r)) }
      : d,
  );
}

/** 用户选「另建一列」：把某个 sheet 的这一列改成他起的名字 */
export function renameClash(drafts: SheetTargetDraft[], clash: NameClash, sheet: number, name: string): SheetTargetDraft[] {
  return drafts.map((d) =>
    d.sheet === sheet && d.tableId === clash.tableId
      ? { ...d, rows: d.rows.map((r) => (r.kind === 'new' && r.spec.name.trim() === clash.name ? { kind: 'new', spec: { ...r.spec, name } } : r)) }
      : d,
  );
}

/** 已有字段 → 新建字段的规格（选项不带 id，服务端重新生成） */
export function specFromField(field: Field): NewFieldSpec {
  if (field.type === 'link') return { name: field.name, type: 'singleLineText' };
  const spec: NewFieldSpec = { name: field.name, type: field.type };
  if (field.type === 'number' && field.options?.precision != null) spec.options = { precision: field.options.precision };
  if ((field.type === 'singleSelect' || field.type === 'multiSelect') && field.options?.choices) spec.options = { choices: field.options.choices.map((c) => ({ name: c.name, color: c.color })) };
  return spec;
}

/**
 * 换了去向（新表 ↔ 已有表，或换了表）后把每列的目标改成还成立的：
 * 已有字段在新表里只能是新建字段；新建字段在已有表里遇到同名字段就对上；对不上的字段退回同名的已有字段或改成新建。
 */
export function retargetDraft(draft: SheetTargetDraft, from: Table | null, to: Table | null): SheetTargetDraft {
  const toFields = (to?.fields ?? []).filter((x) => isMappableType(x.type) && !x.invalidated);
  let rows: RowTarget[] = draft.rows.map((r, i) => {
    if (to === null) return r.kind === 'field' ? { kind: 'new', spec: specFromField(from?.fields.find((x) => x.id === r.fieldId) ?? toFields[0] ?? fallbackField(i)) } : r;
    if (r.kind === 'skip') return r;
    if (r.kind === 'field') {
      if (toFields.some((x) => x.id === r.fieldId)) return r;
      const old = from?.fields.find((x) => x.id === r.fieldId);
      const same = old ? toFields.find((x) => sameName(x.name, old.name)) : undefined;
      return same ? { kind: 'field', fieldId: same.id } : { kind: 'new', spec: specFromField(old ?? fallbackField(i)) };
    }
    const same = toFields.find((x) => sameName(x.name, r.spec.name));
    return same ? { kind: 'field', fieldId: same.id } : r;
  });
  if (to === null) {
    // 新表要恰好一个主字段：没有就把第一个单行文本设上，多了只留第一个
    let primarySeen = false;
    rows = rows.map((r) => {
      if (r.kind !== 'new') return r;
      if (r.spec.type === 'singleLineText' && !primarySeen) {
        primarySeen = true;
        return { kind: 'new', spec: { ...r.spec, isPrimary: true } };
      }
      return r.spec.isPrimary ? { kind: 'new', spec: { ...r.spec, isPrimary: false } } : r;
    });
  } else {
    rows = rows.map((r) => (r.kind === 'new' && r.spec.isPrimary ? { kind: 'new', spec: { ...r.spec, isPrimary: false } } : r));
  }
  return { ...draft, rows };
}

function fallbackField(column: number): Field {
  // 原来的字段已经找不到（表被改了）：按这一列的名字造一个纯文本字段，至少不丢列
  return { id: '', tableId: '', name: `列 ${column + 1}`, type: 'singleLineText', options: null, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '' };
}

/** 同名不同型的一句话提示 */
export function clashText(clash: NameClash, sheets: ImportSheet[]): string {
  const sheetName = (i: number): string => sheets[i]?.name ?? `第 ${i + 1} 个 sheet`;
  const parts = [clash.first, ...clash.others].map((x) => `「${sheetName(x.sheet)}」${FIELD_TYPE_LABELS[x.type]}`);
  return `${parts.join('、')} 都叫「${clash.name}」，类型不一样`;
}

/** 人改完后的检查；返回提示（空 = 可以提交）。服务端还会再查一遍，这里只是让人少等一个来回 */
export function validateDraft(drafts: SheetTargetDraft[], sheets: ImportSheet[], tables: Table[]): string[] {
  const out: string[] = [];
  const names = new Set(tables.map((t) => t.name.trim()));
  drafts.forEach((d) => {
    const sheetName = sheets[d.sheet]?.name ?? `第 ${d.sheet + 1} 个 sheet`;
    const kept = d.rows.filter((r) => r.kind !== 'skip');
    if (d.mode === 'new') {
      if (!d.newTableName.trim()) out.push(`${sheetName}：新表要有名字`);
      else if (names.has(d.newTableName.trim())) out.push(`${sheetName}：已经有叫「${d.newTableName.trim()}」的表了，换个名字或改成导入到它`);
      const primaries = kept.filter((r) => r.kind === 'new' && r.spec.isPrimary);
      if (kept.length === 0) out.push(`${sheetName}：一列都没导入`);
      else if (primaries.length === 0) out.push(`${sheetName}：新表要有一列设成主字段（单行文本）`);
      else if (primaries.length > 1) out.push(`${sheetName}：只能有一列是主字段`);
      const seen = new Set<string>();
      for (const r of kept) {
        if (r.kind === 'new') {
          const n = r.spec.name.trim();
          if (!n) out.push(`${sheetName}：新字段要有名字`);
          else if (seen.has(n)) out.push(`${sheetName}：字段「${n}」重复了`);
          seen.add(n);
        }
      }
    } else {
      const table = tables.find((t) => t.id === d.tableId);
      if (!table) out.push(`${sheetName}：要选一张已有的表`);
      else if (kept.length === 0) out.push(`${sheetName}：一列都没导入`);
      else {
        const fieldNames = new Set(table.fields.map((f) => f.name.trim()));
        const used = new Set<string>();
        // 这个 sheet 里自己要新建的字段名：跨 sheet 同名是同一个字段（提交时后端合并），
        // 同一个 sheet 里两列同名是表头重名，不行
        const fresh = new Set<string>();
        for (const r of kept) {
          if (r.kind === 'field' && used.has(r.fieldId)) out.push(`${sheetName}：同一个字段对了两列`);
          if (r.kind === 'field') used.add(r.fieldId);
          if (r.kind === 'new') {
            const n = r.spec.name.trim();
            if (fieldNames.has(n)) out.push(`${sheetName}：表里已经有字段「${n}」了`);
            else if (fresh.has(n)) out.push(`${sheetName}：字段「${n}」重复了`);
            fresh.add(n);
          }
        }
        for (const f of table.fields.filter((field) => used.has(field.id) && field.type === 'link')) {
          const filter = f.options?.filter;
          if (filter && 'sourceFieldId' in filter && !used.has(filter.sourceFieldId)) {
            out.push(`${sheetName}：导入「${f.name}」时也要映射上级关联字段`);
          }
        }
      }
    }
  });
  // 同名但类型不一样、人还没拍板的：不许提交（服务端会按第一个 sheet 的类型硬合，得先问清楚）
  for (const c of findNameClashes(drafts)) out.push(`${clashText(c, sheets)}，先定一下合不合并`);
  return out;
}

export function toMapping(draft: SheetTargetDraft): ImportMapping[] {
  return draft.rows.map((r, column) => {
    let to: MappingTo | null = null;
    if (r.kind === 'field') to = { fieldId: r.fieldId };
    if (r.kind === 'new') to = { newField: r.spec };
    return { column, to };
  });
}

export function toTarget(draft: SheetTargetDraft): ImportTarget {
  return draft.mode === 'existing'
    ? { sheet: draft.sheet, tableId: draft.tableId, newTable: null, mapping: toMapping(draft) }
    : { sheet: draft.sheet, tableId: null, newTable: { name: draft.newTableName.trim() }, mapping: toMapping(draft) };
}

/** 全部目标合计多少行（决定同步还是异步） */
export const totalRows = (sheets: ImportSheet[], drafts: SheetTargetDraft[]): number =>
  drafts.reduce((n, d) => n + (sheets[d.sheet]?.rows ?? 0), 0);

const fmt = (n: number): string => n.toLocaleString('zh-CN');

type TableResult = ImportJobResult['tables'][number];

export function importedRows(t: Pick<TableResult, 'inserted' | 'rolledBack' | 'skipped'>): string {
  return [
    `导入 ${fmt(t.inserted)} 行`,
    t.rolledBack ? `回滚 ${fmt(t.rolledBack)} 行` : null,
    t.skipped ? `跳过 ${fmt(t.skipped)} 行` : null,
  ].filter(Boolean).join('，');
}

/** 同表的多个工作表合并计数。中止只回滚出错表，之前已提交的表照常计入。 */
export function summarizeImport(r: ImportJobResult) {
  const byTable = new Map<string, TableResult>();
  for (const item of r.tables) {
    const previous = byTable.get(item.tableId);
    if (!previous) byTable.set(item.tableId, { ...item });
    else {
      previous.inserted += item.inserted;
      previous.skipped += item.skipped;
      previous.rolledBack = (previous.rolledBack ?? 0) + (item.rolledBack ?? 0);
      previous.createdFields += item.createdFields;
      previous.createdChoices += item.createdChoices;
      previous.createdLinkedRecords = (previous.createdLinkedRecords ?? 0) + (item.createdLinkedRecords ?? 0);
    }
  }
  const tables = [...byTable.values()];
  const totals = { inserted: 0, rolledBack: 0, skipped: 0 };
  for (const table of tables) {
    totals.inserted += table.inserted;
    totals.rolledBack += table.rolledBack ?? 0;
    totals.skipped += table.skipped;
  }
  const summary = importedRows(totals) + (r.aborted ? '，遇错中止' : '');
  return { tables, summary };
}

/** 任务列表里一行跟在状态后面的话（导入） */
export function importLine(job: Pick<ImportJob, 'status' | 'rows' | 'progress' | 'error'> & { result?: ImportJobResult | null }): string {
  switch (job.status) {
    case 'analyzed':
      return '等确认映射';
    case 'queued':
      return '等后台开始处理';
    case 'running':
      return job.progress && job.progress.total ? `已处理 ${fmt(job.progress.processed)} / ${fmt(job.progress.total)} 行` : '正在写入…';
    case 'done': {
      const r = job.result;
      if (!r) return job.rows !== null ? `导入 ${fmt(job.rows)} 行` : '已完成';
      return summarizeImport(r).summary;
    }
    case 'failed':
      return job.error ?? '失败了';
    case 'discarded':
      return job.error ?? '已丢弃';
    case 'cancelled':
      return '已取消';
    default:
      return '';
  }
}

/** 样本列的文字：「甲、乙、丙…」 */
export function sampleText(col: ImportColumn, max = 3): string {
  const shown = col.sample.slice(0, max).map((s) => (s.length > 12 ? s.slice(0, 12) + '…' : s));
  return col.sample.length > max ? shown.join('、') + '…' : shown.join('、');
}
