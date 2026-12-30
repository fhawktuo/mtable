import type { IncomingMessage, ServerResponse } from 'node:http';
import { expect, it } from 'vitest';
import type { KanbanStack } from '@/api';
import { createDb, insertRecordRow } from '../../../mock/db.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { registerViewRoutes } from '../../../mock/handlers-views.js';
import { Router } from '../../../mock/router.js';

it('预览保留空选项，单列续页不重复拼接 50 条筛选条件', async () => {
  const db = createDb();
  const table = createTableFromInput(db, [...db.bases.values()][0]!, { name: '翻页测试' });
  const status = createFieldEntity(db, table, {
    name: '状态', type: 'singleSelect', options: { choices: [{ name: '待办' }, { name: '完成' }, { name: '搁置' }] },
  });
  const router = new Router();
  registerViewRoutes(router, db);
  async function post<T>(path: string, body: unknown): Promise<T> {
    const route = router.resolve('POST', path);
    if (!('route' in route)) throw Error(path);
    let result!: T;
    const response = { setHeader() {}, end(text: string) { result = JSON.parse(text); } } as unknown as ServerResponse;
    await route.route.handler({ headers: {} } as IncomingMessage, response, route.params, new URLSearchParams(), body);
    return result;
  }
  const board = await post<{ id: string }>('/tables/' + table.id + '/views', {
    name: '分组', type: 'kanban', config: { groupFieldId: status.id, hideEmptyStacks: true },
  });
  const key = status.options!.choices![0]!.id;
  for (const title of ['甲', '乙']) insertRecordRow(db, table.id, {
    [table.primaryFieldId]: title, [status.id]: key,
  }, db.clock());
  const other = status.options!.choices![1]!.id;
  insertRecordRow(db, table.id, { [table.primaryFieldId]: '丙', [status.id]: other }, db.clock());
  const rule = { fieldId: status.id, op: 'is_not_empty' };
  const load = (n: number, page?: object) => post<{ stacks: KanbanStack[] }>('/views/' + board.id + '/kanban', {
    limit: 1, filter: { conj: 'or', children: Array(n).fill(rule) }, page,
  });
  const first = await load(50);
  expect(first.stacks.map((s) => s.count)).toEqual([2, 1, 0]);
  const stack = first.stacks[0]!;
  expect(stack.nextCursor).toBeTruthy();
  const next = await load(50, { key, cursor: stack.nextCursor });
  expect(next.stacks).toHaveLength(1);
  expect(next.stacks[0]!.key).toBe(key);
  expect(next.stacks[0]!.records[0]!.id).not.toBe(stack.records[0]!.id);
  expect(next.stacks[0]!.nextCursor).toBeNull();
  await expect(load(49, { key, cursor: stack.nextCursor })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
  await expect(load(50, { key: other, cursor: stack.nextCursor })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
  await expect(load(50, { key: first.stacks[2]!.key, cursor: stack.nextCursor })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
  db.orderVersions.set(table.id, 1);
  await expect(load(50, { key, cursor: stack.nextCursor })).rejects.toMatchObject({ code: 'CURSOR_STALE' });
  await expect(load(51)).rejects.toMatchObject({ code: 'VALIDATION_FAILED' });
});
