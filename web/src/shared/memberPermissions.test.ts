import { describe, expect, it } from 'vitest';
import type { FilterGroup } from '@/api/types';
import { assembleTable, createDb, createTableEntity, liveFields } from '../../mock/db';
import { applyUpdate, createRecord, runQuery, validateWrite } from '../../mock/handlers-records';
import { ownerUser } from '../../mock/handlers-auth';
import { identity, rules } from '../../mock/permissions';
import { isFormWritableType, isReadOnlyType } from './fieldMeta';
import { allGroupDefs } from './groupStats';
import { validateFilter } from './filterEval';
import { memberName, replaceMemberNames } from './memberNames';

function fixture() {
  const db = createDb();
  const owner = ownerUser(db).id;
  const user = 'user-b';
  db.auth.members.set(user, { role: 'editor', joinedAt: new Date().toISOString() });
  const table = createTableEntity(db, [...db.bases.keys()][0]!, {
    name: '成员', description: null, primaryFieldName: '任务', rows: [],
    fields: [{ name: '负责人', type: 'collaborator', options: { multiple: true } },
      { name: '创建人', type: 'createdBy' }, { name: '修改人', type: 'updatedBy' }, { name: '成本', type: 'number' }],
  }, db.clock);
  const fields = liveFields(db, table.id);
  const byType = (type: string) => fields.find((f) => f.type === type)!;
  const who = byType('collaborator');
  const cost = byType('number').id;
  const title = fields[0]!.id;
  const creator = byType('createdBy').id;
  const rows = identity.run(owner, () => [[owner], [user], [user, owner, user], []].map((value, i) =>
    createRecord(db, table.id, { [who.id]: value, [cost]: 99, [title]: 'R' + (i + 1) })));
  const filter: FilterGroup = { conj: 'and', children: [{ conj: 'or', children: [
    { fieldId: who.id, op: 'contains', value: { token: 'currentUser' } },
  ] }] };
  const search = (id: string, f: FilterGroup | null) => identity.run(id, () => runQuery(db, { tableId: table.id, saved: { filter: f, sort: [] } }, {}).records);
  return { db, table, user, owner, fields, rows, search, filter, who, cost, title, creator };
}

describe('成员权限预览', () => {
  it('嵌套条件每次取本次请求身份，分组和下钻均按 ID', () => {
    const { owner, user, search, filter, who, title, creator, fields } = fixture();
    const snapshot = JSON.stringify(filter);
    expect(search(owner, filter).map((r) => r.data[title])).toEqual(['R1', 'R3']);
    expect(search(user, filter).map((r) => r.data[title])).toEqual(['R2', 'R3']);
    expect(JSON.stringify(filter)).toBe(snapshot);
    const rows = search(owner, null);
    expect(rows[2]!.data[who.id]).toEqual([user, owner]);
    expect(rows[0]!.data[creator]).toBe(owner);
    const groups = allGroupDefs(rows, who, { fieldId: who.id, granularity: 'day' }, 'UTC');
    expect(groups.find((g) => g.key === user)?.filter).toEqual({ fieldId: who.id, op: 'contains', value: [user] });
    expect(validateFilter({ conj: 'and', children: [{ fieldId: title, op: 'eq', value: { token: 'currentUser' } }] }, fields)).toBe('VALIDATION_FAILED');
  });
  it('越权改写不污染原值，隐藏系统成员时清除顶层身份', () => {
    const { db, table, user, owner, fields, rows, search, filter, who, cost, title, creator } = fixture();
    rules(db).set(table.id + '/editor', {
      tableId: table.id, role: 'editor', revision: 1, rowMode: 'filter', filter,
      hiddenFieldIds: [cost, creator], readOnlyFieldIds: [title],
    });
    const page = search(user, null);
    expect(page).toHaveLength(2);
    expect(page[0]!.data[cost]).toBeUndefined();
    expect(page[0]!.createdBy).toBeFalsy();
    identity.run(user, () => {
      expect(assembleTable(db, table).fields.find((f) => f.id === title)?.readOnly).toBe(true);
      expect(() => applyUpdate(db, fields, rows[1]!, { [who.id]: [owner] })).toThrow();
      expect(() => applyUpdate(db, fields, rows[1]!, { [title]: '无权' })).toThrow();
      expect(() => validateWrite(fields, { [creator]: owner }, db)).toThrow();
      expect(() => validateWrite(fields, { [who.id]: ['missing'] }, db)).toThrow();
    });
    expect(search(owner, null)[1]!.data[who.id]).toEqual([user]);
  });
  it('同名成员可区分，离职后显示占位，系统成员不可填写', () => {
    replaceMemberNames([{ id: 'a', name: '小王' }, { id: 'b', name: '小王' }]);
    expect(memberName('a')).not.toBe(memberName('b'));
    replaceMemberNames([]);
    expect(memberName('a')).toContain('已离开');
    expect(isFormWritableType('collaborator')).toBe(false);
    expect(isReadOnlyType('createdBy')).toBe(true);
    expect(isReadOnlyType('updatedBy')).toBe(true);
  });
});
