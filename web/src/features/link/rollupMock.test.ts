import { describe, expect, it } from 'vitest';
import type { IncomingMessage, ServerResponse } from 'node:http';
import {
  createDb,
  decorateField,
  deriveRecord,
  insertRecordRow,
  isRollupFieldInvalidated,
  liveFields,
  liveTables,
  type MockDb,
} from '../../../mock/db.js';
import { applyOptions, createFieldEntity } from '../../../mock/handlers-schema.js';
import { registerRecordRoutes, runQuery, validateWrite } from '../../../mock/handlers-records.js';
import { Router } from '../../../mock/router.js';
import { sendError } from '../../../mock/util.js';
import type { CellValue, Field, RecordData, RecordItem } from '../../../src/api/types.js';

/**
 * M7-B rollup/lookup 的 mock 语义（合同 API-M7 §2，mock 是真后端的第二份实现）：
 * 九种 agg 的现算口径、空集、脏数据、失效 null、写保护 READONLY_FIELD、derived 不混进 data。
 */
describe('rollup mock：九种 agg 与空集口径', () => {
  const AGGS = ['sum', 'avg', 'max', 'min', 'count', 'countFilled', 'countEmpty', 'countUnique', 'values'] as const;
  type Agg = (typeof AGGS)[number];

  /** 源表(收支流水) --link--> 目标表(任务，加一个 number「工时」)；源表挂 9 个 rollup（每种 agg 一个） */
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const link = createFieldEntity(db, source, { name: '关联任务', type: 'link', options: { tableId: target.id, bidirectional: false } }) as Field;
    const num = createFieldEntity(db, target, { name: '工时', type: 'number', options: {} }) as Field;
    const rollups = {} as Record<Agg, Field>;
    for (const agg of AGGS) {
      rollups[agg] = createFieldEntity(db, source, { name: `r-${agg}`, type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg } }) as Field;
    }
    return { db, source, target, link, num, rollups };
  };

  it('脏数据 + 空值混合：九种 agg 各按合同口径现算（数值脏数据按 null 跳过）', () => {
    const { db, source, target, link, num, rollups } = setup();
    const mk = (v: CellValue) => insertRecordRow(db, target.id, { [num.id]: v }, db.clock());
    const b1 = mk(10);
    const b2 = mk(20);
    const b3 = mk(null); // 空值
    const b4 = mk('bad'); // 数值字段里的脏数据
    const a1 = insertRecordRow(db, source.id, { [link.id]: [b1.id, b2.id, b3.id, b4.id] }, db.clock());
    const derived = deriveRecord(db, source.id, a1)!;
    expect(derived[rollups.count.id]).toBe(4); // count = 关联到的存活目标行数
    expect(derived[rollups.countFilled.id]).toBe(3); // 10 / 20 / 'bad' 都非空
    expect(derived[rollups.countEmpty.id]).toBe(1);
    expect(derived[rollups.countUnique.id]).toBe(3);
    expect(derived[rollups.sum.id]).toBe(30); // 'bad' 按 null 跳过
    expect(derived[rollups.avg.id]).toBe(15); // 30 / 2（分母只数数值）
    expect(derived[rollups.min.id]).toBe(10);
    expect(derived[rollups.max.id]).toBe(20);
    expect(derived[rollups.values.id]).toEqual([10, 20, 'bad']); // 查找引用：非空值列出
    // 响应层（runQuery）：records[].derived 带同样的键；data 里没有 rollup 键
    const res = runQuery(db, { tableId: source.id, saved: { filter: null, sort: [] } }, {});
    const row = res.records.find((r) => r.id === a1.id) as RecordItem;
    expect(row.derived![rollups.sum.id]).toBe(30);
    expect(row.data[rollups.sum.id]).toBeUndefined();
  });

  it('空关联：count/sum=0、values=[]、avg/min/max=null、count* 全 0', () => {
    const { db, source, rollups } = setup();
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    const derived = deriveRecord(db, source.id, a1)!;
    expect(derived[rollups.count.id]).toBe(0);
    expect(derived[rollups.sum.id]).toBe(0);
    expect(derived[rollups.values.id]).toEqual([]);
    expect(derived[rollups.avg.id]).toBeNull();
    expect(derived[rollups.min.id]).toBeNull();
    expect(derived[rollups.max.id]).toBeNull();
    expect(derived[rollups.countFilled.id]).toBe(0);
    expect(derived[rollups.countEmpty.id]).toBe(0);
    expect(derived[rollups.countUnique.id]).toBe(0);
  });

  it('目标行软删后从聚合里消失；values 按目标表 position 排序并截前 100', () => {
    const { db, source, target, link, num, rollups } = setup();
    const ids: string[] = [];
    for (let i = 1; i <= 101; i += 1) ids.push(insertRecordRow(db, target.id, { [num.id]: i }, db.clock()).id);
    const a1 = insertRecordRow(db, source.id, { [link.id]: ids }, db.clock());
    expect(deriveRecord(db, source.id, a1)![rollups.count.id]).toBe(101);
    expect(deriveRecord(db, source.id, a1)![rollups.values.id]).toEqual(Array.from({ length: 100 }, (_, i) => i + 1)); // position 序 + 截 100
    // 软删两条 → 聚合立刻少两行
    db.deleted.add(ids[0]!);
    db.deleted.add(ids[100]!);
    const derived = deriveRecord(db, source.id, a1)!;
    expect(derived[rollups.count.id]).toBe(99);
    expect(derived[rollups.sum.id]).toBe(5049); // 2+3+…+100（软删的 1 和 101 从聚合里消失）
    expect(derived[rollups.values.id]).toEqual(Array.from({ length: 99 }, (_, i) => i + 2)); // 去掉 1 和 101，仍按 position 序
  });

  it('日期类字段的 min/max 按 ISO 字典序比较', () => {
    const { db, source, target, link } = setup();
    const dateField = createFieldEntity(db, target, { name: '截止时间', type: 'dateTime', options: {} }) as Field;
    const rMin = createFieldEntity(db, source, { name: '最早截止', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: dateField.id, agg: 'min' } }) as Field;
    const rMax = createFieldEntity(db, source, { name: '最晚截止', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: dateField.id, agg: 'max' } }) as Field;
    const b1 = insertRecordRow(db, target.id, { [dateField.id]: '2026-03-04T00:00:00Z' }, db.clock());
    const b2 = insertRecordRow(db, target.id, { [dateField.id]: '2026-01-02T00:00:00Z' }, db.clock());
    const a1 = insertRecordRow(db, source.id, { [link.id]: [b1.id, b2.id] }, db.clock());
    const derived = deriveRecord(db, source.id, a1)!;
    expect(derived[rMin.id]).toBe('2026-01-02T00:00:00Z');
    expect(derived[rMax.id]).toBe('2026-03-04T00:00:00Z');
  });
});

describe('rollup mock：失效与恢复', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const link = createFieldEntity(db, source, { name: '关联任务', type: 'link', options: { tableId: target.id, bidirectional: false } }) as Field;
    const num = createFieldEntity(db, target, { name: '工时', type: 'number', options: {} }) as Field;
    const rollup = createFieldEntity(db, source, { name: '工时合计', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum' } }) as Field;
    const b1 = insertRecordRow(db, target.id, { [num.id]: 7 }, db.clock());
    const row = insertRecordRow(db, source.id, { [link.id]: [b1.id] }, db.clock());
    return { db, source, target, link, rollup, row };
  };

  it('目标表进回收站 → 字段失效、derived 恒 null；恢复后自动复活', () => {
    const { db, target, rollup, row } = setup();
    expect(decorateField(db, rollup).invalidated).toBe(false);
    expect(deriveRecord(db, rollup.tableId, row)![rollup.id]).toBe(7);
    db.deleted.add(target.id);
    expect(isRollupFieldInvalidated(db, rollup)).toBe(true);
    expect(decorateField(db, rollup).invalidated).toBe(true); // D14：GET /fields 的 invalidated
    expect(deriveRecord(db, rollup.tableId, row)![rollup.id]).toBeNull();
    db.deleted.delete(target.id);
    expect(decorateField(db, rollup).invalidated).toBe(false);
    expect(deriveRecord(db, rollup.tableId, row)![rollup.id]).toBe(7);
  });

  it('link 字段被删 / 缺失 → 汇总字段失效', () => {
    const { db, link, rollup, row } = setup();
    db.fields.delete(link.id);
    expect(isRollupFieldInvalidated(db, rollup)).toBe(true);
    expect(deriveRecord(db, rollup.tableId, row)![rollup.id]).toBeNull();
  });
});

describe('rollup mock：写字段校验与写值保护', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const link = createFieldEntity(db, source, { name: '关联任务', type: 'link', options: { tableId: target.id, bidirectional: false } }) as Field;
    const num = createFieldEntity(db, target, { name: '工时', type: 'number', options: {} }) as Field;
    return { db, source, target, link, num };
  };
  const expectHttp = (run: () => unknown, status: number, code: string, messagePart?: string) => {
    try {
      run();
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string; message: string };
      expect(e.status).toBe(status);
      expect(e.code).toBe(code);
      if (messagePart) expect(e.message).toContain(messagePart);
      return e;
    }
  };

  it('建字段：link 不合法 → ROLLUP_LINK_INVALID；被汇总字段不合法 → ROLLUP_TARGET_INVALID', () => {
    const { db, source, target, num } = setup();
    // linkFieldId 不是本表的 link 字段
    expectHttp(() => createFieldEntity(db, source, { name: 'r1', type: 'rollup', options: { linkFieldId: num.id, targetFieldId: num.id, agg: 'sum' } }), 400, 'ROLLUP_LINK_INVALID', '关联字段');
    // link 指向的目标表进回收站 → link 失效 → 拒建
    const other = createFieldEntity(db, source, { name: '失效关联', type: 'link', options: { tableId: target.id } }) as Field;
    db.deleted.add(target.id);
    expectHttp(() => createFieldEntity(db, source, { name: 'r2', type: 'rollup', options: { linkFieldId: other.id, targetFieldId: num.id, agg: 'sum' } }), 400, 'ROLLUP_LINK_INVALID', '失效');
    db.deleted.delete(target.id);
    // targetFieldId 是本表（非目标表）的字段
    expectHttp(() => createFieldEntity(db, source, { name: 'r3', type: 'rollup', options: { linkFieldId: other.id, targetFieldId: other.id, agg: 'count' } }), 400, 'ROLLUP_TARGET_INVALID');
    // 被汇总字段是 link（非原值）
    const reverse = createFieldEntity(db, target, { name: '反向流水', type: 'link', options: { tableId: source.id } }) as Field;
    expectHttp(() => createFieldEntity(db, source, { name: 'r4', type: 'rollup', options: { linkFieldId: other.id, targetFieldId: reverse.id, agg: 'count' } }), 400, 'ROLLUP_TARGET_INVALID');
  });

  it('agg 与被汇总字段类型不匹配 → ROLLUP_AGG_TYPE_MISMATCH；options 建后拒改', () => {
    const { db, source, target, link } = setup();
    const text = liveFields(db, target.id).find((f) => f.type === 'singleLineText')!;
    const mismatch = expectHttp(
      () => createFieldEntity(db, source, { name: 'r5', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: text.id, agg: 'sum' } }),
      400,
      'ROLLUP_AGG_TYPE_MISMATCH',
    ) as { details?: unknown };
    expect(mismatch.details).toBeUndefined();
    // 建好后 PATCH options 拒改（对齐 link 的口径）
    const rollup = createFieldEntity(db, source, { name: 'r6', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: text.id, agg: 'count' } }) as Field;
    const e = expectHttp(() => applyOptions(db, rollup, { linkFieldId: link.id, targetFieldId: text.id, agg: 'countFilled' }), 400, 'VALIDATION_FAILED', '不能修改') as { details?: { field?: string } };
    expect(e.details?.field).toBe('options');
  });

  it('写值保护：rollup / conditionalRollup 键 → 400 READONLY_FIELD（details.field=data.<id>）', () => {
    const { db, source, link, num } = setup();
    const rollup = createFieldEntity(db, source, { name: '工时合计', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum' } }) as Field;
    const fields = liveFields(db, source.id) as Field[];
    expectHttp(() => validateWrite(fields, { [rollup.id]: 1 }, db), 400, 'READONLY_FIELD');
    // conditionalRollup 同口径：手工造一个实体直接过 validateWrite
    const crollup = {
      id: 'f-crollup', tableId: source.id, name: '条件汇总', type: 'conditionalRollup',
      options: null, description: null, isRequired: false, isPrimary: false, position: 9999,
    } as Field;
    const e = expectHttp(() => validateWrite([...fields, crollup], { [crollup.id]: 1 }, db), 400, 'READONLY_FIELD') as { details?: { field?: string } };
    expect(e.details?.field).toBe(`data.${crollup.id}`);
  });
});

describe('rollup mock：HTTP 路由响应带 derived', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const link = createFieldEntity(db, source, { name: '关联任务', type: 'link', options: { tableId: target.id, bidirectional: false } }) as Field;
    const num = createFieldEntity(db, target, { name: '工时', type: 'number', options: {} }) as Field;
    const rollup = createFieldEntity(db, source, { name: '工时合计', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum' } }) as Field;
    const router = new Router();
    registerRecordRoutes(router, db);
    return { db, source, target, link, num, rollup, router };
  };
  const call = async (router: Router, method: string, path: string, body?: unknown, query = '') => {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(`route not found: ${method} ${path}`);
    const res = {
      statusCode: 0,
      setHeader: () => undefined,
      end: () => undefined,
    } as unknown as ServerResponse;
    let json: unknown = null;
    (res as unknown as { end: (text?: string) => void }).end = (text?: string) => { json = text ? JSON.parse(text) : null; };
    // plugin 在分发处兜底 HttpError → sendError；测试里复刻同一层
    try {
      await resolved.route.handler({} as IncomingMessage, res, resolved.params, new URLSearchParams(query), body);
    } catch (err) {
      sendError(res, err);
    }
    return { status: res.statusCode, body: json as Record<string, unknown> };
  };
  // 种子表自带必填字段：走真实 createRecord 校验，先把它们填上（与 linkMock.test.ts 同一模式）
  const fill = (db: MockDb, tableId: string): RecordData => {
    const out: RecordData = {};
    for (const f of liveFields(db, tableId)) {
      if (!f.isRequired) continue;
      if (f.type === 'checkbox') out[f.id] = true;
      else if (f.type === 'multiSelect') out[f.id] = [];
      else if (f.type === 'singleSelect') out[f.id] = f.options?.choices?.[0]?.id ?? null;
      else if (f.type === 'number') out[f.id] = 1;
      else if (f.type === 'date') out[f.id] = '2026-01-02';
      else if (f.type === 'dateTime') out[f.id] = '2026-01-02T03:04:05Z';
      else out[f.id] = 'x';
    }
    return out;
  };

  it('POST create → 201 带 derived；GET /records/:id 带 derived 且不污染 data；目标表记录没有 derived 键', async () => {
    const { db, source, target, link, num, rollup, router } = setup();
    const b1 = insertRecordRow(db, target.id, { [num.id]: 6 }, db.clock());
    const created = await call(router, 'POST', `/tables/${source.id}/records`, { data: { ...fill(db, source.id), [link.id]: [b1.id] } });
    expect(created.status).toBe(201);
    const c = created.body as unknown as RecordItem;
    expect(c.derived![rollup.id]).toBe(6);
    expect(c.data[rollup.id]).toBeUndefined();
    expect(Object.keys(c.data)).not.toContain(rollup.id);
    // GET 单条
    const got = await call(router, 'GET', `/records/${c.id}`);
    expect(got.status).toBe(200);
    expect((got.body as unknown as RecordItem).derived![rollup.id]).toBe(6);
    // 目标表（没有 rollup 字段）的记录不带 derived 键
    const gotB = await call(router, 'GET', `/records/${b1.id}`);
    expect('derived' in (gotB.body as Record<string, unknown>)).toBe(false);
  });

  it('PATCH 写 rollup 键 → 400 READONLY_FIELD；写普通字段 → 200 且 derived 跟着 link 变、历史不记 rollup', async () => {
    const { db, source, target, link, num, rollup, router } = setup();
    const b1 = insertRecordRow(db, target.id, { [num.id]: 6 }, db.clock());
    const b2 = insertRecordRow(db, target.id, { [num.id]: 9 }, db.clock());
    // insertRecordRow 绕过校验，但 PATCH 路由会补查必填（assertRequired），先把必填字段填上
    const a1 = insertRecordRow(db, source.id, { ...fill(db, source.id), [link.id]: [b1.id] }, db.clock());
    const denied = await call(router, 'PATCH', `/records/${a1.id}`, { data: { [rollup.id]: 42 } });
    expect(denied.status).toBe(400);
    expect((denied.body.error as { code: string }).code).toBe('READONLY_FIELD');
    expect((denied.body.error as { details?: { field?: string } }).details?.field).toBe(`data.${rollup.id}`);
    // 改 link 值 → derived 现算跟着变
    const patched = await call(router, 'PATCH', `/records/${a1.id}`, { data: { [link.id]: [b1.id, b2.id] } });
    expect(patched.status).toBe(200);
    expect((patched.body as unknown as RecordItem).derived![rollup.id]).toBe(15);
    expect((patched.body as unknown as RecordItem).data[rollup.id]).toBeUndefined();
    // 历史只记 data 字段，derived 不进历史
    const history = await call(router, 'GET', `/records/${a1.id}/history`);
    const revisions = (history.body as { revisions: { fields: { fieldId: string }[] }[] }).revisions;
    expect(revisions.every((r) => r.fields.every((f) => f.fieldId !== rollup.id))).toBe(true);
  });

  it('bulk：inserts / updates 返回的记录带 derived；写 rollup 键整批 400', async () => {
    const { db, source, target, link, num, rollup, router } = setup();
    const b1 = insertRecordRow(db, target.id, { [num.id]: 3 }, db.clock());
    const bulk = await call(router, 'POST', `/tables/${source.id}/records/bulk`, {
      inserts: [{ data: { ...fill(db, source.id), [link.id]: [b1.id] } }],
    });
    expect(bulk.status).toBe(200);
    const inserted = (bulk.body as { inserted: RecordItem[] }).inserted;
    expect(inserted[0]!.derived![rollup.id]).toBe(3);
    const denied = await call(router, 'POST', `/tables/${source.id}/records/bulk`, {
      updates: [{ id: inserted[0]!.id, data: { [rollup.id]: 1 } }],
    });
    expect(denied.status).toBe(400);
    expect((denied.body.error as { code: string }).code).toBe('READONLY_FIELD');
  });
});
