import type { IncomingMessage, ServerResponse } from 'node:http';
import { createHmac } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { createDb } from '../../../mock/db';
import { registerAutomationRoutes } from '../../../mock/handlers-automations';
import { registerWebhookRoutes } from '../../../mock/handlers-webhooks';
import { registerHookRoutes } from '../../../mock/handlers-hooks';
import { identity } from '../../../mock/permissions';
import { Router } from '../../../mock/router';
import { sendError } from '../../../mock/util';

type Reply = { status: number; body: any };

/** 走一遍 mock：建自动化（收到 Webhook）→ 发布 → 生成端点 → 投递 / 去重 / 轮换 / 停用 → 签名模式 */
function setup() {
  const db = createDb();
  const router = new Router();
  registerAutomationRoutes(router, db);
  registerHookRoutes(router, db);
  const ownerId = [...db.auth.members.entries()].find(([, m]) => m.role === 'owner')![0];
  // 「任务」表只有标题必填（状态有默认值），适合验证建记录
  const table = [...db.tables.values()].find((t) => t.name === '任务' && !db.deleted.has(t.id))!;
  const fields = [...db.fields.values()].filter((f) => f.tableId === table.id && !db.deleted.has(f.id));
  const primary = fields.find((f) => f.isPrimary)!;
  const amount = fields.find((f) => f.name === '备注')!;
  async function call(method: string, path: string, body: unknown = undefined, headers: Record<string, string> = {}, as: string | null = null): Promise<Reply> {
    const resolved = router.resolve(method, path);
    if (!('route' in resolved)) throw new Error(`${method} ${path} 没有路由`);
    let status = 0;
    let response = '';
    const req = { headers } as unknown as IncomingMessage;
    const res = {
      setHeader() {},
      statusCode: 0,
      end(text: string) {
        response = text;
        status = res.statusCode;
      },
    };
    const resHttp = res as unknown as ServerResponse;
    const run = async () => {
      try {
        await resolved.route.handler(req, resHttp, resolved.params, new URLSearchParams(), body);
      } catch (err) {
        sendError(resHttp, err);
      }
    };
    if (as) await identity.run(as, run);
    else await identity.run('', run);
    return { status, body: response ? JSON.parse(response) : null };
  }
  const owner = (method: string, path: string, body?: unknown) => call(method, path, body, {}, ownerId);
  const config = { fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', required: false, maxLength: 50 }], retentionDays: 7 };
  async function webhookAutomation(name = '入账') {
    const created = await owner('POST', `/bases/${table.baseId}/automations`, {
      tableId: table.id, name, trigger: { type: 'webhook_received', config },
      steps: [{ key: 'c', type: 'create_record', config: { tableId: table.id, fields: { [primary.id]: '{{trigger.body.memo}}', [amount.id]: '入账 {{trigger.body.amount}} 元' } } },
        { key: 'n', type: 'send_notification', config: { to: { kind: 'base' }, title: '入账 {{trigger.body.amount}}' } }],
    });
    if (created.status !== 201) throw new Error(JSON.stringify(created));
    const id = created.body.id as string;
    await owner('POST', `/automations/${id}/publish`, {});
    await owner('PATCH', `/automations/${id}`, { active: true });
    return id;
  }
  return { db, router, ownerId, table, primary, amount, owner, call, webhookAutomation };
}

const signed = (secret: string, ts: number, event: string, raw: string) => ({
  'x-mt-timestamp': String(ts),
  'x-mt-event-id': event,
  'x-mt-signature': `sha256=${createHmac('sha256', secret).update(`${ts}\n${event}\n${raw}`).digest('hex')}`,
});

describe('入站 Webhook mock 与合同一致（API-M12）', () => {
  it('管理：未发布 409、非 webhook 触发器 400、凭据单次返回、轮换与停用', async () => {
    const s = setup();
    const id = await s.webhookAutomation();
    const other = await s.owner('POST', `/bases/${s.table.baseId}/automations`, { tableId: s.table.id, name: '手动', trigger: { type: 'manual', config: {} }, steps: [{ key: 'n', type: 'send_notification', config: { to: { kind: 'base' }, title: 'x' } }] });
    expect((await s.owner('POST', `/automations/${other.body.id}/hook-endpoint`, { mode: 'bearer' })).body.error.code).toBe('AUTOMATION_NOT_PUBLISHED');
    await s.owner('POST', `/automations/${other.body.id}/publish`, {});
    const wrongTrigger = await s.owner('POST', `/automations/${other.body.id}/hook-endpoint`, { mode: 'bearer' });
    expect(wrongTrigger.status).toBe(400);
    expect(wrongTrigger.body.error.details.field).toBe('trigger');
    expect((await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'token' })).body.error.details.field).toBe('mode');
    // 没登录：路由层就拒（真实后端 401，mock 的 requireEditor 403）
    expect([401, 403]).toContain((await s.call('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' })).status);

    const created = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' });
    expect(created.status).toBe(201);
    expect(created.body.credential).toMatch(/^mthk_[A-Za-z0-9_-]{43}$/);
    expect(created.body).toMatchObject({ status: 'enabled', version: 1, mode: 'bearer', retentionDays: 7, path: `/api/v1/public/hooks/${created.body.endpointId}` });
    expect(created.body.fields.map((f: { name: string }) => f.name)).toEqual(['amount', 'memo']);
    const meta = await s.owner('GET', `/automations/${id}/hook-endpoint`);
    expect(meta.body.credential).toBeUndefined();
    expect(meta.body.endpointId).toBe(created.body.endpointId);
    expect((await s.owner('GET', `/automations/${other.body.id}/hook-endpoint`)).status).toBe(404);

    const rotated = await s.owner('POST', `/automations/${id}/hook-endpoint/rotate`);
    expect(rotated.status).toBe(201);
    expect(rotated.body).toMatchObject({ endpointId: created.body.endpointId, version: 2 });
    expect(rotated.body.credential).not.toBe(created.body.credential);
    // 再生成一次 = 换模式 / 换凭据、版本 +1，端点 id 不变
    const again = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' });
    expect(again.body).toMatchObject({ endpointId: created.body.endpointId, version: 3 });
  });

  it('Bearer 投递：缺凭据 401、未知端点 404、字段校验 400、去重 202 / 409、过大 413、停用后 401', async () => {
    const s = setup();
    const id = await s.webhookAutomation();
    const created = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' });
    const path = `/public/hooks/${created.body.endpointId}`;
    const auth = { authorization: `Bearer ${created.body.credential}` };
    const event = { eventId: 'evt-1', amount: 38.5, memo: '打车' };

    expect((await s.call('POST', path, event)).body.error.code).toBe('HOOK_CREDENTIAL_INVALID');
    expect((await s.call('POST', path, event, { authorization: 'Bearer mthk_nope' })).body.error.details.reason).toBe('mismatch');
    // 不认个人令牌 / Cookie
    expect((await s.call('POST', path, event, { authorization: 'Bearer mt_x', cookie: 'sid=1' }, s.ownerId)).body.error.code).toBe('HOOK_CREDENTIAL_INVALID');
    expect((await s.call('POST', '/public/hooks/00000000-0000-4000-8000-000000000000', event, auth)).status).toBe(404);

    const bad = await s.call('POST', path, { eventId: 'evt-2', amount: { v: 1 }, memo: 'x' }, auth);
    expect(bad.status).toBe(400);
    expect(bad.body.error.details.field).toBe('body.amount');
    expect((await s.call('POST', path, { eventId: 'evt-2', amount: 1, extra: 1 }, auth)).body.error.details.field).toBe('body.extra');
    expect((await s.call('POST', path, { amount: 1 }, auth)).body.error.details.field).toBe('body.eventId');
    expect((await s.call('POST', path, { eventId: 'evt-2' }, auth)).body.error.details.field).toBe('body.amount');
    expect((await s.call('POST', path, { eventId: 'evt-2', amount: 1, memo: 'x'.repeat(51) }, auth)).status).toBe(400);
    const big = await s.call('POST', path, { eventId: 'evt-big', amount: 1, memo: 'x'.repeat(70_000) }, auth);
    expect(big.status).toBe(413);

    const first = await s.call('POST', path, event, auth);
    expect(first.status).toBe(202);
    expect(first.body.duplicate).toBe(false);
    expect(typeof first.body.receipt).toBe('string');
    expect(first.body).not.toHaveProperty('runId');
    const again = await s.call('POST', path, { ...event }, auth);
    expect(again.body).toEqual({ receipt: first.body.receipt, duplicate: true });
    const conflict = await s.call('POST', path, { ...event, amount: 40 }, auth);
    expect(conflict.status).toBe(409);
    expect(conflict.body.error.code).toBe('HOOK_EVENT_CONFLICT');

    // 自动化停用 → 403；重新启用后继续
    await s.owner('PATCH', `/automations/${id}`, { active: false });
    expect((await s.call('POST', path, { eventId: 'evt-3', amount: 1 }, auth)).body.error.code).toBe('HOOK_CLOSED');
    await s.owner('PATCH', `/automations/${id}`, { active: true });
    expect((await s.call('POST', path, { eventId: 'evt-3', amount: 1, memo: '饭' }, auth)).status).toBe(202);

    // 轮换后旧凭据失效；停用后凭据作废（401）、轮换 403、再生成重新启用
    const rotated = await s.owner('POST', `/automations/${id}/hook-endpoint/rotate`);
    expect((await s.call('POST', path, { eventId: 'evt-4', amount: 1 }, auth)).status).toBe(401);
    expect((await s.owner('DELETE', `/automations/${id}/hook-endpoint`)).status).toBe(204);
    expect((await s.owner('DELETE', `/automations/${id}/hook-endpoint`)).status).toBe(204);
    expect((await s.call('POST', path, { eventId: 'evt-4', amount: 1 }, { authorization: `Bearer ${rotated.body.credential}` })).status).toBe(401);
    expect((await s.owner('POST', `/automations/${id}/hook-endpoint/rotate`)).body.error.code).toBe('HOOK_CLOSED');
    expect((await s.owner('GET', `/automations/${id}/hook-endpoint`)).body.status).toBe('disabled');
    const revived = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' });
    expect(revived.body).toMatchObject({ endpointId: created.body.endpointId, status: 'enabled', version: 3 });

    // 受理的运行会跑：模板从 trigger.body 取值（两个成功受理的事件 evt-1 / evt-3）
    await new Promise((r) => setTimeout(r, 600));
    const { automationStoreOf } = await import('../../../mock/handlers-automations');
    const runs = [...automationStoreOf(s.db).runs.values()] as { automationId: string; status: string; trigger: { type: string } }[];
    const mine = runs.filter((r) => r.automationId === id);
    expect(mine.map((r) => r.status)).toEqual(['success', 'success']);
    expect(mine.every((r) => r.trigger.type === 'webhook_received')).toBe(true);
    // 建出来的记录：标题 = memo，备注里的 amount 来自 trigger.body
    const rows = [...s.db.records.values()].filter((r) => r.tableId === s.table.id && typeof r.data[s.amount.id] === 'string' && (r.data[s.amount.id] as string).startsWith('入账 '));
    expect(rows.map((r) => [r.data[s.primary.id], r.data[s.amount.id]]).sort()).toEqual([['打车', '入账 38.5 元'], ['饭', '入账 1 元']]);
  });

  it('签名模式：HMAC 输入 = 时间戳⏎事件号⏎正文；过期 / 改文 / 事件号不符 / 缺头都 401', async () => {
    const s = setup();
    const id = await s.webhookAutomation('签名入账');
    const created = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'signature' });
    const secret = created.body.credential as string;
    expect(secret).toMatch(/^[A-Za-z0-9_-]{43}$/);
    const path = `/public/hooks/${created.body.endpointId}`;
    const body = { eventId: 'sig-1', amount: 12, memo: '午饭' };
    const raw = JSON.stringify(body);
    const ts = Math.floor(Date.now() / 1000);

    expect((await s.call('POST', path, body)).body.error.details.reason).toBe('missing');
    expect((await s.call('POST', path, body, signed(secret, ts - 400, 'sig-1', raw))).body.error.details.reason).toBe('timestamp_expired');
    expect((await s.call('POST', path, body, signed(secret, ts, 'sig-1', raw.replace('12', '13')))).body.error.details.reason).toBe('mismatch');
    expect((await s.call('POST', path, body, signed(secret, ts, 'sig-other', raw))).body.error.details.reason).toBe('event_mismatch');
    // Bearer 令牌对签名端点没用（不降级）
    expect((await s.call('POST', path, body, { authorization: `Bearer ${secret}` })).status).toBe(401);
    const ok = await s.call('POST', path, body, signed(secret, ts, 'sig-1', raw));
    expect(ok.status).toBe(202);
    expect((await s.call('POST', path, body, signed(secret, ts, 'sig-1', raw))).body.duplicate).toBe(true);
  });

  it('限流：同一端点一分钟超过 120 次 → 429', async () => {
    const s = setup();
    const id = await s.webhookAutomation('限流');
    const created = await s.owner('POST', `/automations/${id}/hook-endpoint`, { mode: 'bearer' });
    const path = `/public/hooks/${created.body.endpointId}`;
    const auth = { authorization: `Bearer ${created.body.credential}` };
    let last = 0;
    for (let i = 0; i < 121; i += 1) last = (await s.call('POST', path, { eventId: `r-${i}`, amount: i }, auth)).status;
    expect(last).toBe(429);
  });
});
it('出站 Webhook 删除监听字段后仍能单独停用，修复前不能启用或留下半次修改', async () => {
  const { db, router, table, amount, primary, owner } = setup();
  registerWebhookRoutes(router, db);
  const created = await owner('POST', `/tables/${table.id}/webhooks`, {
    name: '通知', url: 'https://example.com/h', fieldIds: [amount.id],
  });
  expect(created.status).toBe(201);
  const path = `/webhooks/${created.body.id}`;
  db.deleted.add(amount.id);
  expect((await owner('PATCH', path, { name: '不应修改', active: false })).status).toBe(400);
  expect((await owner('PATCH', path, { active: false })).body).toMatchObject({ active: false, name: '通知' });
  expect((await owner('PATCH', path, { active: true })).status).toBe(400);
  expect((await owner('PATCH', path, { active: true, fieldIds: [primary.id] })).body.active).toBe(true);
});
