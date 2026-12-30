import type { Automation, AutomationInput, FieldType, Table, ViewType } from '@/api';

const FORMAT = 'mtable.automation';
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const FIELD_TYPES: readonly FieldType[] = ['singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect',
  'multiSelect', 'checkbox', 'date', 'dateTime', 'createdAt', 'updatedAt', 'button', 'attachment', 'link',
  'rollup', 'conditionalRollup', 'formula'];
const VIEW_TYPES: readonly ViewType[] = ['grid', 'kanban', 'gallery', 'calendar', 'gantt', 'form'];
export const MAX_AUTOMATION_FILE_BYTES = 2 * 1024 * 1024;

type Obj = Record<string, unknown>;
type Named = { id: string; name: string };
type FieldRef = Named & { type: FieldType; choices?: Named[]; linkTableId?: string };
type RecordRef = Named & { tableId?: string };
type ViewRef = Named & { type: ViewType };
export type TableRef = Named & { fields: FieldRef[]; views: ViewRef[] };
export interface AutomationFile {
  format: typeof FORMAT;
  version: 1;
  sourceBaseId: string;
  automation: AutomationInput;
  tables: TableRef[];
  connections: Named[];
  users: Named[];
  records: RecordRef[];
}

export interface TransferMapping {
  tables: Record<string, string>;
  fields: Record<string, string>;
  views: Record<string, string>;
  choices: Record<string, string>;
  connections: Record<string, string>;
  users: Record<string, string>;
  records: Record<string, string>;
}

export function emptyTransferMapping(): TransferMapping {
  return { tables: {}, fields: {}, views: {}, choices: {}, connections: {}, users: {}, records: {} };
}

function object(value: unknown): Obj {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('自动化配置格式不正确');
  return value as Obj;
}
function array(value: unknown): unknown[] {
  if (!Array.isArray(value)) throw new Error('自动化配置格式不正确');
  return value;
}
function id(value: unknown): string {
  if (typeof value !== 'string' || !UUID.test(value)) throw new Error('配置包含无效的资源 ID');
  return value;
}
function optional(value: unknown): boolean { return value !== null && value !== undefined; }

interface Resolver {
  table: (id: string) => string;
  field: (id: string, tableId?: string) => string;
  view: (id: string, tableId: string) => string;
  choice: (fieldId: string, id: string) => string;
  connection: (id: string) => string;
  user: (id: string) => string;
  record: (id: string, tableId?: string) => string;
  linkTable: (fieldId: string) => string | undefined;
  fieldType: (id: string) => FieldType | undefined;
}

// Only rewrite IDs in resource positions and template paths. File column names,
// ordinary text, URLs and literal UUIDs in text remain unchanged.
function transform(input: AutomationInput, r: Resolver): AutomationInput {
  const source = object(structuredClone(input));
  const contextTable = id(source.tableId);
  source.tableId = r.table(contextTable);

  const templateValues = (value: unknown): unknown => {
    if (typeof value === 'string') {
      return value.replace(/\{\{([^{}]*)\}\}/g, (whole, path: string) => {
        const rewritten = path.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, (part: string) => r.field(part));
        return whole.replace(path, rewritten);
      });
    }
    if (Array.isArray(value)) return value.map(templateValues);
    if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, templateValues(v)]));
    return value;
  };
  const typedValue = (field: string, value: unknown): unknown => {
    if (Array.isArray(value)) return value.map((v) => typedValue(field, v));
    if (typeof value !== 'string' || !value || value.includes('{{')) return value;
    const type = r.fieldType(field);
    if (type === 'link' && UUID.test(value)) return r.record(value, r.linkTable(field));
    if (type === 'singleSelect' || type === 'multiSelect') return r.choice(field, value);
    return value;
  };
  const filter = (value: unknown, table: string): void => {
    if (!optional(value)) return;
    const node = object(value);
    if (Array.isArray(node.children)) node.children.forEach((child) => filter(child, table));
    else if (optional(node.fieldId)) {
      const field = id(node.fieldId);
      node.fieldId = r.field(field, table);
      if (optional(node.value)) node.value = typedValue(field, node.value);
      if (optional(node.value2)) node.value2 = typedValue(field, node.value2);
    }
  };
  const operations = (value: unknown): void => {
    const op = object(value);
    if (op.type !== 'llm') return;
    if (optional(op.connectionId)) op.connectionId = r.connection(id(op.connectionId));
    if (optional(op.source)) {
      const source = object(op.source);
      const table = id(source.tableId);
      source.tableId = r.table(table);
      if (optional(source.fieldId)) source.fieldId = r.field(id(source.fieldId), table);
      if (Array.isArray(source.fieldIds)) source.fieldIds = source.fieldIds.map((f) => r.field(id(f), table));
    }
  };
  const fixedRecord = (value: unknown, tableId?: string): unknown => typeof value === 'string' && UUID.test(value) ? r.record(value, tableId) : value;
  const trigger = object(source.trigger);
  const tc = object(trigger.config);
    // 入站 Webhook 的端点与凭据不在自动化配置里（合同 API-M12 §2），导出只带字段声明、保留天数与样例
    const triggerTypes = ['manual', 'file_uploaded', 'record_created', 'record_deleted', 'record_updated', 'record_enters_condition', 'schedule', 'form_submitted', 'button_clicked', 'relative_date', 'webhook_received'];
  if (!triggerTypes.includes(String(trigger.type))) throw new Error('不支持的触发方式');
  if (optional(tc.condition)) filter(tc.condition, contextTable);
  if (Array.isArray(tc.watchFieldIds)) tc.watchFieldIds = tc.watchFieldIds.map((f) => r.field(id(f), contextTable));
  if (optional(tc.fieldId)) tc.fieldId = r.field(id(tc.fieldId), contextTable);
  if (optional(tc.viewId)) tc.viewId = r.view(id(tc.viewId), contextTable);

  const transformSteps = (rawSteps: unknown, itemTableId?: string, outerFinds: Map<string, string> = new Map()): void => {
    const findTables = new Map(outerFinds);
    for (const raw of array(rawSteps)) {
      const step = object(raw);
      const c = object(step.config);
      const sourceTableId = typeof c.tableId === 'string' ? c.tableId : undefined;
      switch (step.type) {
      case 'branch':
        {
          const branchSource = object(c.source);
          const conditionTable = branchSource.kind === 'item' ? itemTableId
            : branchSource.kind === 'step' ? findTables.get(String(branchSource.stepKey)) : contextTable;
          if (!conditionTable) throw new Error('分支来源表不存在');
          filter(c.condition, conditionTable);
          transformSteps(c.thenSteps, itemTableId, findTables);
          transformSteps(c.elseSteps, itemTableId, findTables);
        }
        break;
      case 'loop':
        {
          const loopTable = findTables.get(String(c.findStepKey));
          if (!loopTable) throw new Error('循环来源查询不存在');
          transformSteps(c.steps, loopTable, findTables);
        }
        break;
      case 'create_record':
      case 'update_record': {
        const table = id(c.tableId);
        c.tableId = r.table(table);
        const fields = object(c.fields);
        const mapped = Object.entries(fields).map(([key, value]) => {
          const field = id(key);
          return [r.field(field, table), typedValue(field, value)] as const;
        });
        if (new Set(mapped.map(([key]) => key)).size !== mapped.length) throw new Error('多个字段映射到了同一字段');
        c.fields = Object.fromEntries(mapped);
        if (step.type === 'update_record' && object(c.target).kind === 'record') {
          const target = object(c.target);
          target.recordId = fixedRecord(target.recordId, table);
        }
        break;
      }
      case 'find_records': {
        const table = id(c.tableId);
        c.tableId = r.table(table);
        filter(c.filter, table);
        for (const sort of array(c.sort)) {
          const item = object(sort);
          item.fieldId = r.field(id(item.fieldId), table);
        }
        break;
      }
      case 'process_data':
        if (Array.isArray(c.operations)) c.operations.forEach(operations);
        if (optional(c.operation)) operations(c.operation);
        break;
      case 'import_records': {
        const plan = object(c.plan);
        const table = id(plan.tableId);
        plan.tableId = r.table(table);
        for (const raw of array(plan.mappings)) {
          const mapping = object(raw);
          mapping.fieldId = r.field(id(mapping.fieldId), table);
        }
        if (Array.isArray(plan.matchGroups)) plan.matchGroups = plan.matchGroups.map((group) => array(group).map((f) => r.field(id(f), table)));
        if (Array.isArray(plan.updateFields)) plan.updateFields = plan.updateFields.map((f) => r.field(id(f), table));
        if (Array.isArray(plan.steps)) plan.steps.forEach(operations);
        break;
      }
      case 'run_automation':
        throw new Error('流程包含子流程调用，请使用整库迁移保留调用关系');
      case 'ai_generate':
        c.connectionId = r.connection(id(c.connectionId));
        c.inputFields = array(c.inputFields).map(v => r.field(id(v), contextTable));
        break;
      case 'send_notification': {
        const to = object(c.to);
        if (to.kind === 'users') to.userIds = array(to.userIds).map((u) => r.user(id(u)));
        c.recordId = fixedRecord(c.recordId);
        break;
      }
      case 'join_data':
      case 'deduplicate': {
        if (c.tableId) {
          const table = id(c.tableId);
          c.tableId = r.table(table);
          c.sourceKeys = array(c.sourceKeys).map(k => r.field(id(k), table));
          for (const item of array(c.mappings ?? [])) {
            const m = object(item);
            m.source = r.field(id(m.source), table);
          }
        }
        break;
      }
      case 'filter_data':
      case 'drop_columns':
      case 'http_request':
        break;
      default:
        throw new Error('配置包含不支持的步骤');
      }
      const shallow = { ...c };
      const nestedKeys = ['thenSteps', 'elseSteps', 'steps'] as const;
      for (const key of nestedKeys) delete shallow[key];
      const mapped = object(templateValues(shallow));
      for (const key of nestedKeys) if (key in c) mapped[key] = c[key];
      step.config = mapped;
      if (step.type === 'find_records' && sourceTableId) findTables.set(String(step.key), sourceTableId);
    }
  };
  transformSteps(source.steps);
  return source as unknown as AutomationInput;
}

/** Collect only the schema references used by the saved automation. */
export function makeAutomationFile(a: Automation, tables: Table[], connections: Named[] = [], users: Named[] = []): AutomationFile {
  const input: AutomationInput = {
    tableId: a.tableId, name: a.name, description: a.description,
    trigger: a.trigger, steps: a.steps, graph: a.graph,
  };
  const used = new Map<string, TableRef>();
  const usedConnections = new Map<string, Named>();
  const usedUsers = new Map<string, Named>();
  const usedRecords = new Map<string, RecordRef>();
  const tableById = (key: string) => {
    const table = tables.find((t) => t.id === key);
    if (!table) throw new Error('找不到流程引用的表，请检查配置');
    let ref = used.get(key);
    if (!ref) {
      ref = { id: key, name: table.name, fields: [], views: [] };
      used.set(key, ref);
    }
    return { table, ref };
  };
  const named = (key: string, list: Named[], out: Map<string, Named>) => {
    out.set(key, { id: key, name: list.find((item) => item.id === key)?.name ?? key });
    return key;
  };
  const resolver: Resolver = {
    table: (key) => { tableById(key); return key; },
    field: (key, tableId) => {
      const table = tableId ? tables.find((t) => t.id === tableId) : tables.find((t) => t.fields.some((f) => f.id === key));
      const field = table?.fields.find((f) => f.id === key);
      if (!table || !field) throw new Error('找不到流程引用的字段，请检查配置');
      const { ref } = tableById(table.id);
      if (!ref.fields.some((f) => f.id === key)) {
        const linkTableId = field.type === 'link' ? field.options?.tableId : undefined;
        if (field.type === 'link' && !linkTableId) throw new Error('关联字段的目标表不存在');
        if (linkTableId) tableById(linkTableId);
        ref.fields.push({ id: key, name: field.name, type: field.type, ...(linkTableId ? { linkTableId } : {}) });
      }
      return key;
    },
    view: (key, tableId) => {
      const { table, ref } = tableById(tableId);
      const view = table.views.find((v) => v.id === key);
      if (!view) throw new Error('找不到流程引用的视图，请检查配置');
      if (!ref.views.some((v) => v.id === key)) ref.views.push({ id: key, name: view.name, type: view.type });
      return key;
    },
    choice: (fieldId, key) => {
      const table = tables.find((t) => t.fields.some((f) => f.id === fieldId));
      const field = table?.fields.find((f) => f.id === fieldId);
      const choice = field?.options?.choices?.find((c) => c.id === key);
      if (!choice || !table) throw new Error('找不到流程引用的选项，请检查配置');
      const ref = tableById(table.id).ref.fields.find((f) => f.id === fieldId)!;
      ref.choices ??= [];
      if (!ref.choices.some((c) => c.id === key)) ref.choices.push({ id: key, name: choice.name });
      return key;
    },
    connection: (key) => named(key, connections, usedConnections),
    user: (key) => named(key, users, usedUsers),
    record: (key, tableId) => {
      const prior = usedRecords.get(key);
      if (prior?.tableId && tableId && prior.tableId !== tableId) throw new Error('固定记录引用的表不一致');
      usedRecords.set(key, { id: key, name: key, ...(prior?.tableId || tableId ? { tableId: prior?.tableId ?? tableId } : {}) });
      return key;
    },
    linkTable: (key) => tables.flatMap((t) => t.fields).find((f) => f.id === key)?.options?.tableId,
    fieldType: (key) => tables.flatMap((t) => t.fields).find((f) => f.id === key)?.type,
  };
  transform(input, resolver);
  return { format: FORMAT, version: 1, sourceBaseId: a.baseId, automation: input, tables: [...used.values()],
    connections: [...usedConnections.values()], users: [...usedUsers.values()], records: [...usedRecords.values()] };
}

function validateNamed(value: unknown): Named {
  const item = object(value);
  if (typeof item.name !== 'string' || !item.name || item.name.length > 500) throw new Error('资源名称格式不正确');
  return { id: id(item.id), name: item.name };
}

export function parseAutomationFile(text: string): AutomationFile {
  let parsed: unknown;
  try { parsed = JSON.parse(text); } catch { throw new Error('文件不是有效的 JSON'); }
  const file = object(parsed);
  if (file.format !== FORMAT || file.version !== 1) throw new Error('不支持的自动化文件格式或版本');
  const tables = array(file.tables).map((raw): TableRef => {
    const t = object(raw);
    return { ...validateNamed(t),
      fields: array(t.fields).map((rawField) => {
        const f = object(rawField);
        const choices = f.choices === undefined ? undefined : array(f.choices).map((rawChoice) => {
          const c = object(rawChoice);
          if (typeof c.id !== 'string' || !/^[a-z0-9]{8}$/.test(c.id) || typeof c.name !== 'string' || !c.name || c.name.length > 500)
            throw new Error('选项格式不正确');
          return { id: c.id, name: c.name };
        });
        if (choices && new Set(choices.map((c) => c.id)).size !== choices.length) throw new Error('选项重复');
        return { ...validateNamed(f), type: f.type as FieldType, ...(choices ? { choices } : {}),
          ...(f.linkTableId !== undefined ? { linkTableId: id(f.linkTableId) } : {}) };
      }),
      views: array(t.views).map((v) => ({ ...validateNamed(v), type: object(v).type as ViewType })),
    };
  });
  const result: AutomationFile = {
    format: FORMAT, version: 1, sourceBaseId: id(file.sourceBaseId),
    automation: object(file.automation) as unknown as AutomationInput, tables,
    connections: array(file.connections).map(validateNamed), users: array(file.users).map(validateNamed),
    records: array(file.records).map((raw) => {
      const r = object(raw);
      return { ...validateNamed(r), ...(r.tableId !== undefined ? { tableId: id(r.tableId) } : {}) };
    }),
  };
  if (result.records.some((r) => !r.tableId || !tables.some((t) => t.id === r.tableId)))
    throw new Error('文件缺少固定记录所属表');
  const all = [...tables, ...tables.flatMap((t) => [...t.fields, ...t.views]), ...result.connections, ...result.users, ...result.records];
  if (new Set(all.map((r) => r.id)).size !== all.length) throw new Error('文件包含重复的资源 ID');
  for (const t of tables) {
    if (t.fields.some((f) => !FIELD_TYPES.includes(f.type)) || t.views.some((v) => !VIEW_TYPES.includes(v.type)))
      throw new Error('资源类型格式不正确');
    if (t.fields.some((f) => (f.type === 'link' && !f.linkTableId) || (f.linkTableId && !tables.some((x) => x.id === f.linkTableId))))
      throw new Error('文件缺少关联目标表');
  }
  if (typeof result.automation.name !== 'string' || !result.automation.name.trim() || result.automation.name.length > 100) throw new Error('自动化名称格式不正确');
  // Verify that every reference is declared before offering the file for import.
  const exists = (items: Named[], key: string) => {
    if (!items.some((item) => item.id === key)) throw new Error('文件缺少流程引用的资源');
    return key;
  };
  transform(result.automation, {
    table: (key) => exists(tables, key),
    field: (key, table) => exists(table ? tables.find((t) => t.id === table)?.fields ?? [] : tables.flatMap((t) => t.fields), key),
    view: (key, table) => exists(tables.find((t) => t.id === table)?.views ?? [], key),
    choice: (field, key) => {
      const choices = tables.flatMap((t) => t.fields).find((f) => f.id === field)?.choices ?? [];
      if (!choices.some((c) => c.id === key)) throw new Error('文件缺少流程引用的选项');
      return key;
    },
    connection: (key) => exists(result.connections, key), user: (key) => exists(result.users, key),
    record: (key, table) => {
      exists(result.records, key);
      if (table && result.records.find((r) => r.id === key)?.tableId !== table) throw new Error('固定记录所属表不正确');
      return key;
    },
    linkTable: (key) => tables.flatMap((t) => t.fields).find((f) => f.id === key)?.linkTableId,
    fieldType: (key) => tables.flatMap((t) => t.fields).find((f) => f.id === key)?.type,
  });
  return result;
}

function uniqueMatch<T extends Named>(items: T[], predicate: (item: T) => boolean): string {
  const matches = items.filter(predicate);
  return matches.length === 1 ? matches[0]!.id : '';
}

export const choiceKey = (fieldId: string, choiceId: string) => fieldId + ':' + choiceId;

export function suggestFieldChoices(ref: FieldRef, target?: Table['fields'][number]): Record<string, string> {
  const choices: Record<string, string> = {};
  for (const c of ref.choices ?? []) choices[choiceKey(ref.id, c.id)] = target
    ? (target.id === ref.id ? uniqueMatch(target.options?.choices ?? [], (x) => x.id === c.id) : '')
      || uniqueMatch(target.options?.choices ?? [], (x) => x.name === c.name) : '';
  return choices;
}

export function suggestTableFields(ref: TableRef, target?: Table): Pick<TransferMapping, 'fields' | 'views' | 'choices'> {
  const fields: Record<string, string> = {};
  const views: Record<string, string> = {};
  const choices: Record<string, string> = {};
  for (const f of ref.fields) {
    fields[f.id] = target ? uniqueMatch(target.fields, (x) => x.id === f.id)
      || uniqueMatch(target.fields, (x) => x.name === f.name && x.type === f.type) : '';
    Object.assign(choices, suggestFieldChoices(f, target?.fields.find((x) => x.id === fields[f.id])));
  }
  for (const v of ref.views) views[v.id] = target
    ? uniqueMatch(target.views, (x) => x.id === v.id) || uniqueMatch(target.views, (x) => x.name === v.name && x.type === v.type) : '';
  return { fields, views, choices };
}

export function suggestTransferMapping(file: AutomationFile, baseId: string, tables: Table[], connections: Named[], users: Named[]): TransferMapping {
  const map = emptyTransferMapping();
  for (const t of file.tables) {
    const targetId = uniqueMatch(tables, (x) => x.id === t.id) || uniqueMatch(tables, (x) => x.name === t.name);
    map.tables[t.id] = targetId;
    const sub = suggestTableFields(t, tables.find((x) => x.id === targetId));
    Object.assign(map.fields, sub.fields);
    Object.assign(map.views, sub.views);
    Object.assign(map.choices, sub.choices);
  }
  for (const t of file.tables) for (const f of t.fields) {
    if (!f.linkTableId) continue;
    const target = tables.find((x) => x.id === map.tables[t.id])?.fields.find((x) => x.id === map.fields[f.id]);
    if (target && target.options?.tableId !== map.tables[f.linkTableId]) map.fields[f.id] = '';
  }
  for (const c of file.connections) map.connections[c.id] = uniqueMatch(connections, (x) => x.id === c.id)
    || uniqueMatch(connections, (x) => x.name === c.name);
  for (const u of file.users) map.users[u.id] = uniqueMatch(users, (x) => x.id === u.id);
  for (const r of file.records) map.records[r.id] = file.sourceBaseId === baseId ? r.id : '';
  return map;
}

export function remapAutomation(file: AutomationFile, map: TransferMapping, tables: Table[], connections: Named[], users: Named[]): AutomationInput {
  const requireMapping = (value: string | undefined, allowed: Named[] | null) => {
    if (!value || !UUID.test(value) || (allowed && !allowed.some((x) => x.id === value))) throw new Error('请完成所有资源映射');
    return value;
  };
  const fieldOwners = new Map(file.tables.flatMap((t) => t.fields.map((f) => [f.id, t.id] as const)));
  const viewOwners = new Map(file.tables.flatMap((t) => t.views.map((v) => [v.id, t.id] as const)));
  const fieldTypes = new Map(file.tables.flatMap((t) => t.fields.map((f) => [f.id, f.type] as const)));
  const mappedTable = (key: string) => tables.find((t) => t.id === map.tables[key]);
  for (const t of file.tables) {
    requireMapping(map.tables[t.id], tables);
    const target = mappedTable(t.id)!;
    for (const f of t.fields) {
      const selected = requireMapping(map.fields[f.id], target.fields);
      if (target.fields.find((x) => x.id === selected)?.type !== f.type) throw new Error('映射字段类型不一致');
      const selectedField = target.fields.find((x) => x.id === selected)!;
      if (f.linkTableId && selectedField.options?.tableId !== map.tables[f.linkTableId])
        throw new Error('关联字段「' + f.name + '」的目标表与映射不一致');
      for (const choice of f.choices ?? []) {
        if (!selectedField.options?.choices?.some((x) => x.id === map.choices[choiceKey(f.id, choice.id)]))
          throw new Error('请完成所有选项映射');
      }
      if (new Set((f.choices ?? []).map((c) => map.choices[choiceKey(f.id, c.id)])).size !== (f.choices ?? []).length)
        throw new Error('同一字段的多个选项不能映射到同一选项');
    }
    for (const v of t.views) {
      const selected = requireMapping(map.views[v.id], target.views);
      if (target.views.find((x) => x.id === selected)?.type !== v.type) throw new Error('映射视图类型不一致');
    }
    if (new Set(t.fields.map((f) => map.fields[f.id])).size !== t.fields.length) throw new Error('同一张表的多个字段不能映射到同一字段');
  }
  if (new Set(file.tables.map((t) => map.tables[t.id])).size !== file.tables.length) throw new Error('多个源表不能映射到同一张表');
  return transform(file.automation, {
    table: (key) => requireMapping(map.tables[key], tables),
    field: (key, table) => {
      const owner = fieldOwners.get(key);
      if (!owner || (table && owner !== table)) throw new Error('字段不属于对应的表');
      return requireMapping(map.fields[key], mappedTable(owner)?.fields ?? []);
    },
    view: (key, table) => {
      if (viewOwners.get(key) !== table) throw new Error('视图不属于对应的表');
      return requireMapping(map.views[key], mappedTable(table)?.views ?? []);
    },
    choice: (field, key) => {
      const mappedField = mappedTable(fieldOwners.get(field) ?? '')?.fields.find((f) => f.id === map.fields[field]);
      const selected = map.choices[choiceKey(field, key)];
      if (!mappedField?.options?.choices?.some((c) => c.id === selected)) throw new Error('请完成所有选项映射');
      return selected!;
    },
    connection: (key) => requireMapping(map.connections[key], connections),
    user: (key) => requireMapping(map.users[key], users),
    record: (key) => requireMapping(map.records[key], null),
    linkTable: (key) => file.tables.flatMap((t) => t.fields).find((f) => f.id === key)?.linkTableId,
    fieldType: (key) => fieldTypes.get(key),
  });
}
