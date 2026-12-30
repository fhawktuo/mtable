import { describe, expect, it } from 'vitest';
import { createDb, insertRecordRow, liveFields, liveRecords, normalizeOptions } from '../../../mock/db.js';
import { applyOptions, createFieldEntity, createTableFromInput, updateFieldFromInput } from '../../../mock/handlers-schema.js';
import { applyUpdate, createRecord, validateWrite, validatedNewData } from '../../../mock/handlers-records.js';
import { HttpError } from '../../../mock/util.js';
import type { Field } from '../../api/types.js';

/** F3 邮箱 / 网址 / 电话的 mock 校验（合同 F3；mock 是真后端的第二份实现，接口测试见 crates/mt-api/tests/text_format.rs） */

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

/** 一张只有主字段「姓名」的新表：没有别的必填字段，便于只测文本格式 */
const setup = () => {
  const db = createDb();
  const base = [...db.bases.values()][0]!;
  const table = createTableFromInput(db, base, { name: '联系人', primaryFieldName: '姓名' });
  return { db, table };
};

describe('mock：单行文本格式的 options', () => {
  it('只认 format：plain / 空选项归一成 null；其它键、非法取值、挂到别的类型上都是 400', () => {
    expect(normalizeOptions('singleLineText', {})).toBeNull();
    expect(normalizeOptions('singleLineText', null)).toBeNull();
    expect(normalizeOptions('singleLineText', { format: 'plain' })).toBeNull();
    // 值为 null 的键等于没带（与数字字段同一规则，服务端 crates/mt-core/src/field.rs normalize_options）
    expect(normalizeOptions('singleLineText', { format: null as unknown as string })).toBeNull();
    expect(normalizeOptions('singleLineText', { format: 'email' })).toEqual({ format: 'email' });
    expect(normalizeOptions('singleLineText', { format: 'url' })).toEqual({ format: 'url' });
    expect(normalizeOptions('singleLineText', { format: 'phone' })).toEqual({ format: 'phone' });
    expectHttp(() => normalizeOptions('singleLineText', { format: 'mailto' }), 'options.format', 'format 只能是');
    expectHttp(() => normalizeOptions('singleLineText', { format: 'email', precision: 2 }), 'options', '不带其它键');
    expectHttp(() => normalizeOptions('singleLineText', { precision: 2 }), 'options', '不带其它键');
    expectHttp(() => normalizeOptions('number', { format: 'email' }), 'options', '不接受');
    expectHttp(() => normalizeOptions('longText', { format: 'phone' }), 'options', '不接受');
    expectHttp(() => normalizeOptions('singleLineText', { format: 'currency' }), 'options.format', 'format 只能是');
  });

  it('建字段与改默认值走同一校验：不合规报 defaultValue，合规的裁空白后保存；plain 不校验', () => {
    const { db, table } = setup();
    const phone = createFieldEntity(db, table, { name: '电话', type: 'singleLineText', options: { format: 'phone' }, defaultValue: ' 010-12345678 ' }) as Field;
    expect(phone.options).toEqual({ format: 'phone' });
    expect(phone.defaultValue).toBe('010-12345678');
    expectHttp(() => createFieldEntity(db, table, { name: '坏电话', type: 'singleLineText', options: { format: 'phone' }, defaultValue: 'not a phone' }), 'defaultValue', '电话');
    const plain = createFieldEntity(db, table, { name: '说明文字', type: 'singleLineText', defaultValue: ' javascript:alert(1) ' }) as Field;
    expect(plain.options).toBeNull();
    expect(plain.defaultValue).toBe(' javascript:alert(1) ');
    updateFieldFromInput(db, phone, { defaultValue: '00123' });
    expect(phone.defaultValue).toBe('00123');
    expectHttp(() => updateFieldFromInput(db, phone, { defaultValue: 'abc' }), 'defaultValue', '电话');
    expect(phone.defaultValue).toBe('00123');
    updateFieldFromInput(db, phone, { defaultValue: null });
    expect(phone.defaultValue).toBeNull();
  });

  it('改格式时没传 defaultValue 也按新格式复核旧默认值（服务端 FieldInput::apply 同口径）；传 null 清空则不校验', () => {
    const { db, table } = setup();
    const f = createFieldEntity(db, table, { name: '邮箱', type: 'singleLineText', defaultValue: ' 写在这里 ' }) as Field;
    expectHttp(() => updateFieldFromInput(db, f, { options: { format: 'email' } }), 'defaultValue', '邮箱');
    expect(f.options).toBeNull();
    expect(f.defaultValue).toBe(' 写在这里 ');
    updateFieldFromInput(db, f, { options: { format: 'email' }, defaultValue: null });
    expect(f.options).toEqual({ format: 'email' });
    expect(f.defaultValue).toBeNull();
    // 旧默认值合规：裁首尾空白后保留，不因为改格式而丢
    const g = createFieldEntity(db, table, { name: '网址', type: 'singleLineText', defaultValue: ' https://example.test ' }) as Field;
    updateFieldFromInput(db, g, { options: { format: 'url' } });
    expect(g.options).toEqual({ format: 'url' });
    expect(g.defaultValue).toBe('https://example.test');
  });
});

describe('mock：收紧前扫旧值（合同 F3 编码步骤 1）', () => {
  it('旧值不合规就拒绝改字段：错误给条数与前几条记录 id，不回显原值；修好后才能切', () => {
    const { db, table } = setup();
    const f = createFieldEntity(db, table, { name: '邮箱', type: 'singleLineText' }) as Field;
    insertRecordRow(db, table.id, { [f.id]: 'a@example.test' }, db.clock());
    const bad1 = insertRecordRow(db, table.id, { [f.id]: 'not-an-email' }, db.clock());
    const bad2 = insertRecordRow(db, table.id, { [f.id]: 'x@y' }, db.clock());
    const e = expectHttp(() => applyOptions(db, f, { format: 'email' }), 'options.format', '有 2 条记录的值不符合邮箱格式');
    expect(e.message).not.toContain('not-an-email');
    expect(e.message).not.toContain('x@y');
    expect(e.details).toMatchObject({ field: 'options.format', count: 2, recordIds: [bad1.id, bad2.id] });
    expect(e.message).toContain(bad1.id);
    expect(f.options).toBeNull();
    expect(liveRecords(db, table.id).find((r) => r.id === bad1.id)?.data[f.id]).toBe('not-an-email');
    const fields = liveFields(db, table.id);
    applyUpdate(db, fields, bad1, validateWrite(fields, { [f.id]: 'b@example.test' }));
    applyUpdate(db, fields, bad2, validateWrite(fields, { [f.id]: 'c@example.test' }));
    applyOptions(db, f, { format: 'email' });
    expect(f.options).toEqual({ format: 'email' });
  });

  it('记录定位最多列 5 条，条数是真的；邮箱 → 网址再切也要扫', () => {
    const { db, table } = setup();
    const f = createFieldEntity(db, table, { name: '联系', type: 'singleLineText' }) as Field;
    for (let i = 0; i < 7; i += 1) insertRecordRow(db, table.id, { [f.id]: `nope-${i}` }, db.clock());
    const e = expectHttp(() => applyOptions(db, f, { format: 'phone' }), 'options.format', '有 7 条记录');
    expect((e.details as { recordIds: string[] }).recordIds).toHaveLength(5);
    expect(e.message).toContain(' 等');
    expect(f.options).toBeNull();
  });

  it('切回 plain 与格式不变都不扫、不改历史值（放宽校验而已）', () => {
    const { db, table } = setup();
    const f = createFieldEntity(db, table, { name: '邮箱', type: 'singleLineText', options: { format: 'email' } }) as Field;
    const row = insertRecordRow(db, table.id, { [f.id]: 'legacy value' }, db.clock());
    applyOptions(db, f, { format: 'email' });
    expect(f.options).toEqual({ format: 'email' });
    applyOptions(db, f, {});
    expect(f.options).toBeNull();
    expect(row.data[f.id]).toBe('legacy value');
    applyOptions(db, f, { format: 'plain' });
    expect(f.options).toBeNull();
  });
});

describe('mock：所有写路径一套校验（合同 F3）', () => {
  it('新建 / 修改 / 公开表单提交：裁空白、拒绝多地址与脚本协议、电话不数值化', () => {
    const { db, table } = setup();
    const email = createFieldEntity(db, table, { name: '邮箱', type: 'singleLineText', options: { format: 'email' } }) as Field;
    const phone = createFieldEntity(db, table, { name: '电话', type: 'singleLineText', options: { format: 'phone' } }) as Field;
    const url = createFieldEntity(db, table, { name: '网址', type: 'singleLineText', options: { format: 'url' } }) as Field;
    const plain = createFieldEntity(db, table, { name: '联系', type: 'singleLineText' }) as Field;
    const fields = liveFields(db, table.id);
    const primary = fields.find((x) => x.isPrimary)!;
    const row = createRecord(db, table.id, { [primary.id]: '甲', [email.id]: ' a+b@example.test ', [phone.id]: ' 00123 ', [url.id]: 'https://example.test/?q=1#top', [plain.id]: 'a@b.c, d@e.f' });
    expect(row.data[email.id]).toBe('a+b@example.test');
    expect(row.data[phone.id]).toBe('00123');
    expect(row.data[url.id]).toBe('https://example.test/?q=1#top');
    expect(row.data[plain.id]).toBe('a@b.c, d@e.f');
    for (const [field, bad] of [[email, 'a@b.c, d@e.f'], [email, 'a@b.c\n'], [url, 'https://'], [url, 'javascript:alert(1)'], [phone, 'abc']] as const) {
      expectHttp(() => validateWrite(fields, { [field.id]: bad }), `data.${field.id}`, '');
    }
    // 空白串 → 空值；空值不校验
    expect(validateWrite(fields, { [email.id]: '   ' })[email.id]).toBeNull();
    expect(validateWrite(fields, { [email.id]: null })[email.id]).toBeNull();
    // 公开表单提交（只收表单里的字段）走同一条路
    const pub = createRecord(db, table.id, { [primary.id]: '乙', [email.id]: ' form@example.test ', [plain.id]: 'ignored?' }, { onlyFieldIds: new Set([primary.id, email.id]), actorKind: 'public_form' });
    expect(pub.data[email.id]).toBe('form@example.test');
    expect(pub.data[plain.id]).toBeUndefined();
    expectHttp(() => createRecord(db, table.id, { [primary.id]: '丙', [phone.id]: '123456789012345678901' }, { actorKind: 'public_form' }), `data.${phone.id}`, '电话');
    // 默认值只在合规时带入
    const withDefault = createFieldEntity(db, table, { name: '默认电话', type: 'singleLineText', options: { format: 'phone' }, defaultValue: '+86 010-12345678' }) as Field;
    const fields2 = liveFields(db, table.id);
    expect(validatedNewData(fields2, { [primary.id]: '丁' })[withDefault.id]).toBe('+86 010-12345678');
    expectHttp(() => validatedNewData(fields2, { [primary.id]: '丁', [email.id]: 'nope' }), `data.${email.id}`, '邮箱');
  });
});
