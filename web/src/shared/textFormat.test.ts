import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { Field, FieldOptions, TextFormat } from '../api/types.js';
import {
  TEXT_FORMAT_LABELS, inputPropsFor, isTextFormat, normalizeTextValue, textFormatOf, textFormatOfField, textFormatOptions, textHref, textValueIssue,
} from './textFormat.js';

/**
 * F3-1：与 Rust 单测（crates/mt-core/src/text_format.rs）读同一组样本，两侧规则必须让同一组样本同时通过。
 * 合法值裁首尾空白后原样保存；非法值被拒且原因不回显原值；plain 下的字面内容原样可存。
 */
interface Samples {
  email: { valid: string[]; invalid: string[] };
  url: { valid: string[]; invalid: string[] };
  phone: { valid: string[]; invalid: string[] };
  plain: string[];
}
// vitest 的 import.meta.url 不是 file: URL，按工作目录找（pnpm --dir web 的 cwd 是 web/，也兼容仓库根）
const SAMPLES_PATH = ['../crates/mt-core/src/text_format_samples.json', 'crates/mt-core/src/text_format_samples.json']
  .map((rel) => resolve(process.cwd(), rel))
  .find((abs) => existsSync(abs));
const samples = JSON.parse(readFileSync(SAMPLES_PATH!, 'utf8')) as Samples;

const field = (type: Field['type'], options: FieldOptions | null = null): Pick<Field, 'type' | 'options'> => ({ type, options });

describe('F3 单行文本格式：共享样本（与服务端同源）', () => {
  it('F3-1 邮箱 / 网址 / 电话的合法样本裁首尾空白后原样保存', () => {
    for (const [format, section] of [['email', samples.email], ['url', samples.url], ['phone', samples.phone]] as const) {
      for (const raw of section.valid) {
        const r = normalizeTextValue(format, raw);
        expect(r, `${format} 应通过：${JSON.stringify(raw)}`).toEqual({ ok: true, value: raw.trim() });
      }
    }
  });

  it('F3-1 非法样本被拒：缺主机、换行头、脚本协议、多地址、非数字电话…，原因里不回显原值', () => {
    for (const [format, section] of [['email', samples.email], ['url', samples.url], ['phone', samples.phone]] as const) {
      for (const raw of section.invalid) {
        const r = normalizeTextValue(format, raw);
        const shown = raw.trim();
        // 只剩空白的输入按空值处理，不算非法（与 Rust 单测同口径）
        if (shown === '') {
          expect(r, `${format} 空白样本应为空值：${JSON.stringify(raw)}`).toEqual({ ok: true, value: null });
          continue;
        }
        expect(r.ok, `${format} 应被拒：${JSON.stringify(raw)}`).toBe(false);
        if (!r.ok) expect(r.issue).not.toContain(shown);
      }
    }
    expect(textValueIssue('url', 'javascript:alert(1)')).toContain('http');
    expect(textValueIssue('email', 'a@b.c, d@e.f')).toContain('单个邮箱');
    expect(textValueIssue('phone', '010-12345678 转 123')).toContain('分隔符');
    expect(textValueIssue('phone', 'abc')).toContain('3–20 位数字');
    expect(textValueIssue('email', 42)).toBe('应为文本');
  });

  it('plain 格式下这些字面内容原样保存：不裁空白、不校验内容（旧口径）', () => {
    for (const raw of samples.plain) expect(normalizeTextValue('plain', raw), JSON.stringify(raw)).toEqual({ ok: true, value: raw });
    expect(normalizeTextValue('plain', '   \t')).toEqual({ ok: true, value: '   \t' });
    expect(normalizeTextValue('plain', '')).toEqual({ ok: true, value: null });
    expect(normalizeTextValue('email', 'a@b.c\t')).toEqual({ ok: false, issue: '邮箱不能包含控制字符（U+0009）' });
    expect(normalizeTextValue('phone', 'a'.repeat(10001))).toEqual({ ok: false, issue: '文本不能超过 10000 个字符' });
  });

  it('电话不数值化：加号与前导零原样；空白串视为空值', () => {
    expect(normalizeTextValue('phone', ' 00123 ')).toEqual({ ok: true, value: '00123' });
    expect(normalizeTextValue('phone', '+86 010-12345678')).toEqual({ ok: true, value: '+86 010-12345678' });
    expect(normalizeTextValue('email', '   ')).toEqual({ ok: true, value: null });
    expect(normalizeTextValue('url', '')).toEqual({ ok: true, value: null });
  });

  it('长度上限与服务端一致：邮箱 @ 前 64、总长 254，电话 32', () => {
    const local = `${'a'.repeat(65)}@b.c`;
    expect(textValueIssue('email', local)).toBe('邮箱 @ 前不能超过 64 个字符');
    const long = `${'a'.repeat(64)}@${'b'.repeat(63)}.${'c'.repeat(63)}.${'d'.repeat(58)}.com`;
    expect(textValueIssue('email', long)).toBe('邮箱总长不能超过 254 个字符');
    expect(textValueIssue('phone', '1'.repeat(21))).toBe('电话需包含 3–20 位数字');
    expect(textValueIssue('phone', `+${'1'.repeat(20)}`)).toBeNull();
  });
});

describe('F3 单行文本格式：字段解析、链接地址与输入框', () => {
  it('只有单行文本带合法 format 才算文本格式；数字的 format 与其它类型一律 plain', () => {
    expect(isTextFormat('phone')).toBe(true);
    expect(isTextFormat('currency')).toBe(false);
    expect(textFormatOfField(field('singleLineText', { format: 'email' }))).toBe('email');
    expect(textFormatOfField(field('singleLineText', {}))).toBe('plain');
    expect(textFormatOfField(field('singleLineText', null))).toBe('plain');
    expect(textFormatOfField(field('singleLineText', { format: 'mailto' as unknown as TextFormat }))).toBe('plain');
    expect(textFormatOfField(field('longText', { format: 'email' }))).toBe('plain');
    expect(textFormatOfField(field('number', { precision: 2, format: 'currency' }))).toBe('plain');
    expect(textFormatOf(undefined, { format: 'url' })).toBe('plain');
    expect(textFormatOptions('plain')).toEqual({});
    expect(textFormatOptions('phone')).toEqual({ format: 'phone' });
  });

  it('链接地址：mailto / tel / 网址原文；plain 与不合规的历史值只给文本', () => {
    expect(textHref('email', 'a+b@example.test')).toBe('mailto:a+b@example.test');
    expect(textHref('phone', '+86 (010) 1234-5678')).toBe('tel:+860101234-5678');
    expect(textHref('url', 'https://example.test/path?a=1&b=2')).toBe('https://example.test/path?a=1&b=2');
    expect(textHref('plain', 'a@b.c')).toBeNull();
    expect(textHref('email', 'not an email')).toBeNull();
    expect(textHref('url', 'javascript:alert(1)')).toBeNull();
    expect(textHref('phone', 'abc')).toBeNull();
    expect(textHref('url', '')).toBeNull();
  });

  it('输入框按格式设 type / inputMode，plain 不设', () => {
    expect(inputPropsFor('email')).toEqual({ type: 'email', inputMode: 'email' });
    expect(inputPropsFor('url')).toEqual({ type: 'url', inputMode: 'url' });
    expect(inputPropsFor('phone')).toEqual({ type: 'tel', inputMode: 'tel' });
    expect(inputPropsFor('plain')).toEqual({});
    expect(TEXT_FORMAT_LABELS.phone).toBe('电话');
  });
});

it('校验条码和经纬度并保留富文本换行',()=>{
  expect(normalizeTextValue('barcode','0036000291452')).toEqual({ok:true,value:'0036000291452'});
  expect(normalizeTextValue('barcode','0036000291451').ok).toBe(false);
  expect(normalizeTextValue('location','-90,180,地点').ok).toBe(true);
  expect(normalizeTextValue('location','-91,0').ok).toBe(false);
  expect(normalizeTextValue('markdown','**题目**\n正文').ok).toBe(true);
});
