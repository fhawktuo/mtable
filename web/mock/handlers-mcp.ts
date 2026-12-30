import type { Field, FilterGroup, FilterNode, FilterOp, RecordData, RecordItem, SortItem } from '../src/api/types.js';
import type { MockKey, TableMeta } from './db.js';
import type { McpKeyCall } from '../src/api/mcp.js';
import { assembleTable, decorateField, deriveRecord, FIELD_TYPES, isDeleted, liveFields, liveTables, liveViews, viewVisibleToCurrentUser, toRecord, type MockDb } from './db.js';
import { cellValueOf } from '../src/shared/fieldMeta.js';
import { computeStats, isGranularity, isSummaryFn, summaryFnsForField } from '../src/shared/groupStats.js';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import { applyUpdate, assertLinkChanges, assertRequired, createRecord, runQuery, softDeleteRecord, validateWrite } from './handlers-records.js';
import { createFieldEntity, createTableFromInput, updateFieldFromInput, updateTableFromInput } from './handlers-schema.js';
import { emitMeta } from './live.js';
import type { Router } from './router.js';
import { HttpError, badRequest, isObject, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';

/**
 * mock 的 MCP（合同 API-M6 §1、§3.3）：POST /api/v1/mcp 一个入口，
 * JSON-RPC 2.0 无状态；key 只认 mock 里建出来的那几个，且每个 key 只作用在一个数据空间上。
 * 筛选只支持不嵌套的单层。
 */

const MAX_QUERY_LIMIT = 200;
const DEFAULT_QUERY_LIMIT = 50;
const MAX_WRITE_BATCH = 100;
const LATEST_PROTOCOL = '2026-07-28';
const PROTOCOLS = ['2025-06-18', '2025-11-25', '2026-07-28'];

const OPS: readonly FilterOp[] = [
  'eq', 'neq', 'ieq', 'nieq', 'contains', 'not_contains', 'starts_with', 'ends_with',
  'is_empty', 'is_not_empty', 'gt', 'gte', 'lt', 'lte', 'in', 'not_in',
  'is_between', 'is_within', 'is_checked', 'is_not_checked', 'contains_all', 'not_contains_all',
];
const NO_VALUE_OPS: readonly FilterOp[] = ['is_empty', 'is_not_empty', 'is_checked', 'is_not_checked'];

const TOOL_NAMES = [
  'getBaseInfo', 'listTables', 'getTableSchema', 'listViews', 'queryRecords', 'getRecord',
  'countRecords', 'aggregate', 'createRecords', 'updateRecords', 'deleteRecords',
  'createTable', 'updateTable', 'createField', 'updateField',
];
const WRITE_TOOLS = ['createRecords', 'updateRecords', 'deleteRecords', 'createTable', 'updateTable', 'createField', 'updateField'];
const OUTPUT_KEYS: Record<string, Record<string, string>> = {
  getBaseInfo: { base: 'object', tables: 'array' }, listTables: { tables: 'array' },
  getTableSchema: { table: 'object', fields: 'array', views: 'array' },
  createTable: { table: 'object', fields: 'array', views: 'array' }, updateTable: { table: 'object', fields: 'array', views: 'array' },
  listViews: { views: 'array' }, queryRecords: { records: 'array', page: 'object', truncated: 'boolean' },
  getRecord: { record: 'object' }, countRecords: { count: 'integer' }, aggregate: { groups: 'array' },
  createRecords: { created: 'array' }, updateRecords: { updated: 'array' }, deleteRecords: { deleted: 'array' },
  createField: { field: 'object' }, updateField: { field: 'object' },
};

function toolDefinition(name: string) {
  const write = WRITE_TOOLS.includes(name);
  const keys = OUTPUT_KEYS[name] ?? {};
  return { name, description: TOOL_DESCRIPTIONS[name], inputSchema: toolSchema(name),
    annotations: { readOnlyHint: !write, destructiveHint: ['updateRecords', 'deleteRecords', 'updateTable', 'updateField'].includes(name), idempotentHint: !write, openWorldHint: false },
    outputSchema: { type: 'object', properties: Object.fromEntries(Object.entries(keys).map(([key, type]) => [key, { type }])), required: Object.keys(keys) },
  };
}

const TOOL_DESCRIPTIONS: Record<string, string> = {
  getBaseInfo: '查看此密钥绑定的数据空间名称和表。',
  listTables: '列出这个数据空间里的表。',
  getTableSchema: '看一张表的字段（名字、类型、选项）和视图。写记录前先看它。',
  listViews: '看这张表有哪些视图、各自保存的筛选和排序。',
  queryRecords: '按筛选、排序查记录，返回字段名到值的映射。',
  getRecord: '按 id 取一条记录。',
  countRecords: '数一数符合条件的记录有几条。',
  aggregate: '按字段分组做求和、平均、最大最小、去重计数。',
  createRecords: '新建记录（要 write 权限）。',
  updateRecords: '改记录（要 write 权限）；给 expectedVersion 就做乐观锁。',
  deleteRecords: '删记录（要 write 权限）。',
  createTable: '在绑定的数据空间中建表，自动创建主字段和网格视图。',
  updateTable: '修改表名或描述。',
  createField: '在表中添加字段。关联和汇总的选项使用同一数据空间内的 id。',
  updateField: '修改字段属性。现有字段类型和关联或汇总口径不能更改。',
};

function toolSchema(name: string) {
  const string = { type: 'string' };
  const table = { type: 'string', description: '表名或表 id' };
  const fieldProperties = {
    name: string, description: { type: ['string', 'null'] }, isRequired: { type: 'boolean' },
    isUnique: { type: 'boolean' }, defaultValue: {}, options: { type: 'object' },
  };
  const field = { type: 'object', properties: { ...fieldProperties, type: { type: 'string', enum: FIELD_TYPES } }, required: ['name', 'type'], additionalProperties: false };
  const initialField = { ...field, properties: { ...field.properties, type: { type: 'string', enum: FIELD_TYPES.filter((t) => !['button', 'link', 'rollup', 'conditionalRollup'].includes(t)) } } };
  const patch = { type: 'object', properties: fieldProperties, additionalProperties: false };
  const filter = { type: 'array', items: { type: 'object', additionalProperties: false, properties: { field: string, op: { type: 'string', enum: OPS }, value: {} }, required: ['field', 'op'] } };
  const filters = { filter, conj: { type: 'string', enum: ['and', 'or'] } };
  const view = { type: 'string' };
  const fields = { type: 'array', items: string };
  const valueFormat = { type: 'string', enum: ['ids', 'names'] };
  const records = { type: 'array', minItems: 1, maxItems: MAX_WRITE_BATCH, items: { type: 'object' } };
  const tableOnly = { properties: { table }, required: ['table'] };
  const schemas: Record<string, { properties: object; required: string[] }> = {
    getTableSchema: tableOnly,
    listViews: tableOnly,
    queryRecords: { properties: { table, view, ...filters, fields, valueFormat, limit: { type: 'integer', minimum: 1, maximum: MAX_QUERY_LIMIT }, cursor: string, sort: { type: 'array', maxItems: 3, items: { type: 'object', additionalProperties: false, properties: { field: string, direction: { type: 'string', enum: ['asc', 'desc'] } }, required: ['field', 'direction'] } } }, required: ['table'] },
    getRecord: { properties: { table, recordId: string, fields, valueFormat }, required: ['table', 'recordId'] },
    countRecords: { properties: { table, view, ...filters }, required: ['table'] },
    aggregate: { properties: { table, view, ...filters, aggregates: { type: 'array', minItems: 1, items: { type: 'object', additionalProperties: false, properties: { field: string, fn: { type: 'string', enum: ['count', 'empty', 'distinct', 'sum', 'avg', 'min', 'max', 'median', 'std_dev', 'range', 'checked', 'unchecked', 'earliest', 'latest'] } }, required: ['field', 'fn'] } }, groupBy: { type: 'object', additionalProperties: false, properties: { field: string, granularity: { type: 'string', enum: ['day', 'week', 'month', 'quarter', 'year'] } }, required: ['field'] } }, required: ['table', 'aggregates'] },
    createRecords: { properties: { table, records }, required: ['table', 'records'] },
    updateRecords: { properties: { table, records: { type: 'array', minItems: 1, maxItems: MAX_WRITE_BATCH, items: { type: 'object', additionalProperties: false, properties: { id: string, fields: { type: 'object' }, expectedVersion: { type: 'integer' } }, required: ['id', 'fields'] } } }, required: ['table', 'records'] },
    deleteRecords: { properties: { table, recordIds: { type: 'array', minItems: 1, maxItems: MAX_WRITE_BATCH, items: string }, expectedVersions: { type: 'array', items: { type: ['integer', 'null'] } } }, required: ['table', 'recordIds'] },
    createTable: { properties: { name: string, description: { type: ['string', 'null'] }, primaryFieldName: string, primaryFieldType: { type: 'string', enum: ['singleLineText', 'autoNumber'] }, fields: { type: 'array', items: initialField, maxItems: 200 } }, required: ['name'] },
    updateTable: { properties: { table, changes: { type: 'object', properties: { name: string, description: { type: ['string', 'null'] } } } }, required: ['table', 'changes'] },
    createField: { properties: { table, field }, required: ['table', 'field'] },
    updateField: { properties: { table, field: string, changes: patch }, required: ['table', 'field', 'changes'] },
  };
  return { type: 'object', additionalProperties: false, ...(schemas[name] ?? { properties: {}, required: [] }) } as JsonSchema;
}

interface JsonSchema {
  type?: string | string[];
  enum?: readonly unknown[];
  properties?: Record<string, JsonSchema>;
  required?: string[];
  additionalProperties?: boolean;
  items?: JsonSchema;
  minItems?: number;
  maxItems?: number;
  minimum?: number;
  maximum?: number;
}

function validateSchema(schema: JsonSchema, value: unknown, path: string, skipRecords = false): void {
  const matches = (type: string): boolean => type === 'object' ? isObject(value) : type === 'array' ? Array.isArray(value)
    : type === 'null' ? value === null : type === 'integer' ? Number.isInteger(value) : typeof value === type;
  const types = typeof schema.type === 'string' ? [schema.type] : schema.type;
  const fail = (message: string): never => { throw badRequest(`${path}：${message}`, { reason: 'bad_arguments', field: path }); };
  if (types && !types.some(matches)) fail('类型不正确');
  if (schema.enum && !schema.enum.includes(value)) fail('不支持的值');
  if (typeof value === 'number' && ((schema.minimum != null && value < schema.minimum) || (schema.maximum != null && value > schema.maximum))) fail('数值超出范围');
  if (isObject(value)) {
    for (const key of schema.required ?? []) if (!(key in value)) fail(`缺少 ${key}`);
    for (const [key, val] of Object.entries(value)) {
      const child = schema.properties?.[key];
      if (child) validateSchema(child, val, `${path}.${key}`, skipRecords);
      else if (schema.additionalProperties === false) fail(`未知参数 ${key}`);
    }
  }
  if (Array.isArray(value)) {
    if ((schema.minItems != null && value.length < schema.minItems) || (schema.maxItems != null && value.length > schema.maxItems)) fail('数组长度超出范围');
    if (!(skipRecords && path === 'arguments.records') && schema.items) value.forEach((v, i) => validateSchema(schema.items!, v, `${path}[${i}]`));
  }
}

/* ---------- JSON-RPC ---------- */

interface RpcReq {
  id: unknown;
  method: string;
  params: Record<string, unknown>;
}

function parseRpc(raw: string): RpcReq {
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    throw new RpcFault(-32700, 'Parse error.');
  }
  if (!isObject(v) || v.jsonrpc !== '2.0' || typeof v.method !== 'string'
    || ('id' in v && typeof v.id !== 'string' && !Number.isInteger(v.id))
    || ('params' in v && !isObject(v.params))) throw new RpcFault(-32600, 'Invalid Request.');
  return { id: v.id ?? null, method: v.method, params: isObject(v.params) ? v.params : {} };
}

class RpcFault extends Error {
  constructor(readonly code: number, message: string) {
    super(message);
  }
}

const rpcError = (id: unknown, code: number, message: string) => ({ jsonrpc: '2.0', id, error: { code, message } });
const rpcResult = (id: unknown, result: unknown) => ({ jsonrpc: '2.0', id, result });

/* ---------- 工具结果 ---------- */

const okResult = (payload: unknown) => ({
  content: [{ type: 'text', text: JSON.stringify(payload) }],
  structuredContent: payload,
  isError: false,
});

const errResult = (err: HttpError) => ({
  content: [{ type: 'text', text: JSON.stringify({ code: err.code, message: err.message, details: err.details ?? null }) }],
  structuredContent: { code: err.code, message: err.message, details: err.details ?? null },
  isError: true,
});

function itemError(index: number, err: unknown) {
  const code = err instanceof HttpError ? err.code : 'VALIDATION_FAILED';
  const details = err instanceof HttpError && isObject(err.details) ? err.details : {};
  const reason = code === 'VALIDATION_FAILED' ? String(details.reason ?? 'validation_failed')
    : code === 'RESOURCE_NOT_FOUND' ? 'not_found' : code.toLowerCase();
  return { index, reason, message: err instanceof Error ? err.message : String(err) };
}

function batchResult(kind: string, items: unknown[], errors: unknown[]) {
  const result = { [kind]: items, ...(errors.length ? { errors } : {}) };
  if (errors.length && !items.length) throw new HttpError(400, 'VALIDATION_FAILED', '所有记录都未处理成功，看 errors', result);
  return result;
}

/* ---------- 参数解析 ---------- */

function fieldByName(fields: Field[], name: unknown): Field {
  const want = String(name ?? '');
  const hit = fields.find((f) => f.name === want) ?? fields.find((f) => f.id === want);
  if (!hit) throw badRequest(`没有这个字段：${want}`, { reason: 'field_unknown' });
  return hit;
}

/** 值格式与 REST 一致，单选 / 多选可以给选项名 */
function coerce(field: Field, value: unknown): unknown {
  if (value === null || value === undefined) return null;
  if (field.type === 'singleSelect') {
    const choices = field.options?.choices ?? [];
    if (typeof value !== 'string') throw badRequest('单选要给选项名或选项 id', { reason: 'choice_unknown' });
    const hit = choices.find((c) => c.name === value) ?? choices.find((c) => c.id === value);
    if (!hit) throw badRequest(`没有这个选项：${value}`, { reason: 'choice_unknown' });
    return hit.id;
  }
  if (field.type === 'multiSelect') {
    const raw = Array.isArray(value) ? value : String(value).split(/[,，、]/).map((s) => s.trim()).filter(Boolean);
    const choices = field.options?.choices ?? [];
    return raw.map((name) => {
      const hit = choices.find((c) => c.name === String(name)) ?? choices.find((c) => c.id === String(name));
      if (!hit) throw badRequest(`没有这个选项：${String(name)}`, { reason: 'choice_unknown' });
      return hit.id;
    });
  }
  return value;
}

/** {字段名: 值} → {字段 id: 值} */
function toData(fields: Field[], raw: unknown): RecordData {
  if (!isObject(raw)) throw badRequest('fields 必须是对象', { reason: 'bad_args' });
  const out: RecordData = {};
  for (const [name, value] of Object.entries(raw)) {
    const field = fieldByName(fields, name);
    if (field.type === 'rollup' || field.type === 'conditionalRollup') throw new HttpError(400, 'READONLY_FIELD', `「${field.name}」是只读汇总字段`);
    if (field.type === 'autoNumber' || field.type === 'createdAt' || field.type === 'updatedAt' || field.type === 'button') continue;
    out[field.id] = coerce(field, value) as RecordData[string];
  }
  return out;
}

function toFilter(fields: Field[], raw: unknown, conj: unknown): FilterGroup | null {
  if (raw === undefined || raw === null) return null;
  if (!Array.isArray(raw)) throw badRequest('filter 必须是数组', { reason: 'bad_args' });
  if (!raw.length) return null;
  const children: FilterNode[] = raw.map((item) => {
    if (!isObject(item)) throw badRequest('filter 的每一项要是对象', { reason: 'bad_args' });
    const field = fieldByName(fields, item.field);
    const op = String(item.op ?? 'eq') as FilterOp;
    if (!OPS.includes(op)) throw badRequest(`不支持的算子：${op}`, { reason: 'op_not_allowed' });
    const node: FilterNode = { fieldId: field.id, op };
    if (!NO_VALUE_OPS.includes(op)) node.value = coerce(field, item.value);
    if (op === 'is_between' && Array.isArray(item.value) && item.value.length === 2) {
      node.value = coerce(field, item.value[0]);
      node.value2 = coerce(field, item.value[1]);
    }
    return node;
  });
  return { conj: conj === 'or' ? 'or' : 'and', children };
}

function toSort(fields: Field[], raw: unknown): SortItem[] {
  if (raw === undefined || raw === null) return [];
  if (!Array.isArray(raw)) throw badRequest('sort 必须是数组', { reason: 'bad_args' });
  return raw.slice(0, 3).map((item) => {
    if (!isObject(item)) throw badRequest('sort 的每一项要是对象', { reason: 'bad_args' });
    const field = fieldByName(fields, item.field);
    return { fieldId: field.id, direction: item.direction === 'desc' ? 'desc' : 'asc' };
  });
}

/* ---------- 认证 ---------- */

function keyOf(db: MockDb, headerKey: string | undefined, authorization: string | undefined): MockKey | null {
  const raw = headerKey?.trim() || (authorization?.startsWith('Bearer mtk_') ? authorization.slice(7).trim() : '');
  if (!raw) return null;
  for (const key of db.mcpKeys.values()) {
    if (key.token === raw && !key.revokedAt && Date.parse(key.expiresAt) > Date.now()
      && db.auth.users.has(key.userId) && roleOf(db, key.userId) !== null
      && db.bases.has(key.baseId) && !isDeleted(db, key.baseId)) return key;
  }
  return null;
}

function findTable(db: MockDb, baseId: string, raw: unknown) {
  const want = String(raw ?? '');
  const hit = liveTables(db, baseId).find((t) => t.id === want || t.name === want);
  if (!hit && db.tables.has(want) && !isDeleted(db, want)) throw new HttpError(404, 'MCP_BASE_MISMATCH', `表 ${want} 不在此密钥绑定的数据空间里`);
  if (!hit) throw badRequest(`没有这张表：${want}`, { reason: 'table_unknown' });
  return hit;
}

function tableJson(db: MockDb, meta: TableMeta) {
  const table = assembleTable(db, meta);
  return {
    table: { id: meta.id, name: meta.name, description: meta.description, primaryFieldId: meta.primaryFieldId },
    fields: table.fields,
    views: table.views.map((v) => ({ id: v.id, name: v.name, kind: v.type })),
  };
}

function objectArg(value: unknown, name: string): Record<string, unknown> {
  if (!isObject(value)) throw badRequest(`${name} 必须是对象`);
  return value;
}

const recordJson = (fields: Field[], rec: RecordItem, only?: Field[], names = false) => {
  const out: Record<string, unknown> = {};
  // 汇总字段取读时派生值（合同 API-M7 §1.6：MCP 的 derived 随 M7-B 生效；MCP 按字段名平铺输出）
  for (const f of only ?? fields) {
    const value = cellValueOf(rec, f) as unknown;
    const nameOf = (id: unknown) => f.options?.choices?.find((c) => c.id === id)?.name ?? id;
    out[f.name] = names && f.type === 'singleSelect' ? nameOf(value)
      : names && f.type === 'multiSelect' && Array.isArray(value) ? value.map(nameOf) : value;
  }
  return { id: rec.id, version: rec.version, createdAt: rec.createdAt, updatedAt: rec.updatedAt, fields: out };
};

/* ---------- 工具实现 ---------- */

function runTool(db: MockDb, key: MockKey, name: string, params: Record<string, unknown>): unknown {
  const baseId = key.baseId;
  const tableOf = () => {
    const meta = findTable(db, baseId, params.table);
    return { meta, fields: liveFields(db, meta.id) };
  };
  const viewOf = (tableId: string) => {
    if (params.view === undefined) return undefined;
    const matches = liveViews(db, tableId).filter((v) => viewVisibleToCurrentUser(db, v)).filter((v) => v.id === params.view || v.name === params.view);
    if (matches.length !== 1) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '视图不存在或名称不唯一');
    return matches[0];
  };
  const combinedFilter = (filter: FilterGroup | null, saved: FilterGroup | null): FilterGroup | null =>
    filter && saved ? { conj: 'and', children: [saved, filter] } : filter ?? saved;

  switch (name) {
    case 'getBaseInfo': {
      const base = db.bases.get(baseId);
      if (!base || isDeleted(db, baseId)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '数据空间不存在或已删除');
      return {
        base: { id: base.id, name: base.name, icon: base.icon },
        tables: liveTables(db, baseId).map((t) => ({ id: t.id, name: t.name, primaryFieldId: t.primaryFieldId, fieldCount: liveFields(db, t.id).length })),
      };
    }
    case 'listTables':
      return {
        tables: liveTables(db, baseId).map((t) => ({
          id: t.id,
          name: t.name,
          description: t.description,
          primaryFieldId: t.primaryFieldId,
          viewCount: liveViews(db, t.id).filter((v) => viewVisibleToCurrentUser(db, v)).length,
        })),
      };
    case 'getTableSchema': {
      return tableJson(db, tableOf().meta);
    }
    case 'createTable': {
      const base = db.bases.get(baseId);
      if (!base || isDeleted(db, baseId)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '数据空间不存在或已删除');
      return tableJson(db, createTableFromInput(db, base, params));
    }
    case 'updateTable': {
      const { meta } = tableOf();
      updateTableFromInput(db, meta, objectArg(params.changes, 'changes'));
      return tableJson(db, meta);
    }
    case 'createField': {
      const { meta } = tableOf();
      const field = createFieldEntity(db, meta, objectArg(params.field, 'field'));
      emitMeta(db, 'field', 'create', field.id, baseId, meta.id);
      return { field: decorateField(db, field) };
    }
    case 'updateField': {
      const { fields } = tableOf();
      const field = fieldByName(fields, params.field);
      updateFieldFromInput(db, field, objectArg(params.changes, 'changes'));
      return { field: decorateField(db, field) };
    }
    case 'listViews': {
      const { meta, fields } = tableOf();
      return {
        views: liveViews(db, meta.id).filter((v) => viewVisibleToCurrentUser(db, v)).map((v) => {
          const order = (v.config as { fieldOrder?: string[] } | null)?.fieldOrder ?? [];
          const names = order.map((id) => fields.find((f) => f.id === id)?.name).filter((n): n is string => typeof n === 'string');
          return { id: v.id, name: v.name, kind: v.type, filter: v.config?.filter ?? null, sort: v.config?.sort ?? [], visibleFields: names };
        }),
      };
    }
    case 'queryRecords': {
      const { meta, fields } = tableOf();
      let limit = Number(params.limit ?? DEFAULT_QUERY_LIMIT);
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_QUERY_LIMIT) throw badRequest(`limit 必须是 1–${MAX_QUERY_LIMIT}`, { reason: 'bad_args' });
      const only = Array.isArray(params.fields) ? params.fields.map((n) => fieldByName(fields, n)) : undefined;
      const view = viewOf(meta.id);
      let truncated = false;
      for (;;) {
        const page = runQuery(db, { tableId: meta.id, saved: { filter: null, sort: view?.config.sort ?? [] } }, {
          filter: combinedFilter(toFilter(fields, params.filter, params.conj), view?.config.filter ?? null),
          sort: params.sort === undefined ? undefined : toSort(fields, params.sort),
          limit,
          cursor: params.cursor,
        });
        const records = page.records.map((r) => recordJson(fields, r, only, params.valueFormat === 'names'));
        const result = { records, page: page.page, truncated };
        if (Buffer.byteLength(JSON.stringify(result)) <= 1024 * 1024) return result;
        if (records.length <= 1) throw new HttpError(413, 'PAYLOAD_TOO_LARGE', '单条记录过大，请用 fields 选择需要的字段');
        limit = Math.floor(records.length / 2);
        truncated = true;
      }
    }
    case 'getRecord': {
      const { meta, fields } = tableOf();
      const row = db.records.get(String(params.recordId ?? ''));
      if (!row || row.tableId !== meta.id || isDeleted(db, row.id)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '记录不存在或已删除');
      const only = Array.isArray(params.fields) ? params.fields.map((n) => fieldByName(fields, n)) : undefined;
      return { record: recordJson(fields, { ...toRecord(row), derived: deriveRecord(db, meta.id, row) }, only, params.valueFormat === 'names') };
    }
    case 'countRecords': {
      const { meta, fields } = tableOf();
      const view = viewOf(meta.id);
      const page = runQuery(db, { tableId: meta.id, saved: { filter: null, sort: [] } }, { filter: combinedFilter(toFilter(fields, params.filter, params.conj), view?.config.filter ?? null), limit: 1 });
      return { count: page.page.total ?? page.records.length };
    }
    case 'aggregate': {
      const { meta, fields } = tableOf();
      const specs = Array.isArray(params.aggregates) ? params.aggregates : [];
      if (specs.length === 0) throw badRequest('aggregates 不能为空', { reason: 'bad_args' });
      const aggregates = specs.map((spec) => {
        const s = objectArg(spec, 'aggregates');
        const field = fieldByName(fields, s.field);
        if (!isSummaryFn(s.fn) || !summaryFnsForField(field).includes(s.fn)) throw badRequest('字段不支持这个汇总函数');
        return { fieldId: field.id, fn: s.fn };
      });
      const group = params.groupBy == null ? null : objectArg(params.groupBy, 'groupBy');
      const groupField = group ? fieldByName(fields, group.field) : null;
      const granularity = group?.granularity ?? 'day';
      if (!isGranularity(granularity)) throw badRequest('不支持的日期粒度');
      const rows: RecordItem[] = [];
      const view = viewOf(meta.id);
      const filter = combinedFilter(toFilter(fields, params.filter, params.conj), view?.config.filter ?? null);
      let cursor: string | null = null;
      do {
        const page = runQuery(db, { tableId: meta.id, saved: { filter: null, sort: [] } }, { filter, limit: MAX_QUERY_LIMIT, cursor: cursor ?? undefined });
        rows.push(...page.records);
        cursor = page.page.nextCursor;
      } while (cursor);
      const groups = computeStats({ rows, fields, groupField, spec: groupField ? { fieldId: groupField.id, granularity } : null, aggregates, timeZone: typeof params.timeZone === 'string' ? params.timeZone : 'Asia/Shanghai' });
      return { groups: groups.map((g) => ({
        key: g.label ?? g.value,
        count: g.count,
        values: Object.fromEntries(aggregates.map((a, i) => [`${fields.find((f) => f.id === a.fieldId)!.name}#${a.fn}`, g.values[String(i)] ?? null])),
      })) };
    }
    case 'createRecords': {
      const { meta, fields } = tableOf();
      const list = Array.isArray(params.records) ? params.records : [];
      if (list.length === 0) throw badRequest('records 不能为空', { reason: 'bad_args' });
      if (list.length > MAX_WRITE_BATCH) throw badRequest(`一次最多写 ${MAX_WRITE_BATCH} 条`, { reason: 'bad_args' });
      const created: unknown[] = [];
      const errors: unknown[] = [];
      list.forEach((raw, index) => {
        try {
          const row = createRecord(db, meta.id, toData(fields, raw), { createdBy: key.userId, actorKind: 'mcp' });
          created.push({ id: row.id, version: row.version });
        } catch (err) {
          errors.push(itemError(index, err));
        }
      });
      return batchResult('created', created, errors);
    }
    case 'updateRecords': {
      const { meta, fields } = tableOf();
      const list = Array.isArray(params.records) ? params.records : [];
      if (list.length === 0) throw badRequest('records 不能为空', { reason: 'bad_args' });
      if (list.length > MAX_WRITE_BATCH) throw badRequest(`一次最多写 ${MAX_WRITE_BATCH} 条`, { reason: 'bad_args' });
      const updated: unknown[] = [];
      const errors: unknown[] = [];
      list.forEach((raw, index) => {
        try {
          const schema = toolSchema('updateRecords').properties!.records!.items!;
          validateSchema(schema, raw, 'record');
          const item = isObject(raw) ? raw : {};
          if (item.expectedVersion != null && !Number.isInteger(item.expectedVersion)) throw badRequest('expectedVersion 应为整数');
          const row = db.records.get(String(item.id ?? ''));
          if (!row || row.tableId !== meta.id || isDeleted(db, row.id)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '记录不存在或已删除');
          if (item.expectedVersion != null && item.expectedVersion !== row.version) {
            errors.push({ index, reason: 'version_conflict', message: '别人已经改过这条记录', currentVersion: row.version });
            return;
          }
          const patch = validateWrite(fields, toData(fields, item.fields), db);
          assertRequired(fields, { ...row.data, ...patch });
          applyUpdate(db, fields, row, patch, { actorKind: 'mcp' });
          updated.push({ id: row.id, version: row.version });
        } catch (err) {
          errors.push(itemError(index, err));
        }
      });
      return batchResult('updated', updated, errors);
    }
    case 'deleteRecords': {
      const { meta } = tableOf();
      const ids = Array.isArray(params.recordIds) ? params.recordIds.map(String) : [];
      if (ids.length === 0) throw badRequest('recordIds 不能为空', { reason: 'bad_args' });
      if (ids.length > MAX_WRITE_BATCH) throw badRequest(`一次最多删 ${MAX_WRITE_BATCH} 条`);
      const versions = params.expectedVersions;
      if (versions != null && (!Array.isArray(versions) || versions.length !== ids.length || versions.some((v) => v !== null && !Number.isInteger(v)))) {
        throw badRequest('expectedVersions 必须是与 recordIds 等长的整数或 null 数组');
      }
      const deleted: string[] = [];
      const errors: unknown[] = [];
      ids.forEach((id, index) => {
        const row = db.records.get(id);
        if (!row || row.tableId !== meta.id || isDeleted(db, id)) {
          errors.push({ index, reason: 'not_found', message: '记录不存在或已删除' });
          return;
        }
        if (Array.isArray(versions) && versions[index] != null && versions[index] !== row.version) {
          errors.push({ index, reason: 'version_conflict', message: '别人已经改过这条记录', currentVersion: row.version });
          return;
        }
        try {
          assertLinkChanges(db, row.tableId, [{ id, before: row.data, after: null }]);
        } catch (err) {
          errors.push(itemError(index, err));
          return;
        }
        softDeleteRecord(db, row, { actorKind: 'mcp' });
        deleted.push(id);
      });
      return batchResult('deleted', deleted, errors);
    }
    default:
      throw badRequest(`没有这个工具：${name}`, { reason: 'tool_unknown' });
  }
}

/* ---------- 路由 ---------- */

function keyEditor(db: MockDb, req: AuthedRequest, baseId: string) {
  const user = requestUser(req, db);
  const role = roleOf(db, user.id);
  if (role !== 'editor' && role !== 'admin' && role !== 'owner') throw new HttpError(403, 'FORBIDDEN', '需要编辑者角色');
  if (!db.bases.has(baseId) || isDeleted(db, baseId)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '数据空间不存在或已删除');
  return { user, role };
}

export function registerMcpRoutes(r: Router, db: MockDb): void {
  const calls = new Map<string, McpKeyCall[]>();
  r.get('/mcp-keys/:id/calls', async (req, res, params) => {
    const key = db.mcpKeys.get(params.id!);
    if (!key) throw new HttpError(404, 'RESOURCE_NOT_FOUND', 'MCP key 不存在');
    keyEditor(db, req as AuthedRequest, key.baseId);
    sendJson(res, 200, { items: calls.get(key.id) ?? [] });
  });
  r.get('/bases/:baseId/mcp-keys', async (req, res, params) => {
    keyEditor(db, req as AuthedRequest, params.baseId!);
    const keys = [...db.mcpKeys.values()].filter((k) => k.baseId === params.baseId).map((k) => keyOut(k));
    sendJson(res, 200, { items: keys });
  });

  r.post('/bases/:baseId/mcp-keys', async (req, res, params, _q, body) => {
    const { user } = keyEditor(db, req as AuthedRequest, params.baseId!);
    const b = isObject(body) ? body : {};
    const name = typeof b.name === 'string' ? b.name.trim() : '';
    if (name.length === 0 || name.length > 50) throw badRequest('名字要 1–50 个字', { field: 'name' });
    const scopes = Array.isArray(b.scopes) ? b.scopes.filter((s): s is string => s === 'read' || s === 'write') : [];
    if (!(scopes.includes('read') && scopes.length === new Set(scopes).size)) throw badRequest('scopes 只能是 ["read"] 或 ["read","write"]', { field: 'scopes' });
    const exp = typeof b.expiresAt === 'string' ? Date.parse(b.expiresAt) : Number.NaN;
    if (Number.isNaN(exp) || exp <= Date.now() || exp > Date.now() + 365 * 86_400_000) throw new HttpError(409, 'TOKEN_EXPIRY_REQUIRED', '必须填过期时间：晚于现在、且不超过一年');
    const live = [...db.mcpKeys.values()].filter((k) => k.baseId === params.baseId && !k.revokedAt && Date.parse(k.expiresAt) > Date.now()).length;
    if (live >= 20) throw new HttpError(409, 'MCP_KEY_LIMIT', '此数据空间的密钥数量已达上限，最多 20 个', { limit: 20, live });
    const token = 'mtk_' + uuid7(db.clock()).replaceAll('-', '') + uuid7(db.clock()).replaceAll('-', '').slice(0, 16);
    const key: MockKey = {
      id: 'k-' + (db.mcpKeys.size + 1),
      baseId: params.baseId ?? '',
      name,
      scopes,
      userId: user.id,
      userName: user.name,
      createdAt: nowIso(db.clock()),
      lastUsedAt: null,
      expiresAt: new Date(exp).toISOString(),
      revokedAt: null,
      token,
    };
    db.mcpKeys.set(key.id, key);
    sendJson(res, 201, keyOut(key, true));
  });

  r.delete('/mcp-keys/:id', async (req, res, params) => {
    const key = db.mcpKeys.get(params.id ?? '');
    if (!key) throw new HttpError(404, 'RESOURCE_NOT_FOUND', 'MCP key 不存在');
    const { user, role } = keyEditor(db, req as AuthedRequest, key.baseId);
    if (key.userId !== user.id && role !== 'admin' && role !== 'owner') throw new HttpError(403, 'FORBIDDEN', '只有创建人或管理员能撤销这个 key');
    key.revokedAt = nowIso();
    sendNoContent(res);
  });

  // MCP 入口：不走 mock 的登录门（它自己认 key），所以要在 plugin 里当公开路径
  r.post('/mcp', async (req, res, _params, _q, body) => {
    const raw = typeof req.headers['x-api-key'] === 'string' ? req.headers['x-api-key'] : undefined;
    const auth = typeof req.headers.authorization === 'string' ? req.headers.authorization : undefined;
    const key = keyOf(db, raw, auth);
    if (!key) {
      sendJson(res, 401, { error: { code: 'MCP_KEY_INVALID', message: 'MCP key 不对、过期或已撤销' } });
      return;
    }
    key.lastUsedAt = nowIso(db.clock());
    let req2: RpcReq;
    try {
      req2 = parseRpc(typeof body === 'string' ? body : JSON.stringify(body ?? {}));
    } catch (err) {
      const fault = err as RpcFault;
      sendJson(res, 200, rpcError(null, fault.code ?? -32700, fault.message));
      return;
    }
    const { id, method, params } = req2;
    const meta = isObject(params._meta) ? params._meta : {};
    const version = typeof meta['io.modelcontextprotocol/protocolVersion'] === 'string' ? meta['io.modelcontextprotocol/protocolVersion'] : undefined;
    const header = (name: string) => typeof req.headers[name] === 'string' ? req.headers[name] as string : undefined;
    const httpVersion = header('mcp-protocol-version');
    const requested = version ?? httpVersion;
    const modern = method === 'server/discover' || (version != null && version >= LATEST_PROTOCOL) || (httpVersion != null && httpVersion >= LATEST_PROTOCOL);
    if (requested && !PROTOCOLS.includes(requested)) {
      sendJson(res, 400, { ...rpcError(id, -32022, 'Unsupported protocol version'), error: { code: -32022, message: 'Unsupported protocol version', data: { supported: [...PROTOCOLS].reverse(), requested } } });
      return;
    }
    if (modern) {
      let nameHeader = header('mcp-name');
      if (nameHeader?.startsWith('=?base64?') && nameHeader.endsWith('?=')) nameHeader = Buffer.from(nameHeader.slice(9, -2), 'base64').toString('utf8');
      const expectedName = method === 'resources/read' ? params.uri : params.name;
      if (!version || version !== httpVersion || version !== LATEST_PROTOCOL || header('mcp-method') !== method
        || (['tools/call', 'resources/read', 'prompts/get'].includes(method) && (!expectedName || nameHeader !== expectedName))) {
        sendJson(res, 400, rpcError(id, -32020, 'Header mismatch'));
        return;
      }
      if (!isObject(meta['io.modelcontextprotocol/clientCapabilities'])) {
        sendJson(res, 400, rpcError(id, -32602, 'Missing clientCapabilities metadata'));
        return;
      }
    }
    if (id === null) { res.statusCode = 202; res.end(); return; }
    const complete = (value: object) => modern ? { ...value, resultType: 'complete', _meta: { 'io.modelcontextprotocol/serverInfo': { name: 'mtable', version: '0.1.0' } } } : value;
    if (method === 'server/discover' && modern) {
      sendJson(res, 200, rpcResult(id, { ...complete({}), supportedVersions: [...PROTOCOLS].reverse(), capabilities: { tools: { listChanged: false } }, ttlMs: 60000, cacheScope: 'public', instructions: '先查看表结构，再查询或写入记录。' }));
      return;
    }
    if (method === 'initialize') {
      const want = typeof params.protocolVersion === 'string' ? params.protocolVersion : '';
      sendJson(res, 200, rpcResult(id, {
        protocolVersion: PROTOCOLS.slice(0, 2).includes(want) ? want : '2025-11-25',
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'mtable', version: '0.1.0' },
        instructions: '这是 mtable 的一个数据空间。先用 getTableSchema 看结构，使用 createTable / updateTable / createField / updateField 管理结构。',
      }));
      return;
    }
    if (method.startsWith('notifications/')) {
      res.statusCode = 202;
      res.end();
      return;
    }
    if (method === 'ping') {
      sendJson(res, 200, rpcResult(id, complete({})));
      return;
    }
    if (method === 'tools/list') {
      if ('cursor' in params) { sendJson(res, 200, rpcError(id, -32602, '工具目录不使用游标')); return; }
      const role = roleOf(db, key.userId);
      const write = key.scopes.includes('write') && role !== null && role !== 'viewer' && role !== 'commenter';
      sendJson(res, 200, rpcResult(id, {
        ...complete({}), tools: TOOL_NAMES.filter((name) => write || !WRITE_TOOLS.includes(name)).map(toolDefinition),
        ...(modern ? { ttlMs: 60000, cacheScope: 'private' } : {}),
      }));
      return;
    }
    if (method === 'tools/call') {
      const tool = typeof params.name === 'string' ? params.name : '';
      if (!TOOL_NAMES.includes(tool)) {
        sendJson(res, 200, rpcError(id, -32602, `没有这个工具：${tool}`));
        return;
      }
      // 与真实服务一样，只记录有效工具的名称和度量，不保留请求参数、结果或错误正文。
      const started = performance.now();
      const audit = (metrics: Pick<McpKeyCall, 'status' | 'resultBytes' | 'code'>) => {
        const createdAt = db.clock();
        const item = { id: uuid7(createdAt), createdAt, tool, ms: Math.floor(performance.now() - started), ...metrics };
        calls.set(key.id, [item, ...(calls.get(key.id) ?? [])].slice(0, 20));
      };
      try {
        const role = roleOf(db, key.userId);
        if (WRITE_TOOLS.includes(tool) && (!key.scopes.includes('write') || !role || role === 'viewer' || role === 'commenter')) {
          throw new HttpError(403, 'FORBIDDEN', `${tool} 需要 write 权限和编辑者角色`);
        }
        const args = params.arguments === undefined ? {} : params.arguments;
        validateSchema(toolSchema(tool), args, 'arguments', ['createRecords', 'updateRecords'].includes(tool));
        const result = runTool(db, key, tool, args as Record<string, unknown>);
        audit({ status: 'success', resultBytes: Buffer.byteLength(JSON.stringify(result)) });
        sendJson(res, 200, rpcResult(id, complete(okResult(result))));
      } catch (err) {
        const he = err instanceof HttpError ? err : new HttpError(500, 'INTERNAL_ERROR', (err as Error).message);
        audit({ status: 'error', code: he.code });
        sendJson(res, 200, rpcResult(id, complete(errResult(he))));
      }
      return;
    }
    sendJson(res, modern ? 404 : 200, rpcError(id, -32601, `Method not found: ${method}`));
  });
}

function keyOut(k: MockKey, withToken = false) {
  return {
    id: k.id,
    baseId: k.baseId,
    name: k.name,
    scopes: k.scopes,
    createdBy: { id: k.userId, name: k.userName },
    createdAt: k.createdAt,
    lastUsedAt: k.lastUsedAt,
    expiresAt: k.expiresAt,
    revokedAt: k.revokedAt,
    ...(withToken ? { token: k.token } : {}),
  };
}

/** 给 plugin 用：/mcp 自己认 key，不走登录门 */
export const isMcpPath = (path: string): boolean => path === '/mcp';
