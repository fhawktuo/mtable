import type { IncomingMessage, ServerResponse } from 'node:http';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ImportJob } from '@/api/imports';
import { createDb, createTableEntity, liveRecords, liveTables } from '../../../mock/db.js';
import { readSheets, registerImportRoutes, type MockImportJob } from '../../../mock/handlers-imports.js';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema.js';
import { settingsOf } from '../../../mock/handlers-settings.js';
import { decodeChoices, detectDelimiter, encodeChoices } from '../../../mock/import-codec.js';
import { Router } from '../../../mock/router.js';

function setup() {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const table = liveTables(db, base.id)[0]!;
  settingsOf(db).doc.importExport.importSyncRows = 1;
  const routes = new Router();
  registerImportRoutes(routes, db);
  async function call(method: string, path: string, body?: unknown) {
    const url = new URL(path, 'http://test.local');
    const route = routes.resolve(method, url.pathname);
    if (!('route' in route)) throw Error('找不到路由');
    let result!: ImportJob;
    const response = { setHeader() {}, end(text: string) { if (text) result = JSON.parse(text); } } as unknown as ServerResponse;
    await route.route.handler({} as IncomingMessage, response, route.params, url.searchParams, body);
    return result;
  }
  const upload = (delimiter?: string) => call('POST', '/imports', [
    { name: 'baseId', data: Buffer.from(base.id) },
    { name: 'file', data: Buffer.from('标题,备注;金额\n甲,乙;1\n丙,丁;2'), fileName: '测试.csv' },
    ...(delimiter ? [{ name: 'delimiter', data: Buffer.from(delimiter) }] : []),
  ]);
  const target = { sheet: 0, tableId: table.id, mapping: [{ column: 0, to: { fieldId: table.primaryFieldId } }] };
  return { db, table, call, upload, target };
}

afterEach(() => vi.useRealTimers());

describe('预览导入', () => {
  it('已取消任务不会被延时执行改回 done，误关闭保护不会取消已排队任务', async () => {
    vi.useFakeTimers();
    const { db, table, upload, target, call } = setup();
    const count = liveRecords(db, table.id).length;
    const job = await upload();
    expect(job.syncRows).toBe(1);
    const path = '/imports/' + job.id;
    await expect(call('POST', path + '/commit', { onError: 'abort', targets: [target] }))
      .rejects.toMatchObject({ code: 'IMPORT_INVALID', details: { reason: 'abort_requires_sync' } });
    const queued = await call('POST', path + '/commit', { onError: 'skip', targets: [target] });
    expect(queued.status).toBe('queued');
    await call('DELETE', path + '?onlyAnalyzed=true');
    expect((await call('GET', path)).status).toBe('queued');
    await call('DELETE', path);
    await vi.advanceTimersByTimeAsync(1000);
    expect((await call('GET', path)).status).toBe('cancelled');
    expect(liveRecords(db, table.id)).toHaveLength(count);
  });

  it('整表回滚同时撤销已写入的行和关联行，之后正常提交只广播一次', async () => {
    const { db, call } = setup();
    settingsOf(db).doc.importExport.importSyncRows = 2;
    const base = [...db.bases.values()][0]!;
    const table = createTableFromInput(db, base, { name: '客户' });
    const target = createTableFromInput(db, base, { name: '明细' });
    const link = createFieldEntity(db, target, { name: '关联', type: 'link', options: { tableId: table.id } });
    const count = createFieldEntity(db, target, { name: '数量', type: 'number' });
    const mapping = [target.primaryFieldId, link.id, count.id].map((fieldId, column) => ({ column, to: { fieldId } }));
    const emit = vi.spyOn(db.live, 'emit');
    const changes = () => emit.mock.calls.filter(([e]) => e.type === 'records.changed');
    const run = async (onError: 'abort' | 'skip') => {
      const job = await call('POST', '/imports', [
        { name: 'baseId', data: Buffer.from(table.baseId) },
        { name: 'file', data: Buffer.from('标题,关联,数量\n甲,新增关联,1\n乙,错误关联,无效'), fileName: '明细.csv' },
      ]);
      return call('POST', '/imports/' + job.id + '/commit', { targets: [{ sheet: 0, tableId: target.id, mapping }], newLinkedRecords: true, onError });
    };
    expect((await run('abort')).result?.tables[0]?.rolledBack).toBe(1);
    expect(liveRecords(db, table.id)).toHaveLength(0);
    expect(liveRecords(db, target.id)).toHaveLength(0);
    expect(changes()).toHaveLength(0);
    expect((await run('skip')).result?.tables[0]?.inserted).toBe(1);
    expect(changes()).toHaveLength(2);
  });

  it('重新选择分隔符替换同一人的旧分析，过期任务不允许提交', async () => {
    const { db, upload, target, call } = setup();
    const first = await upload();
    expect(first.delimiter).toBe(',');
    const second = await upload(';');
    expect(second.sheets[0]!.columns[0]!.name).toBe('标题,备注');
    expect((await call('GET', '/imports/' + first.id)).status).toBe('discarded');
    const source = db.jobs.find((j) => j.id === second.id) as MockImportJob;
    source.expiresAt = new Date(0).toISOString();
    expect(() => readSheets(source, 20000)).toThrow(/过期/);
    await expect(call('POST', '/imports/' + second.id + '/commit', { targets: [target] })).rejects.toMatchObject({ code: 'IMPORT_NOT_READY' });
  });

  it('临时文件过期只释放未确认的分析，排队和执行中的导入仍占用名额', async () => {
    const { db, upload } = setup();
    const first = await upload();
    db.jobs.find((j) => j.id === first.id)!.expiresAt = new Date(0).toISOString();
    const next = await upload();
    const current = db.jobs.find((j) => j.id === next.id)!;
    current.expiresAt = new Date(0).toISOString();
    for (const state of ['queued', 'running'] as const) {
      current.status = state;
      await expect(upload()).rejects.toMatchObject({ code: 'JOB_IN_PROGRESS' });
    }
  });

  it('分析、映射和提交保留正文缩进、混合换行及字面转义', async () => {
    const { db, call } = setup();
    const base = [...db.bases.values()][0]!;
    const table = createTableEntity(db, base.id, { name: '文本', description: null, primaryFieldName: '标题', fields: [], rows: [] }, db.clock);
    const target = { sheet: 0, tableId: table.id, mapping: [{ column: 0, to: { fieldId: table.primaryFieldId } }] };
    const text = "  缩进\r\n\t_x000D_\n尾行\n";
    const file = await call('POST', '/imports', [
      { name: 'baseId', data: Buffer.from(table.baseId) },
      { name: 'file', data: Buffer.from(` 标题 \r\n"${text}"\r\n`), fileName: '文本.csv' },
    ]);
    expect(file.sheets[0]!.columns[0]).toMatchObject({ name: '标题', sample: [text] });
    const done = await call('POST', '/imports/' + file.id + '/commit', { targets: [target] });
    expect(done.result?.errors).toEqual([]);
    expect(liveRecords(db, table.id).map((r) => r.data[table.primaryFieldId])).toEqual([text]);
  });

  it('按记录列数识别分隔符，含逗号的多选和歧义组合都能往返', () => {
    expect(detectDelimiter('标题,内容\r\n测试,a;b;c;d\r\n')).toBe(',');
    expect(detectDelimiter('标题;内容\n测试;"a,\n,b"')).toBe(';');
    const choices = ['a,b', 'a', 'b', 'a, b', '["a,b"]'].map((name, i) => ({ id: String(i), name, color: null }));
    expect(decodeChoices(choices, 'a,b')).toEqual(['a,b']);
    for (const ids of [['0'], ['0','2'], ['1','2']]) {
      const encoded = encodeChoices(choices, ids);
      expect(decodeChoices(choices, encoded)).toEqual(ids.map((id) => choices[Number(id)]!.name));
    }
  });
});
