import type { DashboardFilter, DashboardFilterInput, DashboardFilterState, DashboardFilterValue } from '../src/api/types-m2-dash.js';
import { filterOptionKey, filterValueAllowed } from '../src/shared/dashboardFilters.js';
import { fieldValueType, isDateType, isSelectType } from '../src/shared/fieldMeta.js';
import { liveRecords, liveFields, liveTables, type MockDb } from './db.js';
import { identity, policyOf, withActors } from './permissions.js';
import { matchesFilter } from '../src/shared/filterEval.js';
import { requireDashboard, widgetsOf } from './dash-store.js';
import { badRequest, HttpError, notFound, nowIso, uuid7 } from './util.js';

const stores = new WeakMap<MockDb, Map<string, DashboardFilter>>();
function store(db: MockDb) {
  let s = stores.get(db);
  if (!s) { s = new Map(); stores.set(db, s); }
  return s;
}
export function filtersOf(db: MockDb, dashboardId: string) {
  return [...store(db).values()].filter((f) => f.dashboardId === dashboardId).sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}
export function requireFilter(db: MockDb, id: string) {
  const f = store(db).get(id);
  if (!f) throw notFound('仪表盘筛选');
  requireDashboard(db, f.dashboardId);
  return f;
}
function validate(db: MockDb, dashboardId: string, f: DashboardFilterInput & { parentId?: unknown }) {
  const dash = requireDashboard(db, dashboardId);
  if (f.parentId != null) {
    const list = filtersOf(db,dashboardId);
    let parent = f.parentId;
    let common = Object.keys(f.bindings);
    for (let depth=1; parent; depth++) {
      const p = list.find(v => v.id === parent);
      if (depth >= 3 || f.kind !== 'select' || p?.kind !== 'select' || ('id' in f && f.id === p.id)) throw badRequest('上级筛选无效或超过三级');
      common = common.filter(table => p.bindings[table]);
      if (!common.length) throw badRequest('需要共同绑定表');
      parent = p.parentId ?? '';
    }
  }
  if (!f.label?.trim() || f.label.trim().length > 100) throw badRequest('名称长度须为 1–100 字');
  if (!['date', 'select', 'timeGrain'].includes(f.kind)) throw badRequest('筛选类型不正确');
  if (!f.bindings || typeof f.bindings !== 'object' || (f.kind !== 'timeGrain' && !Object.keys(f.bindings).length))
    throw new HttpError(400, 'FILTER_BINDING_INVALID', '请选择要绑定的表和字段');
  const choices = new Set<string>();
  for (const [table, field] of Object.entries(f.bindings)) {
    const validTable = liveTables(db, dash.baseId).some((t) => t.id === table);
    const found = liveFields(db, table).find((x) => x.id === field);
    if (!validTable || !found || (f.kind === 'select' ? !isSelectType(found.type) : !isDateType(fieldValueType(found))))
      throw new HttpError(400, 'FILTER_BINDING_INVALID', '绑定字段不存在或类型不匹配');
    for (const c of found.options?.choices ?? []) choices.add(c.id);
  }
  if (!f.appliesTo || !['all', 'some'].includes(f.appliesTo.mode)) throw badRequest('作用范围不正确');
  if (f.appliesTo.mode === 'some') {
    const widgets = widgetsOf(db, dashboardId);
    if (!Array.isArray(f.appliesTo.widgetIds) || f.appliesTo.widgetIds.some((id) => !widgets.some((w) => w.id === id))) throw badRequest('组件不属于当前仪表盘');
  }
  const validateValue = (v: DashboardFilterValue | null) => {
    if (!v) return;
    if (f.kind === 'select' && (!('values' in v) || v.values.some((id) => !choices.has(id)))) throw badRequest('选项格式不正确');
    if (f.kind === 'timeGrain' && (!('grain' in v) || !['day', 'week', 'month', 'quarter', 'year'].includes(v.grain))) throw badRequest('粒度格式不正确');
    if (f.kind === 'date') {
      const valid = 'preset' in v ? ['today', 'yesterday', 'tomorrow', 'this_week', 'last_week', 'next_week', 'this_month', 'last_month', 'next_month', 'this_year', 'last_year'].includes(v.preset)
        : 'from' in v ? /^\d{4}-\d{2}-\d{2}$/.test(v.from) && /^\d{4}-\d{2}-\d{2}$/.test(v.to) && v.from <= v.to
        : 'direction' in v && ['last', 'next', 'this'].includes(v.direction) && Number.isInteger(v.count) && v.count >= 1 && v.count <= 1000
          && (v.direction !== 'this' || v.count === 1) && ['day', 'week', 'weekCalendar', 'month', 'monthCalendar', 'year', 'yearCalendar'].includes(v.unit)
          && ['today', 'lastDateInData', 'firstDateInData'].includes(v.anchor);
      if (!valid) throw badRequest('日期格式不正确');
    }
  };
  validateValue(f.value);
  if (f.options != null) {
    if (!Array.isArray(f.options) || !f.options.length || f.options.length > 500) throw badRequest('筛选选项格式不正确');
    const keys = new Set<string>();
    for (const option of f.options) {
      if (!option || (f.kind === 'select' && (!('values' in option) || option.values.length !== 1))) throw badRequest('筛选选项格式不正确');
      validateValue(option);
      const key = filterOptionKey(option);
      if (keys.has(key)) throw badRequest('筛选选项不能重复');
      keys.add(key);
    }
    if (!filterValueAllowed(f.kind, f.options, f.value)) throw badRequest('默认值不在筛选选项中');
  }
}
export function createFilter(db: MockDb, dashboardId: string, input: DashboardFilterInput): DashboardFilter {
  validate(db, dashboardId, input);
  const ts = nowIso(db.clock());
  const f: DashboardFilter = { ...input, label: input.label.trim(), id: uuid7(db.clock()), dashboardId, parentId: input.parentId ?? null,
    position: input.position ?? Math.max(0, ...filtersOf(db, dashboardId).map((x) => x.position)) + 1024, createdAt: ts, updatedAt: ts };
  store(db).set(f.id, f);
  return f;
}
export function patchFilter(db: MockDb, id: string, input: Partial<DashboardFilterInput>): DashboardFilter {
  const current = requireFilter(db, id);
  const next = { ...current, ...input, updatedAt: nowIso(db.clock()) };
  validate(db, current.dashboardId, next);
  next.label = next.label.trim();
  store(db).set(id, next);
  return next;
}
export function deleteFilter(db: MockDb, id: string) {
  if (filtersOf(db,requireFilter(db,id).dashboardId).some(f => f.parentId === id)) throw badRequest('请先解除子筛选绑定');
  store(db).delete(id);
}

export function decodeFilterState(encoded: string | null): DashboardFilterState {
  if (!encoded) return {};
  try {
    if (encoded.length > 32768) throw Error();
    const v: unknown = JSON.parse(Buffer.from(encoded, 'base64url').toString('utf8'));
    if (!v || typeof v !== 'object' || Array.isArray(v)) throw Error();
    return v as DashboardFilterState;
  } catch { throw badRequest('筛选状态格式不正确'); }
}

export function cascadeOptions(db:MockDb, dashboardId:string, state:DashboardFilterState) {
  const filters=filtersOf(db,dashboardId);
  const ids=(value:unknown):string[]=>Array.isArray(value)?value:typeof value==='string'?[value]:[];
  const choices=(f:DashboardFilter,table:string)=>liveFields(db,table).find(x=>x.id===f.bindings[table])?.options?.choices??[];
  const result:Record<string,string[]>={};
  for (const f of filters.filter(x=>x.parentId)) {
    const parents:DashboardFilter[]=[];
    for(let p=f.parentId;p;){const parent=requireFilter(db,p);parents.push(parent);p=parent.parentId;}
    const seen=new Set<string>();
    for(const [table,key] of Object.entries(f.bindings)){
      if(parents.some(p=>!p.bindings[table]))continue;
      const policy = policyOf(db, table);
      const fields = liveFields(db, table);
      if (policy?.hiddenFieldIds.some((id) => id === key || parents.some((p) => p.bindings[table] === id))) continue;
      for(const row of liveRecords(db,table)){
        if (policy && policy.rowMode !== 'all' && (policy.rowMode !== 'filter' || !policy.filter ||
          !matchesFilter(withActors(fields, row), policy.filter, { fields, timeZone: 'Asia/Shanghai', nowMs: db.clock(), userId: identity.getStore() }))) continue;
        if(!parents.every(p=>{
          const value=Object.hasOwn(state,p.id)?state[p.id]:p.value;
          if(!value||!('values' in value)||!value.values.length)return !p.required;
          const names=Object.keys(p.bindings).flatMap(t=>choices(p,t)).filter(c=>value.values.includes(c.id)).map(c=>c.name);
          return choices(p,table).some(c=>names.includes(c.name)&&ids(row.data[p.bindings[table]!]).includes(c.id));
        }))continue;
        for(const c of choices(f,table)) if(ids(row.data[key]).includes(c.id))seen.add(c.name);
      }
    }
    result[f.id]=Object.keys(f.bindings).flatMap(t=>choices(f,t)).filter(c=>seen.has(c.name)&&filterValueAllowed(f.kind,f.options,{values:[c.id]})).map(c=>c.id);
  }
  return result;
}
