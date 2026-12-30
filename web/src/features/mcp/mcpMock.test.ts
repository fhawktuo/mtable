import type { IncomingMessage, ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import type { Field } from '../../api/types';
import { createDb } from '../../../mock/db';
import { registerMcpRoutes } from '../../../mock/handlers-mcp';
import { Router } from '../../../mock/router';

function setup() {
  const db = createDb();
  const baseId = [...db.bases.keys()][0]!;
  const key = 'mtk_test';
  db.mcpKeys.set('test', {
    id: 'test', baseId, name: '测试', scopes: ['read', 'write'], userId: 'u-owner',
    userName: 'owner', createdAt: new Date().toISOString(), lastUsedAt: null,
    expiresAt: new Date(Date.now() + 60_000).toISOString(), revokedAt: null, token: key,
  });
  const router = new Router();
  registerMcpRoutes(router, db);
  const route = router.resolve('POST', '/mcp');
  if (!('route' in route)) throw new Error('MCP 路由不存在');
  const handler = route.route.handler;
  async function rpc(body: object, headers: Record<string, string> = {}) {
    let response = '';
    const req = { headers: { 'x-api-key': key, ...headers } } as unknown as IncomingMessage;
    const res = { setHeader() {}, end(text: string) { response = text; } } as unknown as ServerResponse;
    await handler(req, res, {}, new URLSearchParams(), body);
    return JSON.parse(response) as { result: { isError: boolean; structuredContent: unknown; tools?: { name: string }[] }; error?: { code: string } };
  }
  async function call<T>(name: string, args: object) {
    const reply = await rpc({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } });
    return reply.result as { isError: boolean; structuredContent: T };
  }
  return { db, router, baseId, rpc, call };
}

describe('MCP 结构与派生值 mock', () => {
  it('校验参数、复用视图并按名称返回选项', async () => {
    const { db, call, rpc } = setup();
    type Schema = { table: { id: string }; fields: Field[]; views: { id: string }[] };
    const table = await call<Schema>('createTable', { name: '筛选测试', fields: [
      { name: '金额', type: 'number' }, { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待办' }] } },
    ] });
    const { id } = table.structuredContent.table;
    const amount = table.structuredContent.fields.find((f) => f.name === '金额')!.id;
    await call('createRecords', { table: id, records: [{ 标题: '甲', 金额: 30, 状态: '待办' }, { 标题: '乙', 金额: 5 }] });
    const view = db.views.get(table.structuredContent.views[0]!.id)!;
    view.config.filter = { conj: 'and', children: [{ fieldId: amount, op: 'gte', value: 20 }] };
    const found = await call<{ records: { fields: Record<string, unknown> }[] }>('queryRecords', { table: id, view: view.id, fields: ['状态'], valueFormat: 'names' });
    expect(found.structuredContent.records.map((r) => r.fields)).toEqual([{ 状态: '待办' }]);
    expect((await call('countRecords', { table: id, view: view.id, filter: [{ field: '金额', op: 'lt', value: 10 }] })).structuredContent).toEqual({ count: 0 });
    expect((await call('queryRecords', { table: id, filter: {} })).isError).toBe(true);
    expect((await call('queryRecords', { table: id, filer: [] })).isError).toBe(true);
    const meta = { 'io.modelcontextprotocol/protocolVersion': '2026-07-28', 'io.modelcontextprotocol/clientCapabilities': {} };
    const discovery = await rpc({ jsonrpc: '2.0', id: 1, method: 'server/discover', params: { _meta: meta } },
      { 'mcp-protocol-version': '2026-07-28', 'mcp-method': 'server/discover' });
    expect(discovery.result).toMatchObject({ resultType: 'complete', supportedVersions: ['2026-07-28', '2025-11-25', '2025-06-18'] });
    db.mcpKeys.get('test')!.scopes = ['read'];
    const list = await rpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' });
    expect(list.result.tools).toHaveLength(8);
  });

  it('创建和修改结构，返回关联配置和实时汇总', async () => {
    const { rpc, call } = setup();
    const listed = await rpc({ jsonrpc: '2.0', id: 1, method: 'tools/list' });
    expect(listed.result.tools?.map((t) => t.name)).toContain('updateField');
    type Schema = { table: { id: string; name: string }; fields: Field[] };
    const customer = await call<Schema>('createTable', { name: '客户表', fields: [{ name: '额度', type: 'number' }] });
    expect(customer.isError).toBe(false);
    const table = customer.structuredContent.table.id;
    const amount = customer.structuredContent.fields.find((f) => f.name === '额度')!.id;
    expect((await call('updateTable', { table, changes: { name: '客户' } })).isError).toBe(false);
    const extra = await call<{ field: Field }>('createField', { table, field: { name: '备注', type: 'longText' } });
    expect((await call('updateField', { table, field: extra.structuredContent.field.id, changes: { name: '说明' } })).isError).toBe(false);
    const invalid = await call('updateField', { table, field: extra.structuredContent.field.id, changes: { name: '错误名称', options: { precision: 9 } } });
    expect(invalid.isError).toBe(true);
    const unchanged = await call<Schema>('getTableSchema', { table });
    expect(unchanged.structuredContent.fields.find((f) => f.id === extra.structuredContent.field.id)?.name).toBe('说明');
    const source = await call<Schema>('createTable', { name: '订单' });
    const sourceId = source.structuredContent.table.id;
    const link = await call<{ field: Field }>('createField', { table: sourceId, field: { name: '客户', type: 'link', options: { tableId: table } } });
    const rollup = await call<{ field: Field }>('createField', { table: sourceId, field: {
      name: '客户额度', type: 'rollup', options: { linkFieldId: link.structuredContent.field.id, targetFieldId: amount, agg: 'sum' },
    } });
    expect(rollup.isError).toBe(false);
    const created = await call<{ created: { id: string }[] }>('createRecords', { table, records: [{ 标题: '甲', 额度: 42 }] });
    const id = created.structuredContent.created[0]!.id;
    const batch = await call<{ created: { id: string }[]; errors: { reason: string }[] }>('createRecords', {
      table: sourceId, records: [{ 标题: '订单一', 客户: [id] }, { 不存在: 1 }],
    });
    expect(batch.structuredContent.errors[0]?.reason).toBe('field_unknown');
    const record = await call<{ record: { fields: Record<string, unknown> } }>('getRecord', { table: sourceId, recordId: batch.structuredContent.created[0]!.id });
    expect(record.structuredContent.record.fields['客户额度']).toBe(42);
    const aggregate = await call<{ groups: { values: Record<string, unknown> }[] }>('aggregate', { table: sourceId, aggregates: [{ field: '客户额度', fn: 'sum' }] });
    expect(aggregate.structuredContent.groups[0]?.values['客户额度#sum']).toBe(42);
  });

  it('角色降级后禁止结构写入，移出空间后 key 失效', async () => {
    const { db, rpc, call } = setup();
    db.auth.members.get('u-owner')!.role = 'viewer';
    const denied = await call<{ code: string }>('createTable', { name: '拒绝' });
    expect(denied.isError).toBe(true);
    expect(denied.structuredContent.code).toBe('FORBIDDEN');
    expect((await call('listTables', {})).isError).toBe(false);
    db.auth.members.delete('u-owner');
    const response = await rpc({ jsonrpc: '2.0', id: 1, method: 'ping' });
    expect(response.error?.code).toBe('MCP_KEY_INVALID');
  });

  it('创建 key 使用当前编辑者身份并限制只读成员', async () => {
    const { db, router, baseId } = setup();
    const user = { id: 'u-editor', name: '编辑者', email: null, password: null, createdAt: new Date().toISOString() };
    db.auth.users.set(user.id, user);
    db.auth.members.set(user.id, { role: 'editor', joinedAt: user.createdAt });
    const route = router.resolve('POST', `/bases/${baseId}/mcp-keys`);
    if (!('route' in route)) throw new Error('key 路由不存在');
    const req = { user, headers: {} } as unknown as IncomingMessage;
    let response = '';
    const res = { setHeader() {}, end(text: string) { response = text; } } as unknown as ServerResponse;
    const body = { name: '编辑者 key', scopes: ['read', 'write'], expiresAt: new Date(Date.now() + 60_000).toISOString() };
    await route.route.handler(req, res, route.params, new URLSearchParams(), body);
    expect(JSON.parse(response).createdBy.id).toBe(user.id);
    db.auth.members.get(user.id)!.role = 'viewer';
    await expect(route.route.handler(req, res, route.params, new URLSearchParams(), body)).rejects.toMatchObject({ code: 'FORBIDDEN' });
  });
});

it('密钥最近调用只含本密钥最近 20 次工具调用度量，错误响应与参数均不泄露', async () => {
  const { db, router, rpc, call } = setup();
  db.mcpKeys.set('other', { ...db.mcpKeys.get('test')!, id: 'other', token: 'other' });
  async function calls(id = 'test') {
    const route = router.resolve('GET', '/mcp-keys/' + id + '/calls');
    if (!('route' in route)) throw new Error('找不到调用记录路由');
    let response = '';
    const res = { setHeader() {}, end(text: string) { response = text; } } as unknown as ServerResponse;
    await route.route.handler({} as IncomingMessage, res, route.params, new URLSearchParams(), null);
    return (JSON.parse(response) as { items: import('@/api/mcp').McpKeyCall[] }).items;
  }
  await rpc({ jsonrpc: '2.0', id: 1, method: 'tools/list' });
  expect(await calls()).toEqual([]);
  for (let i = 0; i < 20; i++) await call('listTables', {});
  const secret = '内部测试数据';
  await call('createTable', { name: secret });
  db.mcpKeys.get('test')!.scopes = ['read'];
  await call('createTable', { name: secret });
  const recent = await calls();
  expect(recent).toHaveLength(20);
  expect(recent[0]).toMatchObject({ status: 'error', tool: 'createTable', code: 'FORBIDDEN' });
  expect(recent[1]).toMatchObject({ status: 'success', tool: 'createTable' });
  expect(recent[1]!.resultBytes).toBeGreaterThan(0);
  expect(JSON.stringify(recent)).not.toContain(secret);
  expect(await calls('other')).toEqual([]);
  db.auth.members.get('u-owner')!.role = 'viewer';
  await expect(calls()).rejects.toMatchObject({ status: 403 });
});
