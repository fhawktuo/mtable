import { describe, expect, it } from 'vitest';
import type { Table } from '@/api';
import { categoryIssue, defaultPlan, fileSources, newStep, sourceKeys } from './planModel';

const table = {
  id: 'table',
  fields: [
    { id: 'key', name: '流水号', type: 'singleLineText' },
    { id: 'category', name: '分类', type: 'singleSelect' },
    { id: 'formula', name: '合计', type: 'formula' },
    { id: 'link', name: '客户', type: 'link' },
  ],
} as Table;

describe('导入处理方案', () => {
  it('默认确认写入且只映射可导入字段', () => {
    const plan = defaultPlan(table);
    expect(plan.mappings.map((m) => m.fieldId)).toEqual(['key', 'category']);
    expect(plan.executionMode).toBe('confirm');
    expect(plan.createLinkedRecords).toBe(false);
  });

  it('按步骤顺序区分文件列与步骤输出', () => {
    const plan = defaultPlan(table);
    plan.steps = [
      { id: 'trim', type: 'transform', input: ['摘要'], output: '摘要', action: 'trim', argument: '', replacement: '' },
      { id: 'rules', type: 'rules', output: '分类', rules: [
        { conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }] }, value: '交通' },
      ] },
      { id: 'ai', type: 'llm', input: ['摘要'], output: '分类', connectionId: null, instructions: '', categories: ['交通'] },
    ];
    expect(fileSources(plan)).toEqual(['摘要', '流水号']);
  });

  it('新建模型步骤可预选连接', () => {
    expect(newStep('llm', 'connection')).toMatchObject({ type: 'llm', connectionId: 'connection', input: [] });
    expect(newStep('rules')).toMatchObject({ type: 'rules', rules: [{ conditions: { any: false } }] });
  });
  it('嵌套子分组里的条件字段也要从文件绑定', () => {
    const plan = defaultPlan(table);
    plan.steps = [
      { id: 'rules', type: 'rules', output: '分类',
        when: { any: true, rules: [], groups: [{ any: false, rules: [{ field: '备注', op: 'not_empty', value: '' }] }] },
        rules: [{ conditions: { any: false, rules: [], groups: [{ any: true, rules: [{ field: '摘要', op: 'contains', value: '滴滴' }] }] }, value: '交通' }] },
    ];
    expect(fileSources(plan)).toEqual(['备注', '摘要', '流水号']);
  });
  it('校验级联分类来源并暴露各层输出', () => {
    const step = { id: 'ai', type: 'llm', input: ['摘要'], output: '二级', connectionId: 'model',
      instructions: '', categories: [], source: { type: 'linked_records', tableId: 'table',
        fieldIds: ['link', 'key'], parentOutputs: ['一级'] } } as const;
    const llm = { ...step, input: [...step.input], categories: [], source: {
      ...step.source, fieldIds: [...step.source.fieldIds], parentOutputs: [...step.source.parentOutputs],
    } };
    expect(categoryIssue(llm, [table])).toBeNull();
    expect(categoryIssue({ ...llm, onUnmatched: 'default', defaultPath: ['交通'] }, [table])).toContain('完整');
    expect(categoryIssue({ ...llm, source: { ...llm.source, parentOutputs: ['二级'] } }, [table])).toContain('不同');
    const plan = { ...defaultPlan(table), steps: [llm] };
    expect(sourceKeys(plan)).toContain('一级');
    expect(fileSources(plan)).not.toContain('一级');
  });
});
