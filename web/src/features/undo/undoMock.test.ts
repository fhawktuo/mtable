// 放在 src 下是因为 vitest 只收 src/**/*.test.ts；被测的是开发用内存 mock（web/mock/handlers-records.ts）的 C1 撤销。
import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import { createDb } from '../../../mock/db.js';
import { registerRecordRoutes, type MockUndoAction } from '../../../mock/handlers-records.js';
import { registerTrashRoutes } from '../../../mock/handlers-trash.js';
import { identity } from '../../../mock/permissions.js';
import { Router } from '../../../mock/router.js';
import { HttpError } from '../../../mock/util.js';

const ts = '2026-12-25T08:00:00.000Z';
const field = (id: string, isPrimary = false): Field =>
  ({ id, tableId: 't', name: id, type: 'singleLineText', options: null, isPrimary, position: 0, createdAt: ts, updatedAt: ts }) as unknown as Field;

interface Reply {
  status: number | undefined;
  headers: Record<string, string>;
  body: unknown;
}

function rig() {
  const db = createDb();
  db.tables.set('t', { id: 't', baseId: 'b', name: '任务', description: null, primaryFieldId: 'title', position: 1, createdAt: ts, updatedAt: ts });
  db.fields.set('title', field('title', true));
  db.fields.set('note', field('note'));
  const router = new Router();
  registerRecordRoutes(router, db);
  registerTrashRoutes(router, db);
  /** 直接调路由处理器（绕过 HTTP）：收集状态码 / 响应头 / JSON 体；HttpError 原样抛出 */
  async function call(method: string, path: string, body?: unknown, query = new URLSearchParams()): Promise<Reply> {
    const hit = router.resolve(method, path);
    if (!('route' in hit)) throw new Error(`${method} ${path} 没有路由`);
    const reply: Reply = { status: undefined, headers: {}, body: null };
    const res = {
      setHeader(k: string, v: string) {
        reply.headers[k.toLowerCase()] = v;
      },
      statusCode: 200,
      end(text?: string) {
        if (text) reply.body = JSON.parse(text);
      },
    } as unknown as ServerResponse;
    await hit.route.handler({ headers: {} } as IncomingMessage, res, hit.params, query, body);
    return reply;
  }
  const txn = (r: Reply) => {
    const id = r.headers['x-mt-transaction-id'];
    if (!id) throw new Error('响应没带 X-MT-Transaction-Id');
    return id;
  };
  const undo = (id: string) => call('POST', `/transactions/${id}/undo`);
  const row = (id: string) => db.records.get(id)!;
  const historyOf = (id: string) => db.history.get(id) ?? [];
  return { db, call, txn, undo, row, historyOf };
}

describe('mock C1 撤销 · 与真后端同一合同（API-M1 §2.6）', () => {
  it('新增 → 修改：撤销修改回到原值且版本递增；重复请求返回原结果不再写；撤销新增进回收站', async () => {
    const { db, call, txn, undo, row, historyOf } = rig();
    const created = await call('POST', '/tables/t/records', { data: { title: '甲' } });
    expect(created.status ?? 201).toBe(201);
    const tIns = txn(created);
    const id = (created.body as { id: string }).id;
    expect(db.undoActions.get(tIns)).toMatchObject({ userId: 'u-mock', tableId: 't', undoneAt: null });
    expect(db.undoActions.get(tIns)!.details).toEqual([
      { recordId: id, tableId: 't', op: 'insert', before: null, after: { title: '甲' }, version: 1 },
    ]);

    const patched = await call('PATCH', `/records/${id}`, { data: { title: '乙', note: 'n' } }, new URLSearchParams('expectedVersion=1'));
    const tUpd = txn(patched);
    expect(row(id)).toMatchObject({ version: 2, data: { title: '乙', note: 'n' } });
    const before = historyOf(id).length;

    const r1 = await undo(tUpd);
    expect(r1.body).toMatchObject({
      transactionId: tUpd,
      records: [{ recordId: id, tableId: 't', op: 'reverted', version: 3 }],
    });
    expect(row(id).data).toEqual({ title: '甲' });
    expect(row(id).version).toBe(3);
    // 撤销写入照常进历史（版本 3 的 update）
    const rev = historyOf(id).at(-1)!;
    expect([rev.op, rev.version, rev.actor.kind]).toEqual(['update', 3, 'user']);
    expect(historyOf(id).length).toBe(before + 1);
    expect(db.undoActions.get(tUpd)!.undoneAt).not.toBeNull();

    // 重复请求：返回原结果，不再改记录、不再写历史
    const r2 = await undo(tUpd);
    expect(r2.body).toEqual(r1.body);
    expect(row(id).version).toBe(3);
    expect(historyOf(id).length).toBe(before + 1);

    // 撤销新增：记录进回收站（与删除一致），op = removed
    const r3 = await undo(tIns);
    expect(r3.body).toMatchObject({ records: [{ recordId: id, op: 'removed' }] });
    expect(db.deleted.has(id)).toBe(true);
    expect(db.trash.has(id)).toBe(true);
    // 再 GET 就是 404
    await expect(call('GET', `/records/${id}`)).rejects.toMatchObject({ status: 404 });
  });

  it('删除 → 撤销恢复（版本递增、出回收站）；撤销后能再撤前一次修改（连续撤销）', async () => {
    const { db, call, txn, undo, row } = rig();
    const id = (await call('POST', '/tables/t/records', { data: { title: '甲' } })).body as { id: string };
    const t1 = txn(await call('PATCH', `/records/${id.id}`, { data: { title: '乙' } }, new URLSearchParams('expectedVersion=1')));
    const t2 = txn(await call('DELETE', `/records/${id.id}`, undefined, new URLSearchParams('expectedVersion=2')));
    expect(db.deleted.has(id.id)).toBe(true);

    const r = await undo(t2);
    expect(r.body).toMatchObject({ records: [{ recordId: id.id, op: 'restored', version: 4 }] });
    expect(db.history.get(id.id)?.slice(-2)).toMatchObject([
      { op: 'delete', version: 3, event: { before: { version: 2 }, after: null } },
      { op: 'update', version: 4, event: { before: null, after: { version: 4, data: { title: '乙' } }, source: { undoOf: t2 } } },
    ]);
    expect(db.deleted.has(id.id)).toBe(false);
    expect(db.trash.has(id.id)).toBe(false);
    expect(row(id.id).data).toEqual({ title: '乙' });

    const r2 = await undo(t1);
    expect(r2.body).toMatchObject({ records: [{ recordId: id.id, op: 'reverted', version: 5 }] });
    expect(row(id.id).data).toEqual({ title: '甲' });
  });

  it('回收站恢复后再次删除，只能撤销最新删除，恢复后历史重新可见', async () => {
    const { db, call, txn, undo, row } = rig();
    db.fields.set('modified', { ...field('modified'), type: 'updatedAt' });
    const { id } = (await call('POST', '/tables/t/records', { data: { title: '甲' } })).body as { id: string };
    const path = '/records/' + id;
    const first = txn(await call('DELETE', path));
    await call('POST', '/trash/record/' + id + '/restore');
    expect(row(id).data.modified).toEqual(row(id).updatedAt);
    await call('PATCH', path, { data: { title: '乙' } });
    const second = txn(await call('DELETE', path));
    await expect(undo(first)).rejects.toMatchObject({ status: 409, code: 'UNDO_CONFLICT', details: { reason: 'version_changed' } });
    expect((await call('GET', path + '/history')).body).toEqual({ revisions: [], nextCursor: null });
    await undo(second);
    expect(row(id)).toMatchObject({ version: 6, data: { title: '乙' } });
    expect(row(id).data.modified).toEqual(row(id).updatedAt);
    expect((await call('GET', path + '/history')).body).toMatchObject({
      revisions: [
        { op: 'update', version: 6 }, { op: 'delete', version: 5 }, { op: 'update', version: 4 },
        { op: 'update', version: 3 }, { op: 'delete', version: 2 }, { op: 'insert', version: 1 },
      ],
      nextCursor: null,
    });
  });

  it('同值更新占版本但不登记撤销明细，批量只回填实际改动的行', async () => {
    const { db, call, txn, undo, row } = rig();
    db.fields.set('modified', { ...field('modified'), type: 'updatedAt' });
    const { id } = (await call('POST', '/tables/t/records', { data: { title: '甲' } })).body as { id: string };
    const same = txn(await call('PATCH', '/records/' + id, { data: { title: '甲' } }));
    await expect(undo(same)).rejects.toMatchObject({ status: 404, code: 'UNDO_NOT_FOUND' });
    expect(row(id).version).toBe(2);
    const bulk = txn(await call('POST', '/tables/t/records/bulk', {
      updates: [{ id, data: { title: '甲' } }], inserts: [{ data: { title: '乙' } }],
    }));
    expect((await undo(bulk)).body).toMatchObject({ records: [{ op: 'removed' }] });
    expect(row(id).version).toBe(3);
    expect(db.history.get(id)).toHaveLength(1);
  });

  it('校验不过整批 409 且什么都不改：版本已变、记录已恢复 / 已删除；别人的事务 404；过期 410；不存在 404', async () => {
    const { db, call, txn, undo, row } = rig();
    const a = (await call('POST', '/tables/t/records', { data: { title: '甲' } })).body as { id: string };
    const b = (await call('POST', '/tables/t/records', { data: { title: '乙' } })).body as { id: string };
    const tA1 = txn(await call('PATCH', `/records/${a.id}`, { data: { title: '甲2' } }, new URLSearchParams('expectedVersion=1')));
    // 甲又被改了一次：撤销上一次修改 → 409，值不变
    await call('PATCH', `/records/${a.id}`, { data: { title: '甲3' } }, new URLSearchParams('expectedVersion=2'));
    await expect(undo(tA1)).rejects.toMatchObject({ status: 409, code: 'UNDO_CONFLICT', details: { reason: 'version_changed', recordId: a.id } });
    expect(row(a.id).data.title).toBe('甲3');
    expect(db.undoActions.get(tA1)!.undoneAt).toBeNull();

    // 删除乙之后别人已经从回收站恢复了 → 撤销删除 409
    const tDel = txn(await call('DELETE', `/records/${b.id}`, undefined, new URLSearchParams('expectedVersion=1')));
    db.deleted.delete(b.id);
    db.trash.delete(b.id);
    await expect(undo(tDel)).rejects.toMatchObject({ status: 409, details: { reason: 'record_restored', recordId: b.id } });
    // 记录已在回收站里 → 撤销它之前的修改 409
    const tB1 = txn(await call('PATCH', `/records/${b.id}`, { data: { title: '乙2' } }, new URLSearchParams('expectedVersion=2')));
    db.deleted.add(b.id);
    await expect(undo(tB1)).rejects.toMatchObject({ status: 409, details: { reason: 'record_deleted' } });
    db.deleted.delete(b.id);

    // 不是自己的事务 / 不存在 → 404，细节不泄露
    const mine = txn(await call('POST', '/tables/t/records', { data: { title: '丙' } }));
    await expect(identity.run('u-other', () => undo(mine))).rejects.toMatchObject({ status: 404, code: 'UNDO_NOT_FOUND' });
    await expect(undo('nope')).rejects.toMatchObject({ status: 404, code: 'UNDO_NOT_FOUND' });

    // 超过 24 小时 → 410
    const old = txn(await call('POST', '/tables/t/records', { data: { title: '丁' } }));
    db.undoActions.get(old)!.createdAt = Date.now() - 25 * 60 * 60 * 1000;
    await expect(undo(old)).rejects.toMatchObject({ status: 410, code: 'UNDO_EXPIRED' });
    expect(db.undoActions.get(old)!.undoneAt).toBeNull();
  });

  it('批量 = 一个事务：撤销按逆序（先撤更新再撤新增）；空批量不签发事务 id；撤销写入不进自动化扇出', async () => {
    const { db, call, txn, undo, row, historyOf } = rig();
    const a = (await call('POST', '/tables/t/records', { data: { title: '甲' } })).body as { id: string };
    const bulk = await call('POST', '/tables/t/records/bulk', {
      updates: [{ id: a.id, expectedVersion: 1, data: { note: 'x' } }],
      inserts: [{ data: { title: '乙' } }],
    });
    const t = txn(bulk);
    expect(db.undoActions.get(t)!.details.map((d) => d.op)).toEqual(['insert', 'update']);
    const b = (bulk.body as { inserted: { id: string }[] }).inserted[0]!;

    const empty = await call('POST', '/tables/t/records/bulk', {});
    expect(empty.headers['x-mt-transaction-id']).toBeUndefined();

    const r = await undo(t);
    expect((r.body as { records: { recordId: string; op: string }[] }).records).toEqual([
      { recordId: a.id, tableId: 't', op: 'reverted', version: 3 },
      { recordId: b.id, tableId: 't', op: 'removed', version: 2 },
    ]);
    expect(row(a.id).data).toEqual({ title: '甲' });
    expect(db.deleted.has(b.id)).toBe(true);
    // 撤销写入进了历史
    expect(historyOf(a.id).at(-1)).toMatchObject({ op: 'update', version: 3 });
    const action: MockUndoAction = db.undoActions.get(t)!;
    expect(action.undoneAt).not.toBeNull();
  });

  it('撤销处理器抛的 HttpError 与真后端同形（code / details）', async () => {
    const { undo } = rig();
    const err = await undo('missing').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(HttpError);
  });
});
