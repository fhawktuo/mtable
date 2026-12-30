import type { CellValue } from '../src/api/types.js';
import type { MockDb, TrashEntry } from './db.js';
import { isDeleted, liveFields, liveRecords, liveTables, liveViews, unlinkLinkRefs } from './db.js';
import { logRevision, touchRecord, validateHistoricalData } from './handlers-records.js';
import { normalizeLinkIds } from '../src/shared/fieldMeta.js';
import { isEmptyValue } from '../src/shared/filterEval.js';
import { emitMeta, emitRecords } from './live.js';
import { OWNER_ID, requireLogin } from './handlers-auth.js';
import type { Router } from './router.js';
import { badRequest, HttpError, notFound, nowIso, sendJson, sendNoContent } from './util.js';
import type { Restored, TrashItem, TrashKind, TrashList } from '../src/api/trash.js';

/**
 * 回收站（合同 API-M5 §4）：列出软删的东西、恢复（连带 / 重名改名 / 冲突）、彻底删除。
 * mock 从简：角色门不拦（真后端恢复要 editor、彻底删除要 admin 且只认会话）；删除时间就是 30 天保留。
 */
export function registerTrashRoutes(r: Router, db: MockDb): void {
  r.get('/trash', async (req, res, _p, query) => {
    requireLogin(req, db);
    const baseId = query.get('baseId') || undefined;
    const kindRaw = query.get('kind') || undefined;
    if (kindRaw !== undefined && !TRASH_KINDS.includes(kindRaw as TrashKind)) throw badRequest('kind 不认识：' + kindRaw, { field: 'kind' });
    const limit = Math.min(200, Math.max(1, Number(query.get('limit') || 50) || 50));
    const cursor = query.get('cursor') || undefined;
    const all = [...db.trash.entries()];
    const scoped = all.filter(([, e]) => (baseId ? e.baseId === baseId && e.kind !== 'base' : e.kind === 'base')).filter(([, e]) => db.bases.has(e.baseId));
    const afterCursor = (id: string, e: TrashEntry) => (cursor ? e.deletedAt + id < cursor : true);
    const items = scoped
      .filter(([id, e]) => afterCursor(id, e) && (!kindRaw || e.kind === kindRaw))
      .sort((a, b) => b[1].deletedAt.localeCompare(a[1].deletedAt) || (a[0] < b[0] ? 1 : -1));
    const page = items.slice(0, limit);
    const decorated: TrashItem[] = [];
    for (const [id, e] of page) {
      const item = toTrashItem(db, id, e);
      if (item) decorated.push(item);
    }
    const last = page[page.length - 1];
    sendJson(res, 200, {
      items: decorated,
      page: { limit, nextCursor: items.length > limit && last ? last[1].deletedAt + last[0] : null },
    } satisfies TrashList);
  });

  r.post('/trash/:kind/:id/restore', async (req, res, params) => {
    requireLogin(req, db);
    const kind = requireKind(params.kind!);
    const id = params.id!;
    const entry = db.trash.get(id);
    if (!entry || entry.kind !== kind) throw notFound(kindLabel(kind));
    if (kind === 'field' || kind === 'record') requireLiveTable(db, entry.tableId);
    if (kind === 'field') restoreFieldValues(db, entry, id);
    if (kind === 'record') restoreRowValues(db, id);
    const restored: Restored['restored'] = [];
    const name = restoreOne(db, entry, id, restored);
    if (entry.kind === 'record') logRevision(db, db.records.get(id)!, 'update', null);
    else emitMeta(db, entry.kind, 'create', id, entry.baseId, entry.tableId ?? null);
    sendJson(res, 200, { kind, id, name, restored } satisfies Restored);
  });

  r.delete('/trash/:kind/:id', async (req, res, params) => {
    requireLogin(req, db);
    const kind = requireKind(params.kind!);
    const id = params.id!;
    const entry = db.trash.get(id);
    if (!entry || entry.kind !== kind) throw notFound(kindLabel(kind));
    purgeEntry(db, kind, id);
    if (kind === 'record') emitRecords(db, entry.tableId!, [id], 'delete');
    else emitMeta(db, kind, 'purge', id, entry.baseId, entry.tableId ?? null);
    sendNoContent(res);
  });
}

/** 删除人的名字（mock 里都是 owner，也可能有别的登录人） */
function userNameOf(db: MockDb, userId: string): string {
  const u = db.auth.users.get(userId);
  return u ? u.name : '—';
}

const TRASH_KINDS: readonly TrashKind[] = ['base', 'table', 'field', 'view', 'record'];
const THIRTY_DAYS = 30 * 86400000;

function requireKind(raw: string): TrashKind {
  if (!TRASH_KINDS.includes(raw as TrashKind)) throw badRequest('kind 不认识：' + raw, { field: 'kind' });
  return raw as TrashKind;
}

function kindLabel(kind: TrashKind): string {
  return { base: '数据空间', table: '表', field: '字段', view: '视图', record: '记录' }[kind];
}

function toTrashItem(db: MockDb, id: string, e: TrashEntry): TrashItem | null {
  if (!db.bases.has(e.baseId)) return null;
  const item: TrashItem = {
    kind: e.kind,
    id,
    name: e.name,
    baseId: e.baseId,
    tableId: e.tableId ?? null,
    deletedAt: e.deletedAt,
    deletedBy: e.deletedBy ? { id: e.deletedBy, kind: 'user', name: userNameOf(db, e.deletedBy) } : null,
    expiresAt: new Date(Date.parse(e.deletedAt) + THIRTY_DAYS).toISOString(),
    children: null,
  };
  if (e.kind === 'table') {
    const children = [...db.trash.values()].filter((child) => child.tableId === id && child.deletedAt >= e.deletedAt);
    item.children = {
      records: children.filter((c) => c.kind === 'record').length,
      fields: children.filter((c) => c.kind === 'field').length,
      views: children.filter((c) => c.kind === 'view').length,
    };
  } else if (e.kind === 'base') {
    const children = [...db.trash.values()].filter((child) => child.baseId === id && child.deletedAt >= e.deletedAt);
    item.children = {
      tables: children.filter((c) => c.kind === 'table').length,
      records: children.filter((c) => c.kind === 'record').length,
      fields: children.filter((c) => c.kind === 'field').length,
      views: children.filter((c) => c.kind === 'view').length,
    };
  }
  return item;
}

/** 删除时往回收站记一笔（mock 里删除的人都是 owner；真后端取会话） */
export function recordTrash(db: MockDb, kind: TrashKind, id: string, name: string, baseId: string, tableId: string | null): void {
  db.trash.set(id, { kind, name, baseId, tableId, deletedAt: nowIso(db.clock()), deletedBy: OWNER_ID });
}

/** 记录的名字：主字段的值；空就是「（无标题）」 */
export function recordTrashTitle(db: MockDb, tableId: string, row: { data: Record<string, unknown> }): string {
  const primary = liveFields(db, tableId).find((f) => f.isPrimary);
  if (!primary) return '（无标题）';
  const v = row.data[primary.id];
  return v === null || v === undefined || v === '' ? '（无标题）' : String(v);
}

function restoreRowValues(db: MockDb, id: string): void {
  const row = db.records.get(id);
  if (!row) throw notFound('记录');
  const data = { ...row.data };
  for (const f of db.fields.values()) if (f.tableId === row.tableId && f.type === 'link') delete data[f.id];
  try {
    validateHistoricalData(db, row, data);
  } catch (err) {
    if (!(err instanceof HttpError)) throw err;
    throw new HttpError(409, 'RESTORE_CONFLICT', `记录与当前字段约束冲突，不能恢复：${err.message}`, err.details);
  }
  row.data = data;
  touchRecord(db, row);
}

function restoreFieldValues(db: MockDb, entry: TrashEntry, id: string): void {
  const field = db.fields.get(id);
  if (!field) throw notFound('字段');
  if (field.type === 'autoNumber' && liveFields(db, field.tableId).some((f) => f.type === 'autoNumber')) {
    throw new HttpError(409, 'RESTORE_CONFLICT', '每张表最多一个自动编号字段');
  }
  const rows = liveRecords(db, field.tableId);
  const saved = entry.fieldValues ?? new Map<string, CellValue>();
  const target = field.options?.tableId;
  if (field.type === 'link' && target) {
    for (const [key, value] of saved) {
      const links = normalizeLinkIds(value)?.filter((v) => db.records.get(v)?.tableId === target && !isDeleted(db, v)) ?? [];
      saved.set(key, links.length ? links : null);
    }
  }
  if (field.isRequired) {
    const count = rows.filter((r) => isEmptyValue(saved.get(r.id) ?? r.data[id])).length;
    if (count) throw new HttpError(422, 'REQUIRED_NULL_VALUES', `字段「${field.name}」还有 ${count} 条记录为空`, { count });
  }
  const reverse = field.options?.reverseFieldId;
  if (field.type === 'link' && field.options?.bidirectional && target && reverse) {
    const peer = db.fields.get(reverse);
    const pairs = new Set(rows.flatMap((r) => (normalizeLinkIds(saved.get(r.id)) ?? []).map((dst) => r.id + '/' + dst)));
    const same = peer?.type === 'link' && !db.deleted.has(reverse) && !peer.options?.bidirectional &&
      peer.options?.tableId === field.tableId && liveRecords(db, target).every((r) =>
        (normalizeLinkIds(r.data[reverse]) ?? []).every((src) => pairs.delete(src + '/' + r.id))) && pairs.size === 0;
    if (same) peer.options = { ...peer.options, bidirectional: true, reverseFieldId: id };
    else field.options = { ...field.options, bidirectional: false, reverseFieldId: null };
  }
  for (const row of rows) if (saved.has(row.id)) row.data[id] = saved.get(row.id) ?? null;
}

/** 恢复一个条目（先自己回来，再带孩子）；返回（可能改过的）名字；restored 只记字段 / 视图 / 表 */
function restoreOne(db: MockDb, entry: TrashEntry, id: string, restored: Restored['restored']): string {
  let name = entry.name;
  if (entry.kind === 'field' || entry.kind === 'record' || entry.kind === 'view') requireLiveTable(db, entry.tableId);
  if (entry.kind === 'table' && isDeleted(db, entry.baseId)) throw new HttpError(409, 'RESTORE_CONFLICT', '数据空间还在回收站里，先恢复它');
  if (entry.kind === 'field') name = uniqueName(name, [...db.fields.values()].filter((f) => !isDeleted(db, f.id) && f.tableId === entry.tableId).map((f) => f.name));
  if (entry.kind === 'field') db.fields.get(id)!.name = name;
  if (entry.kind === 'view') name = uniqueName(name, liveViews(db, entry.tableId ?? '').map((v) => v.name));
  if (entry.kind === 'table') name = uniqueName(name, liveTables(db, entry.baseId).map((t) => t.name));
  if (entry.kind === 'base') name = uniqueName(name, [...db.bases.values()].filter((b) => !isDeleted(db, b.id)).map((b) => b.name));
  if (entry.kind === 'base') db.bases.get(id)!.name = name;
  if (entry.kind === 'table') db.tables.get(id)!.name = name;
  if (entry.kind === 'view') db.views.get(id)!.name = name;
  db.deleted.delete(id);
  db.trash.delete(id);
  restoreChildren(db, entry, entry.deletedAt, restored);
  return name;
}

/** 孩子：删得不比父级早的字段 / 视图 / 记录跟表走；表跟 Base 走 */
function restoreChildren(db: MockDb, parent: TrashEntry, at: string, restored: Restored['restored']): void {
  for (const [childId, child] of [...db.trash.entries()]) {
    if (child.deletedAt < at) continue;
    if (parent.kind === 'table' && child.tableId && child.tableId === parent.tableId && (child.kind === 'field' || child.kind === 'view' || child.kind === 'record')) {
      const name = restoreOne(db, child, childId, restored);
      if (child.kind !== 'record') restored.push({ kind: child.kind, id: childId });
      void name;
    }
    if (parent.kind === 'base' && child.kind === 'table' && child.baseId === parent.baseId) {
      restoreOne(db, child, childId, restored);
      restored.push({ kind: 'table', id: childId });
    }
  }
}

function requireLiveTable(db: MockDb, tableId: string | null | undefined): void {
  if (!tableId || isDeleted(db, tableId)) throw new HttpError(409, 'RESTORE_CONFLICT', '表还在回收站里，先恢复它所在的表');
}

/** 重名就加「(恢复)」，再撞就加序号 */
function uniqueName(original: string, taken: string[]): string {
  if (!taken.includes(original)) return original;
  let name = original + ' (恢复)';
  for (let n = 2; taken.includes(name); n++) name = original + ' (恢复) ' + n;
  return name;
}

/** 彻底删除：行删掉；记录连评论、关注、历史一起清，再从引用它的 link 数组里摘链（静默）；表 / Base 连带 */
export function purgeEntry(db: MockDb, kind: TrashKind, id: string): void {
  if (kind === 'record') {
    const row = db.records.get(id);
    for (const [cid, c] of db.comments.comments) if (c.recordId === id) db.comments.comments.delete(cid);
    db.watches.delete(id);
    db.history.delete(id);
    db.records.delete(id);
    if (row) unlinkLinkRefs(db, row.tableId, row.id);
  } else if (kind === 'field') {
    db.fields.delete(id);
  } else if (kind === 'view') {
    db.views.delete(id);
  } else if (kind === 'table') {
    for (const [rid, row] of [...db.records]) if (row.tableId === id) purgeEntry(db, 'record', rid);
    for (const [fid, f] of [...db.fields]) if (f.tableId === id) purgeEntry(db, 'field', fid);
    for (const [vid, v] of [...db.views]) if (v.tableId === id) purgeEntry(db, 'view', vid);
    db.tables.delete(id);
  } else {
    for (const [tid, t] of [...db.tables]) if (t.baseId === id) purgeEntry(db, 'table', tid);
    db.bases.delete(id);
  }
  db.deleted.delete(id);
  db.trash.delete(id);
}
