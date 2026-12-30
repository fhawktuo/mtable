import type { Field, RecordItem } from '../src/api/types.js';
import type { DependenciesResponse, DependencyConflict, DependencyEdge, DependencyKind, GanttViewConfig } from '../src/api/types-m2-views.js';

/** 甘特视图在 mock 里的最小形状 */
export interface GanttLike { id: string; tableId: string; type: string; config: GanttViewConfig }
import { dependencyConflict, usableAsPredecessor } from '../src/shared/dependencies.js';
import { eventDays, eventOfRecord } from '../src/shared/events.js';
import { isDeleted, liveFields, liveRecords, liveViews, toRecord, type MockDb, type RecordRow } from './db.js';
import { allowed, policyOf } from './permissions.js';
import { HttpError, notFound } from './util.js';

/**
 * V2 甘特依赖的 mock（合同 API-M7 §1.7）：写前置时检环（最终边集）、给整表依赖端点算连线与冲突、
 * 存边属性。与服务端同口径：自环 / 间接环 → 400 DEPENDENCY_CYCLE 并点名环上记录；冲突只提示不改期。
 */

/** 边的附加属性：fieldId|from|to → { kind, lagDays }；没有行的边按默认 FS / 0 */
const edgeAttrs = new WeakMap<MockDb, Map<string, { kind: DependencyKind; lagDays: number }>>();
const attrKey = (fieldId: string, from: string, to: string) => `${fieldId}|${from}|${to}`;

const KINDS: DependencyKind[] = ['FS', 'SS', 'FF', 'SF'];
const MAX_LAG_DAYS = 365;

function linkIdsOf(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
}

/** 这张表上被甘特视图用作前置、而且此刻仍合规的字段（去重） */
export function dependencyFields(db: MockDb, tableId: string): Field[] {
  const fields = liveFields(db, tableId);
  const ids = new Set<string>();
  for (const view of liveViews(db, tableId)) {
    if (view.type === 'gantt' && view.config.predecessorFieldId) ids.add(view.config.predecessorFieldId);
  }
  return fields.filter((f) => ids.has(f.id) && usableAsPredecessor(f, tableId));
}

function titleOf(fields: Field[], row: RecordRow): string {
  const primary = fields.find((f) => f.isPrimary);
  const v = primary ? row.data[primary.id] : null;
  return v === null || v === undefined ? '（未命名）' : String(v);
}

/**
 * 在「最终边集」上检环：overrides 是本次写入后各记录的 data（批量 / 粘贴传全部改动）。
 * 有环 → 400 DEPENDENCY_CYCLE，details 指出字段与环上记录（按环的顺序）。
 */
export function assertNoCycle(db: MockDb, tableId: string, overrides: Record<string, Record<string, unknown>> = {}): void {
  const fields = liveFields(db, tableId);
  const records = liveRecords(db, tableId);
  for (const field of dependencyFields(db, tableId)) {
    const predsOf = new Map<string, string[]>();
    for (const row of records) {
      const data = overrides[row.id] ?? row.data;
      predsOf.set(row.id, linkIdsOf(data[field.id]).filter((id) => id !== row.id));
      // 自环单独报，文案更直白
      if (linkIdsOf(data[field.id]).includes(row.id)) {
        throw new HttpError(400, 'DEPENDENCY_CYCLE', '任务不能以自己为前置', { field: `data.${field.id}`, reason: 'dependency_cycle', records: [row.id, row.id] });
      }
    }
    // DFS 找环：从每个节点出发，灰栈里再碰到就是环
    const state = new Map<string, 1 | 2>();
    const stack: string[] = [];
    const visit = (id: string): string[] | null => {
      if (state.get(id) === 1) return [...stack.slice(stack.indexOf(id)), id];
      if (state.get(id) === 2) return null;
      state.set(id, 1);
      stack.push(id);
      for (const pred of predsOf.get(id) ?? []) {
        const cycle = visit(pred);
        if (cycle) return cycle;
      }
      stack.pop();
      state.set(id, 2);
      return null;
    };
    const byId = new Map(records.map((r) => [r.id, r]));
    for (const row of records) {
      const cycle = visit(row.id);
      if (cycle) {
        const names = cycle.map((id: string) => (byId.has(id) ? titleOf(fields, byId.get(id)!) : id));
        throw new HttpError(400, 'DEPENDENCY_CYCLE', `会形成循环依赖：${names.join(' → ')}`, { field: `data.${field.id}`, reason: 'dependency_cycle', records: cycle });
      }
    }
  }
}

/** 视图当前的合规前置字段（配置指向而且仍合规；被删 / 失效 / 改坏 → null） */
export function predecessorFieldOf(view: GanttLike, fields: Field[], tableId: string): Field | null {
  const id = view.config.predecessorFieldId;
  if (!id) return null;
  return fields.find((f) => f.id === id && usableAsPredecessor(f, tableId)) ?? null;
}

/**
 * 一页记录的连线与冲突（与 events / 整表依赖端点同口径）：前置不在这页但授权可见 → truncated 'from'；
 * 不可见 → 整条不给；日期缺失不参与比较；周末照常计入。
 */
export function dependenciesOf(db: MockDb, view: GanttLike, rows: RecordRow[], fields: Field[], timeZone: string): DependenciesResponse {
  const cfg = view.config;
  const field = predecessorFieldOf(view, fields, view.tableId);
  const fieldId = cfg.predecessorFieldId ?? '';
  const startField = fields.find((f) => f.id === cfg.startFieldId) ?? null;
  if (!field || !startField) return { fieldId, dependencies: [], conflicts: [], truncated: false };
  const attrs = edgeAttrs.get(db);
  const eventFields = {
    startField,
    endField: fields.find((f) => f.id === cfg.endFieldId) ?? null,
    displayField: fields.find((f) => f.id === cfg.displayFieldId) ?? null,
    primaryField: fields.find((f) => f.isPrimary) ?? null,
    titleFields: (cfg.titleFieldIds ?? []).flatMap((id) => fields.filter((f) => f.id === id)),
    titleSeparator: cfg.titleSeparator ?? undefined,
  };
  const events = new Map<string, RecordItem>();
  for (const row of rows) events.set(row.id, toRecord(row));
  const policy = policyOf(db, view.tableId);
  const dependencies: DependencyEdge[] = [];
  const conflicts: DependencyConflict[] = [];
  for (const row of rows) {
    const succ = events.get(row.id)!;
    const succDays = eventDays(eventOfRecord(succ, eventFields, timeZone) ?? { recordId: row.id, version: 1, start: '', end: null, allDay: true, title: '' }, timeZone);
    for (const predId of linkIdsOf(row.data[field.id])) {
      if (predId === row.id) continue;
      const attr = attrs?.get(attrKey(field.id, predId, row.id));
      let pred: RecordItem | undefined = events.get(predId);
      let truncated: DependencyEdge['truncated'];
      if (!pred) {
        const predRow = db.records.get(predId);
        if (!predRow || isDeleted(db, predId) || predRow.tableId !== view.tableId || !allowed(fields, predRow, policy)) continue;
        pred = toRecord(predRow);
        truncated = 'from';
      }
      const edge: DependencyEdge = { fieldId: field.id, fromRecordId: predId, toRecordId: row.id, kind: attr?.kind ?? 'FS', lagDays: attr?.lagDays ?? 0, ...(truncated ? { truncated } : {}) };
      const predEvent = eventOfRecord(pred!, eventFields, timeZone);
      const conflict = dependencyConflict(edge, predEvent ? eventDays(predEvent, timeZone) : null, succDays);
      if (conflict) conflicts.push({ ...edge, earliest: conflict.earliest, actual: conflict.actual });
      dependencies.push(edge);
    }
  }
  dependencies.sort((a, b) => a.toRecordId.localeCompare(b.toRecordId) || a.fromRecordId.localeCompare(b.fromRecordId));
  return { fieldId: field.id, dependencies, conflicts, truncated: false };
}

/** 改一条边的属性：部分合并；越界 / 非法值 400。边不存在（不在这页连线里）→ 404 */
export function setEdgeAttr(db: MockDb, view: GanttLike, from: string, to: string, patch: { kind?: unknown; lagDays?: number }, fields: Field[], timeZone: string): DependencyEdge {
  const page = dependenciesOf(db, view, liveRecords(db, view.tableId), fields, timeZone);
  const edge = page.dependencies.find((d) => d.fromRecordId === from && d.toRecordId === to);
  if (!edge) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '这条前置关系不存在');
  if (patch.kind !== undefined && !(KINDS as unknown[]).includes(patch.kind)) throw new HttpError(400, 'VALIDATION_FAILED', 'kind 只能是 FS / SS / FF / SF', { field: 'kind' });
  if (patch.lagDays !== undefined && (!Number.isInteger(patch.lagDays) || Math.abs(patch.lagDays) > MAX_LAG_DAYS)) {
    throw new HttpError(400, 'VALIDATION_FAILED', `缓冲天数不能超过 ±${MAX_LAG_DAYS} 天`, { field: 'lagDays' });
  }
  const store: Map<string, { kind: DependencyKind; lagDays: number }> = edgeAttrs.get(db) ?? new Map();
  edgeAttrs.set(db, store);
  const current = store.get(attrKey(edge.fieldId, from, to)) ?? { kind: edge.kind, lagDays: edge.lagDays };
  const next = { kind: (patch.kind as DependencyKind | undefined) ?? current.kind, lagDays: patch.lagDays ?? current.lagDays };
  store.set(attrKey(edge.fieldId, from, to), next);
  return { ...edge, kind: next.kind, lagDays: next.lagDays, truncated: undefined };
}

export function resetEdgeAttr(db: MockDb, view: GanttLike, from: string, to: string, fields: Field[], timeZone: string): void {
  const page = dependenciesOf(db, view, liveRecords(db, view.tableId), fields, timeZone);
  if (!page.dependencies.some((d) => d.fromRecordId === from && d.toRecordId === to)) throw notFound('这条前置关系不存在');
  edgeAttrs.get(db)?.delete(attrKey(page.fieldId, from, to));
}
