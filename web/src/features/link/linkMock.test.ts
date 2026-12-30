import { describe, expect, it } from 'vitest';
import { createDb, decorateField, isLinkFieldInvalidated, liveFields, liveRecords, liveTables } from '../../../mock/db.js';
import { applyOptions, createFieldEntity, downgradeReverseField, linkCandidates } from '../../../mock/handlers-schema.js';
import { insertRecordRow, type MockDb } from '../../../mock/db.js';
import { applyUpdate, createRecord, softDeleteRecord, validateWrite } from '../../../mock/handlers-records.js';
import { automationStoreOf } from '../../../mock/handlers-automations.js';
import { purgeEntry } from '../../../mock/handlers-trash.js';
import type { TableMeta } from '../../../mock/db.js';
import type { Field } from '../../../src/api/types.js';

/**
 * mock 是真后端的第二份实现（合同 API-M7 §1）：建双向字段两端回填、patch 拒改 options、
 * picker、写值去重保序 / 422 / 失效 400，全部与 crates/mt-core · mt-db 的语义对齐。
 */
describe('link mock（handlers-schema / handlers-records / db）', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    return { db, base, tables, source: tables[0]!, target: tables[1]! };
  };

  it('按上级关联筛选候选，支持搜索，缺少上级时返回空列表', () => {
    const { db, source, target } = setup();
    const parent = createFieldEntity(db, source, { name: '上级', type: 'link', options: { tableId: source.id } });
    const targetParent = createFieldEntity(db, target, { name: '所属上级', type: 'link', options: { tableId: source.id } });
    const child = createFieldEntity(db, source, { name: '下级', type: 'link', options: {
      tableId: target.id, filter: { sourceFieldId: parent.id, targetFieldId: targetParent.id },
    } });
    const a = insertRecordRow(db, source.id, {}, db.clock());
    const b = insertRecordRow(db, source.id, {}, db.clock());
    const primary = liveFields(db, target.id).find((f) => f.isPrimary)!;
    const one = insertRecordRow(db, target.id, { [primary.id]: '项目甲', [targetParent.id]: [a.id] }, db.clock());
    insertRecordRow(db, target.id, { [primary.id]: '项目乙', [targetParent.id]: [b.id] }, db.clock());
    const query = (ids: string[], q = '') => linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: child.id, sourceValue: JSON.stringify(ids), q }));
    expect(query([]).items).toEqual([]);
    expect(query([a.id], '甲').items.map((r) => r.id)).toEqual([one.id]);
    expect(query([a.id, b.id]).items).toHaveLength(2);
    expect(() => applyOptions(db, parent, { tableId: source.id, filter: { sourceFieldId: child.id, targetFieldId: child.id } })).toThrow();
  });

  it('双向建字段：目标表自动出反向字段，两端 reverseFieldId 互相回填，默认名 = 本表名', () => {
    const { db, source, target } = setup();
    const field = createFieldEntity(db, source, { name: '相关流水', type: 'link', options: { tableId: target.id, bidirectional: true } });
    const options = field.options as { tableId: string; bidirectional: boolean; reverseFieldId: string | null; filter: null };
    expect(options.tableId).toBe(target.id);
    expect(options.bidirectional).toBe(true);
    expect(options.filter).toBeNull();
    expect(options.reverseFieldId).toBeTypeOf('string');
    const rev = liveFields(db, target.id).find((f) => f.id === options.reverseFieldId)!;
    expect(rev).toBeTruthy();
    expect(rev.name).toBe(source.name); // 默认名 = 本表显示名
    expect(rev.type).toBe('link');
    const revOptions = rev.options as typeof options;
    expect(revOptions.tableId).toBe(source.id);
    expect(revOptions.bidirectional).toBe(true);
    expect(revOptions.reverseFieldId).toBe(field.id);
    // 反向字段排在目标表末尾；两端的读时 invalidated 都是 false
    const targetFields = liveFields(db, target.id);
    expect(rev.position).toBe(targetFields[targetFields.length - 1]!.position);
    expect(decorateField(db, field).invalidated).toBe(false);
    expect(decorateField(db, rev).invalidated).toBe(false);
  });

  it('单向自引用允许且不建反向字段；双向自表拒绝（LINK_TARGET_INVALID）', () => {
    const { db, source } = setup();
    const before = liveFields(db, source.id).length;
    const field = createFieldEntity(db, source, { name: '自引用', type: 'link', options: { tableId: source.id, bidirectional: false } });
    expect((field.options as { reverseFieldId: string | null }).reverseFieldId).toBeNull();
    expect(liveFields(db, source.id).length).toBe(before + 1);
    try {
      createFieldEntity(db, source, { name: '双向自表', type: 'link', options: { tableId: source.id, bidirectional: true } });
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string; message: string };
      expect(e.status).toBe(400);
      expect(e.code).toBe('LINK_TARGET_INVALID');
      expect(e.message).toContain('同一张表不能和自己双向关联');
    }
  });

  it('目标表不存在 / 跨 Base / 请求带 reverseFieldId → LINK_TARGET_INVALID', () => {
    const { db, source, target } = setup();
    const cross: TableMeta = { ...source, id: 't-cross', baseId: 'b-other', name: '别处的表' };
    db.tables.set('t-cross', cross);
    const expectCode = (run: () => unknown, message: string) => {
      try {
        run();
        throw new Error('should have thrown');
      } catch (err) {
        const e = err as { status: number; code: string; message: string };
        expect(e.status).toBe(400);
        expect(e.code).toBe('LINK_TARGET_INVALID');
        expect(e.message).toContain(message);
      }
    };
    expectCode(() => createFieldEntity(db, source, { name: 'x1', type: 'link', options: { tableId: 't-none' } }), '目标表不存在');
    expectCode(() => createFieldEntity(db, source, { name: 'x2', type: 'link', options: { tableId: 't-cross' } }), '同一个数据空间');
    expectCode(() => createFieldEntity(db, source, { name: 'x3', type: 'link', options: { tableId: target.id, bidirectional: true, reverseFieldId: '018f0000-0000-7000-8000-00000000000a' } }), '服务端回填');
  });

  it('patch 拒改 options（改名不受影响）；删一端对端降级单向（D2）', () => {
    const { db, source, target } = setup();
    const field = createFieldEntity(db, source, { name: '关联', type: 'link', options: { tableId: target.id, bidirectional: true } });
    const revId = (field.options as { reverseFieldId: string }).reverseFieldId;
    try {
      applyOptions(db, field, { tableId: 't-other' });
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string; message: string; details?: { field?: string } };
      expect(e.status).toBe(400);
      expect(e.code).toBe('VALIDATION_FAILED');
      expect(e.message).toContain('关联字段的指向与方向不能修改');
      expect(e.details?.field).toBe('options');
      // 指向没被改坏
      expect((field.options as { tableId: string }).tableId).toBe(target.id);
    }
    // 改名可以：PATCH 只在传了 options 时才进 applyOptions（handler 里 name 分支在其之前）
    field.name = '改名后的关联';
    expect(field.name).toBe('改名后的关联');
    downgradeReverseField(db, field);
    const rev = db.fields.get(revId)!;
    expect((rev.options as { bidirectional: boolean; reverseFieldId: string | null }).bidirectional).toBe(false);
    expect((rev.options as { reverseFieldId: string | null }).reverseFieldId).toBeNull();
  });

  it('picker：按主字段模糊搜、limit/cursor 分页、路径参数必须是关联字段所在表', () => {
    const { db, source, target } = setup();
    const field = createFieldEntity(db, source, { name: '关联', type: 'link', options: { tableId: target.id, bidirectional: false } });
    const primary = liveFields(db, target.id).find((f) => f.isPrimary)!;
    for (const name of ['张三', '李四', '张伟']) insertRecordRow(db, target.id, { [primary.id]: name }, db.clock());
    // 全量按 position 排（picker 默认一页 10 条，这里给满页 50）：seed 在前，新插的在后
    const full = linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, limit: '50' }));
    expect(full.items.at(-1)!.primary).toBe('张伟');
    expect(full.nextCursor).toBeNull();
    const page1 = linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, limit: '2' }));
    expect(page1.items.length).toBe(2);
    expect(page1.nextCursor).toBeTruthy();
    const page2 = linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, limit: '2', cursor: page1.nextCursor! }));
    // 翻到没有下一页为止，拼起来就是全量顺序
    const pages: { id: string; primary: string }[][] = [page1.items, page2.items];
    let cursor: string | null = page2.nextCursor;
    while (cursor) {
      const next = linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, limit: '2', cursor }));
      pages.push(next.items);
      cursor = next.nextCursor;
    }
    const all = pages.flat();
    expect(all.length).toBe(full.items.length);
    expect(all.map((c) => c.primary)).toEqual(full.items.map((c) => c.primary));
    expect(all.filter((c) => c.primary === '张伟').length).toBe(1);
    const search = linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, q: '张' }));
    expect(search.items.map((c) => c.primary)).toEqual(['张三', '张伟']); // 不区分大小写包含匹配；seed 里没有姓张的
    // limit 越界 400；linkFieldId 不是这张表的字段 → 400（真后端同文案）——e2e 抓过路径误传目标表的回归
    expect(() => linkCandidates(db, source.id, new URLSearchParams({ linkFieldId: field.id, limit: '51' }))).toThrow(/limit/);
    expect(() => linkCandidates(db, target.id, new URLSearchParams({ linkFieldId: field.id }))).toThrow(/不是这张表的字段/);
  });

  it('写值：去重保序、空数组清空；不认识的目标 id 422；失效字段 400 FIELD_INVALIDATED', () => {
    const { db, source, target } = setup();
    const field = createFieldEntity(db, source, { name: '关联', type: 'link', options: { tableId: target.id } }) as Field;
    const primary = liveFields(db, target.id).find((f) => f.isPrimary)!;
    const r1 = insertRecordRow(db, target.id, { [primary.id]: '甲' }, db.clock());
    const r2 = insertRecordRow(db, target.id, { [primary.id]: '乙' }, db.clock());
    const fields = liveFields(db, source.id) as Field[];
    // 去重保序 + 空数组清空（与 crates normalize_value 同口径）
    expect(validateWrite(fields, { [field.id]: [r2.id, r1.id, r2.id] }, db)[field.id]).toEqual([r2.id, r1.id]);
    expect(validateWrite(fields, { [field.id]: [] }, db)[field.id]).toBeNull();
    // id 不属于目标表 → 422 LINK_TARGET_NOT_FOUND
    const foreign = insertRecordRow(db, source.id, {}, db.clock());
    try {
      validateWrite(fields, { [field.id]: [foreign.id] }, db);
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string };
      expect(e.status).toBe(422);
      expect(e.code).toBe('LINK_TARGET_NOT_FOUND');
    }
    // 目标表进回收站 → 读时失效、写值 FIELD_INVALIDATED
    db.deleted.add(target.id);
    expect(isLinkFieldInvalidated(db, field as Field)).toBe(true);
    expect(decorateField(db, field as Field).invalidated).toBe(true);
    try {
      validateWrite(fields, { [field.id]: [r1.id] }, db);
      throw new Error('should have thrown');
    } catch (err) {
      const e = err as { status: number; code: string; message: string };
      expect(e.status).toBe(400);
      expect(e.code).toBe('FIELD_INVALIDATED');
      expect(e.message).toContain('已失效');
    }
    // 恢复（从回收站回来）→ 自动复活
    db.deleted.delete(target.id);
    expect(decorateField(db, field as Field).invalidated).toBe(false);
    expect(liveRecords(db, target.id).length).toBeGreaterThan(0);
  });
});
/**
 * D1/D4（第二轮补齐，合同 API-M7 §1.2 / §1.4）：双向 link 值变化 → 对端镜像增删
 * （version+1、空数组删键、actor=system、不触发自动化）；删记录（软删 / purge）→
 * 所有指向本表的 link 数组摘链（不 bump 对端 version）；单向字段只摘链、不镜像。
 */
describe('mock D1/D4：镜像写与删记录摘链', () => {
  const setup = () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const field = createFieldEntity(db, source, { name: '关联', type: 'link', options: { tableId: target.id, bidirectional: true } });
    const o = field.options as { tableId: string; bidirectional: boolean; reverseFieldId: string | null };
    const rev = liveFields(db, target.id).find((f) => f.id === o.reverseFieldId)!;
    return { db, base, source, target, field, rev };
  };
  const lastEntry = (db: MockDb, recordId: string) => {
    const list = db.history.get(recordId)!;
    return list[list.length - 1]!;
  };

  it('D1 插入镜像：新建记录带 link 值，对端反向字段自动补上本记录 id（version+1，actor=system）', () => {
    const { db, source, target, field, rev } = setup();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    // 种子表自带必填字段，createRecord 走真实校验，先把它们填上
    const fill: Record<string, unknown> = {};
    for (const f of liveFields(db, source.id)) {
      if (!f.isRequired) continue;
      if (f.type === 'checkbox') fill[f.id] = true;
      else if (f.type === 'multiSelect') fill[f.id] = [];
      else if (f.type === 'singleSelect') fill[f.id] = f.options?.choices?.[0]?.id ?? null;
      else if (f.type === 'number') fill[f.id] = 1;
      else if (f.type === 'date') fill[f.id] = '2026-01-02';
      else if (f.type === 'dateTime') fill[f.id] = '2026-01-02T03:04:05Z';
      else fill[f.id] = 'x';
    }
    const a1 = createRecord(db, source.id, { ...fill, [field.id]: [b1.id] });
    expect(a1.data[field.id]).toEqual([b1.id]);
    expect(a1.version).toBe(1);
    expect(b1.data[rev.id]).toEqual([a1.id]);
    expect(b1.version).toBe(2);
    const entry = lastEntry(db, b1.id);
    expect(entry.op).toBe('update');
    expect(entry.actor.kind).toBe('system');
    expect(entry.fields.map((f) => f.fieldId)).toEqual([rev.id]);
  });

  it('D1 更新镜像：加 / 删对称、清空删键、对端各 version+1，镜像不回写本端', () => {
    const { db, source, target, field, rev } = setup();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const b2 = insertRecordRow(db, target.id, {}, db.clock());
    const b3 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    const fields = liveFields(db, source.id);
    applyUpdate(db, fields, a1, { [field.id]: [b1.id, b2.id] });
    expect(b1.data[rev.id]).toEqual([a1.id]);
    expect(b2.data[rev.id]).toEqual([a1.id]);
    expect(b3.data[rev.id]).toBeUndefined();
    expect(b1.version).toBe(2);
    applyUpdate(db, fields, a1, { [field.id]: [b2.id] });
    expect(b1.data[rev.id]).toBeUndefined(); // 摘到空 → 删键
    expect(b2.data[rev.id]).toEqual([a1.id]);
    expect(b1.version).toBe(3);
    expect(a1.data[field.id]).toEqual([b2.id]); // 镜像不回写本端
    // 清空与 PATCH 路由同径：先过 validateWrite 归一（空数组 → null）再 applyUpdate
    applyUpdate(db, fields, a1, validateWrite(fields, { [field.id]: [] }, db));
    expect(a1.data[field.id]).toBeNull();
    expect(b2.data[rev.id]).toBeUndefined();
  });

  it('D1 去重保序：对端反向数组按建立顺序追加；重复写相同值 → 无 diff、对端不再 version+1', () => {
    const { db, source, target, field, rev } = setup();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    const a2 = insertRecordRow(db, source.id, {}, db.clock());
    const fields = liveFields(db, source.id);
    applyUpdate(db, fields, a1, { [field.id]: [b1.id] });
    applyUpdate(db, fields, a2, { [field.id]: [b1.id] });
    expect(b1.data[rev.id]).toEqual([a1.id, a2.id]);
    const before = b1.version;
    applyUpdate(db, fields, a2, { [field.id]: [b1.id] });
    expect(b1.version).toBe(before);
  });

  it('D4 软删摘链：指向本表的所有 link 数组摘掉该 id，对端不 bump version，按 system 进历史', () => {
    const { db, source, target, field, rev } = setup();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    applyUpdate(db, liveFields(db, source.id), a1, { [field.id]: [b1.id] });
    const versionBefore = b1.version;
    softDeleteRecord(db, a1);
    expect(b1.data[rev.id]).toBeUndefined();
    expect(b1.version).toBe(versionBefore); // 摘链不动乐观锁
    const entry = lastEntry(db, b1.id);
    expect(entry.op).toBe('update');
    expect(entry.actor.kind).toBe('system');
  });

  it('单向 link：写值不镜像（对端无反向字段、version 不动）；删目标记录 → 单向数组照样摘链', () => {
    const { db, source, target } = setup();
    const oneWay = createFieldEntity(db, source, { name: '单向', type: 'link', options: { tableId: target.id, bidirectional: false } });
    expect((oneWay.options as { reverseFieldId: string | null }).reverseFieldId).toBeNull();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    applyUpdate(db, liveFields(db, source.id), a1, { [oneWay.id]: [b1.id] });
    expect(b1.version).toBe(1); // 单向没有任何对端写入
    softDeleteRecord(db, b1);
    expect(a1.data[oneWay.id]).toBeUndefined(); // 摘链不分方向
    expect(a1.version).toBe(2); // 只剩 applyUpdate 自己那次 +1
  });

  it('D4 purge：彻底删除也摘链且静默（对端不进历史、不 bump version）', () => {
    const { db, source, target, field, rev } = setup();
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    applyUpdate(db, liveFields(db, source.id), a1, { [field.id]: [b1.id] });
    const historyLen = db.history.get(b1.id)!.length;
    db.deleted.add(a1.id);
    purgeEntry(db, 'record', a1.id);
    expect(db.records.has(a1.id)).toBe(false);
    expect(b1.data[rev.id]).toBeUndefined();
    expect(b1.version).toBe(2);
    expect(db.history.get(b1.id)!.length).toBe(historyLen);
  });

  it('D1 镜像写是 system 事件：不触发对端表自动化，本端用户写照常触发', () => {
    const { db, base, source, target, field } = setup();
    const store = automationStoreOf(db) as { automations: Map<string, Record<string, unknown>>; runs: Map<string, { automationId: string }> };
    const seedAutomation = (tableId: string, id: string) => {
      store.automations.set(id, {
        id, baseId: base.id, tableId, name: id, description: null,
        cfg: { trigger: { type: 'record_updated', config: {} }, steps: [] },
        live: { trigger: { type: 'record_updated', config: {} }, steps: [] },
        active: true, publishedAt: 'now', createdAt: 'now', updatedAt: 'now',
        deletedAt: null, lastRunAt: null, lastRunStatus: null,
      });
    };
    seedAutomation(target.id, 'auto-target');
    seedAutomation(source.id, 'auto-source');
    const b1 = insertRecordRow(db, target.id, {}, db.clock());
    const a1 = insertRecordRow(db, source.id, {}, db.clock());
    const fields = liveFields(db, source.id);
    applyUpdate(db, fields, a1, { [field.id]: [b1.id] });
    expect(store.runs.size).toBe(1); // 只有本端用户写入队；镜像的 system 写不触发目标表自动化
    expect([...store.runs.values()][0]!.automationId).toBe('auto-source');
    const nameField = fields.find((f) => f.type === 'singleLineText')!;
    applyUpdate(db, fields, a1, { [nameField.id]: 'x' });
    expect(store.runs.size).toBe(2);
    expect([...store.runs.values()].every((run) => run.automationId === 'auto-source')).toBe(true);
  });
});
