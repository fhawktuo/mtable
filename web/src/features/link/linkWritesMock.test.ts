import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import { createDb, insertRecordRow } from '../../../mock/db.js';
import { mirrorLinkWrites, registerRecordRoutes, undoAction } from '../../../mock/handlers-records.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { Router } from '../../../mock/router.js';

function fixture(bidirectional = true, isRequired = true) {
  const db = createDb();
  const router = new Router();
  registerRecordRoutes(router, db);
  const base = [...db.bases.values()][0]!;
  const departments = createTableFromInput(db, base, { name: '部门' });
  const employees = createTableFromInput(db, base, { name: '员工' });
  const link = createFieldEntity(db, employees, {
    type: 'link', name: '所属部门', isRequired, options: { tableId: departments.id, bidirectional },
  });
  const first = insertRecordRow(db, departments.id, {}, db.clock());
  const second = insertRecordRow(db, departments.id, {}, db.clock());
  const employee = insertRecordRow(db, employees.id, { [link.id]: [first.id] }, db.clock());
  mirrorLinkWrites(db, employee, {});
  const call = async (method: string, path: string, body?: unknown) => {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(path);
    const response = { setHeader() {}, end() {} } as unknown as ServerResponse;
    await resolved.route.handler({ headers: {} } as IncomingMessage, response, resolved.params, new URLSearchParams(), body);
  };
  const bulk = (body: unknown) => call('POST', '/tables/' + departments.id + '/records/bulk', body);
  const remove = async (id: string) => {
    await call('DELETE', '/records/' + id);
    return [...db.undoActions.keys()].at(-1)!;
  };
  return { db, link, reverse: link.options!.reverseFieldId!, first, second, employee, employees, call, bulk, remove };
}

describe('必填关联的写入预检', () => {
  it.each([false, true])('删除唯一目标失败后保留记录、版本和历史，双向=%s', async (bidirectional) => {
    const { db, first, employee, link, call } = fixture(bidirectional);
    const history = db.history.get(first.id)?.length;
    const version = employee.version;
    await expect(call('DELETE', '/records/' + first.id)).rejects.toMatchObject({ code: 'REQUIRED_NULL_VALUES' });
    expect(db.deleted.has(first.id)).toBe(false);
    expect(db.history.get(first.id)?.length).toBe(history);
    expect(employee.version).toBe(version);
    expect(employee.data[link.id]).toEqual([first.id]);
  });

  it('从反向解除唯一关联失败，同批先解绑再换绑并撤销成功', async () => {
    const { db, first, second, employee, link, reverse, call, bulk } = fixture();
    const clear = { [reverse]: [] };
    const before = first.version;
    await expect(call('PATCH', '/records/' + first.id, { data: clear })).rejects.toMatchObject({ code: 'REQUIRED_NULL_VALUES' });
    expect(first.version).toBe(before);
    expect(first.data[reverse]).toEqual([employee.id]);
    await bulk({ updates: [
      { id: first.id, data: clear }, { id: second.id, data: { [reverse]: [employee.id] } },
    ] });
    expect(employee.data[link.id]).toEqual([second.id]);
    undoAction(db, [...db.undoActions.keys()].at(-1)!);
    expect(employee.data[link.id]).toEqual([first.id]);
  });

  it('批量删除全部目标整体回滚，单删保留另一条关联', async () => {
    const { db, first, second, employee, link, reverse, call, bulk } = fixture();
    await call('PATCH', '/records/' + second.id, { data: { [reverse]: [employee.id] } });
    await expect(bulk({ deletes: [{ id: first.id }, { id: second.id }] })).rejects.toMatchObject({ code: 'REQUIRED_NULL_VALUES' });
    expect(db.deleted.has(first.id)).toBe(false);
    expect(db.deleted.has(second.id)).toBe(false);
    expect(employee.data[link.id]).toEqual([first.id, second.id]);
    await call('DELETE', '/records/' + first.id);
    expect(employee.data[link.id]).toEqual([second.id]);
  });
});

describe('撤销删除回填摘链', () => {
  it.each([false, true])('只补回被摘掉的关联，不重复写入，双向=%s', async (bidirectional) => {
    const { db, link, reverse, first, second, employee, employees, call, remove } = fixture(bidirectional, false);
    const refs = [first.id, second.id];
    await call('PATCH', '/records/' + employee.id, { data: { [link.id]: refs } });
    const tx = await remove(first.id);
    expect(employee.data[link.id]).toEqual([second.id]);
    await call('PATCH', '/records/' + employee.id, { data: { [employees.primaryFieldId]: '改名' } });
    const version = employee.version;
    const result = undoAction(db, tx);
    expect(result).toMatchObject({ records: [
      { recordId: first.id, op: 'restored', version: first.version },
      { recordId: employee.id, op: 'reverted', version: version + 1 },
    ] });
    expect(employee.data).toMatchObject({ [link.id]: refs, [employees.primaryFieldId]: '改名' });
    if (bidirectional) expect(first.data[reverse]).toEqual([employee.id]);
    expect(db.history.get(employee.id)?.at(-1)).toMatchObject({
      actor: { kind: 'user' }, isCascade: false, event: { source: { undoOf: tx } },
      fields: [{ fieldId: link.id, before: [second.id], after: refs }],
    });
    expect(undoAction(db, tx)).toEqual(result);
    expect(employee.version).toBe(version + 1);
  });

  it.each([false, true])('对端改了关联后整次撤销失败，双向=%s', async (bidirectional) => {
    const { db, first, second, link, employee, call, remove } = fixture(bidirectional, false);
    const tx = await remove(first.id);
    await call('PATCH', '/records/' + employee.id, { data: { [link.id]: [second.id] } });
    expect(() => undoAction(db, tx)).toThrow(expect.objectContaining({
      status: 409, code: 'UNDO_CONFLICT', details: expect.objectContaining({ reason: 'link_changed', recordId: employee.id }),
    }));
    expect(db.deleted.has(first.id)).toBe(true);
    expect(employee.data[link.id]).toEqual([second.id]);
    expect(db.history.get(first.id)?.at(-1)?.op).toBe('delete');
  });

  it('不摘回收站内记录的出边，连续撤销两次删除时保留原关联', async () => {
    const { db, first, link, employee, remove } = fixture(false, false);
    const tx = await remove(employee.id);
    const other = await remove(first.id);
    expect(db.history.get(employee.id)?.map((r) => r.op)).toEqual(['delete']);
    undoAction(db, other);
    undoAction(db, tx);
    expect(employee.data[link.id]).toEqual([first.id]);
    expect(db.history.get(employee.id)?.map((r) => r.op)).toEqual(['delete', 'update']);
  });

  it('批量删除影响同一行的多个关联，按原顺序一次补齐', async () => {
    const { db, first, second, link, employee, employees, bulk, call } = fixture(false, false);
    const other = createFieldEntity(db, employees, { name: '借调部门', type: 'link', options: { tableId: first.tableId } });
    const patch = { [link.id]: [first.id, second.id], [other.id]: [first.id] };
    await call('PATCH', '/records/' + employee.id, { data: patch });
    const version = employee.version;
    await bulk({ deletes: [{ id: first.id }, { id: second.id }] });
    expect(db.history.get(employee.id)?.slice(-3).map((e) => e.fields.map((f) => f.fieldId))).toEqual([[link.id], [other.id], [link.id]]);
    undoAction(db, [...db.undoActions.keys()].at(-1)!);
    expect(employee.data).toMatchObject(patch);
    expect(employee.version).toBe(version + 1);
  });
});
