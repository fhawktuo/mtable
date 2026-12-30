import { describe, expect, it } from 'vitest';
import type { Webhook, WebhookDelivery } from '@/api/webhooks';
import {
  createInput, deliverySummary, draftFromWebhook, emptyDraft, parseHeaderText, patchInput, prettyJson, scanTemplate, unknownPlaceholders, validateDraft,
} from './webhookModel';

const hook = (over: Partial<Webhook> = {}): Webhook => ({
  id: 'w1', tableId: 't1', name: '通知', ops: ['insert'], fieldIds: null, url: 'https://example.com/hook', method: 'POST', headers: {},
  bodyTemplate: null, hasSecret: false, retries: 3, active: true, createdAt: '', updatedAt: '', ...over,
});

const delivery = (over: Partial<WebhookDelivery> = {}): WebhookDelivery => ({
  id: 'd1', webhookId: 'w1', eventId: null, recordId: null, op: 'insert', status: 'success', attempts: 1,
  request: { method: 'POST', url: 'https://example.com/hook', headers: {}, body: '{}' }, responseStatus: 200, responseBody: null,
  error: null, ms: 128, createdAt: '', ...over,
});

describe('webhookModel', () => {
  it('scanTemplate：名字去空白，配对 / 不嵌套 / 不为空', () => {
    expect(scanTemplate('a {{ x }} b {{recordId}}')).toEqual({ names: ['x', 'recordId'], error: null });
    expect(scanTemplate('{{a{{b}}').error).toMatch(/嵌套/);
    expect(scanTemplate('{{a').error).toMatch(/配对/);
    expect(scanTemplate('{{}}').error).toMatch(/空的/);
  });

  it('unknownPlaceholders：内置与字段 id 不算未知，去重', () => {
    expect(unknownPlaceholders(['a', 'recordId', 'b', 'a', 'event.op'], ['a'])).toEqual(['b']);
  });

  it('parseHeaderText：一行一个，空行忽略，大小写不敏感查重', () => {
    expect(parseHeaderText('Authorization: Bearer x\n\nX-Name: v')).toEqual({ headers: { Authorization: 'Bearer x', 'X-Name': 'v' }, error: null });
    expect(parseHeaderText('NoColon').error).toMatch(/第 1 行/);
    expect(parseHeaderText('a: 1\nA: 2').error).toMatch(/重复/);
    expect(parseHeaderText('X-Mt-Delivery: 1').error).toMatch(/X-Mt-\*/);
    expect(parseHeaderText(Array.from({ length: 21 }, (_, i) => `h${i}: v`).join('\n')).error).toMatch(/最多 20/);
  });

  it('patchInput：没改的键不发；清空白名单与模板发 null；密钥三态', () => {
    const orig = hook({ ops: ['insert', 'update'], fieldIds: ['f1'], bodyTemplate: 'x', hasSecret: true, headers: { Authorization: 'a' } });
    expect(patchInput(draftFromWebhook(orig), orig)).toEqual({});

    // ops 只是换了顺序，不算改动
    const reordered = { ...draftFromWebhook(orig), ops: ['update' as const, 'insert' as const] };
    expect(patchInput(reordered, orig)).toEqual({});

    const cleared = draftFromWebhook(orig);
    cleared.fieldIds = [];
    cleared.bodyTemplate = '';
    expect(patchInput(cleared, orig)).toEqual({ fieldIds: null, bodyTemplate: null });

    const secretBlank = draftFromWebhook(orig);
    secretBlank.secret = '';
    expect(patchInput(secretBlank, orig).secret).toBeUndefined();
    expect(patchInput({ ...secretBlank, clearSecret: true }, orig).secret).toBe('');
    expect(patchInput({ ...secretBlank, secret: 'new' }, orig).secret).toBe('new');

    const headerChanged = draftFromWebhook(orig);
    headerChanged.headersText = 'authorization: b';
    expect(patchInput(headerChanged, orig).headers).toEqual({ authorization: 'b' });
  });

  it('validateDraft 与 createInput', () => {
    expect(validateDraft(emptyDraft())?.field).toBe('name');
    expect(validateDraft({ ...emptyDraft(), name: 'a', url: 'ftp://x' })?.field).toBe('url');
    expect(validateDraft({ ...emptyDraft(), name: 'a', url: 'https://x.dev/h' })).toBeNull();

    const d = { ...emptyDraft(), name: ' a ', url: ' https://x.dev/h ', headersText: 'Authorization: b', fieldIds: [], bodyTemplate: '' };
    expect(createInput(d)).toEqual({ name: 'a', ops: ['insert', 'update'], url: 'https://x.dev/h', method: 'POST', retries: 3, active: true, headers: { Authorization: 'b' } });
  });

  it('deliverySummary 与 prettyJson', () => {
    expect(deliverySummary(delivery(), 3)).toBe('POST 200 · 128 ms');
    expect(deliverySummary(delivery({ status: 'failed', error: '连接超时' }), 3)).toBe('连接超时');
    expect(deliverySummary(delivery({ status: 'pending', attempts: 2 }), 3)).toBe('第 2/4 次，等待重试');
    expect(prettyJson('{"a":1}')).toBe('{\n  "a": 1\n}');
    expect(prettyJson('x')).toBeNull();
    expect(prettyJson('')).toBeNull();
  });
});
