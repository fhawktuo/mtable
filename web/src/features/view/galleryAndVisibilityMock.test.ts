import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import { createDb, createViewEntity, dropFieldFromViews, liveFields, newField, duplicateViewEntity } from '../../../mock/db';
import { registerViewRoutes } from '../../../mock/handlers-views';
import { registerRecordRoutes } from '../../../mock/handlers-records';
import { identity } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';
import type { FormView, GalleryView } from '../../api/types';

type Reply = { status: number; body: any };

function setup() {
  const db = createDb();
  const router = new Router();
  registerViewRoutes(router, db);
  registerRecordRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, member]) => member.role === 'owner')![0];
  const editorId = 'u-gallery-editor';
  const viewerId = 'u-gallery-viewer';
  db.auth.members.set(editorId, { role: 'editor', joinedAt: new Date(0).toISOString() });
  db.auth.members.set(viewerId, { role: 'viewer', joinedAt: new Date(0).toISOString() });
  async function call(method: string, path: string, body?: unknown, as = ownerId): Promise<Reply> {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(`${method} ${path} 没有路由`);
    let status = 0;
    let response = '';
    const req = { headers: {} } as unknown as IncomingMessage;
    const res = {
      setHeader() {},
      writeHead(code: number) { res.statusCode = code; },
      statusCode: 0,
      end(text: string) { response = text; status = res.statusCode; },
    };
    await identity.run(as, async () => {
      try { await resolved.route.handler(req, res as unknown as ServerResponse, resolved.params, new URLSearchParams(), body); }
      catch (err) { sendError(res as unknown as ServerResponse, err); }
    });
    return { status, body: response ? JSON.parse(response) : null };
  }
  return { db, call, ownerId, editorId, viewerId };
}

describe('Gallery 配置与 A3 视图可见性 mock', () => {
  it('初始查询省略零版本，拖行须传 0，重复提交旧版本冲突', async () => {
    const { db, call } = setup();
    const tableId = [...db.tables.keys()][0]!;
    const view = createViewEntity(db, tableId, { type: 'grid', name: '默认网格' }, db.clock);
    const path = '/views/' + view.id;
    const query = async () => (await call('POST', path + '/records/search', {})).body;
    const initial = await query();
    expect(initial.page).not.toHaveProperty('orderVersion');
    const [first, second] = initial.records;
    const move = { recordId: second.id, targetId: first.id, after: false, expectedVersion: second.version };
    expect((await call('POST', path + '/move-record', move)).status).toBe(400);
    expect((await call('POST', path + '/move-record', { ...move, orderVersion: 0 })).status).toBe(204);
    expect((await call('POST', path + '/move-record', { ...move, orderVersion: 0 })).status).toBe(409);
    const moved = await query();
    expect(moved.page.orderVersion).toBe(1);
    expect(moved.records[0].id).toBe(second.id);
  });

  it('公开表单不默认加入 AI 字段，显式加入被拒，旧表单也不展示', async () => {
    const { db, call } = setup();
    const tableId = [...db.tables.keys()][0]!;
    const ai = newField(tableId, { name: 'AI 文本', type: 'singleLineText', options: { format: 'ai' } }, 10240, false, db.clock());
    db.fields.set(ai.id, ai);
    const form = createViewEntity(db, tableId, { type: 'form', name: '公开报名' }, db.clock) as FormView;
    expect(form.config.form.fields.map((f) => f.fieldId)).not.toContain(ai.id);
    const item = { fieldId: ai.id, label: null, help: null, required: false };
    const bad = await call('PATCH', '/views/' + form.id, { config: { form: { ...form.config.form, fields: [item] } } });
    expect(bad.status).toBe(400);
    form.shareToken = 'old-form';
    form.config.form.fields.push(item);
    const pub = await call('GET', '/public/forms/old-form');
    expect(pub.status).toBe(200);
    expect(pub.body.fields).not.toContainEqual(expect.objectContaining({ fieldId: ai.id }));
  });

  it('画册默认使用第一附件；封面只接受附件；删封面列后清空；复制专属配置', () => {
    const { db } = setup();
    const tableId = [...db.tables.keys()][0]!;
    const fields = liveFields(db, tableId);
    const attachment = newField(tableId, { name: '照片', type: 'attachment' }, (fields.at(-1)?.position ?? 0) + 1024, false, db.clock());
    const text = newField(tableId, { name: '备注卡片', type: 'longText' }, attachment.position + 1024, false, db.clock());
    db.fields.set(attachment.id, attachment);
    db.fields.set(text.id, text);
    const gallery = createViewEntity(db, tableId, { type: 'gallery', name: '画册' }, db.clock) as GalleryView;
    expect(gallery.config).toMatchObject({ coverFieldId: attachment.id, cardFieldIds: [] });
    expect(() => createViewEntity(db, tableId, { type: 'gallery', name: '坏封面', config: { coverFieldId: text.id } }, db.clock)).toThrow('只能是 attachment');
    expect(() => createViewEntity(db, tableId, { type: 'gallery', name: '跨表封面', config: { coverFieldId: 'field-from-another-table' } }, db.clock)).toThrow('这张表没有的字段');

    gallery.config = { ...gallery.config, cardFieldIds: [text.id] };
    const copy = duplicateViewEntity(db, gallery, { name: '画册副本', parts: ['typeSpecific'] }, db.clock);
    expect(copy.config).toMatchObject({ coverFieldId: attachment.id, cardFieldIds: [text.id] });
    dropFieldFromViews(db, tableId, attachment.id);
    expect(gallery.config.coverFieldId).toBeNull();
  });

  it('限制后按有效角色藏起视图，管理员能查看和恢复；确认收紧时撤销表单分享', async () => {
    const { db, call, editorId, viewerId } = setup();
    const tableId = [...db.tables.keys()][0]!;
    const form = createViewEntity(db, tableId, { type: 'form', name: '公开报名' }, db.clock) as FormView;
    form.shareToken = 'one-time-token';
    form.lock = { mode: 'locked', lockedBy: 'u-owner' };

    const blocked = await call('PUT', `/views/${form.id}/visibility`, { visibleRoles: ['editor'] });
    expect(blocked).toMatchObject({ status: 409, body: { error: { code: 'VIEW_SHARES_ACTIVE', details: { formShare: true } } } });
    const restricted = await call('PUT', `/views/${form.id}/visibility`, { visibleRoles: ['editor'], revokePublic: true });
    expect(restricted.status).toBe(200);
    expect(restricted.body.visibleRoles).toEqual(['editor']);
    expect(restricted.body.shareToken).toBeNull();
    expect(restricted.body.lock.mode).toBe('locked');
    expect((await call('GET', `/views/${form.id}`, undefined, editorId)).status).toBe(200);
    expect((await call('GET', `/views/${form.id}`, undefined, viewerId)).status).toBe(404);
    expect((await call('POST', `/views/${form.id}/records/search`, {}, viewerId)).status).toBe(404);
    expect((await call('GET', `/views/${form.id}/visibility`)).body.visibleRoles).toEqual(['editor']);
    expect((await call('POST', `/views/${form.id}/share`)).status).toBe(400);

    const copy = duplicateViewEntity(db, form, { name: '副本', parts: [] }, db.clock);
    expect(copy.visibleRoles).toEqual(['editor']);
    const cleared = await call('PUT', `/views/${form.id}/visibility`, { visibleRoles: null });
    expect(cleared.body.visibleRoles).toBeNull();
    expect((await call('GET', `/views/${form.id}`, undefined, viewerId)).status).toBe(200);
  });
});
