import dayjs from 'dayjs';
import type { CellValue, Field, FilterGroup, RecordData, RecordItem } from '../src/api/types.js';
import type {
  Automation, AutomationInput, AutomationVariable, FindRecordsConfig, FlowGraph, HttpRequestConfig, Run, RunStatus, RunTrigger, SendNotificationConfig, Step, StepResult, Trigger, UpdateRecordConfig,
} from '../src/api/types-m3-automation.js';
import type { NotificationDeliveryStatus } from '../src/api/automations.js';
import { compileCanvas } from '../src/features/automation/canvasModel.js';
import type { ImportPlan, PlanConfig, PlanRow } from '../src/api/importPlans.js';
import { conditions as matchesConditions, process as processRows, preview as previewRow, sameMatchValue, write as writeRows } from './handlers-import-plans.js';
import { readSheets, type MockImportJob } from './handlers-imports.js';
import { matchesFilter } from '../src/shared/filterEval.js';
import { displayText, machineText } from '../src/shared/format.js';
import { assembleTable, isDeleted, liveRecords, liveFields, liveViews, type MockDb } from './db.js';
import { applyUpdate, createRecord, requireRecord, runQuery, validateWrite, type WriteContext } from './handlers-records.js';
import { allowPrivate, hostIsPrivate } from './handlers-webhooks.js';
import { nextRunHint } from '../src/shared/nextRun.js';
import { emitNotifications } from './live.js';
import type { Router } from './router.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/**
 * 合同 §4 自动化、§5 按钮点击的内存实现。
 * 真后端是「事件 → 扇出入队 → worker 认领后按顺序跑」，这里记录一写入就扇出，
 * 排上的运行 250ms 后跑：步骤真的改记录 / 查记录 / 发通知 / 发 HTTP 请求，
 * 以自动化的身份写（不再触发别的自动化，但照常扇出 Webhook）。
 */

interface Version {
  trigger: Trigger;
  steps: Step[];
  graph?: FlowGraph | null;
}

export interface StoredAutomation {
  id: string;
  baseId: string;
  tableId: string;
  liveTableId?: string;
  name: string;
  description: string | null;
  /** 编辑中的版本（接口返回的就是它） */
  cfg: Version;
  /** 已发布的版本（按它跑）；null = 还没发布 */
  live: Version | null;
  active: boolean;
  publishedAt: string | null;
  createdAt: string;
  updatedAt: string;
  deletedAt: string | null;
  lastRunAt: string | null;
  lastRunStatus: RunStatus | null;
}

export interface MockNotification {
  id: string;
  userId: string;
  baseId: string;
  automationId: string;
  runId: string;
  title: string;
  body: string | null;
  tableId: string | null;
  recordId: string | null;
  /** 来源（合同 API-M4 §6）；自动化的写 automation */
  kind: 'automation' | 'mention' | 'record_updated' | 'form_submitted' | 'import_finished' | 'export_ready';
  actor: { id: string | null; kind: string; name: string | null } | null;
  commentId: string | null;
  readAt: string | null;
  createdAt: string;
}

interface Store {
  automations: Map<string, StoredAutomation>;
  runs: Map<string, Run>;
  notifications: MockNotification[];
  deliveries: Map<string, NotificationDeliveryStatus[]>;
  flows: Map<string, MockFlow>;
}

type ReviewRow = PlanRow & { beforeSkip?: NonNullable<PlanRow['result']> };

interface MockFlow {
  data: Record<string, unknown>;
  checkpoint?: { index: number; version: Version; tableId: string; outputs: [string, unknown][]; rows: ReviewRow[]; plan: PlanConfig; approved: boolean };
}

interface Ctx {
  db: MockDb;
  baseId: string;
  runId: string;
  automationId: string;
  ctxTable: ReturnType<typeof assembleTable>;
  record: RecordItem | null;
  trigger: RunTrigger;
  outputs: Map<string, unknown>;
  now: string;
  triggerData: Record<string, unknown>;
  item: Record<string, unknown> | null;
}

const stores = new WeakMap<MockDb, Store>();
const storeOf = (db: MockDb): Store => {
  let s = stores.get(db);
  if (!s) {
    s = { automations: new Map(), runs: new Map(), notifications: [], deliveries: new Map(), flows: new Map() };
    stores.set(db, s);
  }
  return s;
};
function flowOf(db: MockDb, run: string): MockFlow {
  const flows = storeOf(db).flows;
  let flow = flows.get(run);
  if (!flow) { flow = { data: {} }; flows.set(run, flow); }
  return flow;
}

const KEY_PATTERN = /^[a-z][a-z0-9_]{0,31}$/;
const MAX_STEPS = 32;
const RECORD_TRIGGERS = ['record_created', 'record_updated', 'record_enters_condition', 'button_clicked'];
const STATUSES: readonly RunStatus[] = ['queued', 'running', 'review', 'success', 'failed'];
const DEFAULT_LIMIT = 50;
const MAX_LIMIT = 200;
const TIME_ZONE = 'Asia/Shanghai';
const USER = 'u-mock';
const RUN_DELAY_MS = 250;
const HTTP_TIMEOUT_MS = 10_000;
const MAX_BODY = 8192;
const COLORS = ['blue', 'green', 'red', 'yellow', 'purple', 'gray'];

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const now = (db: MockDb) => nowIso(db.clock());

/* ---------- 查找与校验 ---------- */

function autoOf(db: MockDb, id: string): StoredAutomation {
  const a = storeOf(db).automations.get(id);
  if (!a || a.deletedAt) throw notFound('自动化');
  return a;
}

function liveOf(db: MockDb, id: string): StoredAutomation {
  const a = autoOf(db, id);
  if (!a.live) throw new HttpError(409, 'AUTOMATION_NOT_PUBLISHED', '这个自动化还没发布：先发布，再运行');
  return a;
}

function requireBase(db: MockDb, id: string): void {
  if (!db.bases.has(id) || isDeleted(db, id)) throw notFound('数据空间');
}

/** 下一次定时 / 临近日期触发：mock 不真的按节拍跑，按线上的版本现算一个（已发布且已启用才有） */
function nextRunOf(db: MockDb, a: StoredAutomation): string | null {
  if (!a.active || !a.live) return null;
  return nextRunHint(a.live.trigger, dayjs(db.clock()))?.format('YYYY-MM-DDTHH:mm:ss.SSSZ') ?? null;
}

function publicOf(db: MockDb, a: StoredAutomation): Automation {
  return {
    id: a.id,
    baseId: a.baseId,
    tableId: a.tableId,
    name: a.name,
    description: a.description,
    trigger: a.cfg.trigger,
    steps: a.cfg.steps,
    graph: a.cfg.graph ?? null,
    active: a.active,
    publishedAt: a.publishedAt,
    hasDraft: a.live !== null && (!same(a.cfg, a.live) || a.tableId !== a.liveTableId),
    lastRunAt: a.lastRunAt,
    lastRunStatus: a.lastRunStatus,
    nextRunAt: nextRunOf(db, a),
    createdAt: a.createdAt,
    updatedAt: a.updatedAt,
  };
}

/** 内网地址默认拒绝，与 Webhook 同一个开关 */
function checkUrl(raw: unknown, field: string): string {
  const s = typeof raw === 'string' ? raw.trim() : '';
  let u: URL;
  try {
    u = new URL(s);
  } catch {
    throw badRequest('地址要是完整的 URL', { field });
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') throw badRequest('只支持 http / https', { field });
  if (hostIsPrivate(u.hostname) && !allowPrivate()) {
    throw new HttpError(422, 'WEBHOOK_TARGET_REJECTED', u.hostname + ' 是内网或本机地址，默认不请求。确需请求请在服务端设 MT_WEBHOOK_ALLOW_PRIVATE=true', { field, host: u.hostname });
  }
  return s;
}

function cleanInput(db: MockDb, baseId: string, body: unknown): AutomationInput {
  if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
  if (typeof body.tableId !== 'string' || !body.tableId) throw badRequest('要选触发表', { field: 'tableId' });
  const meta = db.tables.get(body.tableId);
  if (!meta || isDeleted(db, meta.id)) throw notFound('表');
  if (meta.baseId !== baseId) throw badRequest('表不在这个数据空间里', { field: 'tableId' });
  const name = typeof body.name === 'string' ? body.name.trim() : '';
  if (!name) throw badRequest('给这个自动化起个名字', { field: 'name' });
  if (!Array.isArray(body.steps) || body.steps.length === 0 || body.steps.length > MAX_STEPS) throw badRequest('要 1–' + MAX_STEPS + ' 个步骤', { field: 'steps' });
  const keys = new Set<string>();
  body.steps.forEach((s, i) => {
    if (!isObject(s) || typeof s.key !== 'string' || !KEY_PATTERN.test(s.key)) throw badRequest('键只能是小写字母、数字、下划线，以字母开头，最长 32', { field: 'steps[' + i + '].key' });
    if (keys.has(s.key)) throw badRequest('键「' + s.key + '」重复', { field: 'steps[' + i + '].key' });
    keys.add(s.key);
    if (!isObject(s.config)) throw badRequest('步骤缺 config', { field: 'steps[' + i + '].config' });
    if (s.type === 'http_request') checkUrl((s.config as unknown as HttpRequestConfig).url, 'steps[' + i + '].config.url');
  });
  if (!isObject(body.trigger) || typeof body.trigger.type !== 'string' || !isObject(body.trigger.config)) throw badRequest('触发器不合法', { field: 'trigger' });
  let steps = body.steps as unknown as Step[];
  let graph: FlowGraph | null = null;
  if (body.graph != null) {
    if (!isObject(body.graph) || !isObject(body.graph.positions) || !Array.isArray(body.graph.edges) ||
        Object.values(body.graph.positions).some((p) => !isObject(p) || typeof p.x !== 'number' || typeof p.y !== 'number' ||
          !Number.isFinite(p.x) || !Number.isFinite(p.y) || Math.abs(p.x) > 100000 || Math.abs(p.y) > 100000) ||
        body.graph.edges.some((e) => !isObject(e) || typeof e.source !== 'string' || typeof e.target !== 'string'))
      throw badRequest('画布数据无效', { field: 'graph' });
    graph = body.graph as unknown as FlowGraph;
    const compiled = compileCanvas(graph, steps);
    if (compiled.error) throw badRequest(compiled.error, { field: 'graph' });
    steps = compiled.steps;
  }
  return {
    tableId: meta.id,
    name,
    description: typeof body.description === 'string' ? body.description : null,
    trigger: body.trigger as unknown as Trigger,
    steps, graph,
  };
}

/** 按钮字段绑定的自动化必须是同一个数据空间里没删的 */
export function checkButtonAutomation(db: MockDb, tableId: string, automationId: unknown): void {
  if (automationId === undefined || automationId === null) return;
  const meta = db.tables.get(tableId);
  const a = typeof automationId === 'string' ? storeOf(db).automations.get(automationId) : undefined;
  if (!meta || !a || a.deletedAt || a.baseId !== meta.baseId) throw badRequest('自动化不存在，或者不在这个数据空间里', { field: 'options.automationId' });
}

export function softDeleteAutomationsOfTable(db: MockDb, tableId: string): void {
  const ts = now(db);
  for (const a of storeOf(db).automations.values()) if (!a.deletedAt && a.tableId === tableId) a.deletedAt = ts;
}

/* ---------- 运行 ---------- */

function triggerOf(t: Trigger, opts: { recordId: string | null; manual: boolean }, db: MockDb): RunTrigger {
  const c = t.config as unknown as Record<string, unknown>;
  const scheduled = t.type === 'schedule' || t.type === 'relative_date';
  return {
    type: t.type,
    recordId: opts.recordId,
    fieldId: t.type === 'button_clicked' ? String(c.fieldId) : null,
    time: scheduled ? now(db) : null,
    date: t.type === 'relative_date' ? now(db).slice(0, 10) : null,
    viewId: t.type === 'form_submitted' ? String(c.viewId) : null,
    manual: opts.manual,
  };
}

function syncLast(db: MockDb, a: StoredAutomation): void {
  let latest: Run | null = null;
  for (const run of storeOf(db).runs.values()) {
    if (run.automationId !== a.id) continue;
    if (!latest || run.createdAt > latest.createdAt || (run.createdAt === latest.createdAt && run.id > latest.id)) latest = run;
  }
  a.lastRunAt = latest?.createdAt ?? null;
  a.lastRunStatus = latest?.status ?? null;
}

function enqueue(db: MockDb, a: StoredAutomation, trigger: RunTrigger): Run {
  const run: Run = { id: uuid7(db.clock()), automationId: a.id, status: 'queued', trigger, steps: [], error: null, createdAt: now(db), startedAt: null, finishedAt: null };
  storeOf(db).runs.set(run.id, run);
  syncLast(db, a);
  setTimeout(() => void execute(db, a.id, run.id), RUN_DELAY_MS);
  return run;
}

/** 入站 Webhook 受理后入队（合同 API-M12 §5）：运行输入 {eventId, receiptNo, body} 先放进 flow.data，模板 {{trigger.body.*}} 从这里取 */
export function enqueueWebhook(db: MockDb, automationId: string, input: Record<string, unknown>): Run | null {
  const a = storeOf(db).automations.get(automationId);
  if (!a || a.deletedAt || !a.live) return null;
  const run = enqueue(db, a, triggerOf(a.live.trigger, { recordId: null, manual: false }, db));
  flowOf(db, run.id).data = structuredClone(input);
  return run;
}

const PLACEHOLDER = /\{\{([^{}]+)\}\}/g;
const NO = Symbol('missing');

/** 沿路径取值：对象按键、数组按下标；带 data 的记录对象里字段 id 也能直接写在记录下 */
function get(obj: unknown, path: string[]): unknown {
  let cur = obj;
  for (const seg of path) {
    if (cur === null || cur === undefined) return NO;
    if (Array.isArray(cur)) {
      cur = cur[Number(seg)];
      continue;
    }
    if (typeof cur === 'object') {
      const o = cur as Record<string, unknown>;
      if (seg in o) cur = o[seg];
      else if (o.data && typeof o.data === 'object' && seg in (o.data as object)) cur = (o.data as Record<string, unknown>)[seg];
      else return NO;
      continue;
    }
    return NO;
  }
  return cur;
}

function lookup(path: string, ctx: Ctx): unknown {
  const seg = path.trim().split('.');
  const head = seg[0]!;
  const rest = seg.slice(1);
  if (head === 'record') return ctx.record ? get(ctx.record, rest) : NO;
  if (head === 'item') return ctx.item ? get(ctx.item, rest) : NO;
  if (head === 'trigger') {
    const t = ctx.trigger as unknown as Record<string, unknown>;
    if (rest[0] === 'fieldId' || rest[0] === 'time' || rest[0] === 'date' || rest[0] === 'viewId') return t[rest[0]] ?? null;
    return get(ctx.triggerData, rest);
  }
  if (head === 'steps') {
    const out = ctx.outputs.get(rest[0]!);
    return out === undefined ? NO : get(out, rest.slice(1));
  }
  const f = ctx.ctxTable.fields.find((x) => x.id === head);
  if (!f || !ctx.record) return NO;
  return ctx.record.data[f.id] ?? null;
}

/** 把一段配置里的 {{vars.名}} 换成运行时填的值（深拷贝，不动原配置） */
function withVars<T>(v: T, vars: Record<string, string>): T {
  if (typeof v === 'string') {
    const whole = v.trim().match(/^\{\{\s*vars\.([^{}]+?)\s*\}\}$/);
    if (whole) return (vars[whole[1]!] ?? '') as unknown as T;
    return v.replace(/\{\{\s*vars\.([^{}]+?)\s*\}\}/g, (_, k: string) => vars[k] ?? '') as unknown as T;
  }
  if (Array.isArray(v)) return v.map((x) => withVars(x, vars)) as unknown as T;
  if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v as Record<string, unknown>).map(([k, x]) => [k, withVars(x, vars)])) as unknown as T;
  return v;
}

/** 和真后端一致：模板换出来的值是文本，按字段类型转回查询要的形状；列表算子用逗号拆 */
function coerceFilter(fields: Field[], filter: FilterGroup | null): FilterGroup | null {
  if (!filter) return null;
  const coerce = (f: Field | undefined, raw: string): unknown => {
    if (f?.type === 'number' || f?.type === 'autoNumber') {
      const n = Number(raw);
      if (raw.trim() === '' || !Number.isFinite(n)) throw new Error('字段「' + f.name + '」要比较数字，取到的是「' + raw + '」');
      return n;
    }
    if (f?.type === 'checkbox') {
      if (['true', '1', '是', '已勾选'].includes(raw.trim())) return true;
      if (['false', '0', '否', '未勾选'].includes(raw.trim())) return false;
      throw new Error('字段「' + f.name + '」要勾选状态，取到的是「' + raw + '」');
    }
    return raw.trim();
  };
  const walk = (group: FilterGroup): FilterGroup => ({
    ...group,
    children: group.children.map((node) => {
      if ('children' in node) return walk(node);
      const f = fields.find((x) => x.id === node.fieldId);
      const list = node.op === 'in' || node.op === 'not_in' || node.op === 'contains_all' || node.op === 'not_contains_all';
      const fix = (v: unknown) => {
        if (typeof v !== 'string') return v;
        if (!v.trim()) throw new Error('字段「' + (f?.name ?? node.fieldId) + '」的筛选值为空，请检查引用的变量或步骤输出');
        const parts = list ? v.split(/[,，]/).map((s) => s.trim()).filter(Boolean) : [v];
        return list ? parts.map((p) => coerce(f, p)) : coerce(f, parts[0]!);
      };
      return { ...node, value: fix(node.value), value2: fix(node.value2) };
    }),
  });
  return walk(filter);
}

const toText = (v: unknown): string => {
  if (v === null || v === undefined) return '';
  if (Array.isArray(v)) return v.map(toText).join(',');
  if (typeof v === 'object') return JSON.stringify(v);
  return String(v);
};

/** 模板：整个值恰是一个占位符 → 原样取值保留类型；混在文字里 → 显示文本 */
function resolve(v: unknown, ctx: Ctx): unknown {
  if (typeof v === 'string') {
    const names = [...v.matchAll(PLACEHOLDER)].map((m) => m[1]!);
    if (names.length === 0) return v;
    const whole = v.match(/^\{\{([^{}]+)\}\}$/);
    if (whole) {
      const got = lookup(whole[1]!, ctx);
      if (got === NO) throw new Error('取不到 {{' + whole[1]!.trim() + '}} 的值');
      return got;
    }
    return v.replace(PLACEHOLDER, (_m, name: string) => {
      const got = lookup(name, ctx);
      if (got === NO) throw new Error('取不到 {{' + name.trim() + '}} 的值');
      return toText(got);
    });
  }
  if (Array.isArray(v)) return v.map((x) => resolve(x, ctx));
  if (v && typeof v === 'object') {
    const out: Record<string, unknown> = {};
    for (const [k, x] of Object.entries(v)) out[k] = resolve(x, ctx);
    return out;
  }
  return v;
}

/** 更新哪些记录：触发记录 / 指定记录 / 前面某步的产出——查询步骤的每一条（0 条也算成功），新建步骤建出的那条（旧语义） */
function targetIds(target: UpdateRecordConfig['target'], ctx: Ctx): string[] {
  if (target.kind === 'trigger') {
    if (!ctx.record) throw new Error('触发记录已删除');
    return [ctx.record.id];
  }
  if (target.kind === 'record') return [toText(resolve(target.recordId, ctx))];
  const out = ctx.outputs.get(target.stepKey) as { records?: { id: string }[]; recordId?: string } | undefined;
  if (Array.isArray(out?.records)) return out.records.map((r) => String(r.id));
  if (out?.recordId) return [String(out.recordId)];
  throw new Error('步骤「' + target.stepKey + '」不是查询或新建记录，没有记录可更新');
}

function automationWrite({ automationId, runId }: Ctx): WriteContext {
  return { actorKind: 'automation', source: { automationId, runId } };
}

async function runStep(step: Step, ctx: Ctx, stepPath = step.key): Promise<{ output: unknown; detail: unknown }> {
  const db = ctx.db;
  switch (step.type) {
    case 'branch': {
      const c = step.config;
      let record: RecordItem | null = null;
      if (c.source.kind === 'trigger') record = ctx.record;
      else if (c.source.kind === 'item') record = ctx.item as unknown as RecordItem | null;
      else {
        const found = ctx.outputs.get(c.source.stepKey) as { records?: RecordItem[] } | undefined;
        record = found?.records?.[c.source.index] ?? null;
      }
      if (!record) throw new Error('分支来源记录不存在');
      const meta = db.tables.get(record.tableId);
      if (!meta) throw new Error('分支来源表已删除');
      const fields = liveFields(db, meta.id);
      const filter = coerceFilter(fields, resolve(c.condition, ctx) as FilterGroup);
      const result = runQuery(db, { tableId: meta.id, saved: { filter: null, sort: [] } }, { filter, sort: [], limit: 100, timeZone: TIME_ZONE });
      const matched = result.records.some((r) => r.id === record!.id);
      const children = matched ? c.thenSteps : c.elseSteps;
      const saved = new Map(ctx.outputs);
      let count = 0;
      for (const child of children) {
        const result = await runStep(child, ctx, `${stepPath}/${child.key}`);
        ctx.outputs.set(child.key, result.output);
        count += 1;
      }
      ctx.outputs = saved;
      return { output: { matched, steps: count }, detail: { matched, steps: count } };
    }
    case 'loop': {
      const found = ctx.outputs.get(step.config.findStepKey) as { records?: RecordItem[] } | undefined;
      const rows = found?.records ?? [];
      if (rows.length > 100) throw new Error('循环查询结果不能超过 100 行');
      const saved = new Map(ctx.outputs);
      const previous = ctx.item;
      for (const [index, record] of rows.entries()) {
        ctx.item = { ...record, ...record.data, index };
        for (const child of step.config.steps) {
          const result = await runStep(child, ctx, `${stepPath}/${index}/${child.key}`);
          ctx.outputs.set(child.key, result.output);
        }
        ctx.outputs = new Map(saved);
      }
      ctx.item = previous;
      return { output: { processed: rows.length }, detail: { processed: rows.length } };
    }
    case 'process_data':
    case 'filter_data':
    case 'join_data':
    case 'deduplicate':
    case 'drop_columns':
    case 'import_records':
      throw new Error('数据处理节点需要连接服务端运行');
    case 'update_record': {
      const c = step.config as UpdateRecordConfig;
      const meta = db.tables.get(c.tableId);
      if (!meta || isDeleted(db, meta.id)) throw new Error('目标表已删除');
      const fields = liveFields(db, meta.id);
      const ids = targetIds(c.target, ctx);
      const raw = resolve(c.fields, ctx) as RecordData;
      for (const key of Object.keys(raw)) if (!fields.some((f) => f.id === key)) throw new Error('字段 ' + key + ' 已删除');
      const clean = validateWrite(fields, raw, db);
      let updated = 0;
      for (const id of ids) {
        const row = db.records.get(id);
        if (!row || isDeleted(db, id)) throw new Error('目标记录已删除');
        applyUpdate(db, fields, row, clean, automationWrite(ctx));
        updated += 1;
      }
      return { output: { updated }, detail: { updated } };
    }
    case 'create_record': {
      const c = step.config;
      const meta = db.tables.get(c.tableId);
      if (!meta || isDeleted(db, meta.id)) throw new Error('目标表已删除');
      const fields = liveFields(db, meta.id);
      const raw = resolve(c.fields, ctx) as RecordData;
      for (const key of Object.keys(raw)) if (!fields.some((f) => f.id === key)) throw new Error('字段 ' + key + ' 已删除');
      const row = createRecord(db, meta.id, validateWrite(fields, raw, db), automationWrite(ctx));
      return { output: { recordId: row.id }, detail: null };
    }
    case 'find_records': {
      const c = step.config as FindRecordsConfig;
      const meta = db.tables.get(c.tableId);
      if (!meta || isDeleted(db, meta.id)) throw new Error('目标表已删除');
      const fields = liveFields(db, meta.id);
      const res = runQuery(db, { tableId: meta.id, saved: { filter: null, sort: [] } }, { filter: coerceFilter(fields, resolve(c.filter, ctx) as FilterGroup | null), sort: c.sort, limit: c.limit, timeZone: TIME_ZONE });
      const rows = res.records.map((r) => Object.fromEntries(fields.map((f) => [f.name, toText(r.data[f.id])])));
      return { output: { count: res.page.total ?? res.records.length, records: res.records, rows }, detail: { count: res.page.total ?? res.records.length } };
    }
    case 'ai_generate': throw new Error('生成步骤需要连接真实模型');
    case 'run_automation': {
      const target = storeOf(db).automations.get(step.config.automationId);
      const path = (ctx.triggerData.callPath as string[] | undefined) ?? [ctx.automationId];
      if (!target?.live || target.deletedAt || !target.active || target.baseId !== ctx.baseId || target.live.trigger.type !== 'manual') throw new Error('目标规则不可用');
      if (path.includes(target.id) || path.length >= 3) throw new Error('禁止循环调用或超过三层');
      const vars: Record<string,string> = {};
      for (const v of target.live.trigger.config.variables ?? []) {
        const text = toText(resolve(step.config.variables[v.key] ?? '', ctx)) || v.default || '';
        if (!text && v.required) throw new Error('请填写变量 ' + v.key);
        vars[v.key] = text;
      }
      const child = enqueue(db, target, triggerOf(target.live.trigger, { recordId: null, manual: false }, db));
      flowOf(db, child.id).data = { vars, callPath: [...path, target.id] };
      const output = { childRunId: child.id, automationId: target.id };
      return { output, detail: output };
    }
    case 'send_notification': {
      const c = step.config as SendNotificationConfig;
      const title = toText(resolve(c.title, ctx));
      if (!title) throw new Error('标题是空的');
      const body = c.body == null ? null : toText(resolve(c.body, ctx));
      const recordId = c.recordId == null ? null : toText(resolve(c.recordId, ctx));
      const row = recordId ? db.records.get(recordId) : undefined;
      const channels = c.channels ?? ['in_app'];
      const n: MockNotification | null = channels.includes('in_app') ? {
        id: uuid7(db.clock()),
        userId: c.to.kind === 'users' ? (c.to.userIds[0] ?? USER) : USER,
        baseId: ctx.baseId,
        automationId: ctx.automationId,
        runId: ctx.runId,
        title,
        body,
        tableId: row && !isDeleted(db, row.id) ? row.tableId : null,
        recordId: row && !isDeleted(db, row.id) ? recordId : null,
        kind: 'automation',
        actor: null,
        commentId: null,
        readAt: null,
        createdAt: ctx.now,
      } : null;
      if (n) storeOf(db).notifications.push(n);
      const externalChannels = channels.filter((channel) => channel !== 'in_app');
      if (externalChannels.length) {
        const deliveries = storeOf(db).deliveries.get(ctx.runId) ?? [];
        for (const channel of externalChannels) {
          const recipients = channel === 'email'
            ? (c.to.kind === 'users' ? c.to.userIds : [USER])
            : [channel];
          for (const recipientKey of recipients) deliveries.push({
            id: uuid7(db.clock()), stepPath, channel, recipientKey,
            status: 'failed', attempts: 1, error: '模拟外部渠道暂不可用', createdAt: ctx.now, finishedAt: ctx.now,
          });
        }
        storeOf(db).deliveries.set(ctx.runId, deliveries);
      }
      if (n) emitNotifications(db);
      return { output: { notificationId: n?.id ?? null, queued: externalChannels.length }, detail: { notified: n ? 1 : 0, queued: externalChannels.length } };
    }
    case 'http_request': {
      const c = step.config as HttpRequestConfig;
      const url = toText(resolve(c.url, ctx));
      checkUrl(url, 'url');
      const headers: Record<string, string> = {};
      for (const [k, v] of Object.entries(resolve(c.headers ?? {}, ctx) as Record<string, unknown>)) headers[k] = toText(v);
      const body = c.body == null || c.body === '' ? undefined : toText(resolve(c.body, ctx));
      if (body !== undefined && !Object.keys(headers).some((k) => k.toLowerCase() === 'content-type')) headers['content-type'] = 'application/json';
      headers['user-agent'] = headers['user-agent'] ?? 'mtable/mock';
      const ctrl = new AbortController();
      const timer = setTimeout(() => ctrl.abort(), HTTP_TIMEOUT_MS);
      let host = '';
      try {
        host = new URL(url).host;
        const resp = await fetch(url, { method: c.method, headers, body, redirect: 'manual', signal: ctrl.signal });
        const text = (await resp.text()).slice(0, MAX_BODY);
        if (resp.status < 200 || resp.status >= 300) throw new Error('目标返回 ' + resp.status);
        const outHeaders: Record<string, string> = {};
        resp.headers.forEach((v, k) => {
          outHeaders[k] = v;
        });
        return { output: { status: resp.status, body: text, headers: outHeaders }, detail: { status: resp.status } };
      } catch (err) {
        if (err instanceof Error && err.message.startsWith('目标返回')) throw err;
        throw new Error('连不上 ' + host + '：' + (err instanceof Error ? err.name : '未知错误'));
      } finally {
        clearTimeout(timer);
      }
    }
  }
}

async function execute(db: MockDb, automationId: string, runId: string): Promise<void> {
  const s = storeOf(db);
  const a = s.automations.get(automationId);
  const run = s.runs.get(runId);
  if (!run || run.status !== 'queued') return;
  const ts = now(db);
  run.startedAt = ts;
  if (!a || a.deletedAt || !a.live || (!a.active && !run.trigger.manual)) {
    run.status = 'failed';
    run.error = { step: '', message: '自动化已停用、取消发布或删除，这次没有跑' };
    run.finishedAt = ts;
    if (a) syncLast(db, a);
    return;
  }
  run.status = 'running';
  const flow = flowOf(db, runId);
  const version = flow.checkpoint?.version ?? a.live;
  const tableId = flow.checkpoint?.tableId ?? a.liveTableId ?? a.tableId;
  // 入站 Webhook：可选字段没传时以 null 填进 trigger.body，模板取到的是空值而不是「取不到」（合同 API-M12 §5）
  if (run.trigger.type === 'webhook_received' && isObject(flow.data.body)) {
    const declared = (version.trigger.config as unknown as { fields?: { name: string; required: boolean }[] }).fields ?? [];
    for (const f of declared) if (!f.required && !(f.name in flow.data.body)) (flow.data.body as Record<string, unknown>)[f.name] = null;
  }
  const vars = (flow.data.vars ?? {}) as Record<string, string>;
  const record = run.trigger.type === 'record_deleted' ? (flow.data.before as RecordItem | null) : (flow.data.after as RecordItem | undefined) ?? (run.trigger.recordId ? (db.records.get(run.trigger.recordId) ?? null) : null);
  const meta = db.tables.get(tableId);
  const ctxTable = assembleTable(db, meta!);
  if (!Array.isArray(flow.data.rows)) {
    flow.data.rows = record ? [Object.fromEntries(ctxTable.fields.map((f) => [f.name, toText(record.data[f.id])]))] : [];
    if (record && run.trigger.type !== 'record_deleted') flow.data.after = structuredClone(record);
  }
  const ctx: Ctx = {
    db,
    baseId: a.baseId,
    runId,
    automationId,
    ctxTable,
    record,
    trigger: run.trigger,
    outputs: new Map(flow.checkpoint?.approved ? flow.checkpoint.outputs : []),
    now: ts,
    triggerData: flow.data,
    item: null,
  };
  const gone = run.trigger.recordId !== null && !record;
  const start = flow.checkpoint?.approved ? flow.checkpoint.index : 0;
  const results: StepResult[] = flow.checkpoint?.approved ? run.steps.slice() : [];
  for (const [index, step] of version.steps.entries()) {
    if (index < start) continue;
    if (run.error || gone) {
      results.push({ key: step.key, type: step.type, status: 'skipped', ms: 0, error: null, detail: null });
      continue;
    }
    const t0 = Date.now();
    try {
      if (step.type === 'process_data' || step.type === 'filter_data' || step.type === 'join_data' || step.type === 'deduplicate' || step.type === 'drop_columns' || step.type === 'import_records') {
        const input = resolve(step.config.input, ctx);
        if (!Array.isArray(input) || input.some((r) => !isObject(r))) throw new Error('节点输入须为行数据');
        const upstreamKey = step.config.input.match(/^\{\{steps\.([a-z0-9_]+)\.rows\}\}$/)?.[1];
        const upstream = upstreamKey ? ctx.outputs.get(upstreamKey) as { errors?: Record<string, string> } | undefined : undefined;
        const errors = { ...(upstream?.errors ?? {}) };
        if (step.type === 'join_data' || step.type === 'deduplicate') {
          const c = withVars(step.config, vars);
          const join = step.type === 'join_data';
          type Row = Record<string,string>;
          const batch: Row[] = input.map(raw=>Object.fromEntries(Object.entries(raw).map(([k,v])=>[k,toText(v)])));
          const fields = c.tableId ? liveFields(db,c.tableId) : [];
          const source = c.tableId ? liveRecords(db,c.tableId).map(record=>Object.fromEntries(fields.map(f=>
            // 匹配键按原值口径比较（合同 F1）：数字不带货币 / 百分比等单位
            [f.id,machineText(f,record.data[f.id] ?? null,TIME_ZONE)]))) : batch;
          if (source.length > 20000) throw new Error('关联来源超过 20000 行');
          const key = (r:Row,cols:string[])=>{
            const values = cols.map(k=>r[k]?.trim());
            return values.every(Boolean) ? JSON.stringify(values) : '';
          };
          const index = new Map<string,Row|null>();
          if (join || c.tableId) source.forEach((r,i)=>{
            if ((!c.tableId && errors[String(i+1)]) || (c.candidates && !matchesConditions(c.candidates,r))) return;
            const k = key(r,c.sourceKeys);
            if (k) index.set(k,index.has(k)?null:r);
          });
          const rows:Row[] = [];
          const next:Record<string,string> = {};
          let matched = 0;
          batch.forEach((r,i)=>{
            let error = errors[String(i+1)];
            const row = {...r};
            if (!error && (!c.when || matchesConditions(c.when,r))) {
              const k = key(r,c.keys);
              const hit = index.get(k);
              if (!k) error='匹配列为空，请核对';
              else if (!join) {
                if (index.has(k)) return;
                index.set(k,r);
              } else if (hit) {
                for (const m of c.mappings) row[m.output]=hit[m.source] ?? '';
                matched++;
              } else if (hit === null) error='关联到多行，请核对';
              else if (c.reviewMissing) error='未找到关联行，请核对';
            }
            rows.push(row);
            if (error) next[String(rows.length)]=error;
          });
          const detail = {count:rows.length,matched,skipped:batch.length-rows.length};
          ctx.outputs.set(step.key,{...detail,rows,errors:next});
          results.push({key:step.key,type:step.type,status:'success',ms:Date.now()-t0,error:null,detail});
          continue;
        }
        if (step.type === 'filter_data' || step.type === 'drop_columns') {
          const rows: Record<string, string>[] = [];
          const nextErrors: Record<string, string> = {};
          input.forEach((raw, i) => {
            const cells = Object.fromEntries(Object.entries(raw as Record<string, unknown>).map(([k, v]) => [k, toText(v)]));
            const error = errors[String(i + 1)];
            if (step.type === 'filter_data' && !error && !matchesConditions(withVars(step.config.conditions, vars), cells)) return;
            if (step.type === 'drop_columns') step.config.columns.forEach((c) => delete cells[c]);
            rows.push(cells);
            if (error) nextErrors[String(rows.length)] = error;
          });
          ctx.outputs.set(step.key, { rows, count: rows.length, errors: nextErrors });
          results.push({ key: step.key, type: step.type, status: 'success', ms: Date.now() - t0, error: null, detail: { count: rows.length } });
          continue;
        }
        if (step.type === 'process_data') {
          const rows = input.map((raw, i) => {
            const cells = Object.fromEntries(Object.entries(raw as Record<string, unknown>).map(([k, v]) => [k, toText(v)]));
            // 节点里的操作按顺序执行，前面出错的行跳过
            for (const op of step.config.operations) {
              if (errors[String(i + 1)]) break;
              try {
                processRows({ steps: [withVars(op, vars)], mappings: [] } as unknown as PlanConfig, cells);
                if (op.type === 'rules' && !cells[op.output]?.trim() && !op.when) throw new Error('分类没有命中，请核对');
              } catch (e) {
                cells[op.output] ??= '';
                errors[String(i + 1)] = e instanceof Error ? e.message : String(e);
              }
            }
            return cells;
          });
          ctx.outputs.set(step.key, { rows, count: rows.length, errors });
          results.push({ key: step.key, type: step.type, status: 'success', ms: Date.now() - t0, error: null, detail: { count: rows.length } });
          continue;
        }
        const plan = { ...step.config.plan, createLinkedRecords: (flow.data.createLinkedRecords as Record<string, boolean> | undefined)?.[step.key] ?? step.config.plan.createLinkedRecords };
        const seen = new Set<string>();
        const rows: PlanRow[] = flow.checkpoint?.index === index && flow.checkpoint.approved
          ? flow.checkpoint.rows
          : input.map((raw, i) => {
            const cells = Object.fromEntries(Object.entries(raw as Record<string, unknown>).map(([k, v]) => [k, toText(v)]));
            const result = previewRow(db, plan, cells, seen);
            if (errors[String(i + 1)]) { result.status = 'review'; result.action = 'review'; result.reason = errors[String(i + 1)]!; }
            return { rowNumber: i + 1, source: cells, result };
          });
        if ((!flow.checkpoint?.approved || flow.checkpoint.index !== index) &&
            (plan.executionMode === 'confirm' || rows.some((r) => r.result?.status === 'review'))) {
          flow.checkpoint = { index, version, tableId, outputs: [...ctx.outputs], rows, plan, approved: false };
          run.steps = results; run.status = 'review'; run.finishedAt = null; syncLast(db, a); return;
        }
        writeRows(db, { id: run.id, config: plan, status: 'writing', updatedAt: ts }, rows, automationWrite(ctx));
        if (rows.some((r) => r.result?.status === 'review')) {
          flow.checkpoint = { index, version, tableId, outputs: [...ctx.outputs], rows, plan, approved: false };
          run.steps = results; run.status = 'review'; run.finishedAt = null; syncLast(db, a); return;
        }
        const created = rows.filter((r) => r.result?.status === 'created').length;
        const updated = rows.filter((r) => r.result?.status === 'updated').length;
        const skippedRows = rows.filter((r) => r.result?.status === 'skip')
          .map((r) => ({ number: r.rowNumber, reason: r.result?.reason }));
        const skipped = skippedRows.length;
        const written = rows.filter((r) => r.result?.status === 'created' || r.result?.status === 'updated');
        ctx.outputs.set(step.key, { rows: written.map((r) => r.result?.cells), created, updated, skipped, skippedRows });
        results.push({ key: step.key, type: step.type, status: 'success', ms: Date.now() - t0, error: null, detail: { created, updated, skipped } });
        continue;
      }
      const { output, detail } = await runStep(step, ctx, step.key);
      ctx.outputs.set(step.key, output);
      results.push({ key: step.key, type: step.type, status: 'success', ms: Date.now() - t0, error: null, detail });
    } catch (err) {
      const message = gone ? '触发记录已删除，这次没有跑' : err instanceof Error ? err.message : String(err);
      run.error = { step: step.key, message };
      results.push({ key: step.key, type: step.type, status: 'failed', ms: Date.now() - t0, error: message, detail: null });
    }
  }
  if (gone && !run.error) run.error = { step: '', message: '触发记录已删除，这次没有跑' };
  run.steps = results;
  run.status = run.error ? 'failed' : 'success';
  run.finishedAt = now(db);
  syncLast(db, a);
}

/* ---------- 事件扇出 ---------- */

const cond = (c: unknown, rec: RecordItem | null, evalCtx: { fields: Field[]; timeZone: string; nowMs: number }): boolean => {
  if (!c || !isObject(c) || !(c as { children?: unknown[] } | null)?.children?.length) return true;
  return rec ? matchesFilter(rec, c as unknown as FilterGroup, evalCtx) : false;
};

/** 记录写入之后：同表、已发布、启用中的自动化，触发器对得上就排一次运行 */
export function fanOutAutomations(
  db: MockDb,
  tableId: string,
  op: 'insert' | 'update' | 'delete',
  changedFieldIds: string[],
  before: RecordItem | null,
  after: RecordItem | null,
  actor: { actorKind?: string; source?: unknown } = {},
): void {
  // 系统级级联写（link 镜像 / 摘链，合同 D1/D4）同自动化写入一样不触发自动化
  const snapshot = op === 'delete' ? before : after;
  if (!snapshot || actor.actorKind === 'automation' || actor.actorKind === 'system') return;
  const evalCtx = { fields: liveFields(db, tableId), timeZone: TIME_ZONE, nowMs: Date.now() };
  const source = isObject(actor.source) ? actor.source : null;
  for (const a of storeOf(db).automations.values()) {
    if (a.deletedAt || !a.live || !a.active || (a.liveTableId ?? a.tableId) !== tableId) continue;
    const t = a.live.trigger;
    const c = t.config as unknown as Record<string, unknown>;
    let hit = false;
    if (t.type === 'record_created') hit = op === 'insert' && cond(c.condition, after, evalCtx);
    else if (t.type === 'record_deleted') hit = op === 'delete' && cond(c.condition, before, evalCtx);
    else if (t.type === 'record_updated') {
      const watch = Array.isArray(c.watchFieldIds) ? (c.watchFieldIds as string[]) : [];
      hit = op === 'update' && (watch.length === 0 || watch.some((id) => changedFieldIds.includes(id))) && cond(c.condition, after, evalCtx);
    } else if (t.type === 'record_enters_condition') hit = op === 'update' && cond(c.condition, after, evalCtx) && !cond(c.condition, before, evalCtx);
    else if (t.type === 'form_submitted') hit = op === 'insert' && (source as { formViewId?: unknown } | null)?.formViewId === c.viewId;
    if (hit) {
      const run = enqueue(db, a, triggerOf(t, { recordId: snapshot.id, manual: false }, db));
      flowOf(db, run.id).data = structuredClone({ before, after, changedFieldIds });
    }
  }
}

/** 以后 M3-D 的通知接口用 */
export function notificationsOf(db: MockDb): MockNotification[] {
  return storeOf(db).notifications;
}

/** 测试用：摸 automations / runs 存储（mock 的 store 收在模块私有 WeakMap 里） */
export function automationStoreOf(db: MockDb): { automations: Map<string, unknown>; runs: Map<string, unknown>; notifications: MockNotification[] } {
  return storeOf(db);
}

/** M3-D 的通知列表要带出自动化名；删了的为 null */
export function automationNameOf(db: MockDb, id: string): string | null {
  const a = storeOf(db).automations.get(id);
  return a && !a.deletedAt ? a.name : null;
}

/* ---------- 接口 ---------- */

function parseRunQuery(query: URLSearchParams): { limit: number; cursor: string | null; status: RunStatus | null } {
  for (const k of query.keys()) if (k !== 'limit' && k !== 'cursor' && k !== 'status') throw badRequest('不认识的查询参数：' + k);
  const limit = query.has('limit') ? Number(query.get('limit')) : DEFAULT_LIMIT;
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LIMIT) throw badRequest('limit 必须是 1–' + MAX_LIMIT + ' 的整数', { limit: query.get('limit') });
  const status = query.get('status');
  if (status !== null && !STATUSES.includes(status as RunStatus)) throw badRequest('status 只能是 queued / running / success / failed', { field: 'status' });
  const cursor = query.get('cursor');
  if (cursor !== null && !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z\.[0-9a-z-]+$/i.test(cursor)) throw badRequest('cursor 不合法', { field: 'cursor' });
  return { limit, cursor, status: status as RunStatus | null };
}

export function registerAutomationRoutes(r: Router, db: MockDb): void {
  r.get('/bases/:baseId/automations', async (_req, res, params) => {
    requireBase(db, params.baseId!);
    const items = [...storeOf(db).automations.values()]
      .filter((a) => a.baseId === params.baseId && !a.deletedAt)
      .sort((x, y) => x.createdAt.localeCompare(y.createdAt))
      .map((a) => publicOf(db, a));
    sendJson(res, 200, { items });
  });

  r.post('/bases/:baseId/automations', async (_req, res, params, _q, body) => {
    requireBase(db, params.baseId!);
    const input = cleanInput(db, params.baseId!, body);
    const a = storeAutomation(db, params.baseId!, input);
    sendJson(res, 201, publicOf(db, a));
  });

  r.get('/automations/:id', async (_req, res, params) => {
    sendJson(res, 200, publicOf(db, autoOf(db, params.id!)));
  });

  r.add('PUT', '/automations/:id', async (_req, res, params, _q, body) => {
    const a = autoOf(db, params.id!);
    const input = cleanInput(db, a.baseId, body);
    a.cfg = { trigger: input.trigger, steps: input.steps, graph: input.graph };
    a.tableId = input.tableId!;
    a.name = input.name;
    a.description = input.description ?? null;
    a.updatedAt = now(db);
    sendJson(res, 200, publicOf(db, a));
  });

  r.patch('/automations/:id', async (_req, res, params, _q, body) => {
    const a = autoOf(db, params.id!);
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    for (const k of Object.keys(body)) if (k !== 'name' && k !== 'description' && k !== 'active') throw badRequest('不认识的字段：' + k);
    if (body.name !== undefined) {
      const name = typeof body.name === 'string' ? body.name.trim() : '';
      if (!name) throw badRequest('给这个自动化起个名字', { field: 'name' });
      a.name = name;
    }
    if (body.description !== undefined) a.description = body.description === null || body.description === undefined ? null : String(body.description);
    if (body.active !== undefined) {
      if (typeof body.active !== 'boolean') throw badRequest('active 必须是布尔值');
      if (body.active && !a.live) throw new HttpError(409, 'AUTOMATION_NOT_PUBLISHED', '还没发布的自动化不能启用：先发布，再打开开关');
      a.active = body.active;
    }
    a.updatedAt = now(db);
    sendJson(res, 200, publicOf(db, a));
  });

  r.post('/automations/:id/publish', async (_req, res, params, _q, body) => {
    const a = autoOf(db, params.id!);
    if (body !== undefined && body !== null && (!isObject(body) || Object.keys(body).length > 0)) throw badRequest('发布不接受参数');
    for (const [i, s] of a.cfg.steps.entries()) if (s.type === 'http_request') checkUrl((s.config as unknown as HttpRequestConfig).url, 'steps[' + i + '].config.url');
    a.live = a.cfg;
    a.liveTableId = a.tableId;
    a.publishedAt = now(db);
    a.updatedAt = a.publishedAt;
    sendJson(res, 200, publicOf(db, a));
  });

  r.delete('/automations/:id/draft', async (_req, res, params) => {
    const a = autoOf(db, params.id!);
    if (a.live) {
      a.cfg = a.live;
      a.tableId = a.liveTableId ?? a.tableId;
      a.updatedAt = now(db);
    }
    sendJson(res, 200, publicOf(db, a));
  });

  r.delete('/automations/:id', async (_req, res, params) => {
    const a = autoOf(db, params.id!);
    a.deletedAt = now(db);
    sendNoContent(res);
  });

  r.post('/automations/:id/run', async (_req, res, params, _q, body) => {
    const a = liveOf(db, params.id!);
    if (body !== undefined && body !== null && !isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    const b = (body ?? {}) as Record<string, unknown>;
    for (const k of Object.keys(b)) if (!['recordId', 'importId', 'sheet', 'bindings', 'createLinkedRecords', 'vars'].includes(k)) throw badRequest('不认识的字段：' + k);
    const recordId = typeof b.recordId === 'string' && b.recordId ? b.recordId : null;
    if (b.recordId !== undefined && b.recordId !== null && !recordId) throw badRequest('recordId 必须是字符串', { field: 'recordId' });
    const live = a.live!;
    // 变量：必填的要有值（默认值可顶），没声明的名字不收
    const declared: AutomationVariable[] = live.trigger.type === 'manual' || live.trigger.type === 'file_uploaded' ? (live.trigger.config.variables ?? []) : [];
    const given = isObject(b.vars) ? b.vars as Record<string, string> : {};
    const vars: Record<string, string> = {};
    for (const v of declared) {
      const value = (given[v.key] ?? '').trim() || v.default?.trim() || '';
      if (value) vars[v.key] = value;
      else if (v.required) throw badRequest('请填写变量：' + v.key, { field: 'vars' });
    }
    for (const k of Object.keys(given)) if (!declared.some((v) => v.key === k)) throw badRequest('变量 ' + k + ' 没有在触发器里定义', { field: 'vars' });
    if (live.trigger.type === 'file_uploaded') {
      const job = db.jobs.find((j) => j.id === b.importId && j.jobType === 'import' && j.baseId === a.baseId) as MockImportJob | undefined;
      if (!job || job.status !== 'analyzed' || typeof b.sheet !== 'number') throw badRequest('请选择已上传的文件和工作表');
      const sheet = readSheets(job, 20_000).find((s) => s.index === b.sheet);
      if (!sheet) throw badRequest('工作表不存在');
      const bindings = isObject(b.bindings) ? b.bindings : {};
      const rows = sheet.rows.map((line) => {
        const cells: Record<string, string> = Object.fromEntries(sheet.header.map((name, i) => [name, line.cells[i] ?? '']));
        for (const [alias, col] of Object.entries(bindings)) {
          const i = sheet.header.indexOf(String(col));
          if (i < 0) throw badRequest('文件列绑定无效');
          cells[alias] = line.cells[i] ?? '';
        }
        return cells;
      });
      const run = enqueue(db, a, triggerOf(live.trigger, { recordId: null, manual: true }, db));
      flowOf(db, run.id).data = { fileName: job.fileName, sheetName: sheet.name, rows, createLinkedRecords: b.createLinkedRecords ?? {}, vars };
      db.jobs.splice(db.jobs.indexOf(job), 1);
      sendJson(res, 202, { runId: run.id });
      return;
    }
    if (b.importId !== undefined || b.sheet !== undefined || b.bindings !== undefined || b.createLinkedRecords !== undefined)
      throw badRequest('当前触发器不接受文件');
    if (live.trigger.type === 'record_deleted') throw badRequest('需要实际删除事件');
    const needs = RECORD_TRIGGERS.includes(live.trigger.type);
    if (needs && !recordId) throw badRequest('这个自动化由记录触发，要带上 recordId', { field: 'recordId' });
    if (!needs && recordId) throw badRequest('这个触发器不接受 recordId', { field: 'recordId' });
    if (recordId) requireRecord(db, recordId);
    const run = enqueue(db, a, triggerOf(live.trigger, { recordId, manual: true }, db));
    if (Object.keys(vars).length) flowOf(db, run.id).data.vars = vars;
    sendJson(res, 202, { runId: run.id });
  });

  r.get('/automations/:id/runs', async (_req, res, params, query) => {
    const a = autoOf(db, params.id!);
    const q = parseRunQuery(query);
    let runs = [...storeOf(db).runs.values()].filter((x) => x.automationId === a.id && (!q.status || x.status === q.status));
    runs.sort((x, y) => y.createdAt.localeCompare(x.createdAt) || y.id.localeCompare(x.id));
    if (q.cursor) {
      const dot = q.cursor.lastIndexOf('.');
      const at = q.cursor.slice(0, dot);
      const id = q.cursor.slice(dot + 1);
      runs = runs.filter((x) => x.createdAt < at || (x.createdAt === at && x.id < id));
    }
    const page = runs.slice(0, q.limit);
    sendJson(res, 200, { runs: page, nextCursor: runs.length > q.limit ? page.at(-1)!.createdAt + '.' + page.at(-1)!.id : null });
  });

  const runOf = (a: StoredAutomation, runId: string): Run => {
    const run = storeOf(db).runs.get(runId);
    if (!run || run.automationId !== a.id) throw notFound('运行');
    return run;
  };

  r.get('/automations/:id/runs/:runId', async (_req, res, params) => {
    sendJson(res, 200, runOf(autoOf(db, params.id!), params.runId!));
  });
  r.get('/automations/:id/runs/:runId/deliveries', async (_req, res, params) => {
    runOf(autoOf(db, params.id!), params.runId!);
    sendJson(res, 200, storeOf(db).deliveries.get(params.runId!) ?? []);
  });
  r.post('/automations/:id/runs/:runId/deliveries/:deliveryId/retry', async (_req, res, params) => {
    runOf(autoOf(db, params.id!), params.runId!);
    const delivery = storeOf(db).deliveries.get(params.runId!)?.find((row) => row.id === params.deliveryId);
    if (!delivery) throw notFound('通知投递');
    if (delivery.status !== 'failed') throw badRequest('只有失败的投递可以重试');
    delivery.status = 'queued';
    delivery.error = null;
    delivery.finishedAt = null;
    delivery.attempts = 0;
    setTimeout(() => {
      if (delivery.status !== 'queued') return;
      delivery.status = 'sent';
      delivery.attempts = 1;
      delivery.finishedAt = now(db);
    }, 300);
    sendJson(res, 202, { deliveryId: delivery.id });
  });

  const reviewOf = (automation: string, runId: string) => {
    const run = runOf(autoOf(db, automation), runId);
    const checkpoint = flowOf(db, runId).checkpoint;
    if (run.status !== 'review' || !checkpoint) throw badRequest('运行不在待确认状态');
    return { run, checkpoint };
  };
  const publicRow = (row: ReviewRow, plan: PlanConfig) => {
    const fields = liveFields(db, plan.tableId);
    const before = row.result?.before ?? {};
    const original = Object.fromEntries(plan.mappings.flatMap(({ source, fieldId }) => {
      const field = fields.find((f) => f.id === fieldId);
      return field && fieldId in before ? [[source, displayText(field, before[fieldId] as CellValue, TIME_ZONE)]] : [];
    }));
    return {
      number: row.rowNumber, cells: row.result?.cells ?? {}, data: row.result?.data ?? {},
      action: row.result?.action, status: row.result?.status, reason: row.result?.reason,
      before: original, plannedLinks: row.result?.plannedLinks ?? [], canUnskip: !!row.beforeSkip,
    };
  };
  r.get('/automations/:id/runs/:runId/preview', async (_req, res, params, query) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    const after = Number(query.get('after') ?? 0);
    const status = query.get('status');
    const q = (query.get('q') ?? '').trim().toLocaleLowerCase();
    const counts: Record<string, number> = {};
    for (const row of checkpoint.rows) {
      const key = row.result?.status ?? 'review';
      counts[key] = (counts[key] ?? 0) + 1;
    }
    const matched = checkpoint.rows.filter((r) =>
      (!status || status === 'all' || r.result?.status === status) &&
      (!q || JSON.stringify([r.source, r.result?.cells, r.result?.reason]).toLocaleLowerCase().includes(q)));
    const remaining = matched.filter((r) => r.rowNumber > after);
    const rows = remaining.slice(0, 100);
    const current = liveOf(db, params.id!);
    const previousVersion = checkpoint.tableId !== (current.liveTableId ?? current.tableId) ||
      !same(checkpoint.version.trigger, current.live!.trigger) || !same(checkpoint.version.steps, current.live!.steps);
    const step = checkpoint.version.steps[checkpoint.index]!;
    const schema = liveFields(db, checkpoint.plan.tableId);
    const columns = checkpoint.plan.mappings.map((m) => {
      const f = schema.find((field) => field.id === m.fieldId);
      const choices = (f?.options as { choices?: { name: string }[] } | null)?.choices;
      return { fieldId: m.fieldId, name: f?.name ?? m.fieldId, source: m.source, type: f?.type ?? null, options: choices?.map((c) => c.name) ?? [] };
    });
    sendJson(res, 200, { stepKey: step.key, stepName: step.name, tableId: checkpoint.plan.tableId, columns, previousVersion,
      rows: rows.map((row) => publicRow(row, checkpoint.plan)), counts, matched: matched.length,
      writeCounts: checkpoint.rows.filter((r) => r.result?.status === 'ready').reduce<Record<string, number>>((out, r) => { const key = r.result!.action; out[key] = (out[key] ?? 0) + 1; return out; }, {}),
      next: remaining.length > 100 ? rows.at(-1)!.rowNumber : null, canUpdate: checkpoint.plan.updateFields.length > 0 });
  });
  const validNumber = (n: unknown): n is number => typeof n === 'number' && Number.isInteger(n) && n >= 1 && n <= 20_000;
  const skip = (row: ReviewRow | undefined) => {
    if (!row?.result || !['ready', 'review'].includes(row.result.status)) return false;
    row.beforeSkip = row.result;
    row.result = { ...row.result, status: 'skip', action: 'skip', reason: '手动跳过' };
    return true;
  };
  // 静态 batch 路由要先于 :number 注册。
  r.post('/automations/:id/runs/:runId/preview/batch/skip', async (_req, res, params, _q, body) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    if (!isObject(body) || !Array.isArray(body.numbers) || !body.numbers.length || body.numbers.length > 1000 ||
        !body.numbers.every(validNumber)) throw badRequest('请选择 1 到 1000 个有效行号');
    const numbers = new Set(body.numbers);
    for (const row of checkpoint.rows) if (numbers.has(row.rowNumber)) skip(row);
    sendNoContent(res);
  });
  r.post('/automations/:id/runs/:runId/preview/:number/skip', async (_req, res, params) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    const number = Number(params.number);
    if (!validNumber(number)) throw badRequest('行号无效');
    if (!skip(checkpoint.rows.find((r) => r.rowNumber === number))) throw new HttpError(409, 'WRITE_CONFLICT', '该行无法跳过');
    sendNoContent(res);
  });
  r.post('/automations/:id/runs/:runId/preview/:number/unskip', async (_req, res, params) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    const row = checkpoint.rows.find((r) => r.rowNumber === Number(params.number));
    if (!row?.beforeSkip || row.result?.status !== 'skip') throw badRequest('这行不是手动跳过的，无法撤销');
    row.result = row.beforeSkip;
    delete row.beforeSkip;
    sendJson(res, 200, publicRow(row, checkpoint.plan));
  });
  r.post('/automations/:id/runs/:runId/preview/:number/retry', async (_req, _res, params) => {
    reviewOf(params.id!, params.runId!);
    throw badRequest('内存 mock 不调用模型，请连接真实服务或手动填写分类');
  });
  const editRows = (checkpoint: NonNullable<MockFlow['checkpoint']>, edits: unknown[]) => {
    if (!edits.length || edits.length > 200) throw badRequest('一次保存 1 到 200 行');
    const rows = checkpoint.rows.slice();
    const seen = new Set<number>();
    const resultRows = edits.map((edit) => {
      if (!isObject(edit) || !validNumber(edit.number) || !isObject(edit.cells) ||
          !Object.values(edit.cells).every((value) => typeof value === 'string')) throw badRequest('行数据无效');
      if (seen.has(edit.number)) throw badRequest('行号不能重复');
      seen.add(edit.number);
      const index = rows.findIndex((row) => row.rowNumber === edit.number);
      const row = rows[index];
      if (!row?.result || !['ready', 'review'].includes(row.result.status)) throw badRequest('该行无法编辑');
      const plan = { ...checkpoint.plan };
      if (edit.action === 'create') { plan.onMissing = 'create'; plan.onMatch = 'review'; }
      else if (edit.action === 'update' && plan.updateFields.length) { plan.onMissing = 'review'; plan.onMatch = 'update'; }
      else throw badRequest('请选择有效的写入方式');
      const result = previewRow(db, plan, edit.cells as Record<string, string>);
      if (result.status !== 'ready' || result.action !== edit.action) throw badRequest(result.reason || '行数据仍有冲突');
      if (plan.matchGroups.length && rows.some((other) => other !== row && other.result?.status !== 'skip' &&
          plan.matchGroups.some((group) => group.every((id) =>
            sameMatchValue(result.matchData[id], other.result?.matchData[id]))))) {
        throw badRequest('和文件里另一行的匹配键相同，不能都写入');
      }
      const accepted = { ...row, result };
      rows[index] = accepted;
      return publicRow(accepted, checkpoint.plan);
    });
    // 全部校验成功后才替换整批，失败时保留原预览和手动跳过的恢复信息。
    checkpoint.rows = rows;
    return resultRows;
  };
  r.patch('/automations/:id/runs/:runId/preview/batch', async (_req, res, params, _q, body) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    if (!isObject(body) || !Array.isArray(body.rows)) throw badRequest('行数据无效');
    sendJson(res, 200, { rows: editRows(checkpoint, body.rows) });
  });
  r.patch('/automations/:id/runs/:runId/preview/:number', async (_req, res, params, _q, body) => {
    const { checkpoint } = reviewOf(params.id!, params.runId!);
    if (!isObject(body)) throw badRequest('行数据无效');
    sendJson(res, 200, editRows(checkpoint, [{ ...body, number: Number(params.number) }])[0]);
  });
  r.post('/automations/:id/runs/:runId/approve', async (_req, res, params) => {
    const { run, checkpoint } = reviewOf(params.id!, params.runId!);
    if (checkpoint.rows.some((r) => r.result?.status === 'review')) throw badRequest('请先处理待核对行');
    checkpoint.approved = true;
    run.status = 'queued'; run.startedAt = null; run.finishedAt = null;
    setTimeout(() => void execute(db, params.id!, run.id), RUN_DELAY_MS);
    sendJson(res, 202, {});
  });

  r.post('/automations/:id/runs/:runId/rerun', async (_req, res, params) => {
    const a = liveOf(db, params.id!);
    const run = runOf(a, params.runId!);
    if (run.status === 'review') throw new HttpError(409, 'WRITE_CONFLICT', '请在原运行中核对并继续，避免重复写入');
    const next = enqueue(db, a, { ...run.trigger, manual: true });
    flowOf(db, next.id).data = structuredClone(flowOf(db, run.id).data);
    sendJson(res, 202, { runId: next.id });
  });

  r.post('/automations/:id/runs/:runId/resume', async (_req, res, params) => {
    const a = liveOf(db, params.id!);
    const run = runOf(a, params.runId!);
    if (run.status !== 'failed') throw new HttpError(409, 'WRITE_CONFLICT', '只有失败的运行可以续跑');
    run.status = 'queued';
    run.steps = [];
    run.error = null;
    run.finishedAt = null;
    setTimeout(() => void execute(db, params.id!, run.id), RUN_DELAY_MS);
    sendJson(res, 202, { runId: run.id });
  });

  r.post('/records/:recordId/buttons/:fieldId/click', async (_req, res, params, _q, body) => {
    if (body !== undefined && body !== null && (!isObject(body) || Object.keys(body).length > 0)) throw badRequest('点击不接受参数');
    const row = requireRecord(db, params.recordId!);
    const field = liveFields(db, row.tableId).find((f) => f.id === params.fieldId);
    if (!field) throw notFound('字段不存在，或者不属于这条记录所在的表');
    if (field.type !== 'button') throw badRequest('这个字段不是按钮', { field: 'fieldId' });
    const aid = field.options?.automationId;
    if (!aid) throw new HttpError(409, 'BUTTON_UNBOUND', '这个按钮还没有绑定自动化');
    const a = storeOf(db).automations.get(aid);
    const active = new HttpError(409, 'AUTOMATION_NOT_ACTIVE', !a || a.deletedAt ? '这个按钮绑定的自动化已被删除' : !a.live ? '这个按钮绑定的自动化还没发布' : '这个按钮绑定的自动化已停用');
    if (!a || a.deletedAt || !a.live || !a.active) throw active;
    const ts = now(db);
    const merged = [...storeOf(db).runs.values()].find(
      (x) => x.automationId === a.id && x.trigger.recordId === row.id && x.trigger.fieldId === field.id && x.status !== 'failed' && x.status !== 'success' && Date.parse(ts) - Date.parse(x.createdAt) < 1000,
    );
    if (merged) {
      sendJson(res, 202, { runId: merged.id, merged: true });
      return;
    }
    sendJson(res, 202, { runId: enqueue(db, a, triggerOf(a.live.trigger, { recordId: row.id, manual: false }, db)).id, merged: false });
  });
}

function storeAutomation(db: MockDb, baseId: string, input: AutomationInput): StoredAutomation {
  const ts = now(db);
  const a: StoredAutomation = {
    id: uuid7(db.clock()), baseId, tableId: input.tableId, name: input.name, description: input.description ?? null,
    cfg: { trigger: input.trigger, steps: input.steps, graph: input.graph }, live: null, active: false, publishedAt: null,
    createdAt: ts, updatedAt: ts, deletedAt: null, lastRunAt: null, lastRunStatus: null,
  };
  storeOf(db).automations.set(a.id, a);
  return a;
}

export function migrateAutomation(db: MockDb, plan: ImportPlan): Automation {
  const existing = plan.migratedAutomationId && storeOf(db).automations.get(plan.migratedAutomationId);
  if (existing && !existing.deletedAt) return publicOf(db, existing);
  const config = structuredClone(plan.draft);
  let input = '{{trigger.rows}}';
  const steps: Step[] = [];
  if (config.steps.length) {
    steps.push({ key: 'p1', name: null, type: 'process_data', config: { input, operations: config.steps } });
    input = '{{steps.p1.rows}}';
  }
  config.steps = [];
  steps.push({ key: 'import1', name: null, type: 'import_records', config: { input, plan: config } });
  const parsed = cleanInput(db, plan.baseId, { tableId: config.tableId, name: plan.name,
    trigger: { type: 'file_uploaded', config: {} }, steps });
  const a = storeAutomation(db, plan.baseId, parsed);
  plan.migratedAutomationId = a.id;
  return publicOf(db, a);
}

/** 侧栏「自动化」一节要的表列表（给别的 mock 复用） */
export function formViewsOf(db: MockDb, tableId: string) {
  return liveViews(db, tableId).filter((v) => v.type === 'form');
}

export const AUTOMATION_CONSTS = { MAX_STEPS, COLORS, RECORD_TRIGGERS };
