import { createHash, randomBytes } from 'node:crypto';
import type { IncomingMessage } from 'node:http';
import { dashboardData, requireDashboard, widgetsOf } from './dash-store.js';
import { cascadeOptions, filtersOf } from './dashboard-filter-store.js';
import { displayText } from '../src/shared/format.js';
import { aggregateNumberFormat } from '../src/shared/dashStats.js';
import type { CellValue, Field, FilterGroup, RecordItem, View } from '../src/api/types.js';
import type { DashboardFilterState, TableSource } from '../src/api/types-m2-dash.js';
import type { MockDb, RecordRow } from './db.js';
import { assembleTable, assertViewUnlocked, rowForRead, isDeleted, liveFields, liveRecords, liveTables, viewVisibleToCurrentUser } from './db.js';
import type { Router } from './router.js';
import { identity, policyOf, withActors } from './permissions.js';
import { buildViewPlan, resolveTimeZone, sortEntries } from './handlers-records.js';
import { aggregateAll } from '../src/shared/groupStats.js';
import { matchesFilter, validateFilter } from '../src/shared/filterEval.js';
import { PUBLISHABLE_TYPES } from '../src/api/publicShares.js';
import { cellValueOf } from '../src/shared/fieldMeta.js';
import { eventInRange, eventOfRecord } from '../src/shared/events.js';
import { filterSummary } from '../src/shared/dashboardFilters.js';
import { TINY_PNG } from './handlers-files.js';
import { summaryFnsForField } from '../src/shared/groupStats.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/** S1 视图公开链接（合同 API-M11）：链接只存 token 摘要与密码哈希；授权是随机串，1 小时 */
export interface MockPublicLink {
  id: string;
  viewId: string;
  kind?: "record" | "dashboard";
  definition?: string;
  filterIds?: string[];
  relatedPolicies?: Record<string, ReturnType<typeof policyOf>>;
  version: number;
  fieldIds: string[];
  /** 发布时的视图筛选快照：访客范围 = 快照 AND 视图当前筛选 AND 发布人当前权限 */
  filter: FilterGroup | null;
  tokenHash: string;
  passwordHash: string | null;
  expiresAt: string | null;
  revokedAt: string | null;
  createdBy: string;
  createdAt: string;
  updatedAt: string;
}

export interface MockShareGrant {
  grant: string;
  shareId: string;
  version: number;
  expiresAt: string;
}

const GRANT_TTL_MS = 3600_000;
const viewColumn = (field: Field) => PUBLISHABLE_TYPES.has(field.type) || field.type === 'link' || field.type === 'attachment';
const sha256 = (s: string) => createHash('sha256').update(s).digest('hex');
/** 和真实后端一样：32 字节 base64url，43 个字符 */
const newToken = () => randomBytes(32).toString('base64url');
const closed = (reason: string) => new HttpError(403, 'VIEW_SHARE_CLOSED', '分享已关闭或失效', { reason });
const restricted = (reason: string, message: string) => new HttpError(403, 'VIEW_SHARE_RESTRICTED', message, { reason });
const ADMIN_ONLY = () => new HttpError(403, 'FORBIDDEN', '需要管理员权限');

export function requireAdmin(db: MockDb): string {
  const userId = identity.getStore();
  const role = userId ? db.auth.members.get(userId)?.role : undefined;
  if (role !== 'admin' && role !== 'owner') throw ADMIN_ONLY();
  return userId!;
}

function findView(db: MockDb, id: string) {
  const view = db.views.get(id);
  if (!view || isDeleted(db, id)) throw notFound('视图');
  return view;
}

function findLink(db: MockDb, id: string): MockPublicLink {
  const link = db.publicShares.get(id);
  if (!link) throw notFound('公开链接');
  return link;
}

function projectionAllowed(view: View, ids: string[]): boolean {
  const published = (id?: string | null) => !!id && ids.includes(id);
  return view.type === 'grid' ||
    (view.type === 'kanban' && published(view.config.groupFieldId)) ||
    (view.type === 'calendar' && published(view.config.startFieldId) && (!view.config.endFieldId || published(view.config.endFieldId)));
}

const hasDynamicValue = (group: FilterGroup | null | undefined): boolean => {
  if (!group) return false;
  const isToken = (v: unknown) => v !== null && typeof v === 'object';
  return group.children.some((n) => 'children' in n ? hasDynamicValue(n as FilterGroup) : isToken(n.value) || isToken(n.value2));
};

function linkOut(db: MockDb, link: MockPublicLink) {
  const user = db.auth.users.get(link.createdBy);
  return {
    id: link.id, viewId: link.viewId, version: link.version, fieldIds: link.fieldIds, hasPassword: link.passwordHash !== null,
    expiresAt: link.expiresAt, createdAt: link.createdAt, updatedAt: link.updatedAt,
    createdBy: { id: link.createdBy, name: user?.name ?? '' },
  };
}

export function registerShareRoutes(r: Router, db: MockDb): void {
  /* ---------- 管理面（admin 以上） ---------- */
  r.post('/views/:viewId/public-links', async (_req, res, params, _q, body) => {
    const userId = requireAdmin(db);
    const view = findView(db, params.viewId!);
    if (view.visibleRoles != null) throw badRequest('受限视图不能创建公开链接', { field: 'visibleRoles' });
    // V4：锁着的视图不能改分享
    assertViewUnlocked(view);
    const input = isObject(body) ? body : {};
    if (hasDynamicValue(view.config.filter)) throw badRequest('含「当前用户」条件的视图不能公开', { field: 'filter' });
    const fieldIds = Array.isArray(input.fieldIds) ? input.fieldIds.map(String) : [];
    if (!projectionAllowed(view, fieldIds)) throw badRequest('请公开看板分组或日历起止字段', { field: 'view' });
    if (!fieldIds.length) throw badRequest('至少公开一个字段', { field: 'fieldIds' });
    if (new Set(fieldIds).size !== fieldIds.length) throw badRequest('字段重复', { field: 'fieldIds' });
    const fields = liveFields(db, view.tableId);
    const hidden = policyOf(db, view.tableId)?.hiddenFieldIds ?? [];
    for (const id of fieldIds) {
      const f = fields.find((x) => x.id === id);
      if (!f || hidden.includes(id) || ('hiddenFieldIds' in view.config && view.config.hiddenFieldIds.includes(id))) throw badRequest(`字段不存在或不可见：${id}`, { field: 'fieldIds' });
      if (!viewColumn(f)) throw badRequest(`字段「${f.name}」的类型不能公开`, { field: 'fieldIds' });
    }
    const password = input.password == null ? null : String(input.password);
    if (password !== null && (password.length < 4 || password.length > 64)) throw badRequest('密码 4–64 个字符', { field: 'password' });
    const expiresAt = input.expiresAt == null ? null : String(input.expiresAt);
    if (expiresAt !== null && !(Date.parse(expiresAt) > Date.now())) throw badRequest('有效期必须在未来', { field: 'expiresAt' });
    const token = newToken();
    const ts = nowIso(db.clock());
    const link: MockPublicLink = {
      id: uuid7(db.clock()), viewId: view.id, version: 1, fieldIds, tokenHash: sha256(token),
      filter: view.config.filter ? (JSON.parse(JSON.stringify(view.config.filter)) as FilterGroup) : null,
      passwordHash: password === null ? null : sha256(`pw:${password}`), expiresAt, revokedAt: null, createdBy: userId, createdAt: ts, updatedAt: ts,
      relatedPolicies: Object.fromEntries(fields.flatMap((field) => {
        const target = field.type === 'link' && fieldIds.includes(field.id) && field.options?.tableId;
        return target ? [[target, structuredClone(policyOf(db, target))]] : [];
      })),
    };
    db.publicShares.set(link.id, link);
    sendJson(res, 201, { ...linkOut(db, link), token });
  });

  r.get('/views/:viewId/public-links', async (_req, res, params) => {
    requireAdmin(db);
    const view = findView(db, params.viewId!);
    const items = [...db.publicShares.values()].filter((l) => l.viewId === view.id && !l.revokedAt)
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt)).map((l) => linkOut(db, l));
    sendJson(res, 200, { items });
  });

  /** V4：链接指向的视图锁着 → 409；视图已删或链接已撤销的不拦 */
  const ensureTargetUnlocked = (link: MockPublicLink) => {
    const target = db.views.get(link.viewId);
    if (target && !isDeleted(db, target.id)) assertViewUnlocked(target);
  };
  r.post('/public-links/:id/rotate', async (_req, res, params) => {
    requireAdmin(db);
    const link = findLink(db, params.id!);
    if (link.revokedAt) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '公开链接不存在或已撤销');
    ensureTargetUnlocked(link);
    link.version += 1;
    link.updatedAt = nowIso(db.clock());
    // 只作废这条链接的授权；别的链接不受影响
    for (const [key, g] of db.shareGrants) if (g.shareId === link.id) db.shareGrants.delete(key);
    const token = newToken();
    link.tokenHash = sha256(token);
    sendJson(res, 201, { id: link.id, version: link.version, token });
  });

  r.delete('/public-links/:id', async (_req, res, params) => {
    requireAdmin(db);
    const link = findLink(db, params.id!);
    ensureTargetUnlocked(link);
    if (!link.revokedAt) {
      link.revokedAt = nowIso(db.clock());
      link.updatedAt = link.revokedAt;
    }
    sendNoContent(res);
  });

  /* ---------- 访客面（免登录） ---------- */
  r.post('/public/shares/open', async (_req, res, _params, _q, body) => {
    const input = isObject(body) ? body : {};
    const token = typeof input.token === 'string' ? input.token : '';
    const link = [...db.publicShares.values()].find((l) => l.tokenHash === sha256(token));
    if (!link) throw notFound('分享');
    if (link.revokedAt) throw closed('revoked');
    if (link.expiresAt !== null && Date.parse(link.expiresAt) <= Date.now()) throw closed('expired');
    if (link.passwordHash !== null) {
      const pw = input.password == null ? '' : String(input.password);
      if (!pw) throw restricted('password_required', '这个分享需要密码');
      if (sha256(`pw:${pw}`) !== link.passwordHash) throw restricted('password_invalid', '密码不对');
    }
    const grant: MockShareGrant = {
      grant: `ms1.${randomBytes(18).toString('base64url')}`, shareId: link.id, version: link.version,
      expiresAt: new Date(Date.now() + GRANT_TTL_MS).toISOString(),
    };
    db.shareGrants.set(grant.grant, grant);
    sendJson(res, 200, { grant: grant.grant, expiresAt: grant.expiresAt, kind: link.kind ?? 'view', shareId: link.id, version: link.version });
  });


  /** 授权 → 此刻还能用的链接 + 视图 + 公开列（发布时字段 ∩ 发布人此刻可见） */
  const authorized = (req: IncomingMessage) => {
    const auth = String(req.headers.authorization ?? '');
    const grant = auth.startsWith('Bearer ms1.') ? db.shareGrants.get(auth.slice(7)) : undefined;
    if (!auth) throw restricted('grant_missing', '请先打开分享链接');
    if (!grant) throw restricted('grant_invalid', '授权无效，请重新打开分享链接');
    if (Date.parse(grant.expiresAt) <= Date.now()) throw restricted('grant_expired', '授权已过期，请重新打开分享链接');
    const link = db.publicShares.get(grant.shareId);
    if (!link) throw closed('target_gone');
    if (link.revokedAt) throw closed('revoked');
    if (link.version !== grant.version) throw closed('rotated');
    if (link.expiresAt !== null && Date.parse(link.expiresAt) <= Date.now()) throw closed('expired');
    return {grant, link};
  };

  const live = (req: IncomingMessage) => {
    const {grant, link} = authorized(req);
    if (link.kind) throw closed('target_gone');
    const view = db.views.get(link.viewId);
    if (!view || isDeleted(db, view.id) || isDeleted(db, view.tableId)) throw closed('target_gone');
    const publisher = db.auth.members.get(link.createdBy);
    if (!publisher) throw closed('publisher_removed');
    if (!identity.run(link.createdBy, () => viewVisibleToCurrentUser(db, view))) throw closed('view_restricted');
    // 按发布人此刻的权限算可见列
    const savedUser = identity.getStore();
    const columns = identity.run(link.createdBy, () => {
      const hidden = policyOf(db, view.tableId)?.hiddenFieldIds ?? [];
      return liveFields(db, view.tableId).filter((f) => link.fieldIds.includes(f.id) && !hidden.includes(f.id) &&
        (!('hiddenFieldIds' in view.config) || !view.config.hiddenFieldIds.includes(f.id)) && viewColumn(f));
    });
    void savedUser;
    if (!columns.length || !projectionAllowed(view, columns.map((field) => field.id))) throw closed('columns_hidden');
    return { grant, link, view, columns };
  };

  // 网格与汇总报告共用关联标签。目标记录及其主字段在发布时、查看时都须可见。
  const relatedLabel = (link: MockPublicLink, field: Field) => {
    const table = field.options?.tableId;
    const fields = table ? liveFields(db, table) : [];
    const primary = fields.find((f) => f.isPrimary);
    const policies = table ? identity.run(link.createdBy, () => [link.relatedPolicies?.[table], policyOf(db, table)]) : [];
    const ctx = { fields, userId: link.createdBy, timeZone: 'Asia/Shanghai', nowMs: Date.now() };
    return (id: unknown): string | null => {
      if (!table || !primary || !Object.hasOwn(link.relatedPolicies ?? {}, table) || isDeleted(db, table)) return null;
      const row = typeof id === 'string' ? db.records.get(id) : undefined;
      if (!row || isDeleted(db, row.id) || row.tableId !== table || policies.some((policy) => policy && (
        policy.hiddenFieldIds.includes(primary.id) || (policy.rowMode !== 'all' && (policy.rowMode !== 'filter' || !policy.filter ||
          !matchesFilter(withActors(fields, row), policy.filter, ctx)))
      ))) return null;
      return displayText(primary, row.data[primary.id] ?? null, ctx.timeZone);
    };
  };

  const visibleRows = (link: MockPublicLink, view: { tableId: string; config: { filter: FilterGroup | null; sort: { fieldId: string; direction: 'asc' | 'desc' }[] } }, columns: Field[]) => {
    const all = liveFields(db, view.tableId);
    const labelOf = new Map(columns.filter((f) => f.type === 'link').map((f) => [f.id, relatedLabel(link, f)]));
    const policy = policyOf(db, view.tableId);
    const rows = liveRecords(db, view.tableId)
      .filter((row) => !policy || policy.rowMode === 'all' || (policy.rowMode === 'filter' && !!policy.filter && matchesFilter(withActors(all, row), policy.filter, { fields: all, userId: link.createdBy, timeZone: 'Asia/Shanghai', nowMs: Date.now() })))
      .map((row) => {
        const ctx = { fields: all, userId: link.createdBy, timeZone: 'Asia/Shanghai', nowMs: Date.now() };
        const computed = rowForRead(db, all, row, ctx);
        const { data, derived = {} } = computed;
        const cells: Record<string, unknown> = {};
        for (const f of columns) {
          const value = (f.type === 'formula' || f.type === 'rollup' || f.type === 'conditionalRollup' ? derived[f.id] : data[f.id]) ?? null;
          if (f.type === 'attachment') cells[f.id] = Array.isArray(value) ? value.flatMap((entry) =>
            isObject(entry) ? [{ id: entry.id, name: entry.name }] : []) : [];
          else if (f.type === 'link') {
            cells[f.id] = Array.isArray(value) ? value.map(labelOf.get(f.id)!).filter((label) => label !== null) : [];
          } else cells[f.id] = value;
        }
        return { id: row.id, cells, row: computed };
      });
    const ctx = { fields: all, userId: link.createdBy, timeZone: 'Asia/Shanghai', nowMs: Date.now() };
    return rows
      .filter((r) => !link.filter || matchesFilter(r.row, link.filter, ctx))
      .filter((r) => !view.config.filter || matchesFilter(r.row, view.config.filter, ctx));
  };

  function report(link: MockPublicLink, selections: Record<string, unknown> = {}) {
    const id = link.viewId;
    requireAdmin(db);
    if (link.kind === 'record') {
      const record = db.records.get(id);
      if (!record || isDeleted(db,id) || isDeleted(db,record.tableId)) throw closed('target_gone');
      const tableId = record.tableId;
      const hidden = policyOf(db, tableId)?.hiddenFieldIds ?? [];
      const columns = liveFields(db, tableId).filter(f => link.fieldIds.includes(f.id)
        && !hidden.includes(f.id) && PUBLISHABLE_TYPES.has(f.type));
      if (!columns.length || columns.length !== link.fieldIds.length) throw closed('columns_hidden');
      const match = visibleRows(link, {tableId, config:{filter:null,sort:[]}}, columns).find(r => r.id === id);
      if (!match) throw closed('target_gone');
      const rows = columns.map(f => {
        const value = f.type === 'createdAt' ? record.createdAt : f.type === 'updatedAt' ? record.updatedAt : match.cells[f.id];
        return {label:f.name, value:displayText(f, value as CellValue, 'Asia/Shanghai')};
      });
      return {cards:[{title:'记录详情', rows}]};
    }
    const dashboard = requireDashboard(db,id);
    const all = widgetsOf(db,id);
    const widgets = link.fieldIds.map(key => all.find(w => w.id === key));
    const filters = filtersOf(db, id);
    const definition = JSON.stringify({ widgets, filters });
    if (link.definition && link.definition !== definition) throw closed('target_gone');
    link.definition = definition;
    const state: DashboardFilterState = {};
    const ids = link.filterIds ?? [];
    if (Object.keys(selections).some((id) => !ids.includes(id))) throw badRequest('筛选不在公开范围');
    const pending = ids.map((key) => {
      const filter = filters.find((item) => item.id === key);
      if (!filter?.options?.length || (filter.parentId && !ids.includes(filter.parentId)) ||
        filters.some((child) => child.parentId === key && !ids.includes(child.id))) throw badRequest('请一起公开级联筛选的父项和子项');
      return filter;
    });
    const tables = liveTables(db, dashboard.baseId).map((table) => assembleTable(db, table));
    const controls: {id:string; parentId:string|null; label:string; options:(string|null)[]; selected:number|null}[] = [];
    while (pending.length) {
      const index = pending.findIndex((filter) => !filter.parentId || controls.some((item) => item.id === filter.parentId));
      if (index < 0) throw badRequest('级联关系不可用');
      const filter = pending.splice(index, 1)[0]!;
      const key = filter.id;
      const available = filter.parentId ? cascadeOptions(db, dashboard.id, state)[key] ?? [] : null;
      const usable = (option: NonNullable<typeof filter.options>[number]) =>
        !available || ('values' in option && option.values.every((id) => available.includes(id)));
      const names = new Map(Object.entries(filter.bindings).flatMap(([tableId, fieldId]) =>
        policyOf(db, tableId)?.hiddenFieldIds.includes(fieldId) ? [] :
          liveFields(db, tableId).find((field) => field.id === fieldId)?.options?.choices?.map((choice) => [choice.id, choice.name] as const) ?? []));
      const options = filter.options!.map((option) => {
        if (filter.kind !== 'select') return filterSummary(option, filter, tables);
        if (!('values' in option) || !option.values.length || option.values.some((value) => !names.has(value))) throw badRequest('公开选项不可用');
        return usable(option) ? option.values.map((value) => names.get(value)).join('、') : null;
      });
      const selected = Object.hasOwn(selections, key) ? selections[key] : null;
      if (selected !== null) {
        if (typeof selected !== 'number' || !Number.isInteger(selected) || options[selected] == null) throw badRequest('选项不在公开范围');
        state[key] = filter.options![selected]!;
      } else if (filter.value && !usable(filter.value)) {
        state[key] = null;
      }
      controls.push({ id: key, parentId: filter.parentId ?? null, label: filter.label, options, selected: typeof selected === 'number' ? selected : null });
    }
    const result = dashboardData(db, dashboard, state);
    const cards = widgets.map(w => {
      if (!w || ['text', 'pivot'].includes(w.type)) throw closed('target_gone');
      const item = result.find(r => r.id === w.id);
      if (item?.needsValue) return { title: w.title, rows: [] };
      const data = item?.data;
      if (!isObject(data)) throw closed('target_gone');
      const rows: {label:string;value:number|string|null;formatIndex?:number}[] = [];
      if (w.type === 'table' || w.type === 'scatter') {
        const source = w.source as TableSource;
        const fields = liveFields(db, source.tableId).filter((field) => !policyOf(db, source.tableId)?.hiddenFieldIds.includes(field.id));
        const ids = source.fieldIds ?? [];
        if (ids.length === 0 || ids.length > 40) throw badRequest('须明确选择要公开的列');
        const columns = ids.map((id) => {
          const field = fields.find((f) => f.id === id);
          if (!field || (!PUBLISHABLE_TYPES.has(field.type) && !(w.type === 'scatter' && summaryFnsForField(field).includes('sum')))) throw closed('columns_hidden');
          return field;
        });
        const names = columns.map((field) => field.name);
        const records = Array.isArray(data.records) ? data.records as RecordItem[] : [];
        if (w.type === 'scatter') {
          const points = records.flatMap((record) => {
            const x = cellValueOf(record, columns[0]!);
            const y = cellValueOf(record, columns[1]!);
            return typeof x === 'number' && typeof y === 'number' ? [[x, y]] : [];
          });
          return { title: w.title, rows, scatter: { columns: names, points, total: data.total } };
        }
        const cells = records.map((record) => columns.map((field) => displayText(field, cellValueOf(record, field), 'Asia/Shanghai')));
        return { title: w.title, rows, table: { columns: names, cells, total: data.total } };
      }
      const source = w.source;
      if (!('aggregate' in source)) throw closed('target_gone');
      const table = tables.find((item) => item.id === source.tableId);
      const aggregates = [source.aggregate, ...('additionalAggregates' in source ? source.additionalAggregates ?? [] : [])];
      const numberFormats = aggregates.map((aggregate) => {
        if ('expr' in aggregate) return { format: 'formula' };
        const field = table?.fields.find((f) => f.id === aggregate.fieldId);
        if (!field) throw closed('columns_hidden');
        return aggregateNumberFormat(field, aggregate.fn, tables);
      });
      const add = (label:string,v:unknown, formatIndex = 0) => rows.push({
        label, value:typeof v==='number'||typeof v==='string'?v:null,
        ...(numberFormats.length > 1 ? { formatIndex } : {}),
      });
      if ('value' in data) add('指标',data.value);
      const groupFields = 'groupBy' in source ? [source.groupBy, ...(source.seriesBy ?? [])] : [];
      const labels = groupFields.map((g) => {
        const field = table?.fields.find((f) => f.id === g.fieldId);
        return field?.type === 'link' ? relatedLabel(link, field) : null;
      });
      const groupLabel = (part: Record<string, unknown>, i: number) => {
        const lookup = labels[i];
        if (lookup && part.key != null) return lookup(part.key)?.trim() || '关联记录不可用';
        return String(part.label ?? (i === 0 ? '未分类' : '未填写'));
      };
      for (const series of [data,...(Array.isArray(data.series)?data.series:[])]) {
        if (!isObject(series) || !Array.isArray(series.points)) continue;
        const index = typeof series.aggregateIndex === 'number' ? series.aggregateIndex : 0;
        const prefix = typeof series.aggregateIndex === 'number' ? [`指标 ${index + 1}`] : [];
        if (Array.isArray(series.dimensions)) {
          series.dimensions.forEach((d, i) => { if (isObject(d)) prefix.push(groupLabel(d, i + 1)); });
        }
        for (const p of series.points) if (isObject(p)) add([...prefix, groupLabel(p, 0)].join(' · '), p.agg, index);
      }
      return {title:w.title, rows, ...(rows.length ? { numberFormats } : {})};
    });
    return controls.length ? { cards, controls } : { cards };
  }

  for (const kind of ['record','dashboard'] as const) {
    const path = '/'+kind+'s/:id/public-links';
    r.get(path, async (_req,res,params) => {
      requireAdmin(db);
      const items = [...db.publicShares.values()].filter(l => l.kind === kind && l.viewId === params.id && !l.revokedAt);
      sendJson(res,200,{items:items.map(l=>linkOut(db,l))});
    });
    r.post(path, async (_req,res,params,_query,body) => {
      const createdBy = requireAdmin(db);
      const input = isObject(body) ? body : {};
      const fieldIds = Array.isArray(input.fieldIds) ? input.fieldIds.map(String) : [];
      const filterIds = Array.isArray(input.filterIds) ? input.filterIds.map(String) : [];
      if (filterIds.length > 8 || new Set(filterIds).size !== filterIds.length || (kind === 'record' && filterIds.length)) throw badRequest('公开筛选不合法');
      if (!fieldIds.length || new Set(fieldIds).size !== fieldIds.length) throw badRequest('请选择不重复的公开项');
      const password = String(input.password ?? '');
      if (password && (password.length < 4 || password.length > 64)) throw badRequest('密码 4–64 个字符');
      const expiresAt = input.expiresAt == null ? null : String(input.expiresAt);
      if (expiresAt && !(Date.parse(expiresAt)>Date.now())) throw badRequest('有效期必须在未来');
      const token = newToken();
      const ts = nowIso(db.clock());
      const link: MockPublicLink = {
        id:uuid7(db.clock()), kind, viewId:params.id!, createdBy, fieldIds, filterIds, filter:null,
        tokenHash:sha256(token), passwordHash:password?sha256('pw:'+password):null,
        expiresAt, revokedAt:null, version:1, createdAt:ts, updatedAt:ts,
      };
      if (kind === 'dashboard') {
        const dashboard = requireDashboard(db, link.viewId);
        link.relatedPolicies = Object.fromEntries(liveTables(db, dashboard.baseId)
          .map((t) => [t.id, structuredClone(policyOf(db, t.id))]));
      }
      report(link);
      db.publicShares.set(link.id,link);
      sendJson(res,201,{id:link.id,token});
    });
  }
  r.get('/public/shares/report', async (req,res) => {
    const {link} = authorized(req);
    if (!link.kind) throw closed('target_gone');
    res.setHeader('Cache-Control','no-store');
    try { sendJson(res,200,identity.run(link.createdBy,()=>report(link))); }
    catch { throw closed('target_gone'); }
  });
  r.post('/public/shares/report', async (req, res, _params, _query, body) => {
    const { link } = authorized(req);
    if (link.kind !== 'dashboard' || !isObject(body)) throw closed('target_gone');
    res.setHeader('Cache-Control', 'no-store');
    try { sendJson(res, 200, identity.run(link.createdBy, () => report(link, body))); }
    catch { throw closed('target_gone'); }
  });

  // 预览只保存当前用户的订阅设置。后台定时任务由真实 worker 执行。
  const daily = new Map<string,unknown>();
  const subscriptionKey = (id:string) => requireAdmin(db)+'/'+requireDashboard(db,id).id;
  r.get('/dashboards/:id/daily', async (_req,res,params) => {
    sendJson(res,200,{subscription:daily.get(subscriptionKey(params.id!)) ?? null,issues:[]});
  });
  r.put('/dashboards/:id/daily', async (_req,res,params,_query,body) => {
    const key = subscriptionKey(params.id!);
    if (!isObject(body) || !Array.isArray(body.widgetIds) || !body.widgetIds.length) throw badRequest('请选择汇总组件');
    daily.set(key,body);
    sendNoContent(res);
  });

  r.get('/public/shares/meta', async (req, res) => {
    const { link, view, columns } = live(req);
    const summaries = Object.entries(view.type === 'grid' ? view.config.summaries ?? {} : {})
      .filter(([id, fn]) => columns.some((c) => c.id === id) && (fn === 'count' || fn === 'sum' || fn === 'avg' || fn === 'min' || fn === 'max' || fn === 'empty' || fn === 'distinct'))
      .map(([fieldId, fn]) => ({ fieldId, fn }));
    const publicOptions = (f: Field) => {
      if (!f.options) return null;
      if (f.type === 'singleSelect' || f.type === 'multiSelect') return { choices: f.options.choices };
      if (f.type === 'number' || f.type === 'autoNumber') return { precision: f.options.precision ?? 2, format: f.options.format ?? 'number', symbol: f.options.symbol, max: f.options.max };
      if (f.type === 'formula') return { resultType: f.options.resultType, display: f.options.display };
      return null;
    };
    sendJson(res, 200, {
      share: { id: link.id, kind: 'view', version: link.version, expiresAt: link.expiresAt },
      title: view.name,
      viewType: view.type,
      groupFieldId: view.type === 'kanban' ? view.config.groupFieldId : null,
      columns: columns.map((f) => ({ id: f.id, name: f.name, type: f.type, primary: !!f.isPrimary, options: publicOptions(f) })),
      summaries,
    });
  });

  r.post('/public/shares/events', async (req, res, _params, _query, body) => {
    const { link, view, columns } = live(req);
    if (view.type !== 'calendar') throw closed('target_gone');
    const input = isObject(body) ? body : {};
    const from = String(input.from ?? '');
    const to = String(input.to ?? '');
    if (![from, to].every((day) => /^\d{4}-\d{2}-\d{2}$/.test(day) && Number.isFinite(Date.parse(day))) ||
      Date.parse(to) - Date.parse(from) > 92 * 86400000 || to < from) throw badRequest('日期范围不合法');
    const timeZone = resolveTimeZone(input.timeZone);
    const startField = columns.find((field) => field.id === view.config.startFieldId)!;
    const endField = columns.find((field) => field.id === view.config.endFieldId) ?? null;
    const displayable = columns.filter((field) => PUBLISHABLE_TYPES.has(field.type));
    const titleFields = (view.config.titleFieldIds ?? []).flatMap((id) => displayable.filter((field) => field.id === id));
    const displayField = displayable.find((field) => field.id === view.config.displayFieldId) ?? displayable.find((field) => field.isPrimary) ?? displayable[0]!;
    const events = identity.run(link.createdBy, () => visibleRows(link, view, columns).flatMap(({ row, cells }) => {
      const event = eventOfRecord({ ...row, data: cells } as RecordItem, { startField, endField, primaryField: null, displayField, titleFields }, timeZone);
      if (!event || !eventInRange(event, from, to, timeZone)) return [];
      const { title, start, end, allDay } = event;
      return [{ title, start, end, allDay }];
    }));
    res.setHeader('Cache-Control', 'no-store');
    sendJson(res, 200, { events: events.slice(0, 1000), truncated: events.length > 1000 });
  });

  r.get('/public/shares/files/:id', async (req, res, params) => {
    const { link, view, columns } = live(req);
    const file = db.files.get(params.id!);
    if (view.type === 'calendar' || !file || file.deletedAt || file.tableId !== view.tableId || !file.attachedRecordId ||
      !identity.run(link.createdBy, () => visibleRows(link, view, columns).some(({ id, cells }) =>
        id === file.attachedRecordId && columns.some((field) => {
          const files = cells[field.id];
          return field.type === 'attachment' && Array.isArray(files) && files.some((entry) => isObject(entry) && entry.id === file.id);
        })))) throw notFound('附件');
    const content = file.mimeType === 'image/png' ? TINY_PNG : Buffer.from(`mock file: ${file.name}`);
    res.setHeader('Content-Type', 'application/octet-stream');
    res.setHeader('Content-Disposition', 'attachment');
    res.setHeader('Cache-Control', 'no-store');
    res.end(content);
  });

  r.post('/public/shares/rows', async (req, res, _params, _q, body) => {
    const { link, view, columns } = live(req);
    if (view.type === 'calendar') throw closed('target_gone');
    const input = isObject(body) ? body : {};
    for (const k of Object.keys(input)) {
      if (!['limit', 'cursor', 'filter', 'sort', 'timeZone'].includes(k)) throw badRequest(`公开分享不接受参数 ${k}`, { field: k });
    }
    const all = liveFields(db, view.tableId);
    if (input.filter !== undefined && input.filter !== null) {
      if (hasDynamicValue(input.filter as FilterGroup)) throw badRequest('筛选条件不合法', { field: 'filter' });
      const err = validateFilter(input.filter as FilterGroup, columns);
      if (err) throw new HttpError(400, err === 'FILTER_FIELD_UNKNOWN' ? 'FILTER_FIELD_UNKNOWN' : err, '公开分享只能按已公开的字段筛选', { field: 'filter' });
    }
    const sort = Array.isArray(input.sort) ? input.sort : [];
    for (const s of sort) {
      if (!isObject(s) || !columns.some((c) => c.id === s.fieldId)) throw new HttpError(400, 'SORT_FIELD_UNKNOWN', '公开分享只能按已公开的字段排序', { field: 'sort' });
    }
    let rows = identity.run(link.createdBy, () => visibleRows(link, view, columns));
    if (input.filter) {
      rows = rows.filter((r) => matchesFilter(r.row, input.filter as FilterGroup, { fields: all, userId: link.createdBy, timeZone: resolveTimeZone(input.timeZone), nowMs: Date.now() }));
    }
    const sortItems = sort.length ? sort.map((s) => ({ fieldId: String(s.fieldId), direction: s.direction === 'desc' ? 'desc' as const : 'asc' as const })) : (view.config.sort ?? []).filter((s) => columns.some((c) => c.id === s.fieldId));
    if (sortItems.length) {
      const plan = buildViewPlan({ ...view, config: { ...view.config, sort: sortItems } } as View, all);
      const sorted = sortEntries(rows.map((r) => ({ row: r.row as RecordRow })), plan);
      const byId = new Map(rows.map((r) => [r.id, r]));
      rows = sorted.map((e) => byId.get(e.row.id)!);
    }
    const limit = typeof input.limit === 'number' && Number.isInteger(input.limit) ? Math.min(Math.max(input.limit, 1), 1000) : 50;
    const cursor = typeof input.cursor === 'string' ? input.cursor : null;
    let offset = 0;
    if (cursor) {
      const m = new RegExp(`^s:${link.id}:${link.version}:(\\d+)$`).exec(cursor);
      if (!m) throw new HttpError(400, 'CURSOR_INVALID', '游标不属于这次分享，请从第一页重新开始');
      offset = Number(m[1]);
    }
    const pageRows = rows.slice(offset, offset + limit);
    sendJson(res, 200, {
      records: pageRows.map((r) => ({ id: r.id, cells: r.cells })),
      page: { limit, nextCursor: offset + limit < rows.length ? `s:${link.id}:${link.version}:${offset + limit}` : null, total: offset === 0 ? rows.length : null },
    });
  });

  r.post('/public/shares/stats', async (req, res, _params, _q, body) => {
    const { link, view, columns } = live(req);
    if (view.type === 'calendar') throw closed('target_gone');
    const input = isObject(body) ? body : {};
    for (const k of Object.keys(input)) {
      if (!['filter', 'timeZone'].includes(k)) throw badRequest(`公开分享不接受参数 ${k}`, { field: k });
    }
    const all = liveFields(db, view.tableId);
    if (input.filter !== undefined && input.filter !== null) {
      if (hasDynamicValue(input.filter as FilterGroup)) throw badRequest('筛选条件不合法', { field: 'filter' });
      const err = validateFilter(input.filter as FilterGroup, columns);
      if (err) throw new HttpError(400, err === 'FILTER_FIELD_UNKNOWN' ? 'FILTER_FIELD_UNKNOWN' : err, '公开分享只能按已公开的字段筛选', { field: 'filter' });
    }
    let rows = visibleRows(link, view, columns);
    if (input.filter) {
      rows = rows.filter((r) => matchesFilter(r.row, input.filter as FilterGroup, { fields: all, userId: link.createdBy, timeZone: resolveTimeZone(input.timeZone), nowMs: Date.now() }));
    }
    const aggregates = Object.entries(view.type === 'grid' ? view.config.summaries ?? {} : {})
      .filter(([id, fn]) => columns.some((c) => c.id === id) && typeof fn === 'string')
      .map(([fieldId, fn]) => ({ fieldId, fn: fn as never }));
    const values = aggregateAll(rows.map((r) => r.row as never), columns, aggregates);
    sendJson(res, 200, { items: aggregates.map((a, i) => ({ fieldId: a.fieldId, fn: a.fn, value: values[String(i)] ?? null })), count: rows.length });
  });
}
