import { requireWidget } from './dash-store.js';
import { hash } from 'node:crypto';
import { allowed, policyOf, identity, checkAccess } from './permissions.js';
import type { ServerResponse } from 'node:http';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import type { ActorKind, RevisionField, RevisionOp } from '../src/api/history.js';
import type { BulkInput, Field, FilterGroup, RecordData, RecordItem, SearchPage, SortItem, View } from '../src/api/types.js';
import { fileRef, MAX_FILES_PER_CELL } from './handlers-files.js';
import type { GroupSpec } from '../src/api/types-m2-views.js';
import { isEmptyValue, matchesFilter, validateFilter } from '../src/shared/filterEval.js';
import { andFilter } from '../src/features/view/viewQuery.js';
import { allGroupDefs, groupKeysOf, parseGroupBy, type GroupDef } from '../src/shared/groupStats.js';
import { compareSortKeys, sortKey, validateSort } from '../src/shared/sortEval.js';
import { rowForRead, insertRecordRow, isDeleted, isLinkFieldInvalidated, liveFields, liveRecords, requireVisibleView, unlinkLinkRefs, type MockDb, type MockRevision, toRecord, type RecordRow, type TableMeta } from './db.js';
import { recordTrash, recordTrashTitle } from './handlers-trash.js';
import { assertNoCycle } from './dependencies.js';
import { fanOutAutomations } from './handlers-automations.js';
import { fanOutWebhooks } from './handlers-webhooks.js';
import { emitRecords, mockActor } from './live.js';
import { notifyWatchers } from './notify.js';
import type { Router } from './router.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';
import { LINK_MAX_ITEMS, normalizeLinkIds } from '../src/shared/fieldMeta.js';
import { textValueIssue, textFormatOfField, normalizeTextValue } from '../src/shared/textFormat.js';
import type { FieldOptions } from '../src/api/types.js';

const USER = 'u-mock';
/** C1：撤销明细保留 24 小时（合同 API-M1 §2.6） */
const UNDO_TTL_MS = 24 * 60 * 60 * 1000;
const DEFAULT_LIMIT = 50;
const MAX_LIMIT = 1000;
const DEFAULT_TIMEZONE = 'Asia/Shanghai';
const DEFAULT_HISTORY_LIMIT = 50;
const MAX_HISTORY_LIMIT = 200;

const sameValue = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/**
 * 读响应带派生值（合同 API-M7 D8）：rollup / conditionalRollup 读时现算，挂在顶层 derived
 * （键 = 派生字段短键，不混进 data）；表里没有派生字段时不带 derived 键。内部路径（历史 / webhook）
 * 仍用 toRecord，派生值不进历史、不进事件负载。
 */
function toRecordDerived(db: MockDb, tableId: string, row: RecordRow, ctx: { timeZone: string; nowMs: number }): RecordItem {
  return toRecord(rowForRead(db, liveFields(db, tableId), row, ctx));
}

export interface WriteContext {
  actorKind?: ActorKind;
  bulkId?: string | null;
  source?: Record<string, unknown>;
}

// 同值更新会占用版本但不产生历史，不能从上一条历史推断本次写前的记录。
const beforeWrite = (row: RecordRow): RecordItem => ({ ...toRecord(row), data: { ...row.data } });

export function touchRecord(db: MockDb, row: RecordRow): void {
  row.version++;
  row.updatedAt = nowIso(db.clock());
  row.updatedBy = identity.getStore() ?? USER;
  for (const field of liveFields(db, row.tableId)) {
    if (field.type === 'updatedAt') row.data[field.id] = row.updatedAt;
  }
}

/**
 * mock 版的变更历史（合同 API-M3 §1.1）：真后端是触发器进缓冲、worker 异步算 diff，
 * 这里写入时直接落一条，字段规则与合同一致——新建列全部非空字段、修改只列变化的、删除列全部非空字段；
 * 系统列不进历史；内容没变的修改不留。
 */
export function logRevision(db: MockDb, row: RecordRow, op: RevisionOp, before: RecordItem | null, ctx: WriteContext = {}): void {
  const changes: RevisionField[] = [];
  for (const f of liveFields(db, row.tableId)) {
    if (f.type === 'createdAt' || f.type === 'updatedAt') continue;
    const b = before?.data[f.id] ?? null;
    const a = op === 'delete' ? null : (row.data[f.id] ?? null);
    if (op === 'update' ? sameValue(b, a) : (op === 'insert' ? a === null || a === '' : b === null || b === '')) continue;
    changes.push({ fieldId: f.id, name: f.name, type: f.type, before: op === 'insert' ? null : b, after: op === 'delete' ? null : a });
  }
  if (op === 'update' && !changes.length) {
    if (!before) emitRecords(db, row.tableId, [row.id], op);
    return;
  }
  const kind = ctx.actorKind ?? 'user';
  const list = db.history.get(row.id) ?? [];
  const entry: MockRevision = {
    id: uuid7(db.clock()),
    recordId: row.id,
    op,
    version: row.version,
    actor: (kind === 'user' && mockActor(db)) || { id: null, kind, name: null },
    isCascade: kind === 'system',
    bulkId: ctx.bulkId ?? null,
    occurredAt: nowIso(db.clock()),
    fields: changes,
    event: structuredClone({
      before,
      after: op === 'delete' ? null : toRecord(row),
      source: ctx.source ?? null,
    }),
  };
  db.history.set(row.id, [...list, entry]);
  const publish = () => {
    emitRecords(db, row.tableId, [row.id], op, entry.actor);
    // 撤销仍需刷新页面，但不重复触发外发、自动化和关注通知。
    if (undoOf(ctx.source)) return;
    const { before, after } = entry.event;
    const ids = changes.map((c) => c.fieldId);
    fanOutWebhooks(db, row.tableId, op, ids, before, after);
    fanOutAutomations(db, row.tableId, op, ids, before, after, ctx);
    if (op !== 'insert' && !entry.isCascade) notifyWatchers(db, row, op, changes, entry.actor.id, kind, entry.occurredAt);
  };
  if (db.afterCommit) db.afterCommit.push(publish);
  else publish();
}

/* ---------- C1 撤销（合同 API-M1 §2.6） ---------- */

export interface MockUndoDetail {
  recordId: string;
  tableId: string;
  op: 'insert' | 'update' | 'delete';
  before: RecordData | null;
  after: RecordData | null;
  /** 写后的版本；撤销时记录必须还在这个版本上（或经本栈撤回去），否则 409 */
  version: number;
  /** 删除只需额外保留被摘掉的关联格，撤销时不能覆盖对端的其他编辑。 */
  unlinked?: { recordId: string; fieldId: string; before: string[]; after: string[] }[];
}

export interface MockUndoAction {
  id: string;
  userId: string;
  tableId: string;
  createdAt: number;
  details: MockUndoDetail[];
  undoneAt: string | null;
  result: unknown;
}

/** 写入来源里带 undoOf = 这次写入是撤销产生的 */
export function undoOf(source: unknown): string | null {
  return isObject(source) && typeof (source as { undoOf?: unknown }).undoOf === 'string' ? (source as { undoOf: string }).undoOf : null;
}

/**
 * 登记一次可撤销的写入并把事务 id 放进响应头（204 也带）。只有登录会话经这些路由的写入才登记：
 * MCP（令牌）、导入、自动化、公开表单走各自的入口，不进栈。
 */
function enrollUndo(db: MockDb, res: ServerResponse, tableId: string, details: MockUndoDetail[]): void {
  if (!details.length) return;
  const id = uuid7(db.clock());
  res.setHeader('X-MT-Transaction-Id', id);
  // 实服同值修改仍签发事务号并占版本，但触发器没有捕获行，不登记撤销。
  const captured = details.filter((d) => d.op !== 'update' || !sameData(db, d.before, d.after));
  if (captured.length) db.undoActions.set(id, { id, userId: identity.getStore() ?? USER, tableId, createdAt: Date.now(), details: captured, undoneAt: null, result: null });
}

const snapshot = (row: RecordRow): RecordData => ({ ...row.data });

/** 两条记录内容是否一样（键缺失与 null 同义） */
function sameData(db: MockDb, a: RecordData | null, b: RecordData | null): boolean {
  const keys = new Set([...Object.keys(a ?? {}), ...Object.keys(b ?? {})]);
  for (const k of keys) if (db.fields.get(k)?.type !== 'updatedAt' && !sameValue(a?.[k], b?.[k])) return false;
  return true;
}

/**
 * 连续撤销：记录现在的版本是不是这条明细写后版本经本人已撤销的动作一步步变来的
 * （1→2→3，撤掉 3 回到 2，再撤 2）。最多追 100 步。
 */
function chainOk(db: MockDb, userId: string, recordId: string, fromVersion: number, curVersion: number): boolean {
  let v = fromVersion;
  const seen = new Set<number>([v]);
  for (let hop = 0; hop < 100; hop++) {
    let next: number | null = null;
    for (const a of db.undoActions.values()) {
      if (!a.undoneAt || a.userId !== userId) continue;
      if (!a.details.some((x) => x.recordId === recordId && x.version - 1 === v)) continue;
      const r = (a.result as { records?: { recordId: string; version: number }[] } | null)?.records?.find((x) => x.recordId === recordId);
      if (r) {
        next = r.version;
        break;
      }
    }
    if (next === null || seen.has(next)) return false;
    if (next === curVersion) return true;
    seen.add(next);
    v = next;
  }
  return false;
}

/** 撤销一次写入：逆序回填；任一明细校验不过整批 409；重复请求返回原结果 */
export function undoAction(db: MockDb, transactionId: string): unknown {
  const action = db.undoActions.get(transactionId);
  const userId = identity.getStore() ?? USER;
  if (!action || action.userId !== userId) throw new HttpError(404, 'UNDO_NOT_FOUND', '没有这次操作');
  if (action.undoneAt) return action.result;
  if (Date.now() - action.createdAt > UNDO_TTL_MS) throw new HttpError(410, 'UNDO_EXPIRED', '这次操作已超过 24 小时，不能撤销');
  const conflict = (reason: string, message: string, recordId?: string) =>
    new HttpError(409, 'UNDO_CONFLICT', message, { reason, ...(recordId ? { recordId } : {}) });
  // 先全部校验
  for (const d of action.details) {
    const row = db.records.get(d.recordId);
    if (!row) throw conflict('record_gone', '记录已经被彻底清理', d.recordId);
    const trashed = db.deleted.has(d.recordId);
    if (d.op === 'delete') {
      if (!trashed) throw conflict('record_restored', '记录已经被恢复过了', d.recordId);
    } else if (trashed) throw conflict('record_deleted', '记录已在回收站里', d.recordId);
    // 回收站恢复后再次删除，也要防止用更早的删除事务恢复这条记录。
    if (
      row.version !== d.version &&
      !chainOk(db, userId, d.recordId, d.version, row.version) &&
      // 撤销新增的特例：改过又撤回之后，内容与新增时一模一样也算没变
      !(d.op === 'insert' && sameData(db, row.data, d.after))
    ) {
      throw conflict('version_changed', '记录在这次操作之后又被改过', d.recordId);
    }
    if (d.op !== 'insert') {
      try {
        validateHistoricalData(db, row, d.before ?? {});
      } catch (err) {
        if (!(err instanceof HttpError)) throw err;
        const reason = err.code === 'LINK_TARGET_NOT_FOUND' ? 'link_target_gone'
          : err.code === 'REQUIRED_NULL_VALUES' ? 'required_field'
          : err.code === 'DUPLICATE_VALUE' ? 'unique_conflict' : 'field_type_changed';
        throw conflict(reason, err.message, d.recordId);
      }
    }
  }
  const reversed = [...action.details].reverse();
  // 批量删除可能多次摘掉同一格的不同目标，倒序合并为一次对端回填。
  const links = new Map<RecordRow, RecordData>();
  const direct = new Set(action.details.map((d) => d.recordId));
  for (const d of reversed) {
    for (const { recordId, fieldId, before, after } of d.unlinked ?? []) {
      if (direct.has(recordId) || isDeleted(db, recordId) || isDeleted(db, fieldId) || !db.fields.has(fieldId)) continue;
      const peer = db.records.get(recordId);
      if (!peer) throw conflict('record_gone', '关联记录已经被彻底清理', recordId);
      const patch = links.get(peer) ?? {};
      const current = normalizeLinkIds(patch[fieldId] ?? peer.data[fieldId]) ?? [];
      if (sameValue(current, before)) continue;
      if (!sameValue(current, after)) throw conflict('link_changed', '关联对端已被改过，不能自动回填', recordId);
      patch[fieldId] = before;
      links.set(peer, patch);
    }
  }
  for (const [peer, patch] of links) {
    checkAccess(db, peer.tableId, liveFields(db, peer.tableId), patch, peer);
    for (const [id, ids] of Object.entries(patch)) {
      const field = db.fields.get(id)!;
      if (field.type !== 'link' || field.options?.tableId !== action.tableId ||
          (field.options.multiple === false && Array.isArray(ids) && ids.length > 1)) {
        throw conflict('field_type_changed', '关联字段设置已变化，不能自动回填', peer.id);
      }
    }
  }
  assertLinkChanges(db, action.tableId, reversed.map((d) => ({
    id: d.recordId,
    before: d.op === 'delete' ? {} : db.records.get(d.recordId)!.data,
    after: d.op === 'insert' ? null : d.before ?? {},
  })));
  // 再逆序回填（后面的先撤，才回得到前面的状态）
  const records: { recordId: string; tableId: string; op: 'removed' | 'reverted' | 'restored'; version: number }[] = [];
  const source = { undoOf: action.id };
  for (const d of reversed) {
    const row = db.records.get(d.recordId)!;
    if (d.op === 'insert') {
      // 撤销新增 = 进回收站（与删除一致，回收站里还能恢复）
      softDeleteRecord(db, row, { source });
      records.push({ recordId: row.id, tableId: row.tableId, op: 'removed', version: row.version });
    } else if (d.op === 'update') {
      const before = beforeWrite(row);
      row.data = { ...(d.before ?? {}) };
      touchRecord(db, row);
      logRevision(db, row, 'update', before, { source });
      mirrorLinkWrites(db, row, before.data, { source });
      records.push({ recordId: row.id, tableId: row.tableId, op: 'reverted', version: row.version });
    } else {
      db.deleted.delete(row.id);
      db.trash.delete(row.id);
      touchRecord(db, row);
      logRevision(db, row, 'update', null, { source });
      records.push({ recordId: row.id, tableId: row.tableId, op: 'restored', version: row.version });
    }
  }
  // 双向关联的主边已随记录恢复，按原顺序补齐入边即可。
  for (const [peer, patch] of links) {
    const before = beforeWrite(peer);
    Object.assign(peer.data, patch);
    touchRecord(db, peer);
    logRevision(db, peer, 'update', before, { source });
    records.push({ recordId: peer.id, tableId: peer.tableId, op: 'reverted', version: peer.version });
  }
  const result = { transactionId: action.id, undoneAt: Date.now(), records };
  action.undoneAt = nowIso(db.clock());
  action.result = result;
  return result;
}

/**
 * D1 镜像写（合同 API-M7 §1.2）：双向 link 字段的值变化 → 对端记录的反向字段做同样的
 * 增删：对端 version+1、空数组删键、去重保序；actor=system——进历史 / webhook / 实时，
 * 但不触发自动化、不通知关注者，也不再级联镜像（只有一层，镜像不回写本端）。
 * 单向字段不动。新建记录传 before={} 即「全部值都是新增」。手工 / 批量 / 自动化的
 * 更新统一走 applyUpdate 这个入口，镜像挂在它末尾，四条路都同步。
 */
export function mirrorLinkWrites(db: MockDb, row: RecordRow, before: RecordData, ctx: WriteContext = {}): void {
  for (const f of liveFields(db, row.tableId)) {
    if (f.type !== 'link') continue;
    const o = f.options;
    if (!o?.bidirectional || typeof o.tableId !== 'string' || typeof o.reverseFieldId !== 'string') continue;
    const rev = db.fields.get(o.reverseFieldId);
    if (!rev || db.deleted.has(rev.id) || rev.tableId !== o.tableId) continue;
    const beforeIds = normalizeLinkIds(before[f.id]) ?? [];
    const afterIds = normalizeLinkIds(row.data[f.id]) ?? [];
    const added = afterIds.filter((id) => !beforeIds.includes(id));
    const removed = beforeIds.filter((id) => !afterIds.includes(id));
    if (!added.length && !removed.length) continue;
    const peers = new Map<string, boolean>();
    for (const id of added) peers.set(id, true);
    for (const id of removed) peers.set(id, false);
    for (const [peerId, isAdd] of peers) {
      const peer = db.records.get(peerId);
      if (!peer || peer.id === row.id || isDeleted(db, peerId) || peer.tableId !== o.tableId) continue;
      const peerBefore = beforeWrite(peer);
      const next = (normalizeLinkIds(peer.data[rev.id]) ?? []).filter((id) => id !== row.id);
      if (isAdd) next.push(row.id);
      if (next.length) peer.data[rev.id] = next;
      else delete peer.data[rev.id];
      touchRecord(db, peer);
      logRevision(db, peer, 'update', peerBefore, { ...ctx, actorKind: 'system' });
    }
  }
}

type LinkChange = { id: string; before: RecordData; after: RecordData | null };

/** 先在副本里合并镜像写和目标删除，允许同一批次先解绑再换绑。 */
export function assertLinkChanges(db: MockDb, tableId: string, changes: LinkChange[]): void {
  const deleting = new Set(changes.filter((c) => c.after === null).map((c) => c.id));
  const pending = new Map<string, { field: Field; ids: Set<string> }>();
  const idsOf = (peer: RecordRow, field: Field) => {
    const key = peer.id + ':' + field.id;
    const existing = pending.get(key);
    if (existing) return existing.ids;
    const ids = new Set(normalizeLinkIds(peer.data[field.id]) ?? []);
    pending.set(key, { field, ids });
    return ids;
  };
  for (const field of liveFields(db, tableId)) {
    const options = field.options;
    if (field.type !== 'link' || !options?.bidirectional || !options.reverseFieldId) continue;
    const reverse = db.fields.get(options.reverseFieldId);
    if (!reverse || isDeleted(db, reverse.id) || (!reverse.isRequired && reverse.options?.multiple !== false)) continue;
    for (const { id, before, after } of changes) {
      if (!after || sameValue(before[field.id], after[field.id])) continue;
      const old = new Set(normalizeLinkIds(before[field.id]) ?? []);
      const next = new Set(normalizeLinkIds(after[field.id]) ?? []);
      for (const peerId of new Set([...old, ...next])) {
        if (old.has(peerId) === next.has(peerId) || deleting.has(peerId)) continue;
        const peer = db.records.get(peerId);
        if (!peer || isDeleted(db, peerId) || peer.tableId !== options.tableId) continue;
        const ids = idsOf(peer, reverse);
        if (next.has(peerId)) ids.add(id);
        else ids.delete(id);
        if (reverse.options?.multiple === false && ids.size > 1) {
          throw new HttpError(400, 'VALIDATION_FAILED', `字段「${reverse.name}」只允许关联一条记录`, { field: `data.${reverse.id}` });
        }
      }
    }
  }
  if (deleting.size) {
    for (const field of db.fields.values()) {
      if (field.type !== 'link' || !field.isRequired || field.options?.tableId !== tableId || isDeleted(db, field.id)) continue;
      for (const peer of liveRecords(db, field.tableId)) {
        if (deleting.has(peer.id)) continue;
        const refs = normalizeLinkIds(peer.data[field.id]) ?? [];
        if (refs.some((id) => deleting.has(id))) idsOf(peer, field);
      }
    }
  }
  for (const { field, ids } of pending.values()) {
    if (field.isRequired && ![...ids].some((id) => !deleting.has(id))) {
      throw new HttpError(422, 'REQUIRED_NULL_VALUES', '这次操作会清空必填关联，请先为相关记录换绑其他目标',
        { fieldIds: [field.id], field: `data.${field.id}` });
    }
  }
}

/** 调用方先校验整批的关联约束。软删占一个版本，连带摘链不改变对端版本。 */
export function softDeleteRecord(db: MockDb, row: RecordRow, ctx: WriteContext = {}): MockUndoDetail {
  const before = beforeWrite(row);
  const baseId = requireTableMeta(db, row.tableId).baseId;
  row.version++;
  logRevision(db, row, 'delete', before, ctx);
  recordTrash(db, 'record', row.id, recordTrashTitle(db, row.tableId, row), baseId, row.tableId);
  db.deleted.add(row.id);
  const detail: MockUndoDetail = { recordId: row.id, tableId: row.tableId, op: 'delete', before: before.data, after: null, version: row.version };
  unlinkLinkRefs(db, row.tableId, row.id, (peer, fieldId, old) => {
    (detail.unlinked ??= []).push({
      recordId: peer.id, fieldId, before: normalizeLinkIds(old[fieldId])!, after: normalizeLinkIds(peer.data[fieldId]) ?? [],
    });
    logRevision(db, peer, 'update', { ...toRecord(peer), data: old }, { ...ctx, actorKind: 'system' });
  });
  return detail;
}

export function registerRecordRoutes(r: Router, db: MockDb): void {
  r.post('/views/:viewId/move-record', async (_req,res,params,_q,body) => {
    const {tableId,saved} = querySourceOfView(db,params.viewId!);
    const view = db.views.get(params.viewId!)!;
    if (!isObject(body) || view.type !== 'grid' || saved.sort.length || saved.filter || view.config.groupFieldId) throw badRequest('当前视图不能移动行');
    const rows = liveRecords(db,tableId).sort((a,b)=>a.position-b.position);
    const source = rows.findIndex(x => x.id === body.recordId);
    if (!Number.isSafeInteger(body.orderVersion) || !Number.isSafeInteger(body.expectedVersion)) {
      throw badRequest('拖行时必须提供 orderVersion 和 expectedVersion');
    }
    const version = db.orderVersions.get(tableId) ?? 0;
    if (body.orderVersion !== version || source < 0 || rows[source]!.version !== body.expectedVersion) throw new HttpError(409,'WRITE_CONFLICT','请刷新顺序');
    const [row] = rows.splice(source,1);
    const target = rows.findIndex(x=>x.id===body.targetId);
    if (target < 0) throw badRequest('无效目标');
    rows.splice(target + (body.after ? 1 : 0),0,row!);
    rows.forEach((item,i)=>{ item.position=(i+1)*1024; });
    db.orderVersions.set(tableId, version + 1);
    res.writeHead(204); res.end();
  });
  r.post('/views/:viewId/records/search', async (_req, res, params, _q, body) => {
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    sendJson(res, 200, runQuery(db, querySourceOfView(db, params.viewId!), body as unknown as QueryInput));
  });

  r.get('/views/:viewId/records', async (_req, res, params, query) => {
    sendJson(res, 200, runQuery(db, querySourceOfView(db, params.viewId!), paramsFromQueryString(query)));
  });

  r.post('/tables/:tableId/records/search', async (_req, res, params, query, body) => {
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    const meta = requireTableMeta(db, params.tableId!);
    const widgetId = query.get('widgetId');
    const source = widgetId === null ? undefined : requireWidget(db, widgetId).source;
    if (source && (!('tableId' in source) || source.tableId !== meta.id)) throw badRequest('组件数据源与查询表不一致', { field: 'widgetId' });
    const own = source && 'filter' in source ? source.filter : null;
    const drill = body.drill as FilterGroup | undefined;
    if (drill != null) {
      if (!source) throw badRequest('下钻必须指定组件', { field: 'drill' });
      const dimensions = 'groupBy' in source ? [source.groupBy, ...(source.seriesBy ?? [])].map((d) => d.fieldId)
        : 'rowFieldId' in source ? [source.rowFieldId, source.colFieldId] : [];
      if (drill.conj !== 'and' || !Array.isArray(drill.children) || !drill.children.length ||
        drill.children.length > dimensions.length || !drill.children.every((rule, i) =>
          isObject(rule) && !('children' in rule) && !('conj' in rule) && rule.fieldId === dimensions[i]
          && ['eq', 'contains', 'is_between', 'is_empty', 'is_checked', 'is_not_checked'].includes(rule.op))) {
        throw badRequest('下钻条件必须与组件分组维度一致', { field: 'drill' });
      }
    }
    sendJson(res, 200, runQuery(db, { tableId: meta.id, saved: { filter: null, sort: [] } }, body as unknown as QueryInput, own, drill));
  });

  r.get('/records/:recordId', async (_req, res, params, query) => {
    const ctx = { timeZone: resolveTimeZone(query.get('timeZone')), nowMs: Date.now() };
    const row = requireRecord(db, params.recordId!);
    sendJson(res, 200, toRecordDerived(db, row.tableId, row, ctx));
  });

  const aiRecord = (req: AuthedRequest, id: string) => {
    const role = roleOf(db, requestUser(req, db).id);
    if (role !== 'admin' && role !== 'owner') throw new HttpError(403, 'FORBIDDEN', 'AI 生成需要管理员权限');
    const row = requireRecord(db, id);
    const policy = policyOf(db, row.tableId);
    if (policy && (policy.rowMode !== 'all' || policy.hiddenFieldIds.length || policy.readOnlyFieldIds.length ||
        policy.allowImport === false || policy.allowExport === false)) {
      throw new HttpError(403, 'FORBIDDEN', 'AI 生成需要完整权限');
    }
    return row;
  };
  r.get('/records/:recordId/generate', async (req, res, params) => {
    const row = aiRecord(req, params.recordId!);
    // 内存预览不调用模型，已有值也没有生成时的输入摘要，沿用服务端的待重新生成规则。
    const fields = liveFields(db, row.tableId).filter((field) => field.options?.format === 'ai');
    sendJson(res, 200, Object.fromEntries(fields.map((field) => [field.id, { config: null, stale: row.data[field.id] != null }])));
  });
  r.post('/records/:recordId/generate', async (req, _res, params) => {
    aiRecord(req, params.recordId!);
    throw new HttpError(501, 'PREVIEW_UNAVAILABLE', '生成内容需要连接真实模型，预览中不会写入记录');
  });

  // 摘链不占版本，翻页要定位到上一页最后一条变更，不能只按记录版本截断。
  r.get('/records/:recordId/history', async (_req, res, params, query) => {
    const rawLimit = query.get('limit');
    const limit = rawLimit === null || rawLimit === '' ? DEFAULT_HISTORY_LIMIT : Number(rawLimit);
    if (!Number.isInteger(limit) || limit < 1 || limit > MAX_HISTORY_LIMIT) throw badRequest('limit 不合法', { field: 'limit', reason: `必须是 1–${MAX_HISTORY_LIMIT} 的整数` });
    const op = query.get('op');
    const fieldId = query.get('fieldId');
    const cursor = query.get('cursor');
    const all = db.history.get(params.recordId!) ?? [];
    const end = cursor ? all.findIndex((entry) => entry.id === cursor) : all.length;
    if (end < 0) throw new HttpError(400, 'CURSOR_INVALID', '历史游标无效', { cursor, field: 'cursor' });
    if (isDeleted(db, params.recordId!)) return sendJson(res, 200, { revisions: [], nextCursor: null });
    let list = all.slice(0, end).reverse();
    if (op) list = list.filter((r) => r.op === op);
    if (fieldId) list = list.filter((r) => r.fields.some((f) => f.fieldId === fieldId));
    const page = list.slice(0, limit);
    const nextCursor = list.length > limit ? page.at(-1)!.id : null;
    sendJson(res, 200, { revisions: page.map(({ event: _, ...revision }) => revision), nextCursor });
  });

  r.post('/tables/:tableId/records', async (_req, res, params, query, body) => {
    const ctx = { timeZone: resolveTimeZone(query.get('timeZone')), nowMs: Date.now() };
    const meta = requireTableMeta(db, params.tableId!);
    if (!isObject(body) || !isObject(body.data)) throw badRequest('请求体必须是 {"data":{…}}');
    const row = createRecord(db, meta.id, body.data);
    enrollUndo(db, res, meta.id, [{ recordId: row.id, tableId: meta.id, op: 'insert', before: null, after: snapshot(row), version: row.version }]);
    sendJson(res, 201, toRecordDerived(db, meta.id, row, ctx));
  });

  r.patch('/records/:recordId', async (_req, res, params, query, body) => {
    const ctx = { timeZone: resolveTimeZone(query.get('timeZone')), nowMs: Date.now() };
    const row = requireRecord(db, params.recordId!);
    checkVersion(query.get('expectedVersion'), row);
    if (!isObject(body) || !isObject(body.data)) throw badRequest('请求体必须是 {"data":{…}}');
    const fields = liveFields(db, row.tableId);
    const patch = validateWrite(fields, body.data, db);
    assertRequired(fields, { ...row.data, ...patch });
    // V2：这张表有甘特前置字段时，在最终边集上检环（成环 400，什么都不写）
    assertNoCycle(db, row.tableId, { [row.id]: { ...row.data, ...patch } });
    const before = applyUpdate(db, fields, row, patch);
    enrollUndo(db, res, row.tableId, [{ recordId: row.id, tableId: row.tableId, op: 'update', before, after: snapshot(row), version: row.version }]);
    sendJson(res, 200, toRecordDerived(db, row.tableId, row, ctx));
  });

  r.delete('/records/:recordId', async (_req, res, params, query) => {
    const row = requireRecord(db, params.recordId!);
    checkVersion(query.get('expectedVersion'), row);
    assertLinkChanges(db, row.tableId, [{ id: row.id, before: row.data, after: null }]);
    enrollUndo(db, res, row.tableId, [softDeleteRecord(db, row)]);
    sendNoContent(res);
  });

  // C1：撤销一次写入（合同 API-M1 §2.6）
  r.post('/transactions/:transactionId/undo', async (_req, res, params) => {
    sendJson(res, 200, undoAction(db, params.transactionId!));
  });

  r.post('/tables/:tableId/records/bulk', async (_req, res, params, query, body) => {
    const ctx = { timeZone: resolveTimeZone(query.get('timeZone')), nowMs: Date.now() };
    const meta = requireTableMeta(db, params.tableId!);
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    const input = body as unknown as BulkInput;
    const inserts = input.inserts ?? [];
    const updates = input.updates ?? [];
    const deletes = input.deletes ?? [];
    const total = inserts.length + updates.length + deletes.length;
    if (total > 1000) throw badRequest('批量请求三类合计不能超过 1000 条', { total });
    const fields = liveFields(db, meta.id);

    // 先全部校验（事务语义：任一失败则什么都不做）
    const newRows = inserts.map((item, i) => {
      if (!isObject(item) || !isObject(item.data)) throw badRequest(`inserts[${i}] 必须是 {data}`);
      const data = validatedNewData(fields, item.data, db);
      checkAccess(db, meta.id, fields, data);
      return data;
    });
    const preparedUpdates = updates.map((item, i) => {
      const row = requireRecord(db, String(item?.id));
      checkVersion(item.expectedVersion, row);
      if (!isObject(item.data)) throw badRequest(`updates[${i}].data 必须是对象`);
      const patch = validateWrite(fields, item.data, db);
      assertRequired(fields, { ...row.data, ...patch });
      checkAccess(db, row.tableId, fields, patch, row);
      return { row, patch };
    });
    const preparedDeletes = deletes.map((item) => {
      const row = requireRecord(db, String(item?.id));
      checkVersion(item.expectedVersion, row);
      return row;
    });
    assertLinkChanges(db, meta.id, [
      ...newRows.map((after, i) => ({ id: 'new:' + i, before: {}, after })),
      ...preparedUpdates.map(({ row, patch }) => ({ id: row.id, before: row.data, after: { ...row.data, ...patch } })),
      ...preparedDeletes.map((row) => ({ id: row.id, before: row.data, after: null })),
    ]);
    // C1：一次批量 = 一个可撤销动作；明细在写的时候顺手记下，写完登记
    const undoDetails: MockUndoDetail[] = [];
    const bulkId = total ? uuid7(db.clock()) : null;
    const inserted = newRows.map((data) => {
      const row = insertRecordRow(db, meta.id, data, db.clock());
      logRevision(db, row, 'insert', null, { bulkId });
      mirrorLinkWrites(db, row, {}, { bulkId });
      undoDetails.push({ recordId: row.id, tableId: meta.id, op: 'insert', before: null, after: snapshot(row), version: row.version });
      return toRecordDerived(db, meta.id, row, ctx);
    });
    const updated = preparedUpdates.map(({ row, patch }) => {
      const before = applyUpdate(db, fields, row, patch, { linksChecked: true, bulkId });
      undoDetails.push({ recordId: row.id, tableId: row.tableId, op: 'update', before, after: snapshot(row), version: row.version });
      return toRecordDerived(db, meta.id, row, ctx);
    });
    const deleted = preparedDeletes.map((row) => {
      undoDetails.push(softDeleteRecord(db, row, { bulkId }));
      return row.id;
    });
    enrollUndo(db, res, meta.id, undoDetails);
    sendJson(res, 200, { inserted, updated, deleted });
  });
}

/* ---------- 查询 ---------- */

/** 请求里可识别的查询参数（视图入口与表入口共用；值为 undefined 表示没传） */
export interface QueryInput {
  filter?: FilterGroup | null;
  sort?: SortItem[];
  groupBy?: unknown;
  limit?: unknown;
  cursor?: unknown;
  timeZone?: unknown;
}

/** 查询的数据来源：表 + 该来源保存的默认 filter / sort（表入口没有默认值） */
export interface QuerySource {
  tableId: string;
  saved: { filter: FilterGroup | null; sort: SortItem[] };
}

export interface QueryResult {
  records: RecordItem[];
  /** 与 records 一一对应的组 key；不分组时没有这个键 */
  recordGroups?: (string | null)[];
  page: SearchPage;
}

export function querySourceOfView(db: MockDb, viewId: string): QuerySource {
  const view = db.views.get(viewId);
  if (!view || isDeleted(db, viewId)) throw notFound('视图');
  requireVisibleView(db, view);
  return { tableId: requireTableMeta(db, view.tableId).id, saved: { filter: view.config.filter, sort: view.config.sort } };
}

function paramsFromQueryString(query: URLSearchParams): QueryInput {
  const out: QueryInput = {};
  for (const key of ['filter', 'sort', 'groupBy'] as const) {
    const raw = query.get(key);
    if (raw === null) continue;
    try {
      if (key === 'filter') out.filter = JSON.parse(raw) as FilterGroup | null;
      else if (key === 'sort') out.sort = JSON.parse(raw) as SortItem[];
      else out.groupBy = JSON.parse(raw);
    } catch {
      throw badRequest(`${key} 不是合法的 JSON 串`);
    }
  }
  for (const key of ['limit', 'cursor', 'timeZone'] as const) {
    const raw = query.get(key);
    if (raw !== null) out[key] = raw;
  }
  return out;
}

/**
 * 记录查询的核心（合同 M1 §5 / M2 §2.3）：
 * filter / sort 不传 → 用来源保存的，传 null / [] → 明确不用；groupBy 把记录按组排好再按排序规则排。
 * 组件自身筛选、全局筛选、下钻分组规则各自校验，再取交集。
 */
export function runQuery(db: MockDb, source: QuerySource, params: QueryInput, ...extraFilters: (FilterGroup | null | undefined)[]): QueryResult {
  const meta = requireTableMeta(db, source.tableId);
  const p = policyOf(db, meta.id);
  const fields = liveFields(db, meta.id).filter((field) => !p?.hiddenFieldIds.includes(field.id));
  let filter: FilterGroup | null = params.filter === undefined ? source.saved.filter : params.filter ?? null;
  const sort: SortItem[] = params.sort === undefined ? source.saved.sort : params.sort ?? [];

  for (const group of [filter, ...extraFilters]) {
    const filterErr = validateFilter(group, fields);
    if (filterErr) throw new HttpError(400, filterErr, filterErr === 'FILTER_FIELD_UNKNOWN' ? '筛选引用了这张表没有的字段' : '筛选条件不合法', { filter: group });
  }
  for (const group of extraFilters) if (group?.children.length) filter = andFilter(filter, group);
  const sortErr = validateSort(sort, fields);
  if (sortErr) throw new HttpError(400, sortErr, sortErr === 'SORT_FIELD_UNKNOWN' ? '排序引用了这张表没有的字段' : '排序不合法', { sort });

  const limit = params.limit === undefined || params.limit === null ? DEFAULT_LIMIT : Number(params.limit);
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LIMIT) throw badRequest(`limit 必须是 1–${MAX_LIMIT} 的整数`, { limit: params.limit });

  const timeZone = resolveTimeZone(params.timeZone);

  const parsed = parseGroupBy(params.groupBy);
  if (parsed.error) throw badRequest(parsed.error, { field: 'groupBy' });
  const groupField = parsed.spec ? fields.find((f) => f.id === parsed.spec!.fieldId) : undefined;
  if (parsed.spec && !groupField) throw badRequest('分组引用了这张表没有的字段', { field: 'groupBy.fieldId' });
  if (groupField?.type === 'rollup' || groupField?.type === 'conditionalRollup') throw badRequest('记录列表暂不支持按汇总字段分组', { field: 'groupBy.fieldId' });

  const ctx = { fields, userId: identity.getStore(), timeZone, nowMs: Date.now() };
  const hasFormula = fields.some((field) => field.type === 'formula');
  const rows = liveRecords(db, meta.id).map((row) => rowForRead(db, fields, row, hasFormula ? ctx : undefined));
  const filtered = filter ? rows.filter((row) => matchesFilter(row, filter, ctx)) : rows;

  const grouping = parsed.spec && groupField
    ? { field: groupField, spec: parsed.spec, defs: allGroupDefs(filtered, groupField, parsed.spec, timeZone), timeZone }
    : null;
  if (grouping?.spec.order && grouping.spec.order !== 'default') {
    const counts = new Map<string|null,number>();
    for (const row of filtered) for (const key of new Set(groupKeysOf(row,grouping.field,grouping.spec,timeZone))) counts.set(key,(counts.get(key)??0)+1);
    const dir = grouping.spec.order === 'count_asc' ? 1 : -1;
    grouping.defs.sort((a,b)=>dir*((counts.get(a.key)??0)-(counts.get(b.key)??0)));
  }
  const plan = buildOrderPlan(sort, fields, timeZone, grouping);
  const orderVersion = !sort.length && !grouping ? db.orderVersions.get(meta.id) : undefined;
  plan.sig = cursorScope(plan, meta.id, filter, orderVersion);
  // 多选字段分组：一条记录在每个含它的组里各出现一次
  const entries: Entry[] = grouping
    ? filtered.flatMap((row) => [...new Set(groupKeysOf(row, groupField!, grouping.spec, timeZone))].map((key) => ({ row, groupKey: key })))
    : filtered.map((row) => ({ row }));
  const sorted = sortEntries(entries, plan);
  const { page, nextCursor } = slicePage(sorted, plan, limit, params.cursor);
  const result: QueryResult = {
    records: page.map((e) => toRecordDerived(db, meta.id, e.row, ctx)),
    page: { ...(orderVersion ? { orderVersion } : {}), limit, nextCursor, total: params.cursor ? null : filtered.length },
  };
  if (grouping) result.recordGroups = page.map((e) => e.groupKey ?? null);
  return result;
}

/** 时区：默认 Asia/Shanghai，必须是合法的 IANA 时区 */
export function resolveTimeZone(v: unknown): string {
  const timeZone = v ? String(v) : DEFAULT_TIMEZONE;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone }).format(0);
  } catch {
    throw badRequest(`timeZone 不是合法的 IANA 时区：${timeZone}`);
  }
  return timeZone;
}

/* ---------- 排序与游标 ---------- */

interface Entry {
  row: RecordRow;
  groupKey?: string | null;
}

interface OrderPlan {
  /** 游标签名：排序或分组变了，旧游标作废 */
  sig: string;
  dirs: SortItem['direction'][];
  keysOf: (entry: Entry) => (number | string | null)[];
}

function buildOrderPlan(sort: SortItem[], fields: Field[], timeZone: string, grouping?: { defs: GroupDef[]; spec: GroupSpec } | null): OrderPlan {
  const sortFields = sort.map((s) => fields.find((f) => f.id === s.fieldId)!);
  const groupIndex = new Map<string | null, number>((grouping?.defs ?? []).map((d, i) => [d.key, i]));
  // 定义里没有的 key（理论上不会出现）排在所有组之后
  const fallback = grouping ? grouping.defs.length : 0;
  return {
    sig: JSON.stringify({ sort, groupBy: grouping?.spec, timeZone }),
    dirs: grouping ? ['asc', ...sort.map((s) => s.direction)] : sort.map((s) => s.direction),
    keysOf: (entry) => {
      const keys: (number | string | null)[] = [];
      if (grouping) keys.push(entry.groupKey === undefined || entry.groupKey === null ? groupIndex.get(null) ?? fallback : groupIndex.get(entry.groupKey) ?? fallback);
      if (sortFields.length) {
        for (const field of sortFields) keys.push(sortKey(entry.row, field));
      } else {
        keys.push(entry.row.position); // 默认排序：手动顺序 position
      }
      return keys;
    },
  };
}

/** (组序号, …排序键, id) 的字典序；空值恒排最后 */
function compareEntries(plan: OrderPlan, a: Entry, b: Entry): number {
  const ka = plan.keysOf(a);
  const kb = plan.keysOf(b);
  for (let i = 0; i < ka.length; i += 1) {
    const c = compareSortKeys(ka[i] ?? null, kb[i] ?? null, plan.dirs[i] ?? 'asc');
    if (c !== 0) return c;
  }
  return a.row.id.localeCompare(b.row.id);
}

export function sortEntries(entries: Entry[], plan: OrderPlan): Entry[] {
  return [...entries].sort((a, b) => compareEntries(plan, a, b));
}

/** 游标只存摘要，避免复制整棵筛选树。手动顺序变化时，旧游标也需要失效。 */
export function cursorScope(plan: OrderPlan, tableId: string, filter: FilterGroup | null, orderVersion?: number, stackFieldId?: string) {
  return hash('sha256', JSON.stringify([plan.sig, tableId, filter, orderVersion, stackFieldId]));
}

/** 按视图排序建计划，看板翻页时另把列和有效筛选加入签名 */
export function buildViewPlan(view: View, fields: Field[], timeZone = resolveTimeZone(undefined)): OrderPlan {
  return buildOrderPlan(view.config.sort, fields, timeZone);
}

interface Cursor {
  sig: string;
  keys: (number | string | null)[];
  id: string;
}

function encodeCursor(entry: Entry, plan: OrderPlan): string {
  const payload: Cursor = { sig: plan.sig, keys: plan.keysOf(entry), id: entry.row.id };
  return Buffer.from(JSON.stringify(payload), 'utf8').toString('base64url');
}

function decodeCursor(raw: string, plan: OrderPlan): Cursor {
  let payload: Cursor;
  try {
    payload = JSON.parse(Buffer.from(raw, 'base64url').toString('utf8')) as Cursor;
    if (typeof payload?.id !== 'string' || !Array.isArray(payload.keys) || typeof payload.sig !== 'string') throw new Error('shape');
  } catch {
    throw new HttpError(400, 'CURSOR_INVALID', '游标解不开');
  }
  if (payload.sig !== plan.sig) throw new HttpError(400, 'CURSOR_STALE', '排序、分组、筛选或时区已变更，请重新加载');
  return payload;
}

/** keyset：按 (组序号, 排序键…, id) 找第一条「严格在后」的条目 */
function isAfterCursor(entry: Entry, cursor: Cursor, plan: OrderPlan): boolean {
  const keys = plan.keysOf(entry);
  for (let i = 0; i < keys.length; i += 1) {
    const c = compareSortKeys(keys[i] ?? null, cursor.keys[i] ?? null, plan.dirs[i] ?? 'asc');
    if (c !== 0) return c > 0;
  }
  return entry.row.id > cursor.id;
}

export function slicePage(entries: Entry[], plan: OrderPlan, limit: number, cursor: unknown): { page: Entry[]; nextCursor: string | null } {
  let start = 0;
  if (cursor) {
    const c = decodeCursor(String(cursor), plan);
    start = entries.findIndex((entry) => isAfterCursor(entry, c, plan));
    if (start < 0) start = entries.length;
  }
  const page = entries.slice(start, start + limit);
  const nextCursor = start + limit < entries.length && page.length ? encodeCursor(page[page.length - 1]!, plan) : null;
  return { page, nextCursor };
}

/* ---------- 写入 ---------- */

export function requireTableMeta(db: MockDb, id: string): TableMeta {
  const meta = db.tables.get(id);
  if (!meta || isDeleted(db, id)) throw notFound('表');
  return meta;
}

export function requireRecord(db: MockDb, id: string): RecordRow {
  const row = db.records.get(id);
  if (!row || isDeleted(db, id) || !allowed(liveFields(db, row.tableId), row, policyOf(db, row.tableId))) throw notFound('记录');
  return row;
}

export function checkVersion(expected: string | number | undefined | null, row: RecordRow): void {
  if (expected === undefined || expected === null || expected === '') return; // 省略 = 不校验
  const n = Number(expected);
  if (!Number.isInteger(n) || n !== row.version) {
    throw new HttpError(409, 'WRITE_CONFLICT', '该记录已被他人修改', {
      expectedVersion: Number.isNaN(n) ? expected : n,
      currentVersion: row.version,
      current: toRecord(row),
    });
  }
}

/** 校验写入值：不认识的字段 → 400；只读字段静默忽略。返回只含可写字段的 data。 */
export function validateWrite(fields: Field[], data: Record<string, unknown>, db?: MockDb): RecordData {
  const out: RecordData = {};
  for (const [fieldId, raw] of Object.entries(data)) {
    const field = fields.find((f) => f.id === fieldId);
    if (!field) throw badRequest(`不认识的字段：${fieldId}`, { field: `data.${fieldId}`, reason: '不认识的字段 id' });
    if (field.type === 'autoNumber' || field.type === 'createdAt' || field.type === 'updatedAt' || field.type === 'button') continue;
    // 派生字段只读（合同 API-M7 §2.1：写值 → 400 READONLY_FIELD）。与系统四列的静默忽略不同，
    // 派生键出现在写请求里按错误处理（任务口径对齐 record.rs 的 normalize_write）。
    if (field.type === 'rollup' || field.type === 'conditionalRollup' || field.type === 'formula') {
      throw new HttpError(400, 'READONLY_FIELD', `字段「${field.name}」是${field.type === 'rollup' ? '汇总' : '条件汇总'}字段，值由系统计算，不能写入`, { field: `data.${fieldId}` });
    }
    if (field.type === 'createdBy' || field.type === 'updatedBy') throw new HttpError(400, 'READONLY_FIELD', '系统成员字段不可写');
    if (field.type === 'collaborator') {
      if (raw != null && !Array.isArray(raw)) throw badRequest('成员应为 ID 列表');
      const ids = [...new Set((raw ?? []) as string[])];
      if (ids.length > (field.options?.multiple ? 100 : 1) || ids.some((id) => typeof id !== 'string' || (db && !db.auth.members.has(id)))) throw badRequest('成员无效或数量超限');
      out[fieldId] = ids;
      continue;
    }
    const err = validateValue(field, raw);
    if (err) throw badRequest(err, { field: `data.${fieldId}`, reason: err });
    if (field.type === 'link') {
      out[fieldId] = linkWriteValue(db, field, raw) as RecordData[string];
    } else {
      out[fieldId] = storedValue(field, raw);
    }
  }
  return out;
}

/** 回放历史值要按当前字段校验，不能给旧记录补用后设的默认值。 */
export function validateHistoricalData(db: MockDb, row: RecordRow, data: RecordData): void {
  const fields = liveFields(db, row.tableId);
  assertRequired(fields, data);
  assertUniqueFields(db, row.tableId, fields, data, row.id);
  for (const field of fields) {
    const value = data[field.id];
    if (isEmptyValue(value)) continue;
    const reason = validateValue(field, value);
    if (reason) throw badRequest(reason, { field: `data.${field.id}` });
    if (field.type === 'link') linkWriteValue(db, field, value);
  }
}

function assertUniqueFields(
  db: MockDb,
  tableId: string,
  fields: Field[],
  data: RecordData,
  excludingRecordId?: string,
): void {
  for (const field of fields) {
    if (!field.isUnique) continue;
    const value = data[field.id];
    if (value === null || value === undefined || value === '' || (Array.isArray(value) && value.length === 0)) continue;
    const key = JSON.stringify(value);
    const duplicate = liveRecords(db, tableId).find((row) => row.id !== excludingRecordId && JSON.stringify(row.data[field.id] ?? null) === key);
    if (duplicate) throw new HttpError(409, 'DUPLICATE_VALUE', `字段「${field.name}」要求唯一`, { fieldId: field.id });
  }
}

/**
 * 关联值的写路径（与 crates/mt-db links 同口径，合同 API-M7 §1.2）：
 * 失效字段 → 400 FIELD_INVALIDATED；值去重保序（空数组 = 清空 null）；
 * 每个 id 必须是目标表里未删的记录，违者 422 LINK_TARGET_NOT_FOUND。
 */
function linkWriteValue(db: MockDb | undefined, field: Field, raw: unknown): string[] | null {
  if (db && isLinkFieldInvalidated(db, field)) {
    throw new HttpError(400, 'FIELD_INVALIDATED', `字段「${field.name}」已失效（目标表已删除），不能写值`, { field: `data.${field.id}` });
  }
  const ids = normalizeLinkIds(raw);
  if (ids && field.options?.multiple === false && ids.length > 1) {
    throw badRequest(`字段「${field.name}」最多关联一条记录`, { field: `data.${field.id}` });
  }
  if (db && ids) {
    const targetId = (field.options as FieldOptions | null)?.tableId;
    for (const id of ids) {
      const row = db.records.get(id);
      if (!row || isDeleted(db, id) || row.tableId !== targetId) {
        throw new HttpError(422, 'LINK_TARGET_NOT_FOUND', `data.${field.id}：关联的记录不存在或不属于目标表：${id}`, { field: `data.${field.id}` });
      }
    }
  }
  return ids;
}

/**
 * 写入值的最终形态（合同 F3）：邮箱 / 网址 / 电话裁首尾空白后保存（电话不数值化，加号和前导零原样）；
 * 空白串存成空值；其它类型原样。调用前已经过 validateValue。
 */
function storedValue(field: Field, v: unknown): RecordData[string] {
  if (field.type === 'singleLineText' && typeof v === 'string') {
    const format = textFormatOfField(field);
    if (format !== 'plain') return (normalizeTextValue(format, v) as { ok: true; value: string | null }).value;
  }
  return v as RecordData[string];
}

export function validateValue(field: Field, v: unknown): string | null {
  if (v === null) return null;
  switch (field.type) {
    case 'singleLineText': {
      // 文本格式（合同 F3）：邮箱 / 网址 / 电话按与服务端同一套规则校验；plain 只要求是字符串
      const format = textFormatOfField(field);
      return format === 'plain' ? (typeof v === 'string' ? null : '必须是字符串') : textValueIssue(format, v);
    }
    case 'longText':
      return typeof v === 'string' ? (v.length <= 20000 ? null : '不能超过 20000 字') : '必须是字符串';
    case 'number':
      return typeof v === 'number' && Number.isFinite(v) ? null : '不是合法的数字';
    case 'singleSelect': {
      if (typeof v !== 'string') return '必须是选项 id 字符串';
      return (field.options?.choices ?? []).some((c) => c.id === v) ? null : '不是合法的选项';
    }
    case 'multiSelect': {
      if (!Array.isArray(v) || !v.every((x) => typeof x === 'string')) return '必须是选项 id 字符串数组';
      const ids = new Set((field.options?.choices ?? []).map((c) => c.id));
      return v.every((x) => ids.has(x as string)) ? null : '不是合法的选项';
    }
    case 'checkbox':
      return typeof v === 'boolean' ? null : '必须是布尔值';
    case 'date':
      return typeof v === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(v) && !Number.isNaN(Date.parse(v)) ? null : '不是合法的日期（YYYY-MM-DD）';
    case 'dateTime':
      return typeof v === 'string' && !Number.isNaN(Date.parse(v)) ? null : '不是合法的日期时间（RFC3339）';
    case 'attachment': {
      if (!Array.isArray(v)) return '附件应为文件清单数组';
      if (v.length > MAX_FILES_PER_CELL) return `一格最多放 ${MAX_FILES_PER_CELL} 个文件`;
      return v.every((x) => typeof x === 'object' && x !== null && typeof (x as { id?: unknown }).id === 'string') ? null : '每个附件都要带 id';
    }
    case 'link': {
      // 只查形状（数组、元素是字符串、条数上限）；id 是否存在且属于目标表，写库时再查（上面 linkWriteValue）
      if (v !== null && !Array.isArray(v)) return '关联的值应为记录 uuid 数组';
      if (Array.isArray(v)) {
        if (!v.every((x) => typeof x === 'string')) return '关联的值应为记录 uuid 数组';
        if (v.length > LINK_MAX_ITEMS) return `一条记录最多关联 ${LINK_MAX_ITEMS} 条`;
      }
      return null;
    }
    default:
      return null;
  }
}

/** 清单里引用的文件 id */
function idsOf(v: unknown): string[] {
  return Array.isArray(v) ? v.map((x) => (x as { id?: string }).id).filter((x): x is string => typeof x === 'string') : [];
}

/**
 * 写记录时核对附件（合同 API-M5 §3.2）：每个文件要在写入的那张表里登记（不是别的表传的、没删、没挂在别的记录上）。
 * 挂在这条记录上的不冲突；通过后把值换成登记的正本，并更新 attachedRecordId。
 */
export function bindAttachments(db: MockDb, tableId: string, recordId: string, fields: Field[], data: RecordData, before: RecordData = {}): void {
  for (const field of fields) {
    if (field.type !== 'attachment' || !(field.id in data)) continue;
    const next = data[field.id];
    const ids = idsOf(next);
    const prevIds = new Set(idsOf(before[field.id]));
    const seen = new Set<string>();
    for (const id of ids) {
      const f = db.files.get(id);
      const detail = { field: `data.${field.id}`, fileId: id };
      if (!f || f.deletedAt || f.tableId !== tableId) throw new HttpError(400, 'VALIDATION_FAILED', `data.${field.id}：${field.name}：文件不存在或不属于这张表`, { ...detail, reason: 'file_unknown' });
      if (seen.has(id) || (f.attachedRecordId !== null && f.attachedRecordId !== recordId)) throw new HttpError(400, 'VALIDATION_FAILED', `data.${field.id}：${field.name}：${f.name} 已经挂在别的记录上`, { ...detail, reason: 'file_in_use' });
      seen.add(id);
    }
    if (next === null || next === undefined || (Array.isArray(next) && next.length === 0)) {
      delete data[field.id];
      data[field.id] = null as unknown as RecordData[string];
    } else {
      data[field.id] = ids.map((id) => fileRef(db.files.get(id)!)) as unknown as RecordData[string];
    }
    for (const id of prevIds) {
      if (!ids.includes(id)) {
        const f = db.files.get(id);
        if (f) f.attachedRecordId = null;
      }
    }
    for (const id of ids) {
      const f = db.files.get(id)!;
      f.attachedRecordId = recordId;
    }
  }
}

export function assertRequired(fields: Field[], data: RecordData, requiredIds?: Set<string>): void {
  const missing = fields
    .filter((f) => {
      if (!(requiredIds ? requiredIds.has(f.id) : f.isRequired)) return false;
      const value = data[f.id];
      return isEmptyValue(value) || (requiredIds && typeof value === 'string' && !value.trim());
    })
    .map((f) => f.id);
  if (missing.length) throw new HttpError(422, 'REQUIRED_NULL_VALUES', '必填字段不能为空', { fieldIds: missing, field: `data.${missing[0]}` });
}

/** 新建记录：没给值的字段用 defaultValue，再校验必填 */
export function validatedNewData(fields: Field[], data: Record<string, unknown>, db?: MockDb): RecordData {
  const clean = validateWrite(fields, data, db);
  for (const field of fields) {
    const dv = field.defaultValue;
    if (!(field.id in clean) && dv !== null && dv !== undefined && field.type !== 'autoNumber' && field.type !== 'createdAt' && field.type !== 'updatedAt') {
      if (validateValue(field, dv) === null) clean[field.id] = storedValue(field, dv);
    }
  }
  assertRequired(fields, clean);
  return clean;
}

export interface CreateRecordOptions extends WriteContext {
  /** 只接收这些字段的键，其余忽略（公开表单：只写表单里列出的字段） */
  onlyFieldIds?: Set<string>;
  /** 在字段自身必填之上再收紧的必填（表单的 required 覆盖） */
  requiredFieldIds?: Set<string>;
  createdBy?: string;
}

export function createRecord(db: MockDb, tableId: string, raw: unknown, opts: CreateRecordOptions = {}): RecordRow {
  if (!isObject(raw)) throw badRequest('请求体必须是 {"data":{…}}');
  const fields = liveFields(db, tableId);
  let data: Record<string, unknown> = raw;
  if (opts.onlyFieldIds) {
    data = {};
    for (const [key, value] of Object.entries(raw)) if (opts.onlyFieldIds.has(key)) data[key] = value;
  }
  const clean = validatedNewData(fields, data, db);
  checkAccess(db, tableId, fields, clean);
  assertLinkChanges(db, tableId, [{ id: 'new', before: {}, after: clean }]);
  assertUniqueFields(db, tableId, fields, clean);
  if (opts.requiredFieldIds) assertRequired(fields, clean, opts.requiredFieldIds);
  bindAttachments(db, tableId, '', fields, clean);
  const row = insertRecordRow(db, tableId, clean, db.clock());
  bindAttachments(db, tableId, row.id, fields, row.data);
  if (opts.actorKind === 'public_form') row.createdBy = row.updatedBy = '';
  else if (opts.createdBy) row.createdBy = opts.createdBy;
  logRevision(db, row, 'insert', null, opts);
  mirrorLinkWrites(db, row, {}, opts);
  return row;
}

export function applyUpdate(db: MockDb, fields: Field[], row: RecordRow, patch: RecordData, options: WriteContext & { linksChecked?: boolean } = {}): RecordData {
  const before = beforeWrite(row);
  checkAccess(db, row.tableId, fields, patch, row);
  const next = { ...row.data, ...patch };
  if (!options.linksChecked) assertLinkChanges(db, row.tableId, [{ id: row.id, before: before.data, after: next }]);
  assertUniqueFields(db, row.tableId, fields, next, row.id);
  Object.assign(row.data, patch);
  bindAttachments(db, row.tableId, row.id, fields, row.data, before.data);
  touchRecord(db, row);
  mirrorLinkWrites(db, row, before.data, options);
  logRevision(db, row, 'update', before, options);
  return before.data;
}
