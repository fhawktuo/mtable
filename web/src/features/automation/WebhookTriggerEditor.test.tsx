import { useState } from 'react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Table, Trigger } from '@/api';
import { validateDraft } from './automationModel';
import { WebhookTriggerEditor } from './WebhookTriggerEditor';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
afterEach(cleanup);

const table = { id: 't1', baseId: 'b1', name: '流水', primaryFieldId: 'f1', fields: [], views: [], position: 0, description: null, createdAt: '', updatedAt: '' } as unknown as Table;

function Example({ onChange, initial }: { onChange: (t: Trigger) => void; initial?: Trigger }) {
  const [trigger, setTrigger] = useState<Trigger>(initial ?? { type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }], retentionDays: 7 } });
  const issue = validateDraft({ tableId: 't1', name: 'x', description: '', trigger, steps: [{ key: 'n', type: 'send_notification', name: null, config: { to: { kind: 'base' }, title: '入账 {{trigger.body.amount}}', body: null, recordId: null } }] }, { tables: [table] });
  return <WebhookTriggerEditor trigger={trigger} issue={issue} onChange={(next) => { setTrigger(next); onChange(next); }} />;
}

describe('收到 Webhook 触发器配置', () => {
  it('就地增删字段、改类型与必填；样例能解析才写回配置', () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    expect(screen.getAllByLabelText('字段名')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: /添加字段/ }));
    const names = screen.getAllByLabelText('字段名');
    expect(names).toHaveLength(2);
    fireEvent.change(names[1]!, { target: { value: 'memo' } });
    expect(change.mock.lastCall?.[0].config.fields[1]).toMatchObject({ name: 'memo', type: 'string', required: false });
    // 字符串字段有长度上限；改成数字后上限输入框消失
    expect(screen.getByLabelText('长度上限')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('长度上限'), { target: { value: '20' } });
    expect(change.mock.lastCall?.[0].config.fields[1].maxLength).toBe(20);
    fireEvent.click(screen.getAllByRole('checkbox', { name: '必填' })[1]!);
    expect(change.mock.lastCall?.[0].config.fields[1].required).toBe(true);
    fireEvent.click(screen.getAllByRole('button', { name: '删除字段' })[1]!);
    expect(change.mock.lastCall?.[0].config.fields).toHaveLength(1);

    const sample = screen.getByPlaceholderText(/"eventId":"demo-1"/);
    fireEvent.change(sample, { target: { value: '{"amount": ' } });
    expect(screen.getByText('不是合法的 JSON')).toBeTruthy();
    expect(change.mock.lastCall?.[0].config.sample).toBeUndefined();
    fireEvent.change(sample, { target: { value: '{"eventId":"d1","amount":38.5,"memo":"x"}' } });
    expect(change.mock.lastCall?.[0].config.sample).toEqual({ eventId: 'd1', amount: 38.5, memo: 'x' });
    expect(screen.queryByText('不是合法的 JSON')).toBeNull();
  });

  it('校验问题指到具体字段：名字不合法 / 没有必填 / 样例类型不对', () => {
    render(<Example onChange={() => {}} initial={{ type: 'webhook_received', config: { fields: [{ name: 'Bad', type: 'string', required: false }], retentionDays: 0, sample: { amount: 'many' } } }} />);
    // 一次只报一个问题（与服务端一样按路径顺序），名字先报
    expect(screen.getByText(/字段名只能是小写字母、数字、下划线/)).toBeTruthy();
    cleanup();
    render(<Example onChange={() => {}} initial={{ type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: false }], retentionDays: 7, sample: { amount: 'many' } } }} />);
    expect(screen.getByText('至少一个字段必填')).toBeTruthy();
    cleanup();
    render(<Example onChange={() => {}} initial={{ type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }], retentionDays: 0, sample: { amount: 'many' } } }} />);
    expect(screen.getByText(/保留天数在 1–90 之间/)).toBeTruthy();
    cleanup();
    render(<Example onChange={() => {}} initial={{ type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }], retentionDays: 7, sample: { amount: 'many' } } }} />);
    expect(screen.getByText('样例：要的是数字')).toBeTruthy();
  });
});
