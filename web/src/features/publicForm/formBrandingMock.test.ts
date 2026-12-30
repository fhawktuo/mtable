import type { IncomingMessage, ServerResponse } from 'node:http';
import type { FormViewConfig } from '../../api/types-m2-views';
import { describe, expect, it } from 'vitest';
import { createDb, createTableEntity, dropFieldFromViews } from '../../../mock/db';
import { TINY_PNG, registerFileRoutes } from '../../../mock/handlers-files';
import { registerViewRoutes } from '../../../mock/handlers-views';
import { identity } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';

type Reply = { status: number; headers: Record<string, string>; body: Buffer; json: any };

/** X2 mock 与合同一致：品牌图绑定 / 公开图片端点 / 跳转地址 / 回执字段 */
function setup() {
  const db = createDb();
  const router = new Router();
  registerViewRoutes(router, db);
  registerFileRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  async function call(method: string, path: string, body: unknown = undefined, as: string | null = null): Promise<Reply> {
    // mock 路由挂在 /api/v1 下（由 dev server 挂载），这里直接按合同路径调
    const resolved = router.resolve(method, path.replace(/^\/api\/v1/, ''));
    if (!('route' in resolved)) throw new Error(`${method} ${path} 没有路由`);
    const headers: Record<string, string> = {};
    const chunks: Buffer[] = [];
    const res = {
      setHeader(name: string, value: string) { headers[name.toLowerCase()] = value; },
      statusCode: 200,
      end(text?: string | Buffer) {
        if (text != null) chunks.push(Buffer.isBuffer(text) ? text : Buffer.from(text));
      },
    };
    const resHttp = res as unknown as ServerResponse;
    const req = { headers: {} } as unknown as IncomingMessage;
    const run = async () => {
      try {
        await resolved.route.handler(req, resHttp, resolved.params, new URLSearchParams(), body);
      } catch (err) {
        sendError(resHttp, err);
      }
    };
    if (as) await identity.run(as, run);
    else await identity.run('', run);
    const raw = Buffer.concat(chunks);
    let json: unknown = null;
    try { json = JSON.parse(raw.toString('utf8')); } catch { /* 二进制 */ }
    return { status: res.statusCode, headers, body: raw, json };
  }
  const admin = (method: string, path: string, body?: unknown) => call(method, path, body, ownerId);
  return { db, admin, call, ownerId };
}

describe('X2 公开表单 mock：品牌图 / 跳转 / 回执', () => {
  it('绑定 → 匿名取图 → 换图后旧地址 404 → 撤销分享后 404', async () => {
    const { db, admin, call } = setup();
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const tableId = grid.tableId;
    const form = (await admin('POST', `/tables/${tableId}/views`, { type: 'form', name: '报名表单' })).json;
    const upload = (name: string, contentType: string, data: Buffer = TINY_PNG, asTable: string = tableId) =>
      admin('POST', `/tables/${asTable}/files`, [{ name: 'file', fileName: name, contentType, data }]);
    const patch = (over: Record<string, unknown>) => admin('PATCH', `/views/${form.id}`, { config: { form: { ...form.config.form, ...over } } });

    const logo = (await upload('logo.png', 'image/png')).json;
    const ok = await patch({ logoAssetId: logo.id });
    expect(ok.status).toBe(200);
    expect(ok.json.config.form.logoAssetId).toBe(logo.id);
    expect(db.files.get(logo.id)!.formViewId).toBe(form.id);

    const token = (await admin('POST', `/views/${form.id}/share`, {})).json.token as string;
    const pub = await call('GET', `/public/forms/${token}`);
    expect(pub.status).toBe(200);
    expect(pub.json.logoUrl).toBe(`/api/v1/public/forms/${token}/assets/logo/${logo.id}`);
    expect(pub.json.bannerUrl).toBeUndefined();
    expect(pub.json.receipt).toBeUndefined();
    expect(pub.json.redirectUrl).toBeUndefined();
    // 旧表单的合同字段照旧
    expect(pub.json.title).toBe(form.config.form.title);
    expect(pub.json.table.id).toBe(tableId);

    const asset = await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo.id}`);
    expect(asset.status).toBe(200);
    expect(asset.headers['content-type']).toBe('image/png');
    expect(asset.headers['cache-control']).toBe('public, max-age=3600');
    expect(asset.headers['x-content-type-options']).toBe('nosniff');
    expect(asset.body.subarray(0, 8).equals(TINY_PNG.subarray(0, 8))).toBe(true);
    // 复核归属与类型（与服务端四道闸对齐）：绑定后文件被改成别的表 / 类型不对 → 404
    const file = db.files.get(logo.id)!;
    const tableId0 = file.tableId;
    file.tableId = 'other-table';
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo.id}`)).status).toBe(404);
    file.tableId = tableId0;
    file.mimeType = 'text/plain';
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo.id}`)).status).toBe(404);
    file.mimeType = 'image/png';

    // 换图：旧的解绑，旧地址 404
    const logo2 = (await upload('logo2.png', 'image/png')).json;
    expect((await patch({ logoAssetId: logo2.id })).status).toBe(200);
    expect(db.files.get(logo.id)!.formViewId).toBeNull();
    expect(db.files.get(logo2.id)!.formViewId).toBe(form.id);
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo.id}`)).status).toBe(404);
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo2.id}`)).status).toBe(200);
    // 槽位不对也是 404（横幅槽位没绑）
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/banner/${logo2.id}`)).status).toBe(404);

    // 撤销分享：表单与图片都 404
    expect((await admin('DELETE', `/views/${form.id}/share`)).status).toBe(204);
    expect((await call('GET', `/public/forms/${token}`)).status).toBe(404);
    expect((await call('GET', `/api/v1/public/forms/${token}/assets/logo/${logo2.id}`)).status).toBe(404);
  });

  it('拒绝：别的表的图、SVG、记录附件、非法跳转地址、非邮箱回执字段', async () => {
    const { db, admin, call } = setup();
    const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
    const grid = [...db.views.values()].find((v) => v.type === 'grid' && !db.deleted.has(v.id))!;
    const tableId = grid.tableId;
    const otherTable = [...db.tables.keys()].find((id) => id !== tableId && !db.deleted.has(id));
    if (!otherTable) return;
    const form = (await admin('POST', `/tables/${tableId}/views`, { type: 'form', name: '报名表单' })).json;
    const upload = (name: string, contentType: string, data: Buffer, asTable: string) =>
      admin('POST', `/tables/${asTable}/files`, [{ name: 'file', fileName: name, contentType, data }]);
    const patch = async (over: Record<string, unknown>) => {
      const r = await admin('PATCH', `/views/${form.id}`, { config: { form: { ...form.config.form, ...over } } });
      return { status: r.status, reason: r.json?.error?.details?.reason ?? r.json?.error?.message };
    };

    // 别的表上传的图
    const foreign = (await upload('other.png', 'image/png', TINY_PNG, otherTable)).json;
    const a = await patch({ logoAssetId: foreign.id });
    expect(a.status).toBe(400);
    expect(a.reason).toContain('不属于这张表');
    // SVG：首版不接受（脚本风险）
    const svg = (await upload('x.svg', 'image/svg+xml', Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"/>'), tableId)).json;
    expect((await patch({ bannerAssetId: svg.id })).status).toBe(400);
    // 记录附件不能当品牌图
    const attached = (await upload('att.png', 'image/png', TINY_PNG, tableId)).json;
    db.files.get(attached.id)!.attachedRecordId = 'r1';
    expect((await patch({ bannerAssetId: attached.id })).status).toBe(400);
    // 不存在的 id
    expect((await patch({ bannerAssetId: 'nope' })).status).toBe(400);

    // 跳转地址：站内可以；//、http:、javascript: 不行
    expect((await patch({ redirectUrl: '/thanks' })).status).toBe(200);
    for (const bad of ['//partner.example.com', 'http://partner.example.com/t', 'javascript:alert(1)', 'data:text/html,x', 'partner.example.com']) {
      const r = await patch({ redirectUrl: bad });
      expect(r.status, bad).toBe(400);
      expect(typeof r.reason, bad).toBe('string');
      expect(r.reason.length, bad).toBeGreaterThan(0);
    }

    // 回执字段：必须是已放进表单、邮箱格式的单行文本
    const fields = [...db.fields.values()].filter((f) => f.tableId === tableId && f.type === 'singleLineText' && !db.deleted.has(f.id));
    const [mail, plain] = fields;
    if (!mail || !plain) return;
    mail.options = { format: 'email' };
    const baseForm = { ...form.config.form, fields: [
      { fieldId: mail.id, label: null, help: null, required: false },
      { fieldId: plain.id, label: null, help: null, required: false },
    ] };
    const patchForm = (over: Record<string, unknown>) => admin('PATCH', `/views/${form.id}`, { config: { form: { ...baseForm, ...over } } });
    expect((await patchForm({ receiptEmailFieldId: plain.id })).status).toBe(400);
    const hidden = await admin('PATCH', `/views/${form.id}`, { config: { form: { ...baseForm, fields: baseForm.fields.slice(1), receiptEmailFieldId: mail.id } } });
    expect(hidden.status).toBe(400);
    const good = await patchForm({ receiptEmailFieldId: mail.id });
    expect(good.status).toBe(200);
    // 点名通知：只认空间成员
    expect((await patchForm({ notifyMemberIds: ['ghost'] })).status).toBe(400);
    expect((await patchForm({ notifyMemberIds: [ownerId, ownerId] })).json.config.form.notifyMemberIds).toEqual([ownerId]);

    const token = (await admin('POST', `/views/${form.id}/share`, {})).json.token as string;
    const pub = await call('GET', `/public/forms/${token}`);
    expect(pub.json.receipt).toBe(true);
    expect(pub.json.redirectUrl).toBe('/thanks');
    // 匿名看不到回执字段 id 与点名成员
    expect(JSON.stringify(pub.json)).not.toContain(mail.id);

    // 删除被引用的字段：回执解除
    dropFieldFromViews(db, tableId, mail.id);
    expect((db.views.get(form.id)!.config as FormViewConfig).form!.receiptEmailFieldId).toBeNull();
  });
});

it('表单必填只对缺省字段使用默认值，显式空内容及非对象不会新增记录', async () => {
  const { db, admin, call } = setup();
  const table = createTableEntity(db, [...db.bases.keys()][0]!, {
    name: '报名', description: null, primaryFieldName: '姓名', rows: [],
    fields: [{ name: '地址', type: 'singleLineText', defaultValue: '默认值' }],
  }, db.clock);
  const field = [...db.fields.values()].find((f) => f.tableId === table.id && f.name === '地址')!;
  const form = (await admin('POST', `/tables/${field.tableId}/views`, { type: 'form', name: '必填测试' })).json;
  const config = { form: { ...form.config.form, fields: [{ fieldId: field.id, required: true }] } };
  expect((await admin('PATCH', `/views/${form.id}`, { config })).status).toBe(200);
  const token = (await admin('POST', `/views/${form.id}/share`, {})).json.token;
  const submit = (data: unknown) => call('POST', `/public/forms/${token}/submit`, { data });
  const count = db.records.size;
  for (const data of [null, [], 'text']) expect((await submit(data)).status).toBe(400);
  for (const value of [null, '', '  ']) expect((await submit({ [field.id]: value })).status).toBe(422);
  expect(db.records.size).toBe(count);
  for (const [data, expected] of [[{}, '默认值'], [{ [field.id]: '填写值' }, '填写值']] as const) {
    const result = await submit(data);
    expect(result.status, JSON.stringify(result.json)).toBe(201);
    expect(db.records.get(result.json.recordId)?.data[field.id]).toBe(expected);
  }
});
