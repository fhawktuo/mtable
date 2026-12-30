import { describe, expect, it } from 'vitest';
import dayjs from 'dayjs';
import { nextRunHint } from '@/shared/nextRun';
import type { AutomationInput, Field, HttpRequestConfig, Step, Table, UpdateRecordConfig } from '@/api';
import type { Conditions, ProcessingStep } from '@/api/importPlans';
import {
  defaultStep, defaultTrigger, describeTarget, describeTrigger, draftFromAutomation, insertablePaths, newStepKey, runDuration,
  templatePathError, unknownTemplates, validateDraft, webhookBodyNames, webhookFields, webhookTriggerIssue,
} from './automationModel';

const field = (id: string, name: string, type: Field['type']): Field => ({
  id, tableId: 't1', name, type, options: null, isPrimary: id === 'f_title', isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '2026-12-11T00:00:00.000Z', updatedAt: '2026-12-11T00:00:00.000Z',
});

const table: Table = {
  id: 't1', baseId: 'b1', name: '流水', description: null, primaryFieldId: 'f_title', position: 1024,
  fields: [
    field('f_title', '标题', 'singleLineText'), field('f_amt', '金额', 'number'), field('f_due', '截止日', 'date'),
    field('f_btn', '完成', 'button'), field('f_created', '创建时间', 'createdAt'),
  ],
  views: [
    { id: 'v_grid', tableId: 't1', name: '表格', position: 1024, createdAt: '', updatedAt: '', type: 'grid', config: { fieldOrder: [], hiddenFieldIds: [], columnWidth: {}, filter: null, sort: [], rowHeight: 36, groupFieldId: null, summaries: {} } },
    { id: 'v_form', tableId: 't1', name: '报名', position: 2048, createdAt: '', updatedAt: '', type: 'form', config: {} as never },
  ],
  createdAt: '',
  updatedAt: '',
};

const draft = (over: Partial<AutomationInput> = {}): AutomationInput => ({
  tableId: 't1',
  name: '超支提醒',
  description: '',
  trigger: defaultTrigger('record_created', table),
  steps: [{ key: 'n', type: 'send_notification', name: null, config: { to: { kind: 'base' }, title: '超支了', body: null, recordId: null } }],
  ...over,
});

const upd = (key: string, config: Partial<UpdateRecordConfig> = {}): Step => ({ key, type: 'update_record', name: null, config: { tableId: 't1', target: { kind: 'trigger' }, fields: {}, ...config } });
const http = (key: string, config: Partial<HttpRequestConfig> = {}): Step => ({ key, type: 'http_request', name: null, config: { url: 'https://x.test/hook', method: 'POST', headers: null, body: null, ...config } });

describe('automationModel', () => {
  it('新步骤的键按类型取前缀并避开已占用的', () => {
    const f1 = defaultStep('find_records', 't1', 'f1');
    expect(newStepKey([f1], 'find_records')).toBe('f2');
    expect(newStepKey([], 'http_request')).toBe('h1');
    expect(newStepKey([defaultStep('update_record', 't1', 'u1'), defaultStep('update_record', 't1', 'u2')], 'update_record')).toBe('u3');
  });

  it('「新建自动化」的默认草稿能过校验（回归：服务端要求通知标题不能为空）', () => {
    const created = { tableId: 't1', name: '新自动化', description: '', trigger: defaultTrigger('record_created', table), steps: [defaultStep('send_notification', 't1', 'n1', '新通知')] };
    expect(validateDraft(created, { tables: [table] })).toBeNull();
  });

  it('手动触发无需记录配置', () => {
    const trigger = defaultTrigger('manual', table);
    expect(trigger).toEqual({ type: 'manual', config: {} });
    expect(describeTrigger(trigger, table)).toBe('手动运行');
    expect(validateDraft(draft({ trigger }), { tables: [table] })).toBeNull();
  });

  it('触发器声明的变量可以在步骤里用 {{vars.*}} 引用，没声明的拦下', () => {
    const ctx = { ctxFields: table.fields.filter((f) => f.type !== 'button' && f.type !== 'createdAt'), priorSteps: [] as Step[] };
    expect(templatePathError('vars.A', ctx)).toBe('变量 vars.A 没有在触发器里定义');
    expect(templatePathError('vars.A', { ...ctx, vars: ['A'] })).toBeNull();
    expect(templatePathError('vars.A.b', { ...ctx, vars: ['A'] })).toBe('vars 后面只能跟变量名');
    const rules: ProcessingStep = { id: 'p1', type: 'rules', output: '分类', rules: [{ conditions: { any: false, rules: [{ field: '标题', op: 'contains', value: '{{vars.A}}' }] }, value: '命中' }], fallback: '{{vars.B}}' };
    const step: Step = { key: 'p1', type: 'process_data', name: null, config: { input: '{{trigger.rows}}', operations: [rules] } };
    const trigger: AutomationInput['trigger'] = { type: 'manual', config: { variables: [{ key: 'A', required: true }, { key: 'B', default: '其他' }] } };
    expect(validateDraft(draft({ trigger, steps: [step] }), { tables: [table] })).toBeNull();
    const bad = validateDraft(draft({ steps: [step] }), { tables: [table] });
    expect(bad?.path).toBe('steps[0].config');
    expect(bad?.message).toContain('vars.A');
    // 变量本身：名字不能带点号，不能重复
    expect(validateDraft(draft({ trigger: { type: 'manual', config: { variables: [{ key: 'a.b' }] } } }), { tables: [table] }))
      .toEqual({ path: 'trigger.config.variables[0].key', message: '变量名不能带点号或花括号' });
    expect(validateDraft(draft({ trigger: { type: 'manual', config: { variables: [{ key: 'A' }, { key: ' A ' }] } } }), { tables: [table] })?.path)
      .toBe('trigger.config.variables[1].key');
    // 没有声明的触发器照常能过；模板提示里能直接插入变量
    expect(validateDraft(draft({ trigger: { type: 'file_uploaded', config: { sampleColumns: ['标题'] } } }), { tables: [table] })).toBeNull();
    expect(insertablePaths(table, [], [{ key: 'A', description: '限额' }])).toContainEqual({ path: 'vars.A', label: '变量 · A（限额）' });
  });

  it('默认触发器挑表里第一个合适的字段 / 表单视图', () => {
    expect(defaultTrigger('button_clicked', table)).toEqual({ type: 'button_clicked', config: { fieldId: 'f_btn' } });
    expect(defaultTrigger('relative_date', table)).toEqual({ type: 'relative_date', config: { fieldId: 'f_due', daysBefore: 3, time: '09:00' } });
    expect(defaultTrigger('form_submitted', table)).toEqual({ type: 'form_submitted', config: { viewId: 'v_form' } });
  });

  it('触发器一句话', () => {
    expect(describeTrigger(defaultTrigger('schedule', table), table)).toBe('定时 · 每天 09:00');
    expect(describeTrigger({ type: 'schedule', config: { every: 'week', time: '08:30', weekday: 1 } }, table)).toBe('定时 · 每周一 08:30');
    expect(describeTrigger({ type: 'schedule', config: { every: 'month', time: '08:30', monthDay: 1 } }, table)).toBe('定时 · 每月 1 号 08:30');
    expect(describeTrigger({ type: 'relative_date', config: { fieldId: 'f_due', daysBefore: 3, time: '08:30' } }, table)).toBe('临近日期时 · 截止日前 3 天 08:30');
    expect(describeTrigger({ type: 'relative_date', config: { fieldId: 'f_due', daysBefore: 0, time: '08:30' } }, table)).toBe('临近日期时 · 截止日当天 08:30');
    expect(describeTrigger({ type: 'record_updated', config: { watchFieldIds: ['f_amt'], condition: null } }, table)).toBe('记录更新时 · 金额');
    expect(describeTrigger({ type: 'record_updated', config: { watchFieldIds: ['f_amt', 'f_due'], condition: null } }, table)).toBe('记录更新时 · 金额 等 2 个字段');
    expect(describeTrigger({ type: 'form_submitted', config: { viewId: 'v_form' } }, table)).toBe('表单提交时 · 报名');
    expect(describeTrigger(defaultTrigger('record_created', table), table)).toBe('记录新建时');
    expect(describeTarget({ kind: 'step', stepKey: 'f1' })).toBe('「f1」查到的每一条');
    expect(describeTarget({ kind: 'trigger' })).toBe('触发它的那条记录');
  });

  it('占位符路径：字段 / record / trigger / 前面步骤的输出', () => {
    const find: Step = { key: 'f', type: 'find_records', name: null, config: { tableId: 't1', filter: null, sort: [], limit: 10 } };
    const http: Step = { key: 'h', type: 'http_request', name: null, config: { url: 'https://x', method: 'GET', headers: null, body: null } };
    const ctx = { ctxFields: table.fields.filter((f) => f.type !== 'button' && f.type !== 'createdAt'), priorSteps: [find, http] };
    const ok = ['f_title', 'f_amt', 'record.id', 'trigger.time', 'steps.f.count', 'steps.f.records.0.f_amt', 'steps.f.records.12.f_title', 'steps.h.status', 'steps.h.body', 'steps.h.headers.x'];
    for (const p of ok) expect(templatePathError(p, ctx), p).toBeNull();
    expect(templatePathError('f_btn', ctx)).toMatch(/不认识/);
    expect(templatePathError('f_title.x', ctx)).toMatch(/不带下一级/);
    expect(templatePathError('steps.nope.count', ctx)).toMatch(/排在前面的步骤/);
    expect(templatePathError('steps.h.updated', ctx)).toMatch(/HTTP 请求/);
    expect(templatePathError('steps.f.records.a.f_amt', ctx)).toMatch(/查询记录/);
    expect(unknownTemplates({ a: 'x {{f_amt}}', b: ['{{steps.h.status}}', '{{bad}}'] }, ctx)).toEqual(['bad']);
    expect(unknownTemplates('{{ 没配对', ctx)).toEqual([]);
  });

  it('草稿校验：与服务端同口径，path 对应 details.field', () => {
    expect(validateDraft(draft(), { tables: [table] })).toBeNull();
    expect(validateDraft(draft({ name: '  ' }), { tables: [table] })).toMatchObject({ path: 'name' });
    expect(validateDraft(draft({ tableId: 'nope' }), { tables: [table] })).toMatchObject({ path: 'tableId' });
    expect(validateDraft(draft({ steps: [] }), { tables: [table] })).toMatchObject({ path: 'steps' });
    expect(validateDraft(draft({ trigger: { type: 'schedule', config: { every: 'day', time: '9:00' } } }), { tables: [table] })).toMatchObject({ path: 'trigger.config.time' });
    expect(validateDraft(draft({ trigger: { type: 'schedule', config: { every: 'week', time: '09:00' } } }), { tables: [table] })).toMatchObject({ path: 'trigger.config.weekday' });
    expect(validateDraft(draft({ trigger: { type: 'relative_date', config: { fieldId: 'f_title', daysBefore: 1, time: '09:00' } } }), { tables: [table] })).toMatchObject({ path: 'trigger.config.fieldId', message: '要选日期或日期时间字段' });
    expect(validateDraft(draft({ trigger: { type: 'button_clicked', config: { fieldId: 'f_amt' } } }), { tables: [table] })).toMatchObject({ path: 'trigger.config.fieldId', message: '要选按钮字段' });
    expect(validateDraft(draft({ trigger: { type: 'record_enters_condition', config: { condition: null } } }), { tables: [table] })).toMatchObject({ path: 'trigger.config.condition' });
    expect(
      validateDraft(draft({ trigger: { type: 'record_enters_condition', config: { condition: { conj: 'and', children: [{ fieldId: 'f_amt', op: 'gt', value: 100 }] } } } }), { tables: [table] }),
    ).toBeNull();
    const emptyFields = upd('u1');
    expect(validateDraft(draft({ steps: [emptyFields] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.fields' });
    const badField = upd('u1', { fields: { nope: 1 } });
    expect(validateDraft(draft({ steps: [badField] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.fields.nope' });
    const dup = [http('u1'), http('u1')];
    expect(validateDraft(draft({ steps: dup }), { tables: [table] })).toMatchObject({ path: 'steps[1].key' });
    expect(validateDraft(draft({ steps: [http('h1', { url: 'ftp://x', method: 'GET' })] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.url' });
    const tpl = upd('u1', { fields: { f_amt: '{{steps.zz.count}}' } });
    expect(validateDraft(draft({ steps: [tpl] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config' });
    // 引用排在前面的查询步骤是对的
    const okTpl = upd('u1', { fields: { f_amt: '{{steps.f.count}}' } });
    const find = defaultStep('find_records', 't1', 'f');
    expect(validateDraft(draft({ steps: [find, okTpl] }), { tables: [table] })).toBeNull();
    // 不能给按钮 / 自动编号赋值
    const toButton = upd('u1', { fields: { f_btn: 'x' } });
    expect(validateDraft(draft({ steps: [toButton] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.fields.f_btn' });
    // 文本值是一个空串（固定值）不行，带模板的空串留给运行时
    const blank = upd('u1', { fields: { f_title: '  ' } });
    expect(validateDraft(draft({ steps: [blank] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.fields.f_title' });
  });

  it('过滤条件支持嵌套分组：只有子分组也算配了条件，子分组里字段为空照样报错', () => {
    const filter = (conditions: Conditions): Step => ({ key: 'filter', type: 'filter_data', name: null, config: { input: '{{trigger.rows}}', conditions } });
    const grouped = filter({ any: true, rules: [], groups: [{ any: false, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }, { field: '金额', op: 'greater', value: '100' }] }] });
    expect(validateDraft(draft({ steps: [grouped] }), { tables: [table] })).toBeNull();
    const blankField = filter({ any: false, rules: [], groups: [{ any: true, rules: [{ field: '', op: 'contains', value: 'x' }] }] });
    expect(validateDraft(draft({ steps: [blankField] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.conditions' });
    expect(validateDraft(draft({ steps: [filter({ any: false, rules: [] })] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.conditions' });
  });

  it('处理节点放多个同类操作：空列表、混放、某个操作没填输出都要报错', () => {
    const process = (operations: ProcessingStep[]): Step => ({ key: 'p', type: 'process_data', name: null, config: { input: '{{trigger.rows}}', operations } });
    const trim: ProcessingStep = { id: 'a', when: null, type: 'transform', input: ['摘要'], output: '清洗', action: 'trim', argument: '', replacement: '' };
    const num: ProcessingStep = { id: 'b', when: null, type: 'transform', input: ['清洗'], output: '金额', action: 'number', argument: '', replacement: '' };
    expect(validateDraft(draft({ steps: [process([trim, num])] }), { tables: [table] })).toBeNull();
    expect(validateDraft(draft({ steps: [process([])] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.operations', message: '至少添加一个处理操作' });
    const mixed = { ...trim, id: 'c', type: 'rules', output: 'x', rules: [], fallback: null } as ProcessingStep;
    expect(validateDraft(draft({ steps: [process([num, mixed])] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.operations', message: '一个处理节点只能放同一类操作' });
    expect(validateDraft(draft({ steps: [process([trim, { ...num, output: ' ' }])] }), { tables: [table] })).toMatchObject({ path: 'steps[0].config.operations[1].output' });
  });

  it('可插入的占位符 / 草稿往返 / 运行耗时', () => {
    const find = defaultStep('find_records', 't1', 'f1');
    const paths = insertablePaths(table, [find]).map((p) => p.path);
    expect(paths).toContain('f_title');
    expect(paths).not.toContain('f_btn');
    expect(paths).toContain('steps.f1.count');
    expect(paths).toContain('steps.f1.records.0');
    const a = {
      id: 'a1', baseId: 'b1', tableId: 't1', name: 'x', description: null, trigger: defaultTrigger('record_created', table),
      steps: [defaultStep('http_request', 't1', 'h1')], active: false, publishedAt: null, hasDraft: false, lastRunAt: null, lastRunStatus: null, nextRunAt: null,
      createdAt: '', updatedAt: '',
    };
    expect(draftFromAutomation(a)).toMatchObject({ tableId: 't1', name: 'x', description: '', steps: a.steps });
    // 旧版处理节点只有一个 operation，读回来包成 operations 列表
    const legacy = { ...a, steps: [{ key: 'p', name: null, type: 'process_data', config: { input: '{{trigger.rows}}',
      operation: { id: 'p', when: null, type: 'transform', input: [], output: '', action: 'trim', argument: '', replacement: '' } } }] } as unknown as typeof a;
    const d = draftFromAutomation(legacy);
    expect(d.steps[0]).toMatchObject({ config: { operations: [{ id: 'p' }] } });
    expect('operation' in d.steps[0]!.config).toBe(false);
    expect(runDuration({ startedAt: '2026-12-11T00:00:00.000Z', finishedAt: '2026-12-11T00:00:02.500Z' })).toBe('2.5 秒');
    expect(runDuration({ startedAt: null, finishedAt: null })).toBeNull();
  });
});

describe('nextRunHint', () => {
  // 2026-12-11 是周五
  const now = dayjs(new Date(2026, 11, 11, 10, 0, 0));
  it('每天 / 临近日期：今天过了点就明天', () => {
    expect(nextRunHint({ type: 'schedule', config: { every: 'day', time: '09:00' } }, now)?.format('YYYY-MM-DD HH:mm')).toBe('2026-12-12 09:00');
    expect(nextRunHint({ type: 'schedule', config: { every: 'day', time: '11:30' } }, now)?.format('YYYY-MM-DD HH:mm')).toBe('2026-12-11 11:30');
    expect(nextRunHint({ type: 'relative_date', config: { fieldId: 'f1', daysBefore: 3, time: '08:00' } }, now)?.format('YYYY-MM-DD HH:mm')).toBe('2026-12-12 08:00');
  });
  it('每周：从今天起找下一个匹配的星期（含今天）', () => {
    const fri = nextRunHint({ type: 'schedule', config: { every: 'week', weekday: 5, time: '12:00' } }, now);
    expect(fri?.format('YYYY-MM-DD HH:mm ddd')).toBe('2026-12-11 12:00 Fri');
    const sun = nextRunHint({ type: 'schedule', config: { every: 'week', weekday: 7, time: '12:00' } }, now);
    expect(sun?.format('YYYY-MM-DD ddd')).toBe('2026-12-13 Sun');
  });
  it('每月：跨年也能找到；其余触发器没有下一次', () => {
    const first = nextRunHint({ type: 'schedule', config: { every: 'month', monthDay: 1, time: '09:00' } }, now);
    expect(first?.format('YYYY-MM-DD HH:mm')).toBe('2027-01-01 09:00');
    expect(nextRunHint(defaultTrigger('record_created', table), now)).toBeNull();
  });
});

describe('入站 Webhook 触发器（合同 API-M12 §2）', () => {
  const hook = (config: Record<string, unknown> = {}, steps?: Step[]): AutomationInput => ({
    ...draft(),
    trigger: { type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', required: false, maxLength: 20 }], retentionDays: 7, ...config } },
    ...(steps ? { steps } : {}),
  });
  const create = (fields: Record<string, unknown>): Step => ({ key: 'c', type: 'create_record', name: null, config: { tableId: 't1', fields } });
  const ctx = { tables: [table] };

  it('默认触发器带一个必填字段，一句话列出字段名', () => {
    const t = defaultTrigger('webhook_received', table);
    expect(t.type).toBe('webhook_received');
    expect(webhookFields(t)).toEqual([{ name: 'amount', type: 'number', required: true }]);
    expect(describeTrigger(t)).toBe('收到 Webhook · amount');
    expect(describeTrigger(hook({ fields: [] }).trigger)).toContain('未声明字段');
    expect(webhookBodyNames(defaultTrigger('manual', table))).toEqual([]);
  });

  it('草稿校验与服务端同口径，path 对应 details.field', () => {
    expect(validateDraft(hook(), ctx)).toBeNull();
    expect(validateDraft(hook({ fields: [] }), ctx)).toMatchObject({ path: 'trigger.config.fields' });
    expect(validateDraft(hook({ fields: [{ name: 'Amount', type: 'number', required: true }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[0].name' });
    expect(validateDraft(hook({ fields: [{ name: 'eventId', type: 'string', required: true }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[0].name' });
    expect(validateDraft(hook({ fields: [{ name: 'a', type: 'number', required: true }, { name: 'a', type: 'string' }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[1].name', message: '字段名重复' });
    expect(validateDraft(hook({ fields: [{ name: 'a', type: 'text', required: true }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[0].type' });
    expect(validateDraft(hook({ fields: [{ name: 'a', type: 'number', required: true, maxLength: 5 }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[0].maxLength' });
    expect(validateDraft(hook({ fields: [{ name: 'a', type: 'string', maxLength: 0 }] }), ctx)).toMatchObject({ path: 'trigger.config.fields[0].maxLength' });
    expect(validateDraft(hook({ fields: [{ name: 'a', type: 'string', required: false }] }), ctx)).toMatchObject({ path: 'trigger.config.fields', message: '至少一个字段必填' });
    expect(validateDraft(hook({ retentionDays: 0 }), ctx)).toMatchObject({ path: 'trigger.config.retentionDays' });
    expect(validateDraft(hook({ retentionDays: 91 }), ctx)).toMatchObject({ path: 'trigger.config.retentionDays' });
    expect(webhookTriggerIssue(hook({ retentionDays: 90 }).trigger)).toBeNull();
  });

  it('草稿样例要与声明一致：没声明的、类型不对的、缺必填的都指到样例字段', () => {
    expect(webhookTriggerIssue(hook({ sample: { amount: 38.5, memo: '打车' } }).trigger)).toBeNull();
    expect(webhookTriggerIssue(hook({ sample: { eventId: 'e1', amount: 1 } }).trigger)).toBeNull();
    expect(webhookTriggerIssue(hook({ sample: { amount: 38.5, extra: 1 } }).trigger)).toMatchObject({ path: 'trigger.config.sample.extra', message: '没有声明的字段' });
    expect(webhookTriggerIssue(hook({ sample: { amount: 'many' } }).trigger)).toMatchObject({ path: 'trigger.config.sample.amount', message: '要的是数字' });
    expect(webhookTriggerIssue(hook({ sample: { memo: 'x'.repeat(21) } }).trigger)).toMatchObject({ path: 'trigger.config.sample.memo' });
    expect(webhookTriggerIssue(hook({ sample: { memo: 'x' } }).trigger)).toMatchObject({ path: 'trigger.config.sample.amount', message: '必填字段没有填' });
    expect(webhookTriggerIssue(hook({ sample: [1] }).trigger)).toMatchObject({ path: 'trigger.config.sample' });
  });

  it('模板里 trigger.body.<字段> 只能引用触发器声明的字段；裸 trigger.body 和别的触发器都不行', () => {
    const base = { ctxFields: table.fields.filter((f) => f.type !== 'button' && f.type !== 'createdAt'), priorSteps: [] as Step[] };
    expect(templatePathError('trigger.body', { ...base, body: [] })).toMatch(/收到 Webhook/);
    expect(templatePathError('trigger.body', { ...base, body: ['amount'] })).toMatch(/只能跟/);
    expect(templatePathError('trigger.body.amount', { ...base, body: [] })).toMatch(/收到 Webhook/);
    expect(templatePathError('trigger.body.amount', { ...base, body: ['amount'] })).toBeNull();
    expect(templatePathError('trigger.body.nope', { ...base, body: ['amount'] })).toMatch(/没有在触发器里声明/);
    expect(templatePathError('trigger.body.amount.x', { ...base, body: ['amount'] })).toMatch(/只能跟/);
    expect(unknownTemplates({ t: '{{trigger.body.amount}} / {{trigger.body.nope}}' }, { ...base, body: ['amount'] })).toEqual(['trigger.body.nope']);
    expect(unknownTemplates({ t: '{{trigger.body.amount}}' }, base)).toEqual(['trigger.body.amount']);
  });

  it('草稿校验把声明的字段放进步骤模板的上下文；可插入列表里有「入站 · 字段」', () => {
    expect(validateDraft(hook({}, [create({ f_amt: '{{trigger.body.amount}}', f_title: '{{trigger.body.memo}}' })]), ctx)).toBeNull();
    expect(validateDraft(hook({}, [create({ f_title: '{{trigger.body.nope}}' })]), ctx)).toMatchObject({ path: 'steps[0].config', message: '占位符 trigger.body.nope 不合法' });
    expect(validateDraft(hook({ sample: { memo: '打车' } }, [create({ f_title: '{{trigger.body.memo}}' })]), ctx)).toMatchObject({ path: 'trigger.config.sample.amount' });
    const paths = insertablePaths(table, [], [], ['amount', 'memo']).map((p) => p.path);
    expect(paths).toContain('trigger.body.amount');
    expect(paths).not.toContain('trigger.body.nope');
    expect(insertablePaths(table, []).map((p) => p.path).some((p) => p.startsWith('trigger.body'))).toBe(false);
  });
});
