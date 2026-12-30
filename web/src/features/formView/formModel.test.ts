import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import type { ViewFormConfig } from '@/api/types-m2-views';
import {
  BRAND_IMAGE_MAX_BYTES,
  effectiveRequired,
  brandImageProblem,
  formStatus,
  moveItem,
  receiptCandidates,
  redirectHostOf,
  redirectUrlProblem,
  reorderGroupFields,
  safeRedirectTarget,
  shellFieldsOf,
  submitDataOf,
  updateGroupField,
  validateRequired,
  withGroupField,
  withoutGroupField,
} from './formModel';

const field = (id: string, over: Partial<Field> = {}): Field => ({
  id, tableId: 't', name: id, type: 'singleLineText', options: null, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '', ...over,
});

const form: ViewFormConfig = {
  title: '报修', description: null,
  fields: [{ fieldId: 'b', label: '报修内容', help: null, required: true }, { fieldId: 'gone', label: null, help: null, required: false }, { fieldId: 'a', label: null, help: '写清楚位置', required: false }],
  successMessage: null, submitAnother: false, closed: false, expiresAt: null,
};

describe('formModel', () => {
  it('effectiveRequired：字段必填时表单里必然必填（只能收紧）', () => {
    expect(effectiveRequired(true, false)).toBe(true);
    expect(effectiveRequired(true, true)).toBe(true);
    expect(effectiveRequired(false, true)).toBe(true);
    expect(effectiveRequired(false, false)).toBe(false);
  });

  it('formStatus：关闭 > 过期 > 开放', () => {
    const now = Date.parse('2026-12-10T08:00:00Z');
    expect(formStatus({ closed: true, expiresAt: '2027-01-01T00:00:00Z' }, now)).toBe('closed');
    expect(formStatus({ closed: false, expiresAt: '2026-12-10T07:59:59Z' }, now)).toBe('expired');
    expect(formStatus({ closed: false, expiresAt: '2026-12-10T08:00:01Z' }, now)).toBe('open');
    expect(formStatus({ closed: false, expiresAt: null }, now)).toBe('open');
    expect(formStatus({ closed: false, expiresAt: 'bad' }, now)).toBe('open');
  });

  it('shellFieldsOf：按表单顺序、跳过已删字段、label / help 回退到字段自己', () => {
    const fields = [field('a', { name: '位置', description: '字段描述', isRequired: true }), field('b', { name: '内容' }), field('c')];
    expect(shellFieldsOf(form, fields, true)).toEqual([
      { field: fields[1], label: '报修内容', help: null, required: true },
      // 表单里写了 help 就用表单的
      { field: fields[0], label: '位置', help: '写清楚位置', required: true },
    ]);
    // 表单里 label / help 为 null 时回退到字段自己的名字和描述
    const fallback = { ...form, fields: [{ fieldId: 'a', label: null, help: null, required: false }] };
    expect(shellFieldsOf(fallback, fields, true)[0]).toMatchObject({ label: '位置', help: '字段描述', required: true });
    // 不只看已选：没进表单的字段按表的顺序跟在后面
    const all = shellFieldsOf(form, fields, false);
    expect(all.map((s) => s.field.id)).toEqual(['b', 'a', 'c']);
    expect(all[2]).toMatchObject({ label: 'c', required: false });
  });

  it('validateRequired + submitDataOf：空值报错，false / 0 / [] 保留，空串不带', () => {
    const items = shellFieldsOf({ ...form, fields: [{ fieldId: 'a', label: null, help: null, required: true }, { fieldId: 'c', label: null, help: null, required: false }] }, [field('a', { name: '勾选' }), field('c')], true);
    expect(validateRequired(items, { a: null, c: undefined })).toEqual({ a: '请填写勾选' });
    expect(validateRequired(items, { a: false, c: undefined })).toEqual({});
    expect(validateRequired(items, { a: [], c: '' })).toEqual({ a: '请填写勾选' });
    expect(submitDataOf(items, { a: false, c: '' })).toEqual({ a: false });
    expect(submitDataOf(items, { a: 0, c: 'x' })).toEqual({ a: 0, c: 'x' });
    expect(submitDataOf(items, { a: [], c: null })).toEqual({ a: [] });
  });

  it('withGroupField / withoutGroupField / updateGroupField', () => {
    const next = withGroupField(form, field('c', { isRequired: true }));
    expect(next.fields[next.fields.length - 1]).toEqual({ fieldId: 'c', label: null, help: null, required: true });
    expect(withGroupField(next, field('c'))).toBe(next);
    expect(withoutGroupField(form, 'gone').fields.map((g) => g.fieldId)).toEqual(['b', 'a']);
    expect(updateGroupField(form, 'a', { label: '新标签' }).fields[2]).toMatchObject({ fieldId: 'a', label: '新标签', help: '写清楚位置' });
  });

  it('reorderGroupFields / moveItem', () => {
    expect(reorderGroupFields(form, ['a', 'b']).fields.map((g) => g.fieldId)).toEqual(['a', 'b', 'gone']);
    expect(moveItem(['a', 'b', 'c', 'd'], 0, 2)).toEqual(['b', 'c', 'a', 'd']);
    expect(moveItem(['a', 'b', 'c'], 2, 0)).toEqual(['c', 'a', 'b']);
  });
});

describe('formModel X2：品牌图 / 跳转 / 回执', () => {
  it('brandImageProblem：类型与体积的预检与服务端一致', () => {
    expect(brandImageProblem({ type: 'image/png', size: 10 })).toBeNull();
    expect(brandImageProblem({ type: 'image/webp', size: BRAND_IMAGE_MAX_BYTES })).toBeNull();
    expect(brandImageProblem({ type: 'image/svg+xml', size: 10 })).toBe('品牌图只能是 PNG、JPEG、WebP 或 GIF');
    expect(brandImageProblem({ type: 'image/jpeg', size: BRAND_IMAGE_MAX_BYTES + 1 })).toBe('品牌图不能超过 2 MB');
  });

  it('receiptCandidates：只有已放进表单、邮箱格式的单行文本能当回执字段', () => {
    const fields = [
      field('mail', { options: { format: 'email' } }),
      field('site', { options: { format: 'url' } }),
      field('plain'),
      field('other', { options: { format: 'email' } }), // 不在表单里
    ];
    const cfg: ViewFormConfig = { ...form, fields: [{ fieldId: 'mail', label: null, help: null, required: false }, { fieldId: 'site', label: null, help: null, required: false }, { fieldId: 'plain', label: null, help: null, required: false }] };
    expect(receiptCandidates(cfg, fields).map((f) => f.id)).toEqual(['mail']);
  });

  it('withoutGroupField：拿出回执字段时一并解除回执', () => {
    const cfg: ViewFormConfig = { ...form, receiptEmailFieldId: 'a' };
    expect(withoutGroupField(cfg, 'a').receiptEmailFieldId).toBeNull();
    expect(withoutGroupField(cfg, 'b').receiptEmailFieldId).toBe('a');
  });

  it('safeRedirectTarget / redirectHostOf：只信站内路径与 https，拒绝 //、http:、javascript:、data:', () => {
    expect(safeRedirectTarget('/thanks')).toBe('/thanks');
    expect(safeRedirectTarget('https://partner.example.com/t?x=1')).toBe('https://partner.example.com/t?x=1');
    for (const bad of ['//partner.example.com', '/\\partner.example.com', '/a\tb', 'http://partner.example.com', 'javascript:alert(1)', 'data:text/html,x', ' Partner ', '', null, undefined]) {
      expect(safeRedirectTarget(bad)).toBeNull();
    }
    expect(redirectHostOf('/thanks')).toBe('本站');
    expect(redirectHostOf('https://partner.example.com:8443/t')).toBe('partner.example.com:8443');
  });

  it('redirectUrlProblem：搭建器预检与服务端同规则——中间态、反斜杠、//host、https: 都有文案，合法地址去首尾空白', () => {
    expect(redirectUrlProblem('')).toBeNull();
    expect(redirectUrlProblem('  /thanks  ')).toBeNull();
    expect(redirectUrlProblem('HTTPS://Partner.Example.com/x')).toBeNull();
    expect(redirectUrlProblem('ht')).toContain('站内路径');
    expect(redirectUrlProblem('https:')).toContain('站内路径');
    expect(redirectUrlProblem('/\\evil.example')).toContain('反斜杠');
    expect(redirectUrlProblem('//evil.example')).toContain('//host');
    expect(redirectUrlProblem('https://user:pw@partner.example.com')).toContain('用户名或密码');
    expect(redirectUrlProblem('https://')).toContain('域名');
  });
});
