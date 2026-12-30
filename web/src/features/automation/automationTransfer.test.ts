import { describe, expect, it } from 'vitest';
import type { Automation, FieldType, Table } from '@/api';
import { choiceKey, makeAutomationFile, parseAutomationFile, remapAutomation, suggestTableFields, suggestTransferMapping } from './automationTransfer';

const uuid = (n: number) => '00000000-0000-4000-8000-' + String(n).padStart(12, '0');
const field = (n: number, name: string, type: FieldType = 'singleLineText') => ({ id: uuid(n), name, type });
const table = (n: number, name: string, fields: ReturnType<typeof field>[], form?: number) => ({
  id: uuid(n), name, fields, views: form ? [{ id: uuid(form), name: '表单', type: 'form' }] : [],
}) as unknown as Table;

const source = [
  table(1, '订单', [field(2, '标题'), field(3, '日期', 'date'), field(4, '客户', 'link')], 5),
  table(6, '客户', [field(7, '名称'), field(8, '等级', 'singleSelect')]),
];
const target = [
  table(101, '订单', [field(102, '标题'), field(103, '日期', 'date'), field(104, '客户', 'link')], 105),
  table(106, '客户', [field(107, '名称'), field(108, '等级', 'singleSelect')]),
];
source[0]!.fields[2]!.options = { tableId: uuid(6) };
target[0]!.fields[2]!.options = { tableId: uuid(106) };

const automation = {
  id: uuid(9), baseId: uuid(10), tableId: uuid(1), name: '订单处理', description: '说明',
  trigger: { type: 'form_submitted', config: { viewId: uuid(5) } },
  steps: [
    { key: 'find', type: 'find_records', config: { tableId: uuid(6), filter: {
      conj: 'and', children: [{ fieldId: uuid(7), op: 'eq', value: '甲' }],
    }, sort: [{ fieldId: uuid(8), direction: 'asc' }], limit: 10 } },
    { key: 'write', type: 'create_record', config: { tableId: uuid(1), fields: {
      [uuid(2)]: '订单 {{' + uuid(2) + '}} / {{steps.find.records.0.data.' + uuid(7) + '}}',
      [uuid(4)]: [uuid(80)],
    } } },
    { key: 'classify', type: 'process_data', config: { input: '{{steps.find.rows}}', operations: [
      { id: 'ai', type: 'llm', input: ['名称'], output: '等级', connectionId: uuid(81), source: {
        type: 'field_values', tableId: uuid(6), fieldId: uuid(8),
      } },
    ] } },
    { key: 'import', type: 'import_records', config: { input: '{{steps.classify.rows}}', plan: {
      tableId: uuid(6), mappings: [{ source: '名称', fieldId: uuid(7) }, { source: '等级', fieldId: uuid(8) }],
      matchGroups: [[uuid(7)]], updateFields: [uuid(8)], steps: [], onMatch: 'update', onMissing: 'create',
      executionMode: 'confirm', createLinkedRecords: false,
    } } },
    { key: 'notify', type: 'send_notification', config: { to: { kind: 'users', userIds: [uuid(82)] },
      title: '完成', body: '普通文本 ' + uuid(2), recordId: uuid(80) } },
  ],
  graph: { positions: { find: { x: 12, y: 20 } }, edges: [] },
} as unknown as Automation;

describe('自动化配置迁移', () => {
  it('拒绝丢弃子流程引用和调用参数', () => {
    const caller = { ...automation, steps: [{ key:'child', name:'调用', type:'run_automation', config:{automationId:uuid(90),variables:{city:'上海'}} }] } as Automation;
    expect(() => makeAutomationFile(caller, source)).toThrow('整库迁移');
  });

  const connections = [{ id: uuid(81), name: '模型' }];
  const users = [{ id: uuid(82), name: '张三' }];
  const file = makeAutomationFile(automation, source, connections, users);

  it('关联和去重映射表字段，保留输入列及输出列名', () => {
    const copy = structuredClone(automation);
    copy.graph = null;
    copy.steps = [
      { key: 'join', type: 'join_data', name: null, config: { input: '{{trigger.rows}}', keys: ['单号'],
        tableId: uuid(6), sourceKeys: [uuid(7)], mappings: [{ source: uuid(8), output: '原等级' }] } },
      { key: 'unique', type: 'deduplicate', name: null, config: { input: '{{steps.join.rows}}', keys: ['单号'],
        tableId: uuid(6), sourceKeys: [uuid(7)], mappings: [] } },
    ];
    const exported = parseAutomationFile(JSON.stringify(makeAutomationFile(copy, source)));
    const map = suggestTransferMapping(exported, uuid(110), target, [], []);
    const result = remapAutomation(exported, map, target, [], []);
    for (const node of result.steps) expect(node.config).toMatchObject({
      tableId: uuid(106), sourceKeys: [uuid(107)], keys: ['单号'],
    });
    expect(result.steps[0]?.config).toMatchObject({ mappings: [{ source: uuid(108), output: '原等级' }] });
  });

  it('只导出引用的资源并保留流程和画布', () => {
    expect(file.tables.map((t) => t.id)).toEqual([uuid(1), uuid(6)]);
    expect(file.tables[0]!.fields.map((f) => f.id).sort()).toEqual([uuid(2), uuid(4)].sort());
    expect(file.tables[0]!.views[0]?.id).toBe(uuid(5));
    expect(file.connections).toEqual(connections);
    expect(file.users).toEqual(users);
    expect(file.records.map((r) => r.id)).toEqual([uuid(80)]);
    expect(parseAutomationFile(JSON.stringify(file))).toEqual(JSON.parse(JSON.stringify(file)));
  });

  it('跨空间映射表、字段、视图、模型、成员、固定记录和模板', () => {
    const map = suggestTransferMapping(file, uuid(110), target, [{ id: uuid(181), name: '模型' }], users);
    expect(map.records[uuid(80)]).toBe('');
    expect(() => remapAutomation(file, map, target, [{ id: uuid(181), name: '模型' }], users)).toThrow('完成');
    map.records[uuid(80)] = uuid(180);
    const result = remapAutomation(file, map, target, [{ id: uuid(181), name: '模型' }], users);
    expect(result.tableId).toBe(uuid(101));
    expect(result.trigger).toEqual({ type: 'form_submitted', config: { viewId: uuid(105) } });
    expect(result.steps[0]?.config).toMatchObject({ tableId: uuid(106), filter: {
      children: [{ fieldId: uuid(107) }],
    }, sort: [{ fieldId: uuid(108) }] });
    expect(result.steps[1]?.config).toEqual({ tableId: uuid(101), fields: {
      [uuid(102)]: '订单 {{' + uuid(102) + '}} / {{steps.find.records.0.data.' + uuid(107) + '}}',
      [uuid(104)]: [uuid(180)],
    } });
    expect(result.steps[2]?.config).toMatchObject({ operations: [{ connectionId: uuid(181),
      source: { tableId: uuid(106), fieldId: uuid(108) } }] });
    expect(result.steps[3]?.config).toMatchObject({ plan: { tableId: uuid(106),
      mappings: [{ fieldId: uuid(107) }, { fieldId: uuid(108) }], matchGroups: [[uuid(107)]], updateFields: [uuid(108)] } });
    expect(result.steps[4]?.config).toMatchObject({ recordId: uuid(180), body: '普通文本 ' + uuid(2) });
    expect(result.graph).toEqual(automation.graph);
    expect(automation.tableId).toBe(uuid(1));
  });

  it('递归映射分支条件与循环里的字段、收件人', () => {
    const nested = structuredClone(automation);
    nested.steps = [
      { key: 'find', type: 'find_records', config: { tableId: uuid(6), filter: { conj: 'and', children: [{ fieldId: uuid(7), op: 'eq', value: '甲' }] }, sort: [], limit: 10 } },
      { key: 'route', type: 'branch', config: { source: { kind: 'step', stepKey: 'find', index: 0 }, condition: { conj: 'and', children: [{ fieldId: uuid(7), op: 'eq', value: '甲' }] },
        thenSteps: [{ key: 'each', type: 'loop', config: { findStepKey: 'find', steps: [
          { key: 'notify', type: 'send_notification', config: { to: { kind: 'users', userIds: [uuid(82)] }, title: '客户 {{item.' + uuid(7) + '}}' } },
        ] } }], elseSteps: [] } },
    ] as unknown as Automation['steps'];
    const exported = parseAutomationFile(JSON.stringify(makeAutomationFile(nested, source, [], users)));
    const map = suggestTransferMapping(exported, uuid(110), target, [], users);
    const result = remapAutomation(exported, map, target, [], users);
    expect(result.steps[1]?.config).toMatchObject({
      condition: { children: [{ fieldId: uuid(107) }] },
      thenSteps: [{ type: 'loop', config: { steps: [{ config: { to: { userIds: [uuid(82)] }, title: '客户 {{item.' + uuid(107) + '}}' } }] } }],
    });
    expect(exported.tables.map((t) => t.id)).toEqual([uuid(1), uuid(6)]);
  });

  it('同空间保留固定记录，字段和视图可重新选择', () => {
    const map = suggestTransferMapping(file, automation.baseId, source, connections, users);
    expect(map.records[uuid(80)]).toBe(uuid(80));
    expect(remapAutomation(file, map, source, connections, users)).toEqual(file.automation);
    expect(suggestTableFields(file.tables[0]!, undefined).fields[uuid(2)]).toBe('');
  });

  it('拒绝不匹配类型、重复映射和不属于目标表的字段', () => {
    const map = suggestTransferMapping(file, automation.baseId, source, connections, users);
    map.fields[uuid(2)] = uuid(7);
    expect(() => remapAutomation(file, map, source, connections, users)).toThrow();
    const duplicate = suggestTransferMapping(file, automation.baseId, source, connections, users);
    duplicate.tables[uuid(6)] = uuid(1);
    expect(() => remapAutomation(file, duplicate, source, connections, users)).toThrow();
    const wrongType = suggestTransferMapping(file, automation.baseId, source, connections, users);
    wrongType.fields[uuid(2)] = uuid(3);
    expect(() => remapAutomation(file, wrongType, source, connections, users)).toThrow('类型');
  });

  it('按名称映射单选、多选的静态选项并保留模板', () => {
    const from = table(201, '事项', [field(202, '状态', 'singleSelect'), field(203, '标签', 'multiSelect')]);
    const to = table(301, '事项', [field(302, '状态', 'singleSelect'), field(303, '标签', 'multiSelect')]);
    from.fields[0]!.options = { choices: [{ id: 'aaaa0001', name: '完成', color: null }] };
    from.fields[1]!.options = { choices: [{ id: 'aaaa0001', name: '重要', color: null }] };
    to.fields[0]!.options = { choices: [{ id: 'bbbb0001', name: '完成', color: null }] };
    to.fields[1]!.options = { choices: [{ id: 'bbbb0002', name: '重要', color: null }] };
    const a = structuredClone(automation);
    a.tableId = from.id;
    a.trigger = { type: 'record_updated', config: { watchFieldIds: [uuid(202)], condition: {
      conj: 'and', children: [{ fieldId: uuid(202), op: 'eq', value: 'aaaa0001' }],
    } } };
    a.steps = [{ key: 'write', name: null, type: 'create_record', config: { tableId: from.id, fields: {
      [uuid(202)]: 'aaaa0001', [uuid(203)]: ['aaaa0001', '{{vars.tags}}'],
    } } }];
    a.name = '保留 {{' + uuid(999) + '}}';
    const f = parseAutomationFile(JSON.stringify(makeAutomationFile(a, [from])));
    const map = suggestTransferMapping(f, uuid(310), [to], [], []);
    expect(map.choices[choiceKey(uuid(202), 'aaaa0001')]).toBe('bbbb0001');
    expect(map.choices[choiceKey(uuid(203), 'aaaa0001')]).toBe('bbbb0002');
    const result = remapAutomation(f, map, [to], [], []);
    expect(result.name).toBe(a.name);
    expect(result.trigger).toMatchObject({ config: { condition: { children: [{ fieldId: uuid(302), value: 'bbbb0001' }] } } });
    expect(result.steps[0]?.config).toMatchObject({ fields: {
      [uuid(302)]: 'bbbb0001', [uuid(303)]: ['bbbb0002', '{{vars.tags}}'],
    } });
    map.choices[choiceKey(uuid(202), 'aaaa0001')] = '';
    expect(() => remapAutomation(f, map, [to], [], [])).toThrow('选项');
  });

  it('检查关联字段的目标表和固定记录所属表', () => {
    const map = suggestTransferMapping(file, uuid(110), target, connections, users);
    map.records[uuid(80)] = uuid(180);
    const wrongTarget = structuredClone(target);
    wrongTarget[0]!.fields[2]!.options = { tableId: uuid(101) };
    expect(() => remapAutomation(file, map, wrongTarget, connections, users)).toThrow('关联字段');
    const invalid = structuredClone(file);
    invalid.records[0]!.tableId = uuid(1);
    expect(() => parseAutomationFile(JSON.stringify(invalid))).toThrow('固定记录所属表');
  });

  it('拒绝损坏、未知版本、缺少引用或不支持的流程', () => {
    expect(() => parseAutomationFile('{')).toThrow('JSON');
    expect(() => parseAutomationFile(JSON.stringify({ ...file, version: 99 }))).toThrow('版本');
    expect(() => parseAutomationFile(JSON.stringify({ ...file, tables: [] }))).toThrow();
    const invalid = structuredClone(file);
    (invalid.automation.steps[0] as unknown as { type: string }).type = 'unknown';
    expect(() => parseAutomationFile(JSON.stringify(invalid))).toThrow('不支持');
  });

  it('仅按字段类型改写关联记录，文件列和普通文本保持原值', () => {
    const a = structuredClone(automation);
    a.trigger = { type: 'manual', config: { variables: [{ key: 'x', default: uuid(2) }] } };
    a.steps = [{ key: 'filter', name: null, type: 'filter_data', config: { input: '{{trigger.rows}}',
      conditions: { any: false, rules: [{ field: uuid(2), op: 'equals', value: uuid(2) }] },
    } }];
    const f = makeAutomationFile(a, source);
    expect(f.tables[0]?.fields).toEqual([]);
    const map = suggestTransferMapping(f, uuid(110), target, [], []);
    expect(remapAutomation(f, map, target, [], []).steps).toEqual(a.steps);
    expect(remapAutomation(f, map, target, [], []).trigger).toEqual(a.trigger);
  });

  it('入站 Webhook 触发器可以导出再导入：只带字段声明、保留天数和样例，没有端点与凭据', () => {
    const a = structuredClone(automation);
    a.trigger = { type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', required: false, maxLength: 20 }], retentionDays: 7, sample: { eventId: 'e1', amount: 38.5 } } };
    a.steps = [{ key: 'write', type: 'create_record', name: null, config: { tableId: uuid(1), fields: { [uuid(2)]: '{{trigger.body.memo}}', [uuid(3)]: null } } }];
    const exported = makeAutomationFile(a, source);
    const text = JSON.stringify(exported);
    expect(text).not.toMatch(/credential|endpointId|mthk_/);
    const parsed = parseAutomationFile(text);
    const map = suggestTransferMapping(parsed, uuid(110), target, [], []);
    const result = remapAutomation(parsed, map, target, [], []);
    expect(result.trigger).toEqual(a.trigger);
    expect(result.steps[0]!.config).toMatchObject({ fields: { [uuid(102)]: '{{trigger.body.memo}}' } });
    expect(() => remapAutomation(parseAutomationFile(text.replace('"webhook_received"', '"webhook_sent"')), map, target, [], [])).toThrow(/触发方式/);
  });
});
