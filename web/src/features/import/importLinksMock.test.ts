import { describe, expect, it } from 'vitest';
import { createDb, createTableEntity, insertRecordRow, liveFields, liveRecords, liveTables, liveViews } from '../../../mock/db.js';
import { createFieldEntity } from '../../../mock/handlers-schema.js';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { decodeLinkNames, encodeLinkNames } from '../../../mock/import-codec.js';
import { Router } from '../../../mock/router.js';
import { registerJobRoutes } from '../../../mock/handlers-jobs.js';
import { registerImportRoutes, resolveImportLinks } from '../../../mock/handlers-imports.js';

describe('关联导入', () => {
  it('先匹配上级，再按上级区分同名记录，并拒绝缺失和重名', () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const [contracts, projects] = liveTables(db, base.id);
    const customers = createTableEntity(db, base.id, {
      name: '客户', description: null, primaryFieldName: '名称', fields: [], rows: [],
    }, db.clock);
    const parent = createFieldEntity(db, contracts!, {
      name: '客户', type: 'link', options: { tableId: customers.id, multiple: false, bidirectional: false },
    });
    const owner = createFieldEntity(db, projects!, {
      name: '所属客户', type: 'link', options: { tableId: customers.id, multiple: false, bidirectional: false },
    });
    const child = createFieldEntity(db, contracts!, {
      name: '项目', type: 'link', options: { tableId: projects!.id, multiple: false, bidirectional: false,
        filter: { sourceFieldId: parent.id, targetFieldId: owner.id } },
    });
    const a = insertRecordRow(db, customers.id, { [customers.primaryFieldId]: '甲' }, db.clock());
    const b = insertRecordRow(db, customers.id, { [customers.primaryFieldId]: '乙' }, db.clock());
    const primary = liveFields(db, projects!.id).find((f) => f.isPrimary)!;
    const pa = insertRecordRow(db, projects!.id, { [primary.id]: '同名', [owner.id]: [a.id] }, db.clock());
    const pb = insertRecordRow(db, projects!.id, { [primary.id]: '同名', [owner.id]: [b.id] }, db.clock());
    const fields = liveFields(db, contracts!.id);
    const resolve = (customer: string, project: string) =>
      resolveImportLinks(db, fields, new Map([[child.id, project], [parent.id, customer]]));
    expect(resolve('甲', '同名').get(child.id)).toEqual([pa.id]);
    expect(resolve('乙', '同名').get(child.id)).toEqual([pb.id]);
    expect(() => resolve('', '同名')).toThrow('请先填写上级关联');
    expect(() => resolve('甲', '不存在')).toThrow('找不到符合条件');
    insertRecordRow(db, projects!.id, { [primary.id]: '同名', [owner.id]: [a.id] }, db.clock());
    expect(() => resolve('甲', '同名')).toThrow('关联名称不唯一');
  });

  it('开启后按上级新增缺失记录并复用，关闭时不新增', () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const [contracts, projects] = liveTables(db, base.id);
    const customers = createTableEntity(db, base.id, {
      name: '客户', description: null, primaryFieldName: '名称', fields: [], rows: [],
    }, db.clock);
    const parent = createFieldEntity(db, contracts!, { name: '客户', type: 'link', options: { tableId: customers.id, multiple: false } });
    const owner = createFieldEntity(db, projects!, { name: '所属客户', type: 'link', options: { tableId: customers.id, multiple: false } });
    const child = createFieldEntity(db, contracts!, { name: '项目', type: 'link', options: {
      tableId: projects!.id, multiple: false, filter: { sourceFieldId: parent.id, targetFieldId: owner.id },
    } });
    const fields = liveFields(db, contracts!.id);
    const raws = (customer: string) => new Map([[child.id, '同名项目'], [parent.id, customer]]);
    expect(() => resolveImportLinks(db, fields, raws('甲'))).toThrow('找不到符合条件');
    let created = 0;
    const resolve = (customer: string) => resolveImportLinks(db, fields, raws(customer), true, () => { created += 1; });
    const first = resolve('甲');
    const second = resolve('乙');
    expect(resolve('甲').get(child.id)).toEqual(first.get(child.id));
    expect(second.get(child.id)).not.toEqual(first.get(child.id));
    expect(db.records.get(first.get(child.id)![0]!)?.data[owner.id]).toEqual(first.get(parent.id));
    expect(created).toBe(4);
  });

  it('通过预览路由导出再导入，保持关联目标并拒绝旧文件的多解', async () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const create = (name: string) => createTableEntity(db, base.id, { name, description: null, primaryFieldName: '名称', fields: [], rows: [] }, db.clock);
    const orders = create('订单');
    const customers = create('客户');
    const link = createFieldEntity(db, orders, { name: '关联', type: 'link', options: { tableId: customers.id, multiple: true } });
    const ids = ['甲', '乙', '甲, 乙', '丙,丁', '丙', '丁', '甲，乙', '乙、丙', '丁|戊', 'mtable:links:v1:[]', '同名', '同名', '戊, 己']
      .map((name) => insertRecordRow(db, customers.id, { [customers.primaryFieldId]: name }, db.clock()).id);
    const sets = [[0,1], [2], [3,1], [6,7,8], [9], [1]].map((seq) => seq.map((i) => ids[i]!));
    sets.forEach((refs, i) => insertRecordRow(db, orders.id, { [orders.primaryFieldId]: '单' + i, [link.id]: refs }, db.clock()));
    const routes = new Router();
    registerImportRoutes(routes, db);
    registerJobRoutes(routes, db);
    async function post(path: string, body: unknown) {
      const route = routes.resolve('POST', path);
      if (!('route' in route)) throw Error('找不到路由');
      let result = '';
      const response = { setHeader() {}, end(text: string) { result = text; } } as unknown as ServerResponse;
      await route.route.handler({} as IncomingMessage, response, route.params, new URLSearchParams(), body);
      return result;
    }
    const csv = await post('/views/' + liveViews(db, orders.id)[0]!.id + '/export', { format: 'csv', fields: 'all' });
    expect(csv).toContain('mtable:links:v1:');
    expect(ids.some((id) => csv.includes(id))).toBe(false);
    const upload = JSON.parse(await post('/imports', [
      { name: 'baseId', data: Buffer.from(base.id) },
      { name: 'file', data: Buffer.from(csv), fileName: '测试.csv' },
    ]));
    const mapping = [orders.primaryFieldId, link.id].map((fieldId, column) => ({ column, to: { fieldId } }));
    const job = JSON.parse(await post('/imports/' + upload.id + '/commit', { onError: 'skip', targets: [{ sheet: 0, tableId: orders.id, mapping }] }));
    expect(job.result.errors).toEqual([]);
    expect(liveRecords(db, orders.id).slice(sets.length).map((row) => row.data[link.id])).toEqual(sets);
    for (const createMissing of [false, true]) {
      const resolve = (raw: string) => resolveImportLinks(db, [link], new Map([[link.id, raw]]), createMissing);
      expect(() => resolve('甲, 乙')).toThrow('多种匹配');
      expect(() => resolve('丙,丁, 乙')).toThrow('多种匹配');
      expect(() => resolve('甲, 乙, 丙')).toThrow('多种匹配');
      expect(resolve('戊, 己, 丙').get(link.id)).toEqual([ids[12], ids[4]]);
      expect(() => resolve('同名')).toThrow('不唯一');
      expect(() => resolve('mtable:links:v1:bad')).toThrow('格式无效');
      expect(resolve('甲|乙').get(link.id)).toEqual(sets[0]);
      const repeated = Array<string>(1001).fill('甲');
      const distinct = repeated.map((_, i) => String(i));
      for (const encode of [encodeLinkNames, (names: string[]) => names.join('|')]) {
        expect(resolve(encode(repeated)).get(link.id)).toEqual([ids[0]]);
        expect(() => resolve(encode(distinct))).toThrow('最多关联 1000 条记录');
        expect(() => resolve(encode(Array<string>(10001).fill('甲')))).toThrow('最多解析 10000');
      }
      expect(liveRecords(db, customers.id)).toHaveLength(ids.length);
    }
  });

  it('只把完整分段的多解送入核对，旧版过长输入应改用版本数组', () => {
    const resolve = (...available: string[]) => decodeLinkNames('甲, 乙, 丙', true, (name) => available.includes(name));
    expect(() => resolve('甲, 乙', '丙', '甲', '乙, 丙')).toThrow('多种匹配');
    expect(resolve('甲', '乙', '甲, 乙', '乙, 丙')).toEqual(['甲', '乙, 丙']);
    expect(resolve('甲, 乙, 丙')).toEqual(['甲, 乙, 丙']);
    expect(resolve('甲', '乙', '丙')).toEqual(['甲', '乙', '丙']);
    const many = Array.from({ length: 33 }, (_, i) => '条目' + i);
    expect(() => decodeLinkNames(many.join(', '), true, () => true)).toThrow('分段过多');
    expect(() => decodeLinkNames('甲, ' + 'x'.repeat(40000) + ', 丙', true, () => true)).toThrow('过长');
    expect(decodeLinkNames(many.join(', '), false, () => true)).toEqual([many.join(', ')]);
    expect(decodeLinkNames(encodeLinkNames(many), true, () => true)).toEqual(many);
  });
});
