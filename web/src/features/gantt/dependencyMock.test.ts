// 放在 src 下是因为 vitest 只收 src/**/*.test.ts；被测的是开发用内存 mock（web/mock/dependencies.ts）。
import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import type { GanttViewConfig } from '@/api/types-m2-views';
import { createDb, type MockDb, type RecordRow } from '../../../mock/db.js';
import { assertNoCycle, dependenciesOf, resetEdgeAttr, setEdgeAttr } from '../../../mock/dependencies.js';
import { rules } from '../../../mock/permissions.js';
import { HttpError } from '../../../mock/util.js';

const ts = '2026-11-20T08:00:00.000Z';
const field = (id: string, type: Field['type'], options: Field['options'] = null, isPrimary = false): Field =>
  ({ id, tableId: 't', name: id, type, options, isPrimary, position: 0, createdAt: ts, updatedAt: ts }) as unknown as Field;
const row = (id: string, data: Record<string, unknown>): RecordRow =>
  ({ id, tableId: 't', data, version: 1, position: 0, createdAt: ts, updatedAt: ts }) as unknown as RecordRow;

function rig(): MockDb {
  const db = createDb();
  db.tables.set('t', { id: 't', baseId: 'b', name: '任务', description: null, primaryFieldId: 'title', position: 1, createdAt: ts, updatedAt: ts });
  db.fields.set('title', field('title', 'singleLineText', null, true));
  db.fields.set('due', field('due', 'date'));
  db.fields.set('pre', field('pre', 'link', { tableId: 't', multiple: true, bidirectional: false } as unknown as Field['options']));
  db.views.set('v', {
    id: 'v', tableId: 't', type: 'gantt', name: '甘特', position: 1, createdAt: ts, updatedAt: ts,
    config: { startFieldId: 'due', endFieldId: null, displayFieldId: null, titleFieldIds: null, titleSeparator: null, includeWeekends: true, filter: null, sort: [], fieldOrder: [], hiddenFieldIds: [], columnWidth: {}, predecessorFieldId: 'pre' },
  } as unknown as MockDb['views'] extends Map<string, infer V> ? V : never);
  db.records.set('a', row('a', { title: '甲', due: '2026-01-05', pre: [] }));
  db.records.set('b', row('b', { title: '乙', due: '2026-01-06', pre: ['a'] }));
  db.records.set('c', row('c', { title: '丙', due: '2026-01-07', pre: ['b'] }));
  return db;
}

const view = (db: MockDb) => ({ id: 'v', tableId: 't', type: 'gantt', config: db.views.get('v')!.config as GanttViewConfig });

describe('mock 甘特依赖', () => {
  it('写前置时按最终边集检环：链上再加回边 400 并点名；同批拆开能过；自环单独报', () => {
    const db = rig();
    expect(() => assertNoCycle(db, 't')).not.toThrow();
    let err: unknown;
    try {
      assertNoCycle(db, 't', { a: { title: '甲', due: '2026-01-05', pre: ['c'] } });
    } catch (e) {
      err = e;
    }
    expect(err).toBeInstanceOf(HttpError);
    const e = err as HttpError;
    expect([e.status, e.code]).toEqual([400, 'DEPENDENCY_CYCLE']);
    expect(e.details).toEqual({ field: 'data.pre', reason: 'dependency_cycle', records: ['a', 'c', 'b', 'a'] });
    expect(e.message).toMatch(/^会形成循环依赖：甲 → 丙 → 乙 → 甲$/);
    expect(() =>
      assertNoCycle(db, 't', {
        a: { title: '甲', due: '2026-01-05', pre: ['c'] },
        b: { title: '乙', due: '2026-01-06', pre: [] },
      }),
    ).not.toThrow();
    expect(() => assertNoCycle(db, 't', { a: { title: '甲', due: '2026-01-05', pre: ['a'] } })).toThrow(/不能以自己为前置/);
  });

  it('连线与冲突：FS + 2 天 → 最早 1/7 实际 1/6；窗口外前置标截断；看不见的前置整条不给', () => {
    const db = rig();
    const fields = [...db.fields.values()];
    let result = dependenciesOf(db, view(db), [...db.records.values()], fields, 'Asia/Shanghai');
    expect(result.fieldId).toBe('pre');
    expect(result.dependencies).toEqual([
      { fieldId: 'pre', fromRecordId: 'a', toRecordId: 'b', kind: 'FS', lagDays: 0 },
      { fieldId: 'pre', fromRecordId: 'b', toRecordId: 'c', kind: 'FS', lagDays: 0 },
    ]);
    expect(result.conflicts).toEqual([]);

    const saved = setEdgeAttr(db, view(db), 'a', 'b', { lagDays: 2 }, fields, 'Asia/Shanghai');
    expect(saved).toMatchObject({ kind: 'FS', lagDays: 2 });
    result = dependenciesOf(db, view(db), [...db.records.values()], fields, 'Asia/Shanghai');
    expect(result.conflicts).toEqual([
      { fieldId: 'pre', fromRecordId: 'a', toRecordId: 'b', kind: 'FS', lagDays: 2, earliest: '2026-01-07', actual: '2026-01-06' },
    ]);
    expect(() => setEdgeAttr(db, view(db), 'a', 'b', { lagDays: 366 }, fields, 'Asia/Shanghai')).toThrow(/±365/);
    expect(() => setEdgeAttr(db, view(db), 'a', 'c', { lagDays: 1 }, fields, 'Asia/Shanghai')).toThrow(HttpError);
    resetEdgeAttr(db, view(db), 'a', 'b', fields, 'Asia/Shanghai');
    expect(dependenciesOf(db, view(db), [...db.records.values()], fields, 'Asia/Shanghai').conflicts).toEqual([]);

    // 前置不在这一页：标截断
    result = dependenciesOf(db, view(db), [db.records.get('b')!], fields, 'Asia/Shanghai');
    expect(result.dependencies[0]).toMatchObject({ fromRecordId: 'a', toRecordId: 'b', truncated: 'from' });
    // 行级权限看不见甲：整条不给，也不参与冲突
    rules(db).set('t/undefined', { role: 'admin', tableId: 't', revision: 0, hiddenFieldIds: [], readOnlyFieldIds: [], rowMode: 'filter', filter: { conj: 'and', children: [{ fieldId: 'title', op: 'neq', value: '甲' }] } });
    result = dependenciesOf(db, view(db), [db.records.get('b')!], fields, 'Asia/Shanghai');
    expect(result.dependencies).toEqual([]);
  });
});
