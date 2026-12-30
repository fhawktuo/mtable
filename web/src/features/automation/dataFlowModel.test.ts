import { describe, expect, it } from 'vitest';
import type { Step, Table } from '@/api';
import type { PlanConfig } from '@/api/importPlans';
import { fileInputs, rowKeys, triggerRowKeys } from './dataFlowModel';

const plan: PlanConfig = {
  tableId: 'table', mappings: [{ source: '流水号', fieldId: 'id' }, { source: '分类', fieldId: 'category' }],
  steps: [], matchGroups: [], onMatch: 'skip', onMissing: 'create', updateFields: [],
  executionMode: 'confirm', createLinkedRecords: false,
};
const steps: Step[] = [
  { key: 'p1', name: null, type: 'process_data', config: { input: '{{trigger.rows}}',
    operations: [{ id: 'p1', type: 'rules', output: '分类', rules: [
      { conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }] }, value: '交通' },
    ] }] } },
  { key: 'p2', name: null, type: 'process_data', config: { input: '{{steps.p1.rows}}',
    operations: [
      { id: 'p2', type: 'transform', input: ['金额'], output: '金额', action: 'number', argument: '', replacement: '' },
      // 同一节点里第二个操作直接用第一个的输出列
      { id: 'p3', type: 'transform', input: ['金额'], output: '金额文本', action: 'join', argument: '元', replacement: '' },
    ] } },
  { key: 'i1', name: null, type: 'import_records', config: { input: '{{steps.p2.rows}}', plan } },
];

describe('文件数据节点', () => {
  it('关联只绑定本批列，去重可引用关联输出', () => {
    const nodes: Step[] = [
      { key: 'j', name: null, type: 'join_data', config: { input: '{{trigger.rows}}', keys: ['原单'], sourceKeys: ['编号'],
        candidates: { any: false, rules: [{ field: '状态', op: 'equals', value: '成功' }] },
        mappings: [{ source: '商品', output: '原商品' }] } },
      { key: 'd', name: null, type: 'deduplicate', config: { input: '{{steps.j.rows}}', keys: ['原商品'],
        tableId: 'ledger', sourceKeys: ['field-id'], mappings: [] } },
    ];
    expect(fileInputs(nodes)).toEqual(['原单', '编号', '商品', '状态']);
    expect(rowKeys([], nodes, [])).toEqual(['原商品']);
  });
  it('文件触发只显示样例列，沿连接路径保留生成列和查询列', () => {
    const table = { id: 'table', fields: [{ name: '目标字段' }] } as unknown as Table;
    expect(triggerRowKeys({ type: 'file_uploaded', config: {} }, table)).toEqual([]);
    const columns = triggerRowKeys({ type: 'file_uploaded', config: { sampleColumns: ['外部单号', '摘要'] } }, table);
    expect(columns).toEqual(['外部单号', '摘要']);
    expect(triggerRowKeys({ type: 'record_created', config: { condition: null } }, table)).toEqual(['目标字段']);
    expect(rowKeys(columns, steps, [table])).toEqual(['外部单号', '摘要', '分类', '金额', '金额文本']);
    const find: Step = { key: 'find', name: null, type: 'find_records', config: { tableId: 'table', filter: null, sort: [], limit: 10 } };
    const drop: Step = { key: 'drop', name: null, type: 'drop_columns', config: { input: '{{steps.find.rows}}', columns: ['目标字段'] } };
    expect(rowKeys(columns, [find], [table])).toEqual(['目标字段']);
    expect(rowKeys(columns, [find, drop], [table])).toEqual([]);
  });
  it('只绑定文件列，沿所选上游传递节点生成的字段', () => {
    expect(fileInputs(steps)).toEqual(['摘要', '金额', '流水号']);
  });
  it('同一节点里后面的操作用前面输出的列不需要绑定文件列', () => {
    const chained: Step[] = [{ key: 'p', name: null, type: 'process_data', config: { input: '{{trigger.rows}}', operations: [
      { id: 'a', type: 'transform', input: ['摘要'], output: '清洗', action: 'trim', argument: '', replacement: '' },
      { id: 'b', type: 'transform', input: ['清洗'], output: '摘要2', action: 'trim', argument: '', replacement: '' },
    ] } }];
    expect(fileInputs(chained)).toEqual(['摘要']);
  });
  it('直接使用触发数据的分支仍需要绑定同名文件列', () => {
    const direct: Step = { key: 'i2', name: null, type: 'import_records', config: { input: '{{trigger.rows}}', plan } };
    expect(fileInputs([...steps, direct])).toContain('分类');
  });
  it('过滤条件需要文件列，多级分类输出无需绑定', () => {
    const flow: Step[] = [
      { key: 'filter', name: null, type: 'filter_data', config: { input: '{{trigger.rows}}',
        conditions: { any: false, rules: [{ field: '金额', op: 'greater', value: '100' }] } } },
      { key: 'drop', name: null, type: 'drop_columns', config: { input: '{{steps.filter.rows}}', columns: ['备注'] } },
      { key: 'ai', name: null, type: 'process_data', config: { input: '{{steps.drop.rows}}', operations: [{
        id: 'ai', type: 'llm', input: ['摘要'], output: '二级', connectionId: 'model', instructions: '', categories: [],
        source: { type: 'linked_records', tableId: 'categories', fieldIds: ['parent', 'child'], parentOutputs: ['一级'] },
      }] } },
      { key: 'write', name: null, type: 'import_records', config: { input: '{{steps.ai.rows}}',
        plan: { ...plan, mappings: [{ source: '一级', fieldId: 'parent' }, { source: '二级', fieldId: 'child' }] } } },
    ];
    expect(fileInputs(flow)).toEqual(['金额', '摘要']);
  });
  it('过滤条件的子分组字段也需要文件列', () => {
    const flow: Step[] = [{ key: 'filter', name: null, type: 'filter_data', config: { input: '{{trigger.rows}}',
      conditions: { any: true, rules: [], groups: [{ any: false, rules: [{ field: '金额', op: 'greater', value: '100' }] }] } } }];
    expect(fileInputs(flow)).toEqual(['金额']);
  });
});