import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import { createDb, insertRecordRow } from '../../../mock/db.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { registerCommentRoutes } from '../../../mock/handlers-comments.js';
import { Router } from '../../../mock/router.js';
import type { Comment, CommentMark, Thread } from '@/api/comments';

function fixture() {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const table = createTableFromInput(db, base, { name: '讨论测试' });
  const field = createFieldEntity(db, table, { name: '金额', type: 'number' });
  const record = insertRecordRow(db, table.id, {}, db.clock());
  const router = new Router();
  registerCommentRoutes(router, db);
  const call = async <T>(method: string, path: string, body?: unknown, query = new URLSearchParams()): Promise<T> => {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(path);
    let data: T | undefined;
    const response = { setHeader() {}, end(text?: string) { if (text) data = JSON.parse(text); } } as unknown as ServerResponse;
    await resolved.route.handler({ headers: {} } as IncomingMessage, response, resolved.params, query, body);
    return data as T;
  };
  const item = '/records/' + record.id + '/comments';
  const post = (body: string, fields: { parentId?: string; fieldId?: string } = {}) => call<Comment>('POST', item, { body, ...fields });
  const remove = (id: string) => call('DELETE', '/comments/' + id);
  const resolve = (id: string) => call('PUT', '/comments/' + id + '/resolve');
  const list = () => call<{ threads: Thread[] }>('GET', item);
  const page = (query: Record<string, string> = {}) => call<{ threads: Thread[]; nextCursor: string | null }>(
    'GET', '/tables/' + table.id + '/comments', undefined, new URLSearchParams(query));
  const marks = () => call<{ marks: CommentMark[] }>('GET', '/tables/' + table.id + '/comment-marks');
  return { db, record, field, post, remove, resolve, list, page, marks };
}

describe('预览讨论列表', () => {
  it('按根评论翻页，删除第一页末条后游标依然指向下一页，回复和占位在记录与表上一致', async () => {
    const { post, page, list, remove, resolve } = fixture();
    const a = await post('较早讨论');
    const reply = await post('较早回复', { parentId: a.id });
    const b = await post('较新讨论');
    await post('较新回复', { parentId: b.id });
    const first = await page({ limit: '1' });
    expect(first.threads).toMatchObject([{ root: { id: b.id, replyCount: 1 }, replies: [{ body: '较新回复' }] }]);
    const cursor = first.nextCursor!;
    expect(cursor).toMatch(/^\d+\./);
    const second = await page({ limit: '1', cursor });
    expect(second.nextCursor).toBeNull();
    expect(second.threads).toMatchObject([{ root: { id: a.id, replyCount: 1 }, replies: [{ id: reply.id }] }]);
    await resolve(b.id);
    expect(await page({ limit: '1' })).toEqual(second);
    expect((await page({ state: 'all' })).threads).toHaveLength(2);
    await remove(b.id);
    expect(await page({ limit: '1', cursor })).toEqual(second);
    await remove(reply.id);
    expect((await page({ state: 'all' })).threads).toEqual((await list()).threads);
    expect((await list()).threads).toMatchObject([{ root: { id: a.id, replyCount: 1 }, replies: [{ deleted: true, body: '' }] }]);
    await expect(page({ cursor: 'invalid' })).rejects.toMatchObject({ code: 'CURSOR_INVALID' });
  });

  it('整行和单元格角标随记录与字段软删隐藏，恢复后返回原讨论', async () => {
    const { db, field, record, marks, post, page, list } = fixture();
    const whole = await post('记录');
    const cell = await post('单元格', { fieldId: field.id });
    const first = { recordId: record.id, fieldId: null, count: 1 };
    expect(await marks()).toEqual({ marks: [first, { recordId: record.id, fieldId: field.id, count: 1 }] });
    db.deleted.add(field.id);
    expect(await marks()).toEqual({ marks: [first] });
    expect((await page()).threads.map((t) => t.root.id)).toEqual([whole.id]);
    expect((await list()).threads.map((t) => t.root.id)).toEqual([whole.id]);
    db.deleted.add(record.id);
    expect(await marks()).toEqual({ marks: [] });
    expect((await page()).threads).toHaveLength(0);
    db.deleted.delete(record.id);
    db.deleted.delete(field.id);
    expect((await list()).threads.map((t) => t.root.id)).toEqual([whole.id, cell.id]);
    expect((await marks()).marks).toHaveLength(2);
  });
});
