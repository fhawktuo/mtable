import { describe, expect, it } from 'vitest';
import type { Revision } from '@/api/history';
import type { Field } from '@/api/types';
import { actorLabel, describeRevision, formatChangeValue } from './historyModel';

const TZ = 'Asia/Shanghai';

const field = (over: Partial<Field> = {}): Field => ({
  id: 'f1', tableId: 't1', name: '状态', type: 'singleSelect', options: { choices: [{ id: 'c1', name: '进行中', color: null }] },
  isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '', ...over,
});

const rev = (over: Partial<Revision> = {}): Revision => ({
  id: 'r1', recordId: 'x1', op: 'update', version: 2, actor: { id: 'u1', kind: 'user', name: '张三' },
  isCascade: false, bulkId: null, occurredAt: '2026-12-10T13:53:35.983Z', fields: [], ...over,
});

const changed = (...names: string[]) => names.map((name) => ({ fieldId: name, name, type: 'singleLineText', before: 1, after: 2 }));

describe('historyModel', () => {
  it('actorLabel：有名字用名字，没有名字用身份类型', () => {
    expect(actorLabel({ id: 'u1', kind: 'user', name: '张三' })).toBe('张三');
    expect(actorLabel({ id: null, kind: 'public_form', name: null })).toBe('公开表单');
    expect(actorLabel({ id: 'a1', kind: 'automation', name: '' })).toBe('自动化');
  });

  it('describeRevision：三种操作的摘要，字段多时只列前三个', () => {
    expect(describeRevision(rev({ op: 'insert' }))).toBe('新建了这条记录');
    expect(describeRevision(rev({ op: 'delete' }))).toBe('删除了这条记录');
    expect(describeRevision(rev({ fields: changed('金额', '状态') }))).toBe('改了 金额、状态');
    expect(describeRevision(rev({ fields: changed('a', 'b', 'c', 'd') }))).toBe('改了 a、b、c 等 4 个字段');
    expect(describeRevision(rev({ op: 'update', fields: [] }))).toBe('保存了一次');
    expect(describeRevision(rev({ op: 'insert', isCascade: true }))).toBe('新建了这条记录（表结构变更的连带修改）');
  });

  it('formatChangeValue：空值统一显示（空）', () => {
    expect(formatChangeValue(field(), { type: 'singleSelect' }, null, TZ)).toBe('（空）');
    expect(formatChangeValue(field(), { type: 'singleSelect' }, '', TZ)).toBe('（空）');
  });

  it('formatChangeValue：字段还在就按现在的配置显示（选项 id → 选项名、数字按精度）', () => {
    expect(formatChangeValue(field(), { type: 'singleSelect' }, 'c1', TZ)).toBe('进行中');
    const number = field({ type: 'number', options: { precision: 2 } });
    expect(formatChangeValue(number, { type: 'number' }, 3000, TZ)).toBe('3000.00');
  });

  it('formatChangeValue：字段已删除时按当时的类型降级显示', () => {
    expect(formatChangeValue(undefined, { type: 'checkbox' }, true, TZ)).toBe('是');
    expect(formatChangeValue(undefined, { type: 'date' }, '2026-12-10', TZ)).toBe('2026-12-10');
    expect(formatChangeValue(undefined, { type: 'dateTime' }, '2026-12-10T13:53:35.983Z', TZ)).toBe('2026-12-10 21:53');
    expect(formatChangeValue(undefined, { type: 'multiSelect' }, ['a', 'b'], TZ)).toBe('选项不可用');
    expect(formatChangeValue(undefined, { type: 'link' }, ['record-id'], TZ)).toBe('关联记录不可用');
    expect(formatChangeValue(undefined, { type: 'rollup' }, ['choice-id'], TZ)).toBe('查找引用不可用');
    expect(formatChangeValue(undefined, { type: 'attachment' }, [{ id: 'file-id', name: '合同.pdf' }], TZ)).toBe('合同.pdf');
    expect(formatChangeValue(field({ type: 'singleLineText' }), { type: 'singleSelect' }, 'old-id', TZ)).toBe('选项不可用');
    expect(formatChangeValue(undefined, { type: 'singleLineText' }, 42, TZ)).toBe('42');
  });
});
