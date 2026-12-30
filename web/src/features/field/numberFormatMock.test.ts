import { describe, expect, it } from 'vitest';
import { createDb, deriveRecord, insertRecordRow, liveTables, normalizeOptions, type MockDb } from '../../../mock/db.js';
import { applyOptions, createFieldEntity } from '../../../mock/handlers-schema.js';
import { HttpError } from '../../../mock/util.js';
import type { Field } from '../../../src/api/types.js';

/** F1 数字显示格式的 mock 校验与保留（合同 F1 §1 / §3；mock 是真后端的第二份实现） */

const expectHttp = (run: () => unknown, field: string, messagePart: string) => {
  try {
    run();
  } catch (err) {
    const e = err as HttpError;
    expect(e).toBeInstanceOf(HttpError);
    expect(e.status).toBe(400);
    expect(e.code).toBe('VALIDATION_FAILED');
    expect((e.details as { field?: string } | undefined)?.field).toBe(field);
    expect(e.message).toContain(messagePart);
    return e;
  }
  throw new Error('应该抛 400 VALIDATION_FAILED');
};

const setup = () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const [source, target] = liveTables(db, base.id);
  const link = createFieldEntity(db, source!, { name: '关联任务', type: 'link', options: { tableId: target!.id, bidirectional: false } }) as Field;
  const num = createFieldEntity(db, target!, { name: '工时', type: 'number', options: { precision: 0 } }) as Field;
  return { db, source: source!, target: target!, link, num };
};

describe('mock：数字字段 options 的显示格式', () => {
  it('序列化只输出非默认键：旧 {"precision":0} 往返字节级不变', () => {
    expect(JSON.stringify(normalizeOptions('number', { precision: 0 }))).toBe('{"precision":0}');
    expect(JSON.stringify(normalizeOptions('number', {}))).toBe('{"precision":2}');
    expect(JSON.stringify(normalizeOptions('number', null))).toBe('{"precision":2}');
    expect(JSON.stringify(normalizeOptions('number', { precision: 2, format: 'number' }))).toBe('{"precision":2}');
  });

  it('四种格式各自保留用得上的键并补默认值', () => {
    expect(normalizeOptions('number', { precision: 2, format: 'currency', symbol: '¥' })).toEqual({ precision: 2, format: 'currency', symbol: '¥' });
    expect(normalizeOptions('number', { precision: 1, format: 'currency', symbol: 'US$' })).toEqual({ precision: 1, format: 'currency', symbol: 'US$' });
    expect(normalizeOptions('number', { precision: 1, format: 'percent' })).toEqual({ precision: 1, format: 'percent' });
    expect(normalizeOptions('number', { precision: 2, format: 'progress', max: 20 })).toEqual({ precision: 2, format: 'progress', max: 20 });
    expect(normalizeOptions('number', { precision: 2, format: 'rating', max: 3 })).toEqual({ precision: 2, format: 'rating', max: 3 });
    expect(normalizeOptions('number', { format: 'currency', symbol: ' € ' })).toEqual({ precision: 2, format: 'currency', symbol: '€' });
    expect(normalizeOptions('number', { format: 'progress' })).toEqual({ precision: 2, format: 'progress', max: 1 });
    expect(normalizeOptions('number', { format: 'rating' })).toEqual({ precision: 2, format: 'rating', max: 5 });
  });

  it('格式与参数不匹配、非法 max、过长符号、控制字符 → 400 VALIDATION_FAILED 定位到 options.*', () => {
    expectHttp(() => normalizeOptions('number', { precision: 2, format: 'percent', symbol: '¥' }), 'options.symbol', 'symbol');
    expectHttp(() => normalizeOptions('number', { precision: 2, format: 'currency', max: 1 }), 'options.max', 'max');
    expectHttp(() => normalizeOptions('number', { precision: 2, format: 'number', max: 1 }), 'options.max', 'max');
    expectHttp(() => normalizeOptions('number', { format: 'progress', max: 0 }), 'options.max', '大于 0');
    expectHttp(() => normalizeOptions('number', { format: 'progress', max: -1 }), 'options.max', '大于 0');
    expectHttp(() => normalizeOptions('number', { format: 'rating', max: 11 }), 'options.max', '1–10');
    expectHttp(() => normalizeOptions('number', { format: 'rating', max: 2.5 }), 'options.max', '1–10');
    expectHttp(() => normalizeOptions('number', { format: 'currency', symbol: '' }), 'options.symbol', '不能为空');
    expectHttp(() => normalizeOptions('number', { format: 'currency', symbol: '💵💵💵💵💵💵💵💵💵💵💵💵💵' }), 'options.symbol', '12');
    expectHttp(() => normalizeOptions('number', { format: 'currency', symbol: 'a\nb' }), 'options.symbol', '控制字符');
    expectHttp(() => normalizeOptions('number', { format: 'number', symbol: '¥' }), 'options.symbol', 'symbol');
    expectHttp(() => normalizeOptions('number', { format: 'coin' }), 'options.format', 'format');
  });

  it('PATCH 逐键合并：没传的沿用现值；format 变了清掉不相关的键，除非本次显式带了', () => {
    const { db, target } = setup();
    const f = createFieldEntity(db, target, { name: '金额', type: 'number', options: { precision: 2, format: 'currency', symbol: '¥' } }) as Field;
    applyOptions(db, f, { precision: 0 });
    expect(f.options).toEqual({ precision: 0, format: 'currency', symbol: '¥' });
    applyOptions(db, f, { symbol: 'US$' });
    expect(f.options).toEqual({ precision: 0, format: 'currency', symbol: 'US$' });
    applyOptions(db, f, { format: 'percent', precision: 1 });
    expect(f.options).toEqual({ precision: 1, format: 'percent' });
    applyOptions(db, f, { format: 'currency' });
    expect(f.options).toEqual({ precision: 1, format: 'currency', symbol: '¥' });
    applyOptions(db, f, { format: 'currency', symbol: '$' });
    expect(f.options).toEqual({ precision: 1, format: 'currency', symbol: '$' });
    applyOptions(db, f, { format: 'rating' });
    expect(f.options).toEqual({ precision: 1, format: 'rating', max: 5 });
    applyOptions(db, f, { format: 'number' });
    expect(JSON.stringify(f.options)).toBe('{"precision":1}');
    expectHttp(() => applyOptions(db, f, { format: 'percent', symbol: '¥' }), 'options.symbol', 'symbol');
    expectHttp(() => applyOptions(db, f, { format: 'rating', max: 0 }), 'options.max', '1–10');
    expect(f.options).toEqual({ precision: 1 });
  });
});

describe('mock：公式 / 汇总 / 条件汇总的 display（合同 F1 §3）', () => {
  it('汇总列建字段时保留 display；计数类不能配', () => {
    const { db, source, link, num } = setup();
    const sum = createFieldEntity(db, source, { name: '合计', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'currency', symbol: '¥', precision: 2 },
    } }) as Field;
    expect(sum.options).toEqual({ linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', filter: null, display: { format: 'currency', symbol: '¥', precision: 2 } });
    const plain = createFieldEntity(db, source, { name: '平均', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg: 'avg' } }) as Field;
    expect(plain.options).not.toHaveProperty('display');
    expectHttp(() => createFieldEntity(db, source, { name: 'c', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'count', display: { format: 'percent' },
    } }), 'options.display', 'sum / avg / min / max');
    expectHttp(() => createFieldEntity(db, source, { name: 'c2', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'number' },
    } }), 'options.display', 'display.format');
    expectHttp(() => createFieldEntity(db, source, { name: 'c3', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'percent', symbol: '¥' },
    } }), 'options.display', 'display.symbol');
    expectHttp(() => createFieldEntity(db, source, { name: 'c4', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'rating', max: 11 },
    } }), 'options.display', '1–10');
    expectHttp(() => createFieldEntity(db, source, { name: 'c5', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'percent', precision: 9 },
    } }), 'options.display', '0–8');
  });

  it('已有汇总字段口径不变时可以改 display；改口径仍然 400', () => {
    const { db, source, link, num } = setup();
    const rollup = createFieldEntity(db, source, { name: '合计', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum' } }) as Field;
    applyOptions(db, rollup, { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', display: { format: 'currency' } });
    expect(rollup.options).toEqual({ linkFieldId: link.id, targetFieldId: num.id, agg: 'sum', filter: null, display: { format: 'currency', symbol: '¥' } });
    applyOptions(db, rollup, { linkFieldId: link.id, targetFieldId: num.id, agg: 'sum' });
    expect(rollup.options).not.toHaveProperty('display');
    const e = expectHttp(() => applyOptions(db, rollup, { linkFieldId: link.id, targetFieldId: num.id, agg: 'count' }), 'options', '不能修改');
    expect(e.message).toContain('不能修改');
  });

  it('条件汇总保留 display，读时计算值不受影响', () => {
    const { db, source, num } = setup();
    insertRecordRow(db, num.tableId, { [num.id]: 12.5 }, db.clock());
    insertRecordRow(db, num.tableId, { [num.id]: 7.5 }, db.clock());
    const row = insertRecordRow(db, source.id, {}, db.clock());
    const total = createFieldEntity(db, source, { name: '本月合计', type: 'conditionalRollup', options: {
      tableId: num.tableId, targetFieldId: num.id, agg: 'sum', filter: null, display: { format: 'currency', symbol: '¥', precision: 2 },
    } }) as Field;
    expect(total.options).toEqual({ tableId: num.tableId, targetFieldId: num.id, agg: 'sum', filter: null, display: { format: 'currency', symbol: '¥', precision: 2 } });
    // 显示配置只影响写法：计算值仍是原值 20（界面按 ¥20.00 显示）
    expect(deriveRecord(db, source.id, row)?.[total.id]).toBe(20);
    applyOptions(db, total, { tableId: num.tableId, targetFieldId: num.id, agg: 'sum', filter: null, display: { format: 'percent', precision: 1 } });
    expect((total.options as { display?: unknown }).display).toEqual({ format: 'percent', precision: 1 });
    expect(deriveRecord(db, source.id, row)?.[total.id]).toBe(20);
    expectHttp(() => applyOptions(db, total, { tableId: num.tableId, targetFieldId: num.id, agg: 'count', filter: null }), 'options', '不能修改');
  });
});

describe('mock：记录值不因格式缩放（存储口径不变）', () => {
  it('百分比 / 进度 / 评分列写入的仍是原值', () => {
    const db: MockDb = createDb();
    const base = [...db.bases.values()][0]!;
    const [table] = liveTables(db, base.id);
    const pct = createFieldEntity(db, table!, { name: '使用率', type: 'number', options: { precision: 3, format: 'percent' } }) as Field;
    const grade = createFieldEntity(db, table!, { name: '评分', type: 'number', options: { precision: 2, format: 'rating', max: 5 } }) as Field;
    const row = insertRecordRow(db, table!.id, { [pct.id]: 0.125, [grade.id]: 7 }, db.clock());
    expect(row.data[pct.id]).toBe(0.125);
    expect(row.data[grade.id]).toBe(7);
  });
});

describe('mock：日期类目标的 min / max 不能配 display（合同 F1 §3）', () => {
  it('rollup 建字段带 display → 400 定位 options.display；不带 display 放行；数值目标不受影响', () => {
    const { db, source, target, link, num } = setup();
    const date = createFieldEntity(db, target, { name: '期限', type: 'date', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, { name: '最早期限', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: date.id, agg: 'min', display: { format: 'percent' },
    } }), 'options.display', '不能配置数字显示格式');
    expectHttp(() => createFieldEntity(db, source, { name: '最晚期限', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: date.id, agg: 'max', display: { format: 'currency', symbol: '¥' },
    } }), 'options.display', '不能配置数字显示格式');
    // 不带 display 放行
    const ok = createFieldEntity(db, source, { name: '最早期限', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: date.id, agg: 'min',
    } }) as Field;
    expect(ok.options).not.toHaveProperty('display');
    // 数值目标的 min / max 仍可配（防误伤）
    const onNum = createFieldEntity(db, source, { name: '最晚工时', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: num.id, agg: 'max', display: { format: 'percent' },
    } }) as Field;
    expect((onNum.options as { display?: unknown }).display).toEqual({ format: 'percent' });
  });

  it('conditionalRollup 建字段同样拦；PATCH 口径不变只改 display 时同样拒，不带 display 放行', () => {
    const { db, source, target, link } = setup();
    const at = createFieldEntity(db, target, { name: '时刻', type: 'dateTime', options: {} }) as Field;
    expectHttp(() => createFieldEntity(db, source, { name: '最晚时刻', type: 'conditionalRollup', options: {
      tableId: target.id, targetFieldId: at.id, agg: 'max', filter: null, display: { format: 'percent' },
    } }), 'options.display', '不能配置数字显示格式');
    const rollup = createFieldEntity(db, source, { name: '最晚时刻2', type: 'conditionalRollup', options: {
      tableId: target.id, targetFieldId: at.id, agg: 'max', filter: null,
    } }) as Field;
    // PATCH 带 display → 拒；不带 display（清掉）→ 放行，存量不清洗
    expectHttp(() => applyOptions(db, rollup, { tableId: target.id, targetFieldId: at.id, agg: 'max', filter: null, display: { format: 'currency', symbol: '¥' } }), 'options.display', '不能配置数字显示格式');
    applyOptions(db, rollup, { tableId: target.id, targetFieldId: at.id, agg: 'max', filter: null });
    expect(rollup.options).toEqual({ tableId: target.id, targetFieldId: at.id, agg: 'max', filter: null });
    // rollup 的 PATCH 路径：口径不变只改 display，日期目标同样拒
    const date = createFieldEntity(db, target, { name: '期限', type: 'date', options: {} }) as Field;
    const minRollup = createFieldEntity(db, source, { name: '最早期限', type: 'rollup', options: {
      linkFieldId: link.id, targetFieldId: date.id, agg: 'min',
    } }) as Field;
    expectHttp(() => applyOptions(db, minRollup, { linkFieldId: link.id, targetFieldId: date.id, agg: 'min', display: { format: 'currency' } }), 'options.display', '不能配置数字显示格式');
    applyOptions(db, minRollup, { linkFieldId: link.id, targetFieldId: date.id, agg: 'min' });
    expect(minRollup.options).toEqual({ linkFieldId: link.id, targetFieldId: date.id, agg: 'min', filter: null });
  });
});
