import type { ImportPlan, ModelConnection, PlanConfig, PlanRow, PlanRowResult, PlanRun, Conditions } from '../src/api/importPlans.js';
import type { Field, RecordData } from '../src/api/types.js';
import { normalizeLinkIds } from '../src/shared/fieldMeta.js';
import { isDeleted, liveFields, liveRecords, type MockDb } from './db.js';
import { convert, creationPath, readSheets, resolveImportLinks, snapshotRecords, type MockImportJob } from './handlers-imports.js';
import { applyUpdate, createRecord, validatedNewData, validateWrite, type WriteContext } from './handlers-records.js';
import { migrateAutomation } from './handlers-automations.js';
import type { Router } from './router.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/** 开发用内存方案。模型调用需要真实服务，mock 中的模型步骤进入待核对。 */
interface Store {
  plans: Map<string, ImportPlan>;
  runs: Map<string, PlanRun>;
  rows: Map<string, PlanRow[]>;
  models: Map<string, ModelConnection>;
}
const stores = new WeakMap<MockDb, Store>();
function store(db: MockDb): Store {
  let s = stores.get(db);
  if (!s) {
    s = { plans: new Map(), runs: new Map(), rows: new Map(), models: new Map() };
    stores.set(db, s);
  }
  return s;
}
function requirePlan(s: Store, id: string): ImportPlan {
  const plan = s.plans.get(id);
  if (!plan) throw notFound('方案');
  return plan;
}
function requireRun(s: Store, id: string): PlanRun {
  const run = s.runs.get(id);
  if (!run) throw notFound('运行');
  return run;
}
export function conditions(c: Conditions, cells: Record<string, string>): boolean {
  if (!c.rules.length && !c.groups?.length) return true;
  const match = (r: Conditions['rules'][number]) => {
    const a = cells[r.field] ?? '', b = r.value;
    switch (r.op) {
      case 'equals': return a === b;
      case 'not_equals': return a !== b;
      case 'contains': return a.includes(b);
      case 'not_contains': return !a.includes(b);
      case 'starts_with': return a.startsWith(b);
      case 'empty': return !a.trim();
      case 'not_empty': return !!a.trim();
      case 'greater': return !!a.trim() && !!b.trim() && Number(a) > Number(b);
      case 'less': return !!a.trim() && !!b.trim() && Number(a) < Number(b);
      case 'regex': try { return new RegExp(b).test(a); } catch { return false; }
    }
  };
  const groups = c.groups ?? [];
  return c.any ? c.rules.some(match) || groups.some(g => conditions(g, cells)) : c.rules.every(match) && groups.every(g => conditions(g, cells));
}
function sources(c: PlanConfig): string[] {
  const produced = new Set<string>(), required = new Set<string>();
  const add = (key: string) => { if (key && !produced.has(key)) required.add(key); };
  for (const step of c.steps) {
    step.when?.rules.forEach((r) => add(r.field));
    if (step.type === 'rules') step.rules.forEach((r) => r.conditions.rules.forEach((x) => add(x.field)));
    else step.input.forEach(add);
    produced.add(step.output);
    if (step.type === 'llm' && step.source?.type === 'linked_records') step.source.parentOutputs.forEach((s) => produced.add(s));
  }
  c.mappings.forEach((m) => add(m.source));
  return [...required];
}
export function process(c: PlanConfig, cells: Record<string, string>): NonNullable<PlanRowResult['trace']> {
  const trace: NonNullable<PlanRowResult['trace']> = [];
  for (const step of c.steps) {
    const entry = { stepId: step.id, output: step.output, kind: step.type, state: 'success', rule: null as number | null };
    if (step.when && !conditions(step.when, cells)) { entry.state = 'skipped'; trace.push(entry); continue; }
    if (step.type === 'llm') throw new Error('内存 mock 不调用模型，请连接真实服务或手动填写分类');
    if (step.type === 'rules') {
      const index = step.rules.findIndex((r) => conditions(r.conditions, cells));
      const value = step.rules[index]?.value ?? step.fallback;
      entry.rule = index < 0 ? null : index + 1;
      entry.state = index >= 0 ? 'matched' : value != null ? 'fallback' : 'no_match';
      if (value != null) cells[step.output] = value;
      trace.push(entry);
      continue;
    }
    const vals = step.input.map((k) => cells[k] ?? ''), v = vals[0] ?? '';
    switch (step.action) {
      case 'constant': cells[step.output] = step.argument; break;
      case 'trim': cells[step.output] = v.trim(); break;
      case 'replace': cells[step.output] = v.replaceAll(step.argument, step.replacement); break;
      case 'join': cells[step.output] = vals.join(step.argument); break;
      case 'extract': cells[step.output] = new RegExp(step.argument).exec(v)?.[1] ?? new RegExp(step.argument).exec(v)?.[0] ?? ''; break;
      case 'number': if (!v.trim() || !Number.isFinite(Number(v.replaceAll(',', '')))) throw new Error('无法解析数字');
        cells[step.output] = String(Number(v.replaceAll(',', ''))); break;
      case 'date': if (Number.isNaN(Date.parse(v))) throw new Error('无法解析日期');
        cells[step.output] = new Date(v).toISOString().slice(0, 10); break;
    }
    trace.push(entry);
  }
  for (const step of c.steps) if (step.type === 'rules' && c.mappings.some((m) => m.source === step.output) && !cells[step.output]?.trim())
    throw new Error(`分类「${step.output}」没有命中，请核对`);
  return trace;
}
function dataOf(db: MockDb, cfg: PlanConfig, fields: Field[], cells: Record<string, string>) {
  const data: Record<string, unknown> = {};
  for (const m of cfg.mappings) {
    const f = fields.find((x) => x.id === m.fieldId);
    if (!f) throw new Error('映射字段不存在');
    const raw = f.type === 'singleLineText' || f.type === 'longText' ? cells[m.source] : cells[m.source]?.trim();
    if (!raw) continue;
    if (f.type === 'link') continue;
    const value = convert(f, raw, false, 'Asia/Shanghai', { choices: 0 });
    if ('error' in value) throw new Error(f.name + '：' + value.error);
    data[f.id] = value.value;
  }
  return validateWrite(fields, data, db);
}

const matchValue = (value: unknown) => typeof value === 'string' ? value.trim().toLowerCase() : value;
export const sameMatchValue = (a: unknown, b: unknown) => matchValue(a) === matchValue(b);
function matchesOf(db: MockDb, cfg: PlanConfig, data: Record<string, unknown>) {
  if (!cfg.matchGroups.length) return [];
  if (cfg.matchGroups.some((g) => !g.length || g.some((id) => data[id] == null || matchValue(data[id]) === ''))) throw new Error('匹配字段为空');
  return liveRecords(db, cfg.tableId).filter((r) => cfg.matchGroups.some((g) => g.every((id) => sameMatchValue(r.data[id], data[id]))));
}

// 只跟踪这行实际写入的关联及其上级。快照留在内存里，不发给页面。
const linkState = Symbol('linkState');
type PreviewResult = PlanRowResult & { [linkState]?: string };
function linkInputs(db: MockDb, fields: Field[], cfg: PlanConfig, cells: Record<string, string>, before?: RecordData) {
  const raws = new Map<string, string>();
  for (const { fieldId, source } of cfg.mappings) {
    if (before && !cfg.updateFields.includes(fieldId)) continue;
    const value = cells[source]?.trim();
    if (value && fields.some((f) => f.id === fieldId && f.type === 'link')) raws.set(fieldId, value);
  }
  const parents = new Map<string, string[]>();
  const options = new Map<string, Field['options']>();
  for (const id of raws.keys()) {
    let field = fields.find((f) => f.id === id);
    while (field && !options.has(field.id)) {
      options.set(field.id, field.options);
      if (before && !raws.has(field.id)) parents.set(field.id, normalizeLinkIds(before[field.id]) ?? []);
      const filter = field.options?.filter;
      if (!filter || !('sourceFieldId' in filter)) break;
      field = fields.find((f) => f.id === filter.sourceFieldId);
    }
  }
  const state = (planned: PlanRowResult['plannedLinks'], data: PlanRowResult['data']) => {
    if (!options.size) return undefined;
    const targets = new Map<string, Field['options']>();
    const checked = new Set<string>();
    for (const id of new Set(planned.map((p) => p.fieldId))) {
      const path = creationPath(db, fields, id);
      for (const [index, { sourceId, target }] of path.entries()) {
        targets.set(target.id, target.options);
        const next = path[index + 1], inherited = parents.get(sourceId);
        if (!next || !inherited || checked.has(sourceId)) continue;
        checked.add(sourceId);
        const filter = options.get(sourceId)?.filter;
        const upper = parents.get(next.sourceId) ?? normalizeLinkIds(data[next.sourceId]);
        if (!filter || !('sourceFieldId' in filter) || !upper?.length || !inherited.length || inherited.some((recordId) => {
          const refs = db.records.get(recordId)?.data[filter.targetFieldId];
          return isDeleted(db, recordId) || !Array.isArray(refs) || !refs.some((ref) => upper.includes(String(ref)));
        })) throw new Error('上级关联不符合筛选条件，请重新核对');
      }
    }
    return JSON.stringify([[...options], [...parents], [...targets]]);
  };
  return { raws, parents, state };
}

export function preview(db: MockDb, cfg: PlanConfig, cells: Record<string, string>, seen?: Set<string>): PreviewResult {
  const fields = liveFields(db, cfg.tableId);
  let saved;
  try {
    const data = dataOf(db, cfg, fields, cells);
    const matches = matchesOf(db, cfg, data);
    const hit = matches[0];
    const action = matches.length > 1 ? 'review' : hit ? cfg.onMatch : cfg.onMissing;
    const links = linkInputs(db, fields, cfg, cells, action === 'update' ? hit?.data : undefined);
    const planned: PlanRowResult['plannedLinks'] = [];
    if (links.raws.size) {
      if (cfg.createLinkedRecords) saved = snapshotRecords(db);
      const resolved = resolveImportLinks(db, fields, links.raws, cfg.createLinkedRecords,
        (fieldId, targetTableId, name) => planned.push({ fieldId, targetTableId, name }), {}, links.parents);
      for (const [id, ids] of resolved) data[id] = ids;
    }
    if (action === 'create') validatedNewData(fields, data, db);
    const result: PreviewResult = { [linkState]: links.state(planned, data), status: action === 'create' || action === 'update' ? 'ready' : action,
      action, reason: action === 'review' ? '请核对匹配结果' : action === 'skip' ? '按方案跳过' : null,
      cells: { ...cells }, data: { ...data }, matchData: { ...data },
      expected: hit && matches.length === 1 ? { id: hit.id, version: hit.version } : null,
      before: hit && matches.length === 1 ? { ...hit.data } : null, llmCalls: 0, plannedLinks: planned };
    if (action === 'update') for (const id of Object.keys(result.data)) if (!cfg.updateFields.includes(id)) delete result.data[id];
    // 同一组的完整键才比较，转换或匹配失败的行保留原来的核对原因。
    if (seen) {
      const keys = cfg.matchGroups.map((group, i) => JSON.stringify([i, ...group.map((id) => matchValue(data[id]))]));
      if (keys.some((key) => seen.has(key))) {
        result.status = 'review';
        result.action = 'review';
        result.reason = '文件内匹配键重复';
      }
      for (const key of keys) seen.add(key);
    }
    return result;
  } catch (e) {
    return { status: 'review', action: 'review', reason: e instanceof Error ? e.message : String(e), cells: { ...cells },
      data: {}, matchData: {}, expected: null, before: null, llmCalls: 0, plannedLinks: [] };
  } finally { saved?.rollback(); }
}
export function write(
  db: MockDb, run: Pick<PlanRun, 'id' | 'config' | 'status' | 'updatedAt'>, rows: PlanRow[],
  ctx: WriteContext = { bulkId: run.id, source: { importPlanRunId: run.id } },
): void {
  const cfg = run.config, fields = liveFields(db, cfg.tableId);
  for (const row of rows) {
    const r: PreviewResult | null = row.result;
    if (!r || r.status !== 'ready') continue;
    const saved = snapshotRecords(db);
    try {
      const hits = matchesOf(db, cfg, r.matchData);
      const hit = hits[0];
      if (r.action === 'update' ? hits.length !== 1 || !hit || hit.id !== r.expected?.id || hit.version !== r.expected.version : hits.length) {
        throw new Error('匹配记录已变化');
      }
      const links = linkInputs(db, fields, cfg, r.cells, hit?.data);
      if (links.state(r.plannedLinks, r.data) !== r[linkState]) throw new Error('关联配置或上级关联已变化，请重新核对');
      const data = { ...r.data };
      if (links.raws.size) {
        const resolved = resolveImportLinks(db, fields, links.raws, cfg.createLinkedRecords, undefined, ctx, links.parents, r);
        for (const [id, ids] of resolved) data[id] = ids;
      }
      if (hit) {
        applyUpdate(db, fields, hit, validateWrite(fields, data, db), ctx);
        r.status = 'updated';
      } else {
        createRecord(db, cfg.tableId, data, ctx);
        r.status = 'created';
      }
      saved.commit();
    } catch (e) {
      saved.rollback(); r.status = 'review'; r.action = 'review';
      r.reason = e instanceof Error ? e.message : String(e);
    }
  }
  run.status = rows.some((r) => r.result?.status === 'review') ? 'partial' : 'done';
  run.updatedAt = nowIso();
}
function checkConfig(db: MockDb, base: string, cfg: PlanConfig, publishing = false): void {
  if (!cfg || db.tables.get(cfg.tableId)?.baseId !== base) throw badRequest('请选择目标表');
  if (publishing && !cfg.mappings?.length) throw badRequest('请选择字段映射');
  const fields = liveFields(db, cfg.tableId);
  if (publishing && cfg.mappings.some((m) => !m.source.trim() || !fields.some((f) => f.id === m.fieldId))) throw badRequest('字段映射无效');
}
export function registerImportPlanRoutes(router: Router, db: MockDb): void {
  const s = store(db);
  router.get('/bases/:id/import-plans', async (_req, res, p) => {
    sendJson(res, 200, { items: [...s.plans.values()].filter((x) => x.baseId === p.id) });
  });
  router.post('/bases/:id/import-plans', async (_req, res, p, _q, body) => {
    if (!isObject(body)) throw badRequest('方案配置无效');
    const config = body.config as PlanConfig; checkConfig(db, p.id!, config);
    const plan: ImportPlan = { id: uuid7(db.clock()), baseId: p.id!, name: String(body.name), draft: config, published: null, version: 0, revision: 1 };
    s.plans.set(plan.id, plan); sendJson(res, 201, plan);
  });
  router.get('/import-plans/:id', async (_req, res, p) => sendJson(res, 200, requirePlan(s, p.id!)));
  router.post('/import-plans/:id/automation', async (_req, res, p) => {
    sendJson(res, 200, migrateAutomation(db, requirePlan(s, p.id!)));
  });
  router.patch('/import-plans/:id', async (_req, res, p, _q, body) => {
    const plan = requirePlan(s, p.id!);
    if (!isObject(body) || body.revision !== plan.revision) throw new HttpError(409, 'WRITE_CONFLICT', '方案已变化');
    const config = body.config as PlanConfig; checkConfig(db, plan.baseId, config);
    plan.name = String(body.name); plan.draft = config; plan.revision++;
    sendJson(res, 200, plan);
  });
  router.delete('/import-plans/:id', async (_req, res, p) => { requirePlan(s, p.id!); s.plans.delete(p.id!); sendNoContent(res); });
  router.post('/import-plans/:id/publish', async (_req, res, p, _q, body) => {
    const plan = requirePlan(s, p.id!);
    if (!isObject(body) || body.revision !== plan.revision) throw new HttpError(409, 'WRITE_CONFLICT', '方案已变化');
    checkConfig(db, plan.baseId, plan.draft, true);
    plan.published = structuredClone(plan.draft); plan.version++; plan.revision++; sendJson(res, 200, plan);
  });
  router.get('/import-plans/:id/runs', async (_req, res, p) => {
    requirePlan(s, p.id!); sendJson(res, 200, { items: [...s.runs.values()].filter((r) => r.planId === p.id).reverse() });
  });
  router.post('/import-plans/:id/runs', async (_req, res, p, _q, body) => {
    const plan = requirePlan(s, p.id!);
    if (!plan.published || !isObject(body)) throw badRequest('请先发布方案');
    const job = db.jobs.find((j) => j.id === body.importId && j.baseId === plan.baseId && j.status === 'analyzed') as MockImportJob | undefined;
    if (!job) throw notFound('上传任务');
    const sheet = readSheets(job, 20000).find((x) => x.index === body.sheet);
    if (!sheet) throw notFound('工作表');
    const cfg = structuredClone(plan.published);
    if (Array.isArray(body.mappings)) cfg.mappings = body.mappings as PlanConfig['mappings'];
    if (typeof body.createLinkedRecords === 'boolean') cfg.createLinkedRecords = body.createLinkedRecords;
    checkConfig(db, plan.baseId, cfg, true);
    const bindings = isObject(body.bindings) ? body.bindings : {};
    const seen = new Set<string>();
    const rows: PlanRow[] = sheet.rows.map((line) => {
      const original = Object.fromEntries(sheet.header.map((key, i) => [key, line.cells[i] ?? '']));
      const cells = { ...original };
      for (const key of sources(cfg)) {
        const column = typeof bindings[key] === 'string' ? bindings[key] as string : key;
        if (!sheet.header.includes(column)) throw badRequest('找不到来源列：' + key);
        cells[key] = original[column] ?? '';
      }
      const source = { ...cells };
      let result: PlanRowResult;
      try { const trace = process(cfg, cells); result = preview(db, cfg, cells, seen); result.trace = trace; }
      catch (e) { result = { status: 'review', action: 'review', reason: String(e instanceof Error ? e.message : e),
        cells, data: {}, matchData: {}, expected: null, before: null, llmCalls: 0, plannedLinks: [] }; }
      return { rowNumber: line.line, source, result };
    });
    const now = nowIso();
    const run: PlanRun = { id: uuid7(db.clock()), planId: plan.id, planVersion: plan.version, config: cfg,
      fileName: job.fileName, sheetName: sheet.name, status: 'review', error: null, createdAt: now, updatedAt: now, leaseUntil: null };
    if (cfg.executionMode === 'automatic' && !rows.some((r) => r.result?.status === 'review')) write(db, run, rows);
    s.runs.set(run.id, run); s.rows.set(run.id, rows);
    db.jobs = db.jobs.filter((j) => j.id !== job.id);
    sendJson(res, 202, run);
  });
  router.get('/import-plan-runs/:id', async (_req, res, p) => {
    const run = requireRun(s, p.id!), counts: Record<string, number> = {};
    for (const r of s.rows.get(run.id) ?? []) { const key = r.result?.status ?? 'pending'; counts[key] = (counts[key] ?? 0) + 1; }
    sendJson(res, 200, { run, counts });
  });
  router.get('/import-plan-runs/:id/rows', async (_req, res, p, q) => {
    const run = requireRun(s, p.id!);
    const items = (s.rows.get(run.id) ?? []).filter((r) => r.rowNumber > Number(q.get('after') ?? 0) &&
      (!q.get('status') || r.result?.status === q.get('status'))).slice(0, Math.min(200, Number(q.get('limit') ?? 100)));
    sendJson(res, 200, { items, next: items.at(-1)?.rowNumber ?? null });
  });
  router.patch('/import-plan-runs/:id/rows/:line', async (_req, res, p, _q, body) => {
    const run = requireRun(s, p.id!), row = s.rows.get(run.id)?.find((r) => r.rowNumber === Number(p.line));
    if (run.status !== 'review' || !row?.result || !['ready', 'review', 'skip'].includes(row.result.status) ||
        !isObject(body) || !isObject(body.cells)) throw badRequest('无法编辑此行');
    const cfg = { ...run.config };
    if (body.action === 'create') cfg.onMissing = 'create';
    if (body.action === 'update' && cfg.updateFields.length) cfg.onMatch = 'update';
    const result = preview(db, cfg, body.cells as Record<string, string>);
    result.trace = row.result?.trace?.map((entry) => (row.result?.cells[entry.output] !== result.cells[entry.output]
      ? { ...entry, state: 'manual', rule: null } : entry));
    if (body.action === 'skip') { result.status = 'skip'; result.action = 'skip'; result.reason = '手动跳过'; }
    else if (body.action && result.action !== body.action) throw badRequest(result.reason || '此行不允许该操作');
    row.result = result; sendJson(res, 200, result);
  });
  router.post('/import-plan-runs/:id/confirm', async (_req, res, p) => {
    const run = requireRun(s, p.id!), rows = s.rows.get(run.id) ?? [];
    if (run.status !== 'review' || rows.some((r) => r.result?.status === 'review')) throw badRequest('请先核对所有行');
    write(db, run, rows); sendJson(res, 202, run);
  });
  router.post('/import-plan-runs/:id/reopen', async (_req, res, p) => {
    const run = requireRun(s, p.id!); if (run.status !== 'partial') throw badRequest('运行无法重新核对');
    run.status = 'review'; sendJson(res, 200, run);
  });
  router.post('/import-plan-runs/:id/cancel', async (_req, res, p) => {
    const run = requireRun(s, p.id!); run.status = 'cancelled'; sendJson(res, 200, run);
  });
  router.post('/import-plan-runs/:id/resume', async () => { throw badRequest('内存运行无需恢复'); });
  router.get('/model-connections', async (_req, res) => sendJson(res, 200, { items: [...s.models.values()] }));
  const modelInput = (body: unknown, id: string): ModelConnection => {
    if (!isObject(body) || !body.name || !body.endpoint || !body.model) throw badRequest('模型连接配置无效');
    return { id, name: String(body.name), endpoint: String(body.endpoint), model: String(body.model) };
  };
  router.post('/model-connections', async (_req, res, _p, _q, body) => {
    const model = modelInput(body, uuid7(db.clock())); s.models.set(model.id, model); sendJson(res, 200, model);
  });
  router.patch('/model-connections/:id', async (_req, res, p, _q, body) => {
    if (!s.models.has(p.id!)) throw notFound('模型连接');
    const model = modelInput(body, p.id!); s.models.set(model.id, model); sendJson(res, 200, model);
  });
  router.post('/model-connections/:id/test', async () => { throw new HttpError(501, 'MOCK_UNAVAILABLE', '内存 mock 不调用模型，请连接真实服务'); });
}
