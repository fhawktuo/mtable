import type { IncomingMessage, ServerResponse } from 'node:http';
import { expect, it } from 'vitest';
import { createDb, insertRecordRow } from '../../../mock/db.js';
import { registerRecordRoutes } from '../../../mock/handlers-records.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { Router } from '../../../mock/router.js';

it('AI 生成预览读取已有状态，拒绝模拟生成或改写记录', async () => {
  const db = createDb();
  const router = new Router();
  registerRecordRoutes(router, db);
  const table = createTableFromInput(db, [...db.bases.values()][0]!, { name: '生成测试' });
  const target = createFieldEntity(db, table, { name: '摘要', type: 'singleLineText', options: { format: 'ai' } });
  const empty = createFieldEntity(db, table, { name: '备注', type: 'singleLineText', options: { format: 'ai' } });
  const row = insertRecordRow(db, table.id, { [target.id]: '已有内容' }, db.clock());
  const initial = structuredClone(row);
  async function call(method: string) {
    const route = router.resolve(method, '/records/' + row.id + '/generate');
    if (!('route' in route)) throw new Error('找不到生成路由');
    let result = '';
    const res = { setHeader() {}, end(text: string) { result = text; } } as unknown as ServerResponse;
    await route.route.handler({} as IncomingMessage, res, route.params, new URLSearchParams(), {
      fieldId: target.id, prompt: '生成摘要', modelId: 'model', inputs: [table.primaryFieldId], expectedVersion: row.version,
    });
    return JSON.parse(result);
  }
  expect(await call('GET')).toEqual({ [target.id]: { config: null, stale: true }, [empty.id]: { config: null, stale: false } });
  await expect(call('POST')).rejects.toMatchObject({ status: 501, code: 'PREVIEW_UNAVAILABLE' });
  expect(db.records.get(row.id)).toEqual(initial);
  db.auth.members.get('u-owner')!.role = 'editor';
  await expect(call('GET')).rejects.toMatchObject({ status: 403 });
});
