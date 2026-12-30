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
import { registerRecordRoutes, runQuery } from '../../../mock/handlers-records.js';
import { Router } from '../../../mock/router.js';
import { sendError } from '../../../mock/util.js';
import type { Field, RecordData, RecordItem } from '../../../src/api/types.js';

/**
 * M7-C conditionalRollup 的 mock 语义（合同 API-M7 §3，mock 是真后端的第二份实现）：
 * 筛选值里的 {{本表字段Id}} 模板按本行代入 → 相同代入结果分桶去重 → 整表聚合。
 * 与 crates 的 m7_rollup.rs 三个集成用例同口径。
 */

describe('conditionalRollup mock：按行代入与分桶聚合', () => {
  /** 源表(账户) 挂「户名」文本；目标表(收支流水) 挂「账户名」文本 + 「金额」数字；条件汇总字段按需建 */
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const holder = createFieldEntity(db, source, { name: '户名', type: 'singleLineText', options: {} }) as Field;
    const acct = createFieldEntity(db, target, { name: '账户名', type: 'singleLineText', options: {} }) as Field;
    const amount = createFieldEntity(db, target, { name: '金额', type: 'number', options: {} }) as Field;
    const mkCond = (name: string, agg: string, filter: unknown) =>
      createFieldEntity(db, source, { name, type: 'conditionalRollup', options: { tableId: target.id, targetFieldId: amount.id, agg, filter } }) as Field;
    const mkTarget = (acctName: string | null, v: number | null) =>
      insertRecordRow(db, target.id, { [acct.id]: acctName, [amount.id]: v }, db.clock());
    const rule = (op: string, value: unknown) => ({ fieldId: acct.id, op, value });
    return { db, source, target, holder, acct, amount, mkCond, mkTarget, rule };
  };

  it('无 filter = 全表聚合：每行同值，目标表加行立刻跟着变（读时计算无快照）', () => {
    const { db, source, mkCond, mkTarget } = setup();
    const cond = mkCond('全表金额合计', 'sum', null);
    mkTarget('工资卡', 100);
    mkTarget('现金', 7);
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    const a2 = insertRecordRow(db, source.id, {}, db.clock());
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(107);
    expect(deriveRecord(db, source.id, a2)![cond.id]).toBe(107); // 无 filter 不分桶，全行同值
    mkTarget('现金', 3); // 目标表记一笔，两行源记录立刻一起变
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(110);
    // 响应层：derived 带键、data 不带
    const res = runQuery(db, { tableId: source.id, saved: { filter: null, sort: [] } }, {});
    const row = res.records.find((r) => r.id === a1.id) as RecordItem;
    expect(row.derived![cond.id]).toBe(110);
    expect(row.data[cond.id]).toBeUndefined();
  });

  it('eq {{户名}} 整值代入：相同代入结果分桶，各行只聚合自己的目标行；引用为空代入 null 匹配不到', () => {
    const { db, source, holder, mkCond, mkTarget, rule } = setup();
    const tpl = '{{' + holder.id + '}}'; // 整值模板 {{本表字段Id}}
    const cond = mkCond('本户金额合计', 'sum', { conj: 'and', children: [rule('eq', tpl)] });
    mkTarget('工资卡', 100);
    mkTarget('工资卡', 50);
    mkTarget('现金', 7);
    const a1 = insertRecordRow(db, source.id, { [holder.id]: '工资卡' }, db.clock());
    const a2 = insertRecordRow(db, source.id, { [holder.id]: '现金' }, db.clock());
    const a3 = insertRecordRow(db, source.id, {}, db.clock()); // 引用字段为空 → 代入 null → eq 匹配不到任何行
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(150);
    expect(deriveRecord(db, source.id, a2)![cond.id]).toBe(7);
    expect(deriveRecord(db, source.id, a3)![cond.id]).toBe(0);
    mkTarget('现金', 13); // 记一笔立刻变：只有「现金」行变
    expect(deriveRecord(db, source.id, a2)![cond.id]).toBe(20);
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(150);
  });

  it('starts_with {{户名}} 嵌入文本代入：非 UUID 内层换空串；values 按目标表 position 序', () => {
    const { db, source, holder, mkCond, mkTarget, rule } = setup();
    const starts = mkCond('户名前缀合计', 'sum', { conj: 'and', children: [rule('starts_with', '{{' + holder.id + '}}·')] });
    const bad = mkCond('坏模板合计', 'sum', { conj: 'and', children: [rule('starts_with', '{{不是uuid}}')] });
    const listing = mkCond('本户流水', 'values', { conj: 'and', children: [rule('eq', '{{' + holder.id + '}}')] });
    mkTarget('工资卡·日常', 100);
    mkTarget('现金·备用', 50);
    mkTarget('工资卡', 30); // eq 是精确相等：给 values 用例一行精确命中
    mkTarget(null, 999); // 账户名为空：starts_with 空串不匹配 null 文本
    const a1 = insertRecordRow(db, source.id, { [holder.id]: '工资卡' }, db.clock());
    const a2 = insertRecordRow(db, source.id, { [holder.id]: '现金' }, db.clock());
    expect(deriveRecord(db, source.id, a1)![starts.id]).toBe(100); // 代入 '工资卡·'
    expect(deriveRecord(db, source.id, a2)![starts.id]).toBe(50);
    expect(deriveRecord(db, source.id, a1)![bad.id]).toBe(180); // 代入 '' → starts_with '' 匹配全部非空文本
    expect(deriveRecord(db, source.id, a1)![listing.id]).toEqual([30]); // eq 精确命中的非空值，position 序
  });

  it('单向关联按本行记录 ID 反向汇总，兼容原有主字段引用并可调整筛选', () => {
    const { db, source, target, amount } = setup();
    const link = createFieldEntity(db, target, { name: '关联账户', type: 'link',
      options: { tableId: source.id, multiple: false, bidirectional: false } }) as Field;
    const first = insertRecordRow(db, source.id, { [source.primaryFieldId]: '同名' }, db.clock());
    const second = insertRecordRow(db, source.id, { [source.primaryFieldId]: '同名' }, db.clock());
    for (const [id, n] of [[first.id, 10], [second.id, 20], [first.id, 5]] as const) {
      insertRecordRow(db, target.id, { [link.id]: [id], [amount.id]: n }, db.clock());
    }
    const options = (value: string) => ({ tableId: target.id, targetFieldId: amount.id, agg: 'sum',
      filter: { conj: 'and', children: [{ fieldId: link.id, op: 'contains', value }] } });
    const total = createFieldEntity(db, source, { name: '反向合计', type: 'conditionalRollup',
      options: options('{{' + source.primaryFieldId + '}}') }) as Field;
    expect(deriveRecord(db, source.id, first)![total.id]).toBe(15);
    expect(deriveRecord(db, source.id, second)![total.id]).toBe(20);
    applyOptions(db, total, options('{{record.id}}'));
    expect(deriveRecord(db, source.id, first)![total.id]).toBe(15);
    expect(() => applyOptions(db, total, { ...options('{{record.id}}'), agg: 'count' })).toThrow(/不能修改/);
  });
});

describe('conditionalRollup mock：建字段校验（错误码照 crates prepare_conditional_rollup）', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const amount = createFieldEntity(db, target, { name: '金额', type: 'number', options: {} }) as Field;
    return { db, source, target, amount };
  };
  const expectHttp = (run: () => unknown, status: number, code: string, messagePart?: string) => {
    try {
      run();
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string; message: string; details?: { field?: string } };
      expect(e.status).toBe(status);
      expect(e.code).toBe(code);
      if (messagePart) expect(e.message).toContain(messagePart);
      return e;
    }
  };
  const cond = (options: unknown) => ({ name: '条件汇总', type: 'conditionalRollup', options }) as never;

  it('options 形状坏 → VALIDATION_FAILED（details.field=options.tableId）', () => {
    const { db, source } = setup();
    const e = expectHttp(() => createFieldEntity(db, source, cond({})), 400, 'VALIDATION_FAILED', '目标表');
    expect(e.details?.field).toBe('options.tableId');
  });

  it('本表为目标 / 目标表不存在 / 目标表回收站 → LINK_TARGET_INVALID', () => {
    const { db, source, target, amount } = setup();
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: source.id, targetFieldId: amount.id, agg: 'sum' })), 400, 'LINK_TARGET_INVALID', '不能以本表为目标');
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: 't-nope', targetFieldId: amount.id, agg: 'sum' })), 400, 'LINK_TARGET_INVALID', '回收站里或不存在');
    db.deleted.add(target.id);
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: amount.id, agg: 'sum' })), 400, 'LINK_TARGET_INVALID', '回收站里或不存在');
  });

  it('跨 Base → LINK_TARGET_INVALID；被汇总字段不在目标表 → ROLLUP_AGG_TYPE_MISMATCH', () => {
    const { db, source, target, amount } = setup();
    const ts = new Date(db.clock()).toISOString();
    db.bases.set('b-other', { id: 'b-other', name: '别的库', icon: '🏢', color: 'gray', createdAt: ts, updatedAt: ts });
    db.tables.set('t-foreign', { id: 't-foreign', baseId: 'b-other', name: '外部表', description: null, primaryFieldId: 'f-none', position: 99, createdAt: ts, updatedAt: ts });
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: 't-foreign', targetFieldId: amount.id, agg: 'sum' })), 400, 'LINK_TARGET_INVALID', '同一个数据空间');
    const holder = createFieldEntity(db, source, { name: '户名', type: 'singleLineText', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: holder.id, agg: 'count' })), 400, 'ROLLUP_AGG_TYPE_MISMATCH', '被汇总字段必须在目标表里');
  });

  it('被汇总字段是派生（link / rollup）→ ROLLUP_DEPTH_EXCEEDED；附件 / 自动编号 → ROLLUP_AGG_TYPE_MISMATCH', () => {
    const { db, source, target } = setup();
    const holder = createFieldEntity(db, source, { name: '户名', type: 'singleLineText', options: {} }) as Field;
    const back = createFieldEntity(db, target, { name: '指向账户', type: 'link', options: { tableId: source.id, bidirectional: false } }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: back.id, agg: 'count' })), 400, 'ROLLUP_DEPTH_EXCEEDED', '不能是关联或汇总字段');
    const nested = createFieldEntity(db, target, { name: '嵌套汇总', type: 'rollup', options: { linkFieldId: back.id, targetFieldId: holder.id, agg: 'count' } }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: nested.id, agg: 'count' })), 400, 'ROLLUP_DEPTH_EXCEEDED');
    const auto = createFieldEntity(db, target, { name: '编号', type: 'autoNumber', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: auto.id, agg: 'count' })), 400, 'ROLLUP_AGG_TYPE_MISMATCH', '原值字段');
    const file = createFieldEntity(db, target, { name: '附件', type: 'attachment', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: file.id, agg: 'count' })), 400, 'ROLLUP_AGG_TYPE_MISMATCH');
  });

  it('agg 与类型不匹配 → ROLLUP_AGG_TYPE_MISMATCH；建好后 PATCH options 拒改', () => {
    const { db, source, target, amount } = setup();
    const acct = createFieldEntity(db, target, { name: '账户名', type: 'singleLineText', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: acct.id, agg: 'sum' })), 400, 'ROLLUP_AGG_TYPE_MISMATCH', '不能作用于');
    const c1 = createFieldEntity(db, source, cond({ tableId: target.id, targetFieldId: amount.id, agg: 'sum', filter: null })) as Field;
    const e = expectHttp(
      () => applyOptions(db, c1, { tableId: target.id, targetFieldId: amount.id, agg: 'count' }),
      400,
      'VALIDATION_FAILED',
      '不能修改',
    ) as { details?: { field?: string } };
    expect(e.details?.field).toBe('options');
  });
});

describe('conditionalRollup mock：失效复活与 HTTP 写保护', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const holder = createFieldEntity(db, source, { name: '户名', type: 'singleLineText', options: {} }) as Field;
    const acct = createFieldEntity(db, target, { name: '账户名', type: 'singleLineText', options: {} }) as Field;
    const amount = createFieldEntity(db, target, { name: '金额', type: 'number', options: {} }) as Field;
    const cond = createFieldEntity(db, source, {
      name: '本户金额合计', type: 'conditionalRollup',
      options: { tableId: target.id, targetFieldId: amount.id, agg: 'sum', filter: { conj: 'and', children: [{ fieldId: acct.id, op: 'eq', value: '{{' + holder.id + '}}' }] } },
    }) as Field;
    const router = new Router();
    registerRecordRoutes(router, db);
    return { db, source, target, holder, acct, amount, cond, router };
  };
  const call = async (router: Router, method: string, path: string, body?: unknown) => {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error('route not found: ' + method + ' ' + path);
    const res = { statusCode: 0, setHeader: () => undefined, end: () => undefined } as unknown as ServerResponse;
    let json: unknown = null;
    (res as unknown as { end: (text?: string) => void }).end = (text?: string) => { json = text ? JSON.parse(text) : null; };
    // plugin 在分发处兜底 HttpError → sendError；测试里复刻同一层
    try {
      await resolved.route.handler({} as IncomingMessage, res, resolved.params, new URLSearchParams(), body);
    } catch (err) {
      sendError(res, err);
    }
    return { status: res.statusCode, body: json as Record<string, unknown> };
  };
  // 种子表自带必填字段：走真实 createRecord 校验，先把它们填上（与 rollupMock.test.ts 同一模式）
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

  it('目标表进回收站 → 失效、derived 恒 null；恢复后自动复活（D14 invalidated）', () => {
    const { db, source, target, holder, acct, amount, cond } = setup();
    insertRecordRow(db, target.id, { [acct.id]: '工资卡', [amount.id]: 42 }, db.clock());
    const a1 = insertRecordRow(db, source.id, { [holder.id]: '工资卡' }, db.clock());
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(42);
    expect(decorateField(db, cond).invalidated).toBe(false);
    db.deleted.add(target.id);
    expect(isRollupFieldInvalidated(db, cond)).toBe(true);
    expect(decorateField(db, cond).invalidated).toBe(true); // D14：GET /fields 的 invalidated
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBeNull();
    db.deleted.delete(target.id);
    expect(decorateField(db, cond).invalidated).toBe(false);
    expect(deriveRecord(db, source.id, a1)![cond.id]).toBe(42);
  });

  it('删除筛选列或本行模板字段后逐列失效，恢复后自动重算', () => {
    const { db, source, target, holder, acct, amount, cond } = setup();
    insertRecordRow(db, target.id, { [acct.id]: '工资卡', [amount.id]: 42 }, db.clock());
    const row = insertRecordRow(db, source.id, { [holder.id]: '工资卡' }, db.clock());
    for (const ref of [holder, acct, amount]) {
      db.deleted.add(ref.id);
      expect(decorateField(db, cond).invalidated).toBe(true);
      const page = runQuery(db, { tableId: source.id, saved: { filter: null, sort: [] } }, {});
      const read = page.records.find((r) => r.id === row.id)!;
      expect(read.derived![cond.id]).toBeNull();
      expect(read.formulaErrors?.[cond.id]).toContain('失效');
      db.deleted.delete(ref.id);
      expect(deriveRecord(db, source.id, row)![cond.id]).toBe(42);
    }
  });

  it('POST create → 201 带 derived；PATCH 写条件汇总键 → 400 READONLY_FIELD', async () => {
    const { db, source, holder, cond, router } = setup(); // amount 故意不用：POST 的行在目标表里没有命中
    const created = await call(router, 'POST', '/tables/' + source.id + '/records', { data: { ...fill(db, source.id), [holder.id]: '工资卡' } });
    expect(created.status).toBe(201);
    const c = created.body as unknown as RecordItem;
    expect(c.derived![cond.id]).toBe(0); // 目标表暂无账户名为「工资卡」的行 → 分桶聚合 0
    expect(c.data[cond.id]).toBeUndefined();
    const denied = await call(router, 'PATCH', '/records/' + c.id, { data: { [cond.id]: 1 } });
    expect(denied.status).toBe(400);
    expect((denied.body.error as { code: string }).code).toBe('READONLY_FIELD');
    expect((denied.body.error as { details?: { field?: string } }).details?.field).toBe('data.' + cond.id);
  });
});
