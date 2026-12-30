import type {
  Automation, AutomationInput, AutomationVariable, Field, FindRecordsConfig, HttpMethod, RecordCreatedConfig, RelativeDateConfig, ScheduleConfig, SendNotificationConfig,
  Step, StepFields, StepType, Table, Trigger, TriggerType, UpdateTarget,
} from '@/api';
import type { HookField } from '@/api';
import { scanTemplate } from '@/features/webhook/webhookModel';
import { isFileType } from '@/shared/fieldMeta';
import type { ProcessingStep } from '@/api/importPlans';
import { categoryIssue, conditionFields, defaultPlan, hasConditions, newStep } from '@/features/importPlan/planModel';
import { legacyGraph } from './canvasModel';

/* ---------- 触发器 / 步骤的元信息 ---------- */

export const TRIGGER_TYPES: readonly TriggerType[] = [
  'manual', 'file_uploaded', 'record_created', 'record_deleted', 'record_updated', 'record_enters_condition', 'schedule', 'form_submitted', 'button_clicked', 'relative_date',
  'webhook_received',
];

export const TRIGGER_META: Record<TriggerType, { label: string; hint: string }> = {
  manual: { label: '手动运行', hint: '由用户点击运行，无需选择记录' },
  file_uploaded: { label: '手动上传文件', hint: '运行时上传 CSV、TSV 或 XLSX，文件行作为节点输入' },
  record_created: { label: '记录新建时', hint: '这张表里新增一条记录' },
  record_deleted: { label: '记录删除时', hint: '按删除前的记录判断条件并执行' },
  record_updated: { label: '记录更新时', hint: '指定字段（或任意字段）发生变化' },
  record_enters_condition: { label: '记录满足条件时', hint: '修改后从不满足变成满足的那一次' },
  schedule: { label: '定时', hint: '按服务端时区，每天 / 每周 / 每月' },
  form_submitted: { label: '表单提交时', hint: '某个表单视图收到一次提交' },
  button_clicked: { label: '按钮被点击时', hint: '网格里的按钮字段被点一下' },
  relative_date: { label: '临近日期时', hint: '日期字段 = 今天 + N 天的记录，每天提醒一次' },
  webhook_received: { label: '收到 Webhook', hint: '外部系统向这条自动化的入站端点 POST JSON；发布后生成端点地址与凭据' },
};

/** 要带着一条记录才跑得起来的触发器：手动运行时要挑记录 */
export const RECORD_TRIGGERS: readonly TriggerType[] = ['record_created', 'record_deleted', 'record_updated', 'record_enters_condition', 'button_clicked'];

export const STEP_TYPES: readonly StepType[] = ['process_data', 'filter_data', 'join_data', 'deduplicate', 'drop_columns', 'import_records', 'update_record', 'create_record', 'find_records', 'branch', 'loop', 'run_automation', 'ai_generate', 'send_notification', 'http_request'];

export const STEP_META: Record<StepType, { label: string; hint: string; output: string }> = {
  process_data: { label: '处理数据', hint: '转换、规则分类或 LLM 分类', output: 'rows · count' },
  filter_data: { label: '过滤数据', hint: '保留满足条件的行', output: 'rows · count' },
  join_data: { label: '数据关联', hint: '按匹配列从本批或已有表补充字段', output: 'rows · count' },
  deduplicate: { label: '数据去重', hint: '按组合键保留首行，可跳过表内已有记录', output: 'rows · count' },
  drop_columns: { label: '删除列', hint: '从数据流移除指定列', output: 'rows · count' },
  import_records: { label: '导入记录', hint: '将上游行数据写入目标表', output: 'rows · created · updated · skipped' },
  update_record: { label: '更新记录', hint: '改触发记录、指定记录，或「查询记录」查到的每一条', output: 'updated' },
  create_record: { label: '新建记录', hint: '往任意表里写一条', output: 'recordId' },
  find_records: { label: '查询记录', hint: '按条件找出记录，供后续节点使用', output: 'count · records · rows' },
  run_automation: { label: '调用自动化', hint: '异步启动同空间的手动规则，最多三层', output: 'childRunId' },
  ai_generate: { label: 'AI 生成', hint: '只发送选定字段，生成文本或结构化结果', output: 'result' },
  send_notification: { label: '发送通知', hint: '站内通知收件人；记录链接可点回那条记录', output: 'notificationId' },
  http_request: { label: 'HTTP 请求', hint: '调用外部接口：10 秒超时、不跟 3xx、不重试', output: 'status · body · headers' },
  branch: { label: '条件分支', hint: '根据一条记录是否满足条件，选择 then 或 else 路径', output: 'matched · steps' },
  loop: { label: '逐条循环', hint: '按查询结果顺序处理最多 100 条记录', output: 'processed' },
};

export const HTTP_METHODS: readonly HttpMethod[] = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'];
export const WEEKDAY_LABELS = ['', '周一', '周二', '周三', '周四', '周五', '周六', '周日'] as const;

export const KEY_PATTERN = /^[a-z][a-z0-9_]{0,31}$/;
export const MAX_STEPS = 32;
export const MAX_FIND_LIMIT = 100;
export const MAX_DAYS_BEFORE = 365;
const TIME_PATTERN = /^\d{2}:\d{2}$/;
const KEY_PREFIX: Record<StepType, string> = { process_data: 'p', filter_data: 'filter', join_data: 'join', deduplicate: 'dedup', drop_columns: 'drop', import_records: 'i', update_record: 'u', create_record: 'c', find_records: 'f', branch: 'branch', loop: 'loop', run_automation: 'run', ai_generate: 'ai', send_notification: 'n', http_request: 'h' };

/* ---------- 构造默认值 ---------- */

/** 新步骤的键：按类型取前缀，找一个没被占用的（f1、f2 …） */
export function newStepKey(steps: Step[], type: StepType): string {
  const used = new Set(steps.map((s) => s.key));
  for (let n = 1; n < 1000; n += 1) {
    const key = `${KEY_PREFIX[type]}${n}`;
    if (!used.has(key)) return key;
  }
  return `${KEY_PREFIX[type]}_x`;
}

/** title：send_notification 的初始标题。「新建自动化」的默认草稿要直接落库，得带非空的（服务端校验 title 不能为空） */
export function defaultStep(type: StepType, tableId: string, key: string, title = '', table?: Table | null): Step {
  const base = { key, name: null };
  switch (type) {
    case 'filter_data':
      return { ...base, type, config: { input: '{{trigger.rows}}', conditions: { any: false, rules: [{ field: '', op: 'not_empty', value: '' }] } } };
    case 'join_data':
    case 'deduplicate':
      return { ...base, type, config: { input: '{{trigger.rows}}', keys: [], sourceKeys: [], mappings: [] } };
    case 'drop_columns':
      return { ...base, type, config: { input: '{{trigger.rows}}', columns: [] } };
    case 'process_data':
      return { ...base, type, config: { input: '{{trigger.rows}}', operations: [{ ...newStep('transform'), id: key }] } };
    case 'import_records':
      return { ...base, type, config: { input: '{{trigger.rows}}', plan: table ? defaultPlan(table) : {
        tableId, mappings: [], steps: [], matchGroups: [], onMatch: 'skip', onMissing: 'create', updateFields: [], executionMode: 'confirm', createLinkedRecords: false,
      } } };
    case 'update_record':
      return { ...base, type, config: { tableId, target: { kind: 'trigger' }, fields: {} } };
    case 'create_record':
      return { ...base, type, config: { tableId, fields: {} } };
    case 'find_records':
      return { ...base, type, config: { tableId, filter: null, sort: [], limit: 10 } };
    case 'branch': {
      const field = table?.fields.find((f) => !isValueless(f));
      return { ...base, type, config: { source: { kind: 'trigger' }, condition: { conj: 'and', children: field ? [{ fieldId: field.id, op: 'is_not_empty' }] : [] }, thenSteps: [], elseSteps: [] } };
    }
    case 'loop':
      return { ...base, type, config: { findStepKey: '', steps: [] } };
    case 'run_automation': return { ...base, type, config: { automationId: '', variables: {} } };
    case 'ai_generate': return { ...base, type, config: { connectionId: '', prompt: '', inputFields: [], maxTokens: 300, outputKeys: [] } };
    case 'send_notification':
      return { ...base, type, config: { to: { kind: 'base' }, channels: ['in_app'], title, body: null, recordId: null } };
    case 'http_request':
      return { ...base, type, config: { url: '', method: 'POST', headers: null, body: null } };
  }
}

/** 新触发器的默认配置：日期 / 按钮字段先挑表里第一个合适的，表单视图挑第一个 */
export function defaultTrigger(type: TriggerType, table: Table): Trigger {
  const firstOf = (pred: (f: Field) => boolean) => table.fields.find(pred)?.id ?? '';
  const form = table.views.find((v) => v.type === 'form');
  switch (type) {
    case 'manual': return { type, config: {} };
    case 'file_uploaded': return { type, config: {} };
    case 'record_deleted':
    case 'record_created':
      return { type, config: { condition: null } satisfies RecordCreatedConfig };
    case 'record_updated':
      return { type, config: { watchFieldIds: null, condition: null } };
    case 'record_enters_condition':
      return { type, config: { condition: null } };
    case 'schedule':
      return { type, config: { every: 'day', time: '09:00' } satisfies ScheduleConfig };
    case 'form_submitted':
      return { type, config: { viewId: form?.id ?? '' } };
    case 'button_clicked':
      return { type, config: { fieldId: firstOf((f) => f.type === 'button') } };
    case 'relative_date':
      return { type, config: { fieldId: firstOf((f) => f.type === 'date' || f.type === 'dateTime'), daysBefore: 3, time: '09:00' } satisfies RelativeDateConfig };
    case 'webhook_received':
      return { type, config: { fields: [{ name: 'amount', type: 'number', required: true }], retentionDays: DEFAULT_HOOK_RETENTION_DAYS } };
  }
}

/** 列表 / 头部用的触发器一句话 */
export function describeTrigger(trigger: Trigger, table?: Pick<Table, 'fields' | 'views'> | null): string {
  const nameOf = (id: string | undefined) => {
    const f = table?.fields.find((x) => x.id === id);
    if (f) return f.name;
    const v = table?.views.find((x) => x.id === id);
    return v?.name ?? '';
  };
  const c = cfg(trigger);
  switch (trigger.type) {
    case 'manual': return TRIGGER_META.manual.label;
    case 'file_uploaded': return TRIGGER_META.file_uploaded.label;
    case 'record_deleted':
    case 'record_created':
      return TRIGGER_META[trigger.type].label + (c.condition ? ' · 带条件' : '');
    case 'record_updated': {
      const watch = c.watchFieldIds as string[] | null | undefined;
      if (!watch || watch.length === 0) return TRIGGER_META.record_updated.label + (c.condition ? ' · 带条件' : '');
      const first = nameOf(watch[0]);
      return `记录更新时 · ${first}${watch.length > 1 ? ` 等 ${watch.length} 个字段` : ''}`;
    }
    case 'record_enters_condition':
      return TRIGGER_META.record_enters_condition.label;
    case 'schedule': {
      const s = c as unknown as ScheduleConfig;
      const when = s.every === 'week' ? `每${WEEKDAY_LABELS[s.weekday ?? 1] ?? '周一'}` : s.every === 'month' ? `每月 ${s.monthDay ?? 1} 号` : '每天';
      return `定时 · ${when} ${s.time}`;
    }
    case 'form_submitted':
      return `表单提交时 · ${nameOf(c.viewId as string)}`;
    case 'button_clicked':
      return `按钮被点击时 · ${nameOf(c.fieldId as string)}`;
    case 'relative_date': {
      const d = c as unknown as RelativeDateConfig;
      return `临近日期时 · ${nameOf(d.fieldId)}${d.daysBefore > 0 ? `前 ${d.daysBefore} 天` : '当天'} ${d.time}`;
    }
    case 'webhook_received':
      return `${TRIGGER_META.webhook_received.label} · ${webhookFields(trigger).map((f) => f.name).join('、') || '未声明字段'}`;
  }
}

/** 触发器配置当字典读（编辑器里按触发器类型逐键取） */
export const cfg = (trigger: Trigger): Record<string, unknown> => trigger.config as unknown as Record<string, unknown>;

export const MAX_VARIABLES = 20;

/** 收到 Webhook 的字段上限 / 保留天数（合同 API-M12 §2） */
export const MAX_HOOK_FIELDS = 32;
export const DEFAULT_HOOK_RETENTION_DAYS = 7;
export const MAX_HOOK_RETENTION_DAYS = 90;
export const DEFAULT_HOOK_STRING_CHARS = 1000;
export const MAX_HOOK_STRING_CHARS = 10_000;
export const HOOK_FIELD_TYPES: readonly { value: HookField['type']; label: string }[] = [
  { value: 'string', label: '字符串' }, { value: 'number', label: '数字' }, { value: 'boolean', label: '布尔' },
];

/** 触发器声明的入站字段（只有 webhook_received 有） */
export function webhookFields(trigger: Trigger): HookField[] {
  if (trigger.type !== 'webhook_received') return [];
  const list = cfg(trigger).fields;
  return Array.isArray(list) ? (list as HookField[]) : [];
}

/** 已声明的入站字段名：`{{trigger.body.<name>}}` 只能引用这些 */
export function webhookBodyNames(trigger: Trigger | null | undefined): string[] {
  return trigger ? webhookFields(trigger).map((f) => f.name.trim()).filter(Boolean) : [];
}

/** 触发器声明的运行时变量（只有手动 / 文件上传触发器有） */
export function triggerVariables(trigger: Trigger): AutomationVariable[] {
  if (trigger.type !== 'manual' && trigger.type !== 'file_uploaded') return [];
  const list = cfg(trigger).variables;
  return Array.isArray(list) ? (list as AutomationVariable[]) : [];
}

/** 变量名能不能放在 {{vars.名字}} 里；不行返回原因 */
export function variableKeyError(key: string): string | null {
  const k = key.trim();
  if (!k) return '变量名不能为空';
  if (k.length > 64) return '变量名不超过 64 个字';
  if (k.includes('.') || k.includes('{{') || k.includes('}}')) return '变量名不能带点号或花括号';
  return null;
}

export function describeTarget(target: UpdateTarget): string {
  if (target.kind === 'trigger') return '触发它的那条记录';
  if (target.kind === 'record') return `记录 ${target.recordId || '（未填）'}`;
  return `「${target.stepKey}」查到的每一条`;
}

/* ---------- 模板 ---------- */

export interface TemplateCtx {
  /** 触发器上下文表的字段（按钮没有值，不算） */
  ctxFields: Field[];
  /** 排在前面的步骤（含类型，用来判断输出路径） */
  priorSteps: Step[];
  /** 触发器声明的变量名，{{vars.*}} 只能引用这些 */
  vars?: string[];
  /** 触发器声明的入站字段名，{{trigger.body.<name>}} 只能引用这些（合同 API-M12 §2） */
  body?: string[];
}

/** 一段配置里的全部占位符名字（递归扫所有字符串） */
export function scanTemplates(v: unknown, out: string[] = []): string[] {
  if (typeof v === 'string') {
    const scan = scanTemplate(v);
    if (scan.error) return out;
    for (const n of scan.names) if (!out.includes(n)) out.push(n);
  } else if (Array.isArray(v)) {
    for (const x of v) scanTemplates(x, out);
  } else if (v && typeof v === 'object') {
    for (const x of Object.values(v as Record<string, unknown>)) scanTemplates(x, out);
  }
  return out;
}

/** 占位符路径是否合法；不合法返回人话原因 */
export function templatePathError(path: string, ctx: TemplateCtx): string | null {
  const seg = path.split('.');
  if (seg[0] === 'record') return ['id', 'version', 'tableId', 'createdAt', 'updatedAt'].includes(seg[1] ?? '') && seg.length === 2 ? null : `record 后面只能跟 id / version / tableId / createdAt / updatedAt`;
  if (seg[0] === 'trigger' && seg[1] === 'body') {
    // 只有「收到 Webhook」触发器有入站数据，而且只能引用声明过的字段；裸 {{trigger.body}} 不行（合同 API-M12 §2）
    if (!(ctx.body ?? []).length) return 'trigger.body 只能在「收到 Webhook」触发器里用';
    if (seg.length !== 3) return 'trigger.body 后面只能跟触发器里声明的输入字段';
    return ctx.body!.includes(seg[2]!) ? null : `入站字段 ${path} 没有在触发器里声明`;
  }
  if (seg[0] === 'trigger') return ((['fieldId', 'time', 'date', 'viewId', 'fileName', 'sheetName'].includes(seg[1] ?? '') && seg.length === 2) || ['rows', 'before', 'after', 'changedFieldIds'].includes(seg[1] ?? '')) ? null : '不认识的触发数据路径';
  if (seg[0] === 'vars') return seg.length !== 2 ? 'vars 后面只能跟变量名' : (ctx.vars ?? []).includes(seg[1]!) ? null : `变量 ${path} 没有在触发器里定义`;
  if (ctx.ctxFields.some((f) => f.id === seg[0])) return seg.length === 1 ? null : `字段占位符直接写字段，不带下一级`;
  if (seg[0] === 'steps') {
    const step = ctx.priorSteps.find((s) => s.key === seg[1]);
    if (!step) return `steps.${seg[1] ?? ''} 不是排在前面的步骤`;
    const rest = seg.slice(2);
    if (rest.length === 0) return `steps.${step.key} 后面要跟输出的键`;
    const k = rest[0];
    switch (step.type) {
      case 'process_data':
      case 'filter_data':
      case 'join_data':
      case 'deduplicate':
      case 'drop_columns':
        return (k === 'rows' || (k === 'count' && rest.length === 1)) ? null : '处理数据输出 rows 或 count';
      case 'import_records':
        return (k === 'rows' || (['created', 'updated', 'skipped'].includes(k ?? '') && rest.length === 1)) ? null : '导入节点输出 rows、created、updated 或 skipped';
      case 'update_record':
        return k === 'updated' && rest.length === 1 ? null : `「${step.key}」是更新记录，只有 updated`;
      case 'create_record':
        return k === 'recordId' && rest.length === 1 ? null : `「${step.key}」是新建记录，只有 recordId`;
      case 'run_automation': return k === 'childRunId' && rest.length === 1 ? null : '调用自动化输出 childRunId';
      case 'ai_generate': return k === 'result' && (rest.length === 1 || (rest.length === 2 && step.config.outputKeys.includes(rest[1]!))) ? null : '未知生成结果字段';
      case 'send_notification':
        return k === 'notificationId' && rest.length === 1 ? null : `「${step.key}」是发送通知，只有 notificationId`;
      case 'http_request':
        return (['status', 'body', 'headers'].includes(k ?? '') && rest.length <= 2) ? null : `「${step.key}」是 HTTP 请求，只有 status / body / headers`;
      case 'find_records':
        if (k === 'count' && rest.length === 1) return null;
        if (k === 'records' && rest.length >= 3 && /^\d+$/.test(rest[1] ?? '')) return null;
        return `「${step.key}」是查询记录：count 或 records.序号.字段`;
    }
  }
  return `不认识的占位符 ${path}：写触发表的字段、record.*、trigger.* 或 steps.<前面步骤的键>.*`;
}

/** 草稿里的全部非法占位符（去重） */
export function unknownTemplates(input: unknown, ctx: TemplateCtx): string[] {
  return scanTemplates(input).filter((p) => templatePathError(p, ctx) !== null);
}

/* ---------- 校验（与后端同口径，path 对应服务端的 details.field） ---------- */

export interface DraftIssue {
  /** 对应服务端 details.field，例如 steps[2].config.tableId */
  path: string;
  message: string;
}

const isTime = (v: unknown) => typeof v === 'string' && TIME_PATTERN.test(v) && Number(v.slice(0, 2)) < 24 && Number(v.slice(3)) < 60;

function triggerIssue(trigger: Trigger, table: Table | null): DraftIssue | null {
  const c = cfg(trigger);
  const needField = (id: unknown, pred: (f: Field) => boolean, msg: string): DraftIssue | null => {
    const f = table?.fields.find((x) => x.id === id);
    if (!f) return { path: 'trigger.config.fieldId', message: '请选择字段' };
    return pred(f) ? null : { path: 'trigger.config.fieldId', message: msg };
  };
  switch (trigger.type) {
    case 'manual':
    case 'file_uploaded': {
      const vars = triggerVariables(trigger);
      if (vars.length > MAX_VARIABLES) return { path: 'trigger.config.variables', message: `变量最多 ${MAX_VARIABLES} 个` };
      for (let i = 0; i < vars.length; i += 1) {
        const v = vars[i]!;
        const key = variableKeyError(v.key ?? '');
        if (key) return { path: `trigger.config.variables[${i}].key`, message: key };
        if (vars.slice(0, i).some((x) => x.key.trim() === v.key.trim())) return { path: `trigger.config.variables[${i}].key`, message: '变量名重复' };
        if ((v.description ?? '').length > 200) return { path: `trigger.config.variables[${i}].description`, message: '变量说明最多 200 个字' };
        if ((v.default ?? '').length > 1000) return { path: `trigger.config.variables[${i}].default`, message: '默认值最多 1000 个字' };
      }
      return null;
    }
    case 'schedule': {
      if (!isTime(c.time)) return { path: 'trigger.config.time', message: '时间写成 HH:MM，例如 09:00' };
      if (c.every === 'week' && !(Number.isInteger(c.weekday) && (c.weekday as number) >= 1 && (c.weekday as number) <= 7)) return { path: 'trigger.config.weekday', message: '请选择星期' };
      if (c.every === 'month' && !(Number.isInteger(c.monthDay) && (c.monthDay as number) >= 1 && (c.monthDay as number) <= 28)) return { path: 'trigger.config.monthDay', message: '几号要在 1–28 之间' };
      return null;
    }
    case 'form_submitted':
      return table?.views.some((v) => v.id === c.viewId && v.type === 'form') ? null : { path: 'trigger.config.viewId', message: '请选择这张表的表单视图' };
    case 'button_clicked':
      return needField(c.fieldId, (f) => f.type === 'button', '要选按钮字段');
    case 'relative_date': {
      const f = table?.fields.find((x) => x.id === c.fieldId);
      if (!f) return { path: 'trigger.config.fieldId', message: '请选择日期字段' };
      if (f.type !== 'date' && f.type !== 'dateTime') return { path: 'trigger.config.fieldId', message: '要选日期或日期时间字段' };
      if (!isTime(c.time)) return { path: 'trigger.config.time', message: '时间写成 HH:MM，例如 09:00' };
      if (!(Number.isInteger(c.daysBefore) && (c.daysBefore as number) >= 0 && (c.daysBefore as number) <= MAX_DAYS_BEFORE)) return { path: 'trigger.config.daysBefore', message: `提前天数在 0–${MAX_DAYS_BEFORE} 之间` };
      return null;
    }
    case 'record_updated': {
      const watch = c.watchFieldIds;
      if (watch && (!Array.isArray(watch) || watch.some((id) => !table?.fields.some((f) => f.id === id)))) return { path: 'trigger.config.watchFieldIds', message: '监听的字段里有不属于这张表的' };
      return null;
    }
    case 'record_enters_condition':
      return (c.condition as { children?: unknown[] } | null)?.children?.length ? null : { path: 'trigger.config.condition', message: '至少加一个条件' };
    case 'webhook_received':
      return webhookTriggerIssue(trigger);
    default:
      return null;
  }
}

/** 入站触发器的校验（合同 API-M12 §2，与服务端同口径）：字段 1–32 个、名字同步骤 key 且不重复、至少一个必填、
 *  字符串长度上限 1–10000；保留天数 1–90；草稿样例要与声明一致（事件号可省略） */
export function webhookTriggerIssue(trigger: Trigger): DraftIssue | null {
  if (trigger.type !== 'webhook_received') return null;
  const c = cfg(trigger);
  const raw = c.fields;
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_HOOK_FIELDS) return { path: 'trigger.config.fields', message: `输入字段要 1–${MAX_HOOK_FIELDS} 个` };
  const fields = raw as HookField[];
  for (let i = 0; i < fields.length; i += 1) {
    const f = fields[i]!;
    const at = `trigger.config.fields[${i}]`;
    if (typeof f.name !== 'string' || !KEY_PATTERN.test(f.name) || f.name === 'eventId') return { path: `${at}.name`, message: '字段名只能是小写字母、数字、下划线，以字母开头，最长 32；不能用 eventId' };
    if (fields.slice(0, i).some((x) => x.name === f.name)) return { path: `${at}.name`, message: '字段名重复' };
    if (!HOOK_FIELD_TYPES.some((t) => t.value === f.type)) return { path: `${at}.type`, message: '类型只能是字符串、数字或布尔' };
    const max = f.maxLength;
    if (max !== undefined && (f.type !== 'string' || !Number.isInteger(max) || max < 1 || max > MAX_HOOK_STRING_CHARS)) return { path: `${at}.maxLength`, message: `长度上限要在 1–${MAX_HOOK_STRING_CHARS} 之间，只有字符串字段能设` };
  }
  if (!fields.some((f) => f.required)) return { path: 'trigger.config.fields', message: '至少一个字段必填' };
  const days = c.retentionDays ?? DEFAULT_HOOK_RETENTION_DAYS;
  if (!Number.isInteger(days) || (days as number) < 1 || (days as number) > MAX_HOOK_RETENTION_DAYS) return { path: 'trigger.config.retentionDays', message: `保留天数在 1–${MAX_HOOK_RETENTION_DAYS} 之间` };
  const sample = c.sample;
  if (sample == null) return null;
  if (typeof sample !== 'object' || Array.isArray(sample)) return { path: 'trigger.config.sample', message: '样例须是 JSON 对象' };
  const s = sample as Record<string, unknown>;
  for (const key of Object.keys(s)) {
    if (key === 'eventId') continue;
    const f = fields.find((x) => x.name === key);
    if (!f) return { path: `trigger.config.sample.${key}`, message: '没有声明的字段' };
    const v = s[key];
    const ok = f.type === 'string' ? typeof v === 'string' && [...v].length <= (f.maxLength ?? DEFAULT_HOOK_STRING_CHARS) : f.type === 'number' ? typeof v === 'number' && Number.isFinite(v) : typeof v === 'boolean';
    if (!ok) return { path: `trigger.config.sample.${key}`, message: f.type === 'string' ? (typeof v === 'string' ? '超过长度上限' : '要的是字符串') : f.type === 'number' ? '要的是数字' : '要的是布尔值' };
  }
  for (const f of fields.filter((x) => x.required)) {
    if (!(f.name in s)) return { path: `trigger.config.sample.${f.name}`, message: '必填字段没有填' };
  }
  return null;
}

function stepIssue(step: Step, i: number, base: { tables: Table[]; ctxTable: Table | null; prior: Step[] }): DraftIssue | null {
  const at = (key: string) => `steps[${i}].config.${key}`;
  if (!KEY_PATTERN.test(step.key)) return { path: `steps[${i}].key`, message: '键只能是小写字母、数字、下划线，以字母开头，最长 32' };
  if (step.type === 'process_data' || step.type === 'filter_data' || step.type === 'join_data' || step.type === 'deduplicate' || step.type === 'drop_columns' || step.type === 'import_records') {
    const valid = step.config.input === '{{trigger.rows}}' || base.prior.some((s) =>
      (s.type === 'process_data' || s.type === 'filter_data' || s.type === 'join_data' || s.type === 'deduplicate' || s.type === 'drop_columns' || s.type === 'import_records' || s.type === 'find_records') && step.config.input === `{{steps.${s.key}.rows}}`);
    if (!valid) return { path: at('input'), message: '请选择触发数据或前面数据节点的行输出' };
  }
  const tableId = 'tableId' in step.config ? step.config.tableId : undefined;
  const target = base.tables.find((t) => t.id === tableId);
  if (!['run_automation', 'ai_generate', 'send_notification', 'http_request', 'process_data', 'filter_data', 'join_data', 'deduplicate', 'drop_columns', 'import_records'].includes(step.type)) {
    if (!target) return { path: at('tableId'), message: '请选择表' };
  }
  switch (step.type) {
    case 'filter_data':
      if (!hasConditions(step.config.conditions) || conditionFields(step.config.conditions).some((f) => !f.trim()))
        return { path: at('conditions'), message: '请配置过滤条件和字段' };
      return null;
    case 'join_data':
    case 'deduplicate': {
      const c = step.config;
      const join = step.type === 'join_data';
      const valid = (k: string) => c.tableId ? target?.fields.some(f => f.id === k) : !!k.trim();
      if (!c.keys.length || c.keys.length > 10 || c.keys.some(k => !k.trim()) ||
          c.sourceKeys.length !== (join || c.tableId ? c.keys.length : 0) || c.sourceKeys.some(k => !valid(k)) ||
          new Set(c.sourceKeys).size !== c.sourceKeys.length)
        return { path: at('keys'), message: '请逐一配置匹配列' };
      if (join && (!c.mappings.length || c.mappings.some(m => !valid(m.source) || !m.output.trim()) ||
          new Set(c.mappings.map(m => m.output)).size !== c.mappings.length))
        return { path: at('mappings'), message: '请选择关联字段并填写不重复的输出列名' };
      if ([c.when, c.candidates].some(g => g && (!hasConditions(g) || conditionFields(g).some(k => !k.trim()))))
        return { path: at('when'), message: '请补充关联条件' };
      return null;
    }
    case 'drop_columns':
      if (!step.config.columns.length || step.config.columns.some((c) => !c.trim()))
        return { path: at('columns'), message: '请选择要删除的列' };
      return null;
    case 'process_data': {
      const { input, operations } = step.config;
      if (!input) return { path: at('input'), message: '请选择数据来源' };
      if (!operations.length) return { path: at('operations'), message: '至少添加一个处理操作' };
      if (operations.some((o) => o.type !== operations[0]?.type)) return { path: at('operations'), message: '一个处理节点只能放同一类操作' };
      for (const [j, operation] of operations.entries()) {
        const atOp = (key: string) => at(`operations[${j}].${key}`);
        if (!operation.output.trim()) return { path: atOp('output'), message: '填写输出字段名' };
        if (operation.type === 'transform' && operation.action !== 'constant' && !operation.input.length)
          return { path: atOp('input'), message: '请选择输入字段' };
        if (operation.type === 'rules' && !operation.rules.length) return { path: atOp('rules'), message: '添加分类规则' };
        if (operation.type === 'llm') {
          const problem = categoryIssue(operation, base.tables);
          if (problem) return { path: at(`operations[${j}]`), message: problem };
        }
      }
      return null;
    }
    case 'import_records': {
      const { input, plan } = step.config;
      if (!input) return { path: at('input'), message: '请选择数据来源' };
      const table = base.tables.find((t) => t.id === plan.tableId);
      if (!table) return { path: at('plan.tableId'), message: '请选择目标表' };
      if (!plan.mappings.length || plan.mappings.some((m) => !m.source.trim() || !table.fields.some((f) => f.id === m.fieldId)))
        return { path: at('plan.mappings'), message: '请配置有效的字段映射' };
      if (plan.onMatch === 'update' && (!plan.matchGroups.length || !plan.updateFields.length))
        return { path: at('plan.matchGroups'), message: '更新记录需要匹配字段和更新字段' };
      return null;
    }
    case 'update_record':
    case 'create_record': {
      const entries = Object.entries(step.config.fields as StepFields);
      if (entries.length === 0) return { path: at('fields'), message: '至少给一个字段赋值' };
      for (const [fid, v] of entries) {
        const f = target?.fields.find((x) => x.id === fid);
        if (!f) return { path: `${at('fields')}.${fid}`, message: `字段 ${fid} 已不在表里` };
        if (isFileType(f.type)) return { path: `${at('fields')}.${fid}`, message: `「${f.name}」是附件，自动化不能写` };
    if (isValueless(f)) return { path: `${at('fields')}.${fid}`, message: `「${f.name}」没有值，不能赋值` };
        if (f.type !== 'checkbox' && f.type !== 'multiSelect' && typeof v === 'string' && !v.includes('{{') && !v.trim()) return { path: `${at('fields')}.${fid}`, message: `「${f.name}」的值是空的` };
      }
      if (step.type === 'update_record') {
        const t = step.config.target;
        if (t.kind === 'record' && !t.recordId.trim()) return { path: at('target.recordId'), message: '填记录 id，或用 {{…}} 取' };
        if (t.kind === 'step') {
          const src = base.prior.find((s) => s.key === t.stepKey);
          if (!src) return { path: at('target.stepKey'), message: '要引用排在前面的「查询记录」步骤' };
          if (src.type !== 'find_records') return { path: at('target.stepKey'), message: '只能引用「查询记录」步骤' };
        }
      }
      return null;
    }
    case 'find_records': {
      const limit = (step.config as FindRecordsConfig).limit;
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_FIND_LIMIT) return { path: at('limit'), message: `条数在 1–${MAX_FIND_LIMIT} 之间` };
      for (const s of (step.config as FindRecordsConfig).sort) {
        if (!target?.fields.some((f) => f.id === s.fieldId)) return { path: at('sort'), message: '排序字段不属于目标表' };
      }
      return null;
    }
    case 'run_automation': return step.config.automationId ? null : { path: at('automationId'), message: '请选择自动化' };
    case 'ai_generate': return step.config.connectionId && step.config.prompt.trim() && step.config.inputFields.length ? null : { path: at('prompt'), message: '请配置模型、输入字段和提示词' };
    case 'send_notification': {
      const c = step.config as SendNotificationConfig;
      if (!c.title.trim()) return { path: at('title'), message: '写个标题' };
      if (c.to.kind === 'users' && c.to.userIds.length === 0) return { path: at('to.userIds'), message: '至少选一个收件人' };
      return null;
    }
    case 'branch': {
      const c = step.config;
      if (!c.condition.children.length) return { path: at('condition'), message: '请添加至少一个分支条件' };
      if (c.source.kind === 'step') {
        const key = c.source.stepKey;
        if (!base.prior.some((s) => s.type === 'find_records' && s.key === key)) return { path: at('source.stepKey'), message: '分支来源必须是前面的查询记录步骤' };
      }
      return null;
    }
    case 'loop':
      if (!base.prior.some((s) => s.type === 'find_records' && s.key === step.config.findStepKey)) return { path: at('findStepKey'), message: '选择前面的查询记录步骤' };
      if (!step.config.steps.length) return { path: at('steps'), message: '循环里至少添加一个步骤' };
      return null;
    case 'http_request': {
      const url = step.config.url.trim();
      if (!/^https?:\/\//i.test(url)) return { path: at('url'), message: '地址要以 http:// 或 https:// 开头' };
      return null;
    }
  }
}

export const isValueless = (f: Field) => f.type === 'button' || f.type === 'autoNumber' || f.type === 'createdAt' || f.type === 'updatedAt';
/** 自动化里不能当作「有值的字段」用的：没值的 + 附件（服务端不让自动化写附件） */
export const notAssignable = (f: Field) => isValueless(f) || isFileType(f.type);

export interface DraftContext {
  /** Base 下的全部表（步骤可以跨表；context 表是 tableId 那张） */
  tables: Table[];
}

/** 保存前的本地校验；与后端同口径，path 与服务端 details.field 一致 */
export function validateDraft(draft: AutomationInput, ctx: DraftContext): DraftIssue | null {
  if (!draft.name.trim()) return { path: 'name', message: '给这个自动化起个名字' };
  if (draft.name.trim().length > 100) return { path: 'name', message: '名字最多 100 个字' };
  if ((draft.description ?? '').length > 500) return { path: 'description', message: '说明最多 500 个字' };
  const ctxTable = ctx.tables.find((t) => t.id === draft.tableId) ?? null;
  if (!ctxTable) return { path: 'tableId', message: '请选择触发表' };
  if (draft.steps.length === 0 || draft.steps.length > MAX_STEPS) return { path: 'steps', message: `要 1–${MAX_STEPS} 个步骤` };
  const t = triggerIssue(draft.trigger, ctxTable);
  if (t) return t;
  const vars = triggerVariables(draft.trigger).map((v) => v.key.trim());
  const body = webhookBodyNames(draft.trigger);
  const keys = new Set<string>();
  for (let i = 0; i < draft.steps.length; i += 1) {
    const step = draft.steps[i]!;
    if (keys.has(step.key)) return { path: `steps[${i}].key`, message: `键「${step.key}」重复` };
    keys.add(step.key);
    const prior = draft.steps.slice(0, i);
    const s = stepIssue(step, i, { tables: ctx.tables, ctxTable, prior });
    if (s) return s;
    const bad = unknownTemplates(step.config, { ctxFields: ctxTable.fields.filter((f) => !isValueless(f)), priorSteps: prior, vars, body });
    if (bad.length) return { path: `steps[${i}].config`, message: `占位符 ${bad[0]} 不合法` };
  }
  const badTrigger = unknownTemplates({ condition: cfg(draft.trigger).condition }, { ctxFields: ctxTable.fields.filter((f) => !isValueless(f)), priorSteps: [] });
  if (badTrigger.length) return { path: 'trigger.config.condition', message: `占位符 ${badTrigger[0]} 不合法` };
  return null;
}

/** 模板提示里能插的占位符（上下文字段 + record + trigger（含入站字段 body）+ 变量 + 前面步骤） */
export function insertablePaths(ctxTable: Table | null, prior: Step[], variables: AutomationVariable[] = [], body: string[] = []): { path: string; label: string }[] {
  const out: { path: string; label: string }[] = [];
  for (const f of ctxTable?.fields ?? []) if (!notAssignable(f)) out.push({ path: f.id, label: f.name });
  out.push({ path: 'record.id', label: '记录 ID' }, { path: 'record.version', label: '记录版本' });
  out.push({ path: 'trigger.time', label: '触发时刻' }, { path: 'trigger.date', label: '触发日期' });
  for (const name of body) out.push({ path: `trigger.body.${name}`, label: `入站 · ${name}` });
  out.push({ path: 'trigger.rows', label: '触发数据 · 行' }, { path: 'trigger.before', label: '变更前记录' }, { path: 'trigger.after', label: '变更后记录' });
  for (const v of variables) out.push({ path: `vars.${v.key.trim()}`, label: `变量 · ${v.key.trim()}${v.description ? `（${v.description}）` : ''}` });
  for (const s of prior) {
    const name = s.name || s.key;
    if (s.type === 'process_data' || s.type === 'filter_data' || s.type === 'join_data' || s.type === 'deduplicate' || s.type === 'drop_columns' || s.type === 'import_records') out.push({ path: `steps.${s.key}.rows`, label: `${name} · 行数据` });
    else if (s.type === 'ai_generate' && s.config.outputKeys.length) for (const key of s.config.outputKeys) out.push({ path: 'steps.' + s.key + '.result.' + key, label: name + ' · ' + key });
    else if (s.type === 'find_records') out.push({ path: `steps.${s.key}.count`, label: `${name} · 条数` }, { path: `steps.${s.key}.records.0`, label: `${name} · 第 1 条` }, { path: `steps.${s.key}.rows`, label: `${name} · 行数据` });
    else out.push({ path: `steps.${s.key}.${STEP_META[s.type].output.split(' ')[0]}`, label: `${name} · ${STEP_META[s.type].output.split(' ')[0]}` });
  }
  return out;
}

/** 从服务端自动化取回草稿（编辑中的版本） */
export function draftFromAutomation(a: Automation): AutomationInput {
  return { tableId: a.tableId, name: a.name, description: a.description ?? '', trigger: a.trigger,
    steps: a.steps.map(withOperationList), graph: a.graph ?? legacyGraph(a.steps) };
}

/** 旧版处理节点只有一个 operation，读回来时包成列表 */
function withOperationList(step: Step): Step {
  if (step.type !== 'process_data') return step;
  const config = step.config as unknown as { operations?: ProcessingStep[]; operation?: ProcessingStep };
  const operations = config.operations ?? (config.operation ? [config.operation] : []);
  return { ...step, config: { input: step.config.input, operations } };
}

/** 脏检查用：与保存时的快照比较 */
export function sameDraft(a: AutomationInput, b: AutomationInput): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** 运行耗时（毫秒 → 人话） */
export function runDuration(run: { startedAt: string | null; finishedAt: string | null }): string | null {
  if (!run.startedAt || !run.finishedAt) return null;
  const ms = Date.parse(run.finishedAt) - Date.parse(run.startedAt);
  return Number.isNaN(ms) || ms < 0 ? null : ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} 秒`;
}
