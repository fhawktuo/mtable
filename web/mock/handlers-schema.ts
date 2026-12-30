import type { Base, Field, FieldOptions, FilterGroup, RollupAgg } from '../src/api/types.js';
import { isPaletteColorKey } from '../src/theme/palette.js';
import { assembleTable, createTableEntity, decorateField, dropFieldFromViews, FIELD_TYPES, isDeleted, isLinkFieldInvalidated, liveFields, liveRecords, liveTables, liveViews, newField, normalizeOptions, STEP, validateFormulaField, type FieldSpec, type MockDb, type RawOptions, type TableMeta } from './db.js';
import { FIELD_TYPE_LABELS, ROLLUP_AGG_LABELS, ROLLUP_SOURCE_TYPES, isCreateTableFieldType, rollupAggsForTargetType, rollupOptionsOf } from '../src/shared/fieldMeta.js';
import { TEXT_FORMAT_LABELS, normalizeTextValue, textFormatOf, textFormatOfField, textValueIssue } from '../src/shared/textFormat.js';
import { isEmptyValue } from '../src/shared/filterEval.js';
import { listDashboards } from './dash-store.js';
import { emitMeta } from './live.js';
import { checkButtonAutomation, softDeleteAutomationsOfTable } from './handlers-automations.js';
import type { Router } from './router.js';
import { recordTrash, recordTrashTitle } from './handlers-trash.js';
import { badRequest, cleanName, duplicate, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent, uuid7 } from './util.js';



export function registerSchemaRoutes(r: Router, db: MockDb): void {
  r.get('/bases/:baseId/openapi.json', async (_req,res,params)=>{
    const tables=liveTables(db,params.baseId!).map(t=>({id:t.id,name:t.name,fields:assembleTable(db,t).fields.map(({id,name,type})=>({id,name,type}))}));
    sendJson(res,200,{openapi:'3.1.0',info:{title:'mtable 预览',version:'1'},paths:{'/tables/{id}/records/search':{post:{operationId:'post_search','x-access':'viewer',parameters:[{name:'id',in:'path',required:true,schema:{type:'string'}}],responses:{200:{description:'查询成功'}}}}},'x-tables':tables});
  });
  /* ---------- Base ---------- */
  r.get('/bases', async (_req, res) => {
    const items = [...db.bases.values()].filter((b) => !isDeleted(db, b.id)).sort((a, b) => a.createdAt.localeCompare(b.createdAt));
    sendJson(res, 200, { items });
  });

  r.post('/bases', async (_req, res, _p, _q, body) => {
    const input = requireObject(body);
    const clock = db.clock();
    const ts = nowIso(clock);
    const base: Base = {
      id: uuid7(clock),
      name: cleanName(input.name, '数据空间名称'),
      icon: typeof input.icon === 'string' ? Array.from(input.icon).slice(0, 4).join('') : '',
      color: input.color === undefined ? 'blue' : requirePalette(input.color),
      createdAt: ts,
      updatedAt: ts,
    };
    db.bases.set(base.id, base);
    emitMeta(db, 'base', 'create', base.id, base.id, null);
    sendJson(res, 201, base);
  });

  r.get('/bases/:baseId', async (_req, res, params) => {
    const base = requireBase(db, params.baseId!);
    sendJson(res, 200, { base, tables: liveTables(db, base.id).map((t) => assembleTable(db, t)), dashboards: listDashboards(db, base.id) });
  });

  r.patch('/bases/:baseId', async (_req, res, params, _q, body) => {
    const base = requireBase(db, params.baseId!);
    const input = requireObject(body);
    if (input.name !== undefined) base.name = cleanName(input.name, '数据空间名称');
    if (input.icon !== undefined) base.icon = typeof input.icon === 'string' ? Array.from(input.icon).slice(0, 4).join('') : '';
    if (input.color !== undefined) base.color = requirePalette(input.color);
    base.updatedAt = nowIso(db.clock());
    emitMeta(db, 'base', 'update', base.id, base.id, null);
    sendJson(res, 200, base);
  });

  r.delete('/bases/:baseId', async (_req, res, params) => {
    const base = requireBase(db, params.baseId!);
    recordTrash(db, 'base', base.id, base.name, base.id, null);
    db.deleted.add(base.id);
    for (const t of liveTables(db, base.id)) deleteTableCascade(db, t);
    emitMeta(db, 'base', 'delete', base.id, base.id, null);
    sendNoContent(res);
  });

  /* ---------- Table ---------- */
  r.get('/bases/:baseId/tables', async (_req, res, params) => {
    const base = requireBase(db, params.baseId!);
    sendJson(res, 200, { items: liveTables(db, base.id).map((t) => assembleTable(db, t)) });
  });

  r.post('/bases/:baseId/tables', async (_req, res, params, _q, body) => {
    const base = requireBase(db, params.baseId!);
    const meta = createTableFromInput(db, base, requireObject(body));
    sendJson(res, 201, assembleTable(db, meta));
  });

  r.get('/tables/:tableId', async (_req, res, params) => {
    const meta = requireTable(db, params.tableId!);
    sendJson(res, 200, assembleTable(db, meta));
  });

  r.patch('/tables/:tableId', async (_req, res, params, _q, body) => {
    const meta = requireTable(db, params.tableId!);
    updateTableFromInput(db, meta, requireObject(body));
    sendJson(res, 200, assembleTable(db, meta));
  });

  r.delete('/tables/:tableId', async (_req, res, params) => {
    const meta = requireTable(db, params.tableId!);
    deleteTableCascade(db, meta);
    emitMeta(db, 'table', 'delete', meta.id, meta.baseId, meta.id);
    sendNoContent(res);
  });

  /* ---------- Field ---------- */
  r.post('/tables/:tableId/fields', async (_req, res, params, _q, body) => {
    const meta = requireTable(db, params.tableId!);
    const field = createFieldEntity(db, meta, requireObject(body));
    emitMeta(db, 'field', 'create', field.id, meta.baseId, meta.id);
    sendJson(res, 201, decorateField(db, field));
  });

  r.get('/tables/:tableId/link-candidates', async (_req, res, params, query) => {
    sendJson(res, 200, linkCandidates(db, params.tableId!, query));
  });

  r.post('/tables/:tableId/record-labels', async (_req, res, params, _q, body) => {
    const table = requireTable(db, params.tableId!);
    if (!isObject(body) || !Array.isArray(body.ids) || body.ids.length > 1000 || body.ids.some((id) => typeof id !== 'string')) {
      throw badRequest('ids 必须是最多 1000 个记录 id 的数组', { field: 'ids' });
    }
    const ids = new Set<string>(body.ids);
    const primary = liveFields(db, table.id).find((f) => f.isPrimary);
    const items = primary ? liveRecords(db, table.id).filter((r) => ids.has(r.id))
      .map((r) => ({ id: r.id, primary: String(r.data[primary.id] ?? '') })) : [];
    sendJson(res, 200, { items });
  });

  r.patch('/fields/:fieldId', async (_req, res, params, _q, body) => {
    const field = requireField(db, params.fieldId!);
    updateFieldFromInput(db, field, requireObject(body));
    sendJson(res, 200, decorateField(db, field));
  });

  r.delete('/fields/:fieldId', async (_req, res, params) => {
    const field = requireField(db, params.fieldId!);
    if (field.isPrimary) throw new HttpError(409, 'DISPLAY_FIELD_IN_USE', '主字段不能删除，只能换');
    const meta = requireTable(db, field.tableId);
    // 双向关联删一端时，对端降级为单向。
    downgradeReverseField(db, field);
    recordTrash(db, 'field', field.id, field.name, meta.baseId, meta.id);
    db.deleted.add(field.id);
    dropFieldFromViews(db, meta.id, field.id);
    const saved = db.trash.get(field.id)!;
    saved.fieldValues = new Map();
    for (const row of liveRecords(db, meta.id)) {
      const value = row.data[field.id];
      if (value !== undefined) saved.fieldValues.set(row.id, value);
      delete row.data[field.id];
    }
    emitMeta(db, 'field', 'delete', field.id, meta.baseId, meta.id);
    sendNoContent(res);
  });
}

export function createTableFromInput(db: MockDb, base: Base, input: Record<string, unknown>): TableMeta {
  const name = cleanName(input.name, '表名');
  const description = input.description === undefined || input.description === null ? null : String(input.description);
  const primaryFieldName = input.primaryFieldName === undefined ? '标题' : cleanName(input.primaryFieldName, '主字段名');
  const primaryFieldType = input.primaryFieldType === undefined ? 'singleLineText' : input.primaryFieldType;
  if (primaryFieldType !== 'singleLineText' && primaryFieldType !== 'autoNumber') {
    throw badRequest('主字段只能是单行文本或自动编号', { field: 'primaryFieldType' });
  }
  const fields = parseFieldList(input.fields);
  if (fields.some((f) => !isCreateTableFieldType(f.type))) {
    throw badRequest('按钮、关联和汇总字段需要先建表，再在字段设置里完成配置', { field: 'fields.type' });
  }
  const autoNumberCount = Number(primaryFieldType === 'autoNumber') + fields.filter((f) => f.type === 'autoNumber').length;
  if (autoNumberCount > 1) throw badRequest('每张表最多一个自动编号字段（含主字段）', { field: 'fields' });
  const allNames = [name, primaryFieldName, ...fields.map((f) => f.name)];
  assertUnique(allNames, '表');
  if (liveTables(db, base.id).some((t) => t.name === name)) throw duplicate(`同一数据空间内已有名为「${name}」的表`);

  const meta = createTableEntity(db, base.id, { name, description, primaryFieldName, primaryFieldType, fields, rows: [] }, db.clock);
  emitMeta(db, 'table', 'create', meta.id, base.id, meta.id);
  return meta;
}

export function updateTableFromInput(db: MockDb, meta: TableMeta, input: Record<string, unknown>): void {
  if (input.name !== undefined) {
    const name = cleanName(input.name, '表名');
    if (liveTables(db, meta.baseId).some((t) => t.id !== meta.id && t.name === name)) throw duplicate(`同一数据空间内已有名为「${name}」的表`);
    meta.name = name;
  }
  if (input.description !== undefined) meta.description = input.description === null ? null : String(input.description);
  meta.updatedAt = nowIso(db.clock());
  emitMeta(db, 'table', 'update', meta.id, meta.baseId, meta.id);
}

export function updateFieldFromInput(db: MockDb, field: Field, input: Record<string, unknown>): void {
  if (input.type !== undefined && input.type !== null) throw badRequest('不支持修改字段类型', { field: 'type' });
  const next = { ...field };
  if (input.name !== undefined) {
    const name = cleanName(input.name, '字段名');
    if (liveFields(db, field.tableId).some((f) => f.id !== field.id && f.name === name)) throw duplicate(`同一表内已有名为「${name}」的字段`);
    next.name = name;
  }
  if (input.isRequired !== undefined) {
    if (typeof input.isRequired !== 'boolean') throw badRequest('isRequired 必须是布尔值');
    if (input.isRequired && ['autoNumber', 'createdAt', 'updatedAt', 'button', 'rollup', 'conditionalRollup', 'formula'].includes(field.type)) throw badRequest('只读字段不能设为必填');
    if (input.isRequired && !field.isRequired) checkExistingValues(db, field);
    next.isRequired = input.isRequired;
  }
  if (input.isUnique !== undefined) {
    if (typeof input.isUnique !== 'boolean') throw badRequest('isUnique 必须是布尔值');
    if (input.isUnique && ['autoNumber', 'createdAt', 'updatedAt', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula'].includes(field.type)) {
      throw badRequest('只读、附件和关联字段不能设置唯一值', { field: 'isUnique' });
    }
    if (input.isUnique) assertFieldValuesUnique(db, field);
    next.isUnique = input.isUnique;
  }
  if (input.description !== undefined) next.description = descriptionOf(input.description);
  if (input.options != null && JSON.stringify(input.options) !== JSON.stringify(field.options)) applyOptions(db, next, input.options as FieldOptions);
  // 没传 defaultValue 就沿用，但要按改完的选项再过一遍（服务端 FieldInput::apply 没传 defaultValue 的分支）：
  // 文本格式收紧后旧默认值不合邮箱 / 网址 / 电话时拒绝改字段，错误同样报在 defaultValue；传 null 清空的不校验。
  next.defaultValue = textDefaultValue(field.type, next.options, input.defaultValue !== undefined ? input.defaultValue : next.defaultValue);
  next.updatedAt = nowIso(db.clock());
  Object.assign(field, next);
  emitMeta(db, 'field', 'update', field.id, requireTable(db, field.tableId).baseId, field.tableId);
}

/* ---------- 建字段 / 关联 / picker（导出给测试用） ---------- */

/**
 * 建字段的核心（POST /tables/:id/fields 的 handler 本体）：校验 + 落库 + 视图收尾，
 * link 字段在这里做同事务的反向字段准备（见 prepareLink）。测试直接调用，不走 HTTP。
 */
export function createFieldEntity(db: MockDb, meta: TableMeta, input: Record<string, unknown>): Field {
  const name = cleanName(input.name, '字段名');
  const fields = liveFields(db, meta.id);
  if (fields.some((f) => f.name === name)) throw duplicate(`同一表内已有名为「${name}」的字段`);
  if (!FIELD_TYPES.includes(input.type as Field['type'])) throw badRequest(`不支持的字段类型：${String(input.type)}`);
  const type = input.type as Field['type'];
  if (input.isRequired !== undefined && typeof input.isRequired !== 'boolean') throw badRequest('isRequired 必须是布尔值');
  const isUnique = input.isUnique === true;
  if (input.isUnique !== undefined && typeof input.isUnique !== 'boolean') throw badRequest('isUnique 必须是布尔值');
  if (isUnique && ['autoNumber', 'createdAt', 'updatedAt', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula'].includes(type)) {
    throw badRequest('只读、附件和关联字段不能设置唯一值', { field: 'isUnique' });
  }
  const field = newField(meta.id, { name, type, options: normalizeOptions(type, input.options as RawOptions, []), description: descriptionOf(input.description), isRequired: input.isRequired === true, isUnique }, (fields.at(-1)?.position ?? 0) + STEP, false, db.clock());
  if (type === 'autoNumber' && fields.some((f) => f.type === 'autoNumber')) throw badRequest('每张表最多一个自动编号字段');
  if (field.isRequired) checkExistingValues(db, field);
  if (type === 'formula') {
    if (field.isRequired) throw badRequest('只读字段不能设为必填', { field: 'isRequired' });
    validateFormulaField(field, fields);
  }
  if (type === 'button') checkButtonAutomation(db, meta.id, (field.options as FieldOptions | null)?.automationId);
  if (type === 'link') prepareLink(db, meta, field, input.options as RawOptions | undefined);
  if (type === 'rollup') prepareRollup(db, meta, field);
  if (type === 'conditionalRollup') prepareConditionalRollup(db, meta, field);
  if (input.defaultValue !== undefined) field.defaultValue = textDefaultValue(field.type, field.options, input.defaultValue);
  db.fields.set(field.id, field);
  // 新字段排到每个网格视图的最后（其它视图类型没有列顺序）
  for (const view of liveViews(db, meta.id)) if (view.type === 'grid') view.config.fieldOrder.push(field.id);
  return field;
}

function checkExistingValues(db: MockDb, field: Field): void {
  const count = liveRecords(db, field.tableId).filter((row) => isEmptyValue(row.data[field.id])).length;
  if (count > 0) throw new HttpError(422, 'REQUIRED_NULL_VALUES', `字段「${field.name}」还有 ${count} 条记录为空，先填齐再设为必填`,
    { field: 'isRequired', fieldIds: [field.id], count });
}

function assertFieldValuesUnique(db: MockDb, field: Field): void {
  const seen = new Set<string>();
  for (const row of liveRecords(db, field.tableId)) {
    const value = row.data[field.id];
    if (value === null || value === undefined || value === '' || (Array.isArray(value) && value.length === 0)) continue;
    const key = JSON.stringify(value);
    if (seen.has(key)) throw new HttpError(409, 'DUPLICATE_VALUE', `字段「${field.name}」已有重复值，不能启用唯一约束`, { fieldId: field.id });
    seen.add(key);
  }
}

interface LinkOptionsShape {
  tableId: string;
  multiple: boolean;
  bidirectional: boolean;
  reverseFieldId: string | null;
  filter: null;
}

/**
 * 关联字段的事务内准备（与 crates/mt-db 的 prepare_link 同口径，合同 API-M7 §1.1）：
 * 请求不能带 reverseFieldId；目标表必须存在、同 Base、不在回收站；双向自表拒绝；
 * 双向时在目标表自动建反向字段（默认名 = 本表显示名，可改名），两端 reverseFieldId 互相回填。
 */
function prepareLink(db: MockDb, meta: TableMeta, field: Field, rawOptions: RawOptions): void {
  if (rawOptions && rawOptions.reverseFieldId !== undefined && rawOptions.reverseFieldId !== null) {
    throw new HttpError(400, 'LINK_TARGET_INVALID', 'reverseFieldId 由服务端回填，请求里不能带');
  }
  const options = field.options as unknown as LinkOptionsShape;
  const target = db.tables.get(options.tableId);
  if (!target || isDeleted(db, target.id)) throw new HttpError(400, 'LINK_TARGET_INVALID', '关联的目标表不存在');
  if (target.baseId !== meta.baseId) throw new HttpError(400, 'LINK_TARGET_INVALID', '关联的目标表必须在同一个数据空间里');
  if (options.bidirectional && target.id === meta.id) throw new HttpError(400, 'LINK_TARGET_INVALID', '同一张表不能和自己双向关联');
  checkLinkFilter(db, field, field.options);
  if (!options.bidirectional) return;
  const revName = cleanName(meta.name, '反向字段名');
  const revFields = liveFields(db, target.id);
  if (revFields.some((f) => f.name === revName)) throw duplicate(`同一表内已有名为「${revName}」的字段`);
  const rev = newField(
    target.id,
    { name: revName, type: 'link', options: { tableId: meta.id, multiple: true, bidirectional: true, reverseFieldId: field.id, filter: null } },
    (revFields.at(-1)?.position ?? 0) + STEP,
    false,
    db.clock(),
  );
  options.reverseFieldId = rev.id;
  db.fields.set(rev.id, rev);
  for (const view of liveViews(db, target.id)) if (view.type === 'grid') view.config.fieldOrder.push(rev.id);
  emitMeta(db, 'field', 'create', rev.id, meta.baseId, target.id);
}

function checkLinkFilter(db: MockDb, field: Field, options: FieldOptions | null): void {
  const rule = options?.filter;
  if (!rule || !('sourceFieldId' in rule)) return;
  const bad = () => badRequest('请选择指向同一张表的关联字段，且不能循环引用', { field: 'options.filter' });
  const source = db.fields.get(rule.sourceFieldId);
  const target = db.fields.get(rule.targetFieldId);
  if (!source || !target || db.deleted.has(source.id) || db.deleted.has(target.id) || source.type !== 'link' || target.type !== 'link' ||
    source.tableId !== field.tableId || target.tableId !== options?.tableId || !source.options?.tableId || source.options.tableId !== target.options?.tableId) throw bad();
  const seen = new Set([field.id]);
  let current: Field | undefined = source;
  while (current) {
    if (seen.has(current.id)) throw bad();
    seen.add(current.id);
    const filter: FieldOptions['filter'] = current.options?.filter;
    current = filter && 'sourceFieldId' in filter ? db.fields.get(filter.sourceFieldId) : undefined;
  }
}

interface RollupOptionsShape {
  linkFieldId: string;
  targetFieldId: string;
  agg: RollupAgg;
  filter: null;
  display?: unknown;
}

/**
 * 汇总字段的事务内准备（合同 API-M7 §2.1）：linkFieldId 必须是本表存活且未失效的 link 字段；
 * targetFieldId 必须属于目标表且是原值字段（排除 link / rollup / conditionalRollup / attachment /
 * button）；agg 与被汇总字段类型不匹配 → 400 ROLLUP_AGG_TYPE_MISMATCH；链深 > 3 →
 * 400 ROLLUP_DEPTH_EXCEEDED（被汇总字段限原值字段，链实际到不了第 2 层，这里是防御性口径）。
 */
function prepareRollup(db: MockDb, meta: TableMeta, field: Field): void {
  const options = field.options as unknown as RollupOptionsShape | null;
  const link = typeof options?.linkFieldId === 'string' ? db.fields.get(options.linkFieldId) : undefined;
  if (!options || !link || db.deleted.has(link.id) || link.tableId !== meta.id || link.type !== 'link') {
    throw new HttpError(400, 'ROLLUP_LINK_INVALID', '汇总字段必须选择本表里已有关联字段');
  }
  if (isLinkFieldInvalidated(db, link)) {
    throw new HttpError(400, 'ROLLUP_LINK_INVALID', `关联字段「${link.name}」已失效（目标表在回收站），不能创建汇总字段`);
  }
  const targetTableId = (link.options as FieldOptions | null)?.tableId;
  const target = typeof targetTableId === 'string' ? db.tables.get(targetTableId) : undefined;
  if (!target || isDeleted(db, target.id)) {
    throw new HttpError(400, 'ROLLUP_LINK_INVALID', '汇总的关联字段已失效（目标表不存在）');
  }
  const targetField = typeof options.targetFieldId === 'string' ? db.fields.get(options.targetFieldId) : undefined;
  if (!targetField || db.deleted.has(targetField.id) || targetField.tableId !== target.id) {
    throw new HttpError(400, 'ROLLUP_TARGET_INVALID', '被汇总字段必须是关联目标表里的字段');
  }
  if (!(ROLLUP_SOURCE_TYPES as readonly string[]).includes(targetField.type)) {
    throw new HttpError(400, 'ROLLUP_TARGET_INVALID', `字段「${targetField.name}」不能被汇总：只能选原值字段（关联 / 汇总 / 附件 / 按钮除外）`);
  }
  if (!rollupAggsForTargetType(targetField.type).includes(options.agg)) {
    throw new HttpError(400, 'ROLLUP_AGG_TYPE_MISMATCH', `聚合函数「${ROLLUP_AGG_LABELS[options.agg]}」与被汇总字段的类型不匹配`);
  }
  // 日期类目标的 min / max 结果是日期字符串，同样没有数值 display（合同 F1 §3）
  rejectDateRollupDisplay(options.agg, targetField, options.display);
  // 链深：新建的这层 rollup（1）+ 目标表沿既有 rollup 能走到的深度；超 3 拒绝（合同 §2.1）
  if (1 + rollupDepthOf(db, target.id, new Set([meta.id])) > 3) {
    throw new HttpError(400, 'ROLLUP_DEPTH_EXCEEDED', '汇总链路超过 3 层上限');
  }
}

interface ConditionalRollupOptionsShape {
  tableId: string;
  targetFieldId: string;
  agg: RollupAgg;
  filter: FilterGroup | null;
  display?: unknown;
}

/**
 * 条件汇总字段的事务内准备（合同 API-M7 §3，M7-C；与 crates/mt-db prepare_conditional_rollup 同口径）：
 * 目标表必须存在、同 Base、不在回收站、不能是本表（→ LINK_TARGET_INVALID）；被汇总字段必须属于
 * 目标表（→ ROLLUP_AGG_TYPE_MISMATCH）且是原值字段——派生 / 关联 → ROLLUP_DEPTH_EXCEEDED，
 * 附件 / 按钮 / 系统列 → ROLLUP_AGG_TYPE_MISMATCH；agg 与被汇总字段类型匹配。
 * filter 原样保存，值里的 {{本表字段Id}} 模板读时按本行求值（db.ts conditionalRollupValueOf）。
 */
function prepareConditionalRollup(db: MockDb, meta: TableMeta, field: Field): void {
  const options = field.options as unknown as ConditionalRollupOptionsShape;
  const tableId = typeof options?.tableId === 'string' ? options.tableId : '';
  if (!tableId) throw badRequest('条件汇总字段必须指向一个目标表', { field: 'options.tableId' });
  if (tableId === meta.id) throw new HttpError(400, 'LINK_TARGET_INVALID', '条件汇总不能以本表为目标');
  const target = db.tables.get(tableId);
  if (!target || isDeleted(db, target.id)) {
    throw new HttpError(400, 'LINK_TARGET_INVALID', '条件汇总的目标表在回收站里或不存在');
  }
  if (target.baseId !== meta.baseId) {
    throw new HttpError(400, 'LINK_TARGET_INVALID', '条件汇总的目标表必须在同一个数据空间里');
  }
  const targetField = typeof options.targetFieldId === 'string' ? db.fields.get(options.targetFieldId) : undefined;
  if (!targetField || db.deleted.has(targetField.id) || targetField.tableId !== target.id) {
    throw new HttpError(400, 'ROLLUP_AGG_TYPE_MISMATCH', '被汇总字段必须在目标表里');
  }
  if (targetField.type === 'link' || targetField.type === 'rollup' || targetField.type === 'conditionalRollup') {
    throw new HttpError(400, 'ROLLUP_DEPTH_EXCEEDED', '被汇总字段不能是关联或汇总字段');
  }
  if (targetField.type === 'attachment' || targetField.type === 'button' || targetField.type === 'autoNumber' || targetField.type === 'createdAt' || targetField.type === 'updatedAt') {
    throw new HttpError(400, 'ROLLUP_AGG_TYPE_MISMATCH', '被汇总字段必须是原值字段（附件、按钮、系统列不行）');
  }
  if (!rollupAggsForTargetType(targetField.type).includes(options.agg)) {
    throw new HttpError(400, 'ROLLUP_AGG_TYPE_MISMATCH', `聚合函数「${ROLLUP_AGG_LABELS[options.agg]}」不能作用于「${FIELD_TYPE_LABELS[targetField.type]}」字段`);
  }
  // 与 prepareRollup 同规则：日期类目标的 min / max 不能配数字显示格式（合同 F1 §3）
  rejectDateRollupDisplay(options.agg, targetField, options.display);
}

/**
 * 日期类（date / dateTime）被汇总字段的 min / max 结果还是日期字符串：百分比 / 货币等数字显示
 * 格式没有意义（合同 F1 §3，真后端在 prepare_rollup / prepare_conditional_rollup 拦）。
 * 请求带 display 才拒；不带 display 不重查，存量字段不在这里清洗。display 的形状仍归 db.ts。
 */
function rejectDateRollupDisplay(agg: RollupAgg, targetField: Field, display: unknown): void {
  if (!display || (agg !== 'min' && agg !== 'max')) return;
  if (targetField.type === 'date' || targetField.type === 'dateTime') {
    throw badRequest(`聚合函数「${ROLLUP_AGG_LABELS[agg]}」作用在「${FIELD_TYPE_LABELS[targetField.type]}」字段的结果是日期，不能配置数字显示格式`, { field: 'options.display' });
  }
}

/** 沿「rollup → link → 目标表」从这张表最多能走几层（防御性；rollupOptionsOf 缺形状按走不出去算） */
function rollupDepthOf(db: MockDb, tableId: string, seen: Set<string>): number {
  if (seen.has(tableId)) return 0;
  seen.add(tableId);
  let depth = 0;
  for (const f of liveFields(db, tableId)) {
    if ((f.type !== 'rollup' && f.type !== 'conditionalRollup') || db.deleted.has(f.id)) continue;
    depth = Math.max(depth, 1);
    const o = rollupOptionsOf(f);
    const link = o ? db.fields.get(o.linkFieldId) : undefined;
    const next = link && link.type === 'link' && !db.deleted.has(link.id) ? (link.options as FieldOptions | null)?.tableId : undefined;
    if (typeof next === 'string') depth = Math.max(depth, 1 + rollupDepthOf(db, next, seen));
  }
  return depth;
}

/** 删一端：对端降级为单向（bidirectional=false、reverseFieldId=null）；对端不存在 / 已删就跳过 */
export function downgradeReverseField(db: MockDb, field: Field): void {
  if (field.type !== 'link') return;
  const options = field.options as FieldOptions | null;
  if (!options?.bidirectional || typeof options.reverseFieldId !== 'string') return;
  const rev = db.fields.get(options.reverseFieldId);
  if (!rev || isDeleted(db, rev.id)) return;
  rev.options = { ...(rev.options ?? {}), bidirectional: false, reverseFieldId: null };
  rev.updatedAt = nowIso(db.clock());
  const revTable = db.tables.get(rev.tableId);
  if (revTable) emitMeta(db, 'field', 'update', rev.id, revTable.baseId, rev.tableId);
}

const PICKER_MAX_LIMIT = 50; // 合同 API-M7 §0.3：picker limit 最大 50

interface CandidatePage {
  items: { id: string; primary: string }[];
  nextCursor: string | null;
}

/**
 * 链接候选（合同 API-M7 §1.4）：path 的 tableId 是**目标表**；linkFieldId 必须是某个表里
 * 指向它的 link 字段。按目标表主字段文本不区分大小写包含匹配（q 为空 = 无条件取首页），
 * 按 position 排；cursor 是上一页末尾的偏移（mock 用偏移量，真后端是 position keyset）。
 */
export function linkCandidates(db: MockDb, tableId: string, query: URLSearchParams): CandidatePage {
  // 与真后端同口径：tableId = 关联字段所在表，linkFieldId 必须是这张表的 link 字段；候选返回它指向的目标表记录
  requireTable(db, tableId); // 字段所在表在回收站 → 404（后端 load_schema 同语义）
  const field = requireField(db, query.get('linkFieldId') ?? '');
  if (field.type !== 'link') throw badRequest('linkFieldId 不是关联字段', { field: 'linkFieldId' });
  if (field.tableId !== tableId) throw badRequest('linkFieldId：不是这张表的字段', { field: 'linkFieldId' });
  const targetId = (field.options as FieldOptions | null)?.tableId;
  if (typeof targetId !== 'string') {
    throw badRequest('linkFieldId 不是关联字段', { field: 'linkFieldId' });
  }
  const target = requireTable(db, targetId); // 目标表在回收站 → 404（失效字段的候选不可用）
  const rawLimit = query.get('limit');
  const limit = rawLimit === null || rawLimit === '' ? 10 : Number(rawLimit);
  if (!Number.isInteger(limit) || limit < 1 || limit > PICKER_MAX_LIMIT) {
    throw badRequest('limit 不合法', { field: 'limit', reason: `必须是 1–${PICKER_MAX_LIMIT} 的整数` });
  }
  const q = (query.get('q') ?? '').trim().toLowerCase();
  const filter = field.options?.filter;
  let sourceIds: string[] | null = null;
  if (filter && 'sourceFieldId' in filter) {
    try {
      const raw: unknown = JSON.parse(query.get('sourceValue') ?? '[]');
      if (!Array.isArray(raw) || raw.some((v) => typeof v !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(v))) throw new Error();
      sourceIds = raw as string[];
    } catch { throw badRequest('sourceValue 需要 UUID 数组', { field: 'sourceValue' }); }
    const targetField = db.fields.get(filter.targetFieldId);
    if (!targetField || db.deleted.has(targetField.id) || targetField.tableId !== target.id || targetField.type !== 'link') {
      throw badRequest('筛选字段已失效', { field: 'options.filter' });
    }
  }
  const primary = liveFields(db, target.id).find((f) => f.isPrimary);
  const all = liveRecords(db, target.id)
    .filter((r) => {
      if (!filter || !('targetFieldId' in filter) || sourceIds === null) return true;
      const value = r.data[filter.targetFieldId];
      return Array.isArray(value) && value.some((id) => typeof id === 'string' && sourceIds!.includes(id));
    })
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id))
    .map((r) => ({ id: r.id, primary: primary ? String(r.data[primary.id] ?? '') : '' }));
  const numericQ = /^\d+$/.test(q) ? q.replace(/^0+(?=\d)/, '') : null;
  const matched = q
    ? primary?.type === 'autoNumber'
      ? numericQ === null ? [] : all.filter((c) => c.primary === numericQ)
      : all.filter((c) => c.primary.toLowerCase().includes(q))
    : all;
  let start = 0;
  const rawCursor = query.get('cursor');
  if (rawCursor) {
    try {
      const parsed = JSON.parse(atob(rawCursor)) as { o?: unknown };
      if (typeof parsed.o === 'number' && Number.isInteger(parsed.o) && parsed.o >= 0) start = parsed.o;
    } catch {
      start = 0;
    }
  }
  const page = matched.slice(start, start + limit);
  const nextCursor = page.length && start + limit < matched.length ? btoa(JSON.stringify({ o: start + limit })) : null;
  return { items: page, nextCursor };
}

/* ---------- helpers ---------- */

function requireObject(body: unknown): Record<string, unknown> {
  if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
  return body;
}

function requirePalette(v: unknown): Base['color'] {
  if (typeof v !== 'string' || !isPaletteColorKey(v)) throw badRequest(`color 必须是调色板键，收到：${String(v)}`);
  return v;
}

function descriptionOf(v: unknown): string | null {
  if (v === undefined || v === null) return null;
  if (typeof v !== 'string') throw badRequest('description 必须是字符串');
  return v;
}

function requireBase(db: MockDb, id: string): Base {
  const base = db.bases.get(id);
  if (!base || isDeleted(db, id)) throw notFound('数据空间');
  return base;
}

function requireTable(db: MockDb, id: string): TableMeta {
  const meta = db.tables.get(id);
  if (!meta || isDeleted(db, id)) throw notFound('表');
  return meta;
}

function requireField(db: MockDb, id: string): Field {
  const field = db.fields.get(id);
  if (!field || isDeleted(db, id)) throw notFound('字段');
  return field;
}

function deleteTableCascade(db: MockDb, meta: TableMeta): void {
  recordTrash(db, 'table', meta.id, meta.name, meta.baseId, meta.id);
  db.deleted.add(meta.id);
  for (const f of liveFields(db, meta.id)) {
    recordTrash(db, 'field', f.id, f.name, meta.baseId, meta.id);
    db.deleted.add(f.id);
  }
  for (const v of liveViews(db, meta.id)) {
    recordTrash(db, 'view', v.id, v.name, meta.baseId, meta.id);
    db.deleted.add(v.id);
  }
  for (const r of liveRecords(db, meta.id)) {
    recordTrash(db, 'record', r.id, recordTrashTitle(db, meta.id, r), meta.baseId, meta.id);
    db.deleted.add(r.id);
  }
  softDeleteAutomationsOfTable(db, meta.id);
}

function assertUnique(names: string[], label: string): void {
  const seen = new Set<string>();
  for (const n of names) {
    if (seen.has(n)) throw new HttpError(409, 'DUPLICATE_VALUE', `${label}内名称重复：「${n}」`);
    seen.add(n);
  }
}

function parseFieldList(v: unknown): FieldSpec[] {
  if (v === undefined || v === null) return [];
  if (!Array.isArray(v)) throw badRequest('fields 必须是数组');
  return v.map((item, i) => {
    if (!isObject(item)) throw badRequest(`fields[${i}] 必须是对象`);
    const type = item.type as Field['type'];
    if (type === 'link') throw badRequest(`fields[${i}] 建表预置字段暂不支持关联字段：先建表，再在表上加关联字段`);
    if (type === 'rollup') throw badRequest(`fields[${i}] 建表预置字段暂不支持汇总字段：汇总要引用本表的关联字段，先建表再加`);
    if (type === 'conditionalRollup') throw badRequest(`fields[${i}] 建表预置字段暂不支持条件汇总字段：条件汇总要引用已存在的表，先建表再加`);
    const options = item.options as RawOptions;
    if (!FIELD_TYPES.includes(type)) throw badRequest(`fields[${i}].type 不支持：${String(item.type)}`);
    if (item.isRequired !== undefined && typeof item.isRequired !== 'boolean') throw badRequest(`fields[${i}].isRequired 必须是布尔值`);
    if (item.isUnique !== undefined && typeof item.isUnique !== 'boolean') throw badRequest(`fields[${i}].isUnique 必须是布尔值`);
    if (item.isUnique && ['autoNumber', 'createdAt', 'updatedAt', 'button', 'attachment', 'link', 'rollup', 'conditionalRollup', 'formula'].includes(type)) {
      throw badRequest(`fields[${i}].isUnique：只读、附件和关联字段不能设置唯一值`);
    }
    return { name: cleanName(item.name, `fields[${i}].name`), type, options, isRequired: item.isRequired === true, isUnique: item.isUnique === true };
  });
}

/**
 * 数字字段 PATCH 的选项合并（合同 F1 §2）：没传的键沿用现值；format 变了就先清掉与新格式不相关的键
 * （symbol / max），除非本次显式带了；然后重新 normalize（不匹配 → 400）。不重写记录。
 */
function mergeNumberOptions(field: Field, incoming: FieldOptions): FieldOptions {
  const NUMBER_KEYS = ['precision', 'format', 'symbol', 'max'] as const;
  const current = (field.options ?? { precision: 2 }) as Record<string, unknown>;
  const patch = incoming as unknown as Record<string, unknown>;
  const currentFormat = typeof current.format === 'string' ? current.format : 'number';
  const nextFormat = typeof patch.format === 'string' && patch.format ? patch.format : currentFormat;
  const merged: Record<string, unknown> = nextFormat !== currentFormat ? { precision: current.precision } : { ...current };
  if (nextFormat !== currentFormat && nextFormat !== 'number') merged.format = nextFormat;
  for (const key of NUMBER_KEYS) {
    if (patch[key] !== undefined && patch[key] !== null) merged[key] = patch[key];
  }
  if (merged.format === 'number') delete merged.format;
  return normalizeOptions('number', merged as RawOptions) as FieldOptions;
}

const TEXT_CONFLICT_SAMPLE = 5;

/**
 * 文本格式的默认值走与写入同一条校验（合同 F3）：不合规报 defaultValue，合规的裁空白后保存；其它类型原样。
 * 默认值为 null（清空）不校验。
 */
function textDefaultValue(type: Field['type'], options: FieldOptions | null | undefined, defaultValue: unknown): unknown {
  if (defaultValue === null) return null;
  if (type !== 'singleLineText') return defaultValue;
  const format = textFormatOf(type, options);
  if (format === 'plain') return defaultValue;
  if (typeof defaultValue !== 'string') throw badRequest('应为文本', { field: 'defaultValue', reason: '应为文本' });
  const r = normalizeTextValue(format, defaultValue);
  if (!r.ok) throw badRequest(r.issue, { field: 'defaultValue', reason: r.issue });
  return r.value;
}

/**
 * 选项按 id 对齐：已有的改名 / 改色，没有的是新增，消失的是删除（从记录里摘掉）。
 * 单行文本的格式（合同 F3）：切到邮箱 / 网址 / 电话前先扫旧值，有不合规的就拒绝改字段——错误给条数与前几条记录 id，
 * 不改任何记录、不回显原值；切回 plain 与格式不变只是放宽 / 不变，不扫。
 */
export function applyOptions(db: MockDb, field: Field, options: unknown): void {
  if (!isObject(options)) throw badRequest('options 必须是对象');
  if (field.type === 'collaborator') {
    const multiple = isObject(options) && options.multiple === true;
    if (!multiple && liveRecords(db, field.tableId).some((row) => {
      const value = row.data[field.id];
      return Array.isArray(value) && value.length > 1;
    })) throw badRequest('请先移除多余成员');
    field.options = { multiple };
    return;
  }
  if (field.type === 'link') {
    const next = normalizeOptions('link', options as FieldOptions) as FieldOptions;
    const current = field.options;
    if (!next || !current || next.tableId !== current.tableId || next.bidirectional !== current.bidirectional) {
      throw new HttpError(400, 'VALIDATION_FAILED', '关联字段的指向与方向不能修改；要调整就删除后重建', { field: 'options' });
    }
    checkLinkFilter(db, field, next);
    const multiple = next.multiple !== false;
    if (current.multiple !== false && !multiple) {
      const hasMany = liveRecords(db, field.tableId).some((row) => Array.isArray(row.data[field.id]) && (row.data[field.id] as unknown[]).length > 1);
      if (hasMany) throw badRequest('已有记录关联了多条数据，先移除多余关联再改为单条', { field: 'options.multiple' });
    }
    field.options = { ...current, multiple, filter: next.filter ?? null };
    return;
  }
  if (field.type === 'conditionalRollup') {
    const next = normalizeOptions('conditionalRollup', options as FieldOptions);
    const current = field.options;
    if (!next || !current || next.tableId !== current.tableId || next.targetFieldId !== current.targetFieldId || next.agg !== current.agg) {
      throw new HttpError(400, 'VALIDATION_FAILED', '汇总目标表、被汇总字段与聚合方式不能修改', { field: 'options' });
    }
    prepareConditionalRollup(db, requireTable(db, field.tableId), { ...field, options: next });
    field.options = next;
    return;
  }
  if (field.type === 'rollup') {
    // 汇总字段的链路与聚合方式建好后不可改（合同 API-M7 §2.1，对齐 link 的口径）；
    // 口径不变时只允许改显示配置 display（合同 F1 §3，与 conditionalRollup 同样的处理、与真后端一致）
    const next = normalizeOptions('rollup', options as FieldOptions);
    const current = field.options;
    if (!next || !current || next.linkFieldId !== current.linkFieldId || next.targetFieldId !== current.targetFieldId || next.agg !== current.agg) {
      throw new HttpError(400, 'VALIDATION_FAILED', '汇总字段的关联字段、被汇总字段与聚合方式不能修改；要调整就删除后重建', { field: 'options' });
    }
    // 只改 display：带 display 时按 prepareRollup 的同一规则拦日期类目标；不带 display 不重查（不清洗存量）
    const shape = next as unknown as RollupOptionsShape;
    const link = db.fields.get(shape.linkFieldId);
    const targetTableId = (link?.options as FieldOptions | null)?.tableId;
    const targetField = typeof targetTableId === 'string' ? db.fields.get(shape.targetFieldId) : undefined;
    if (targetField && targetField.tableId === targetTableId) rejectDateRollupDisplay(shape.agg, targetField, shape.display);
    field.options = next;
    return;
  }
  if (field.type === 'formula') {
    const next = normalizeOptions('formula', options as RawOptions);
    validateFormulaField({ ...field, options: next }, liveFields(db, field.tableId));
    field.options = next;
    return;
  }
  if (field.type === 'button') {
    field.options = normalizeOptions('button', options as FieldOptions);
    checkButtonAutomation(db, field.tableId, (field.options as FieldOptions | null)?.automationId);
    return;
  }
  if (field.type === 'singleLineText') {
    const next = normalizeOptions('singleLineText', options as RawOptions);
    const from = textFormatOfField(field);
    const to = textFormatOf('singleLineText', next);
    if (to !== 'plain' && to !== from) {
      let count = 0;
      const recordIds: string[] = [];
      for (const row of liveRecords(db, field.tableId)) {
        const v = row.data[field.id];
        if (v === null || v === undefined || textValueIssue(to, v) === null) continue;
        count += 1;
        if (recordIds.length < TEXT_CONFLICT_SAMPLE) recordIds.push(row.id);
      }
      if (count > 0) {
        const listed = recordIds.join('、') + (count > recordIds.length ? ' 等' : '');
        const reason = `有 ${count} 条记录的值不符合${TEXT_FORMAT_LABELS[to]}格式，请先修正再切换；记录：${listed}`;
        throw new HttpError(400, 'VALIDATION_FAILED', `options.format：${reason}`, { field: 'options.format', reason, count, recordIds });
      }
    }
    field.options = next;
    return;
  }
  if (field.type === 'number') {
    const p = (options as FieldOptions).precision;
    if (p !== undefined && (typeof p !== 'number' || !Number.isInteger(p) || p < 0 || p > 8)) throw badRequest('precision 必须是 0–8 的整数');
    field.options = mergeNumberOptions(field, options as FieldOptions);
    return;
  }
  if (field.type === 'singleSelect' || field.type === 'multiSelect') {
    const prevIds = new Set((field.options?.choices ?? []).map((c) => c.id));
    field.options = normalizeOptions(field.type, options as FieldOptions, field.options?.choices ?? []);
    const kept = new Set((field.options?.choices ?? []).map((c) => c.id));
    const removed = [...prevIds].filter((id) => !kept.has(id));
    if (removed.length) {
      for (const row of liveRecords(db, field.tableId)) {
        const v = row.data[field.id];
        if (field.type === 'singleSelect' && typeof v === 'string' && removed.includes(v)) row.data[field.id] = null;
        if (field.type === 'multiSelect' && Array.isArray(v)) row.data[field.id] = v.filter((x): x is string => typeof x === 'string' && !removed.includes(x));
      }
    }
    return;
  }
  if (Object.keys(options).length) throw badRequest(`「${field.name}」类型的字段没有 options`);
}
