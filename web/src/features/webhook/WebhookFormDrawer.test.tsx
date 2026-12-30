import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import type { Table } from '@/api/types';
import { createWebhook, type Webhook } from '@/api/webhooks';
import { WebhookFormDrawer } from './WebhookFormDrawer';

vi.mock('@/api/webhooks', () => ({ createWebhook: vi.fn() }));
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it('名称框连续回车和点击只创建一次 Webhook，失败释放提交锁', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  let fail!: (e: Error) => void;
  vi.mocked(createWebhook).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockResolvedValueOnce({ id: 'w' } as Webhook);
  const close = vi.fn();
  const table = { id: 't', fields: [] } as unknown as Table;
  render(<App><WebhookFormDrawer open table={table} webhook={null} onSaved={async () => {}} onClose={close} /></App>);
  const input = screen.getByPlaceholderText('例如：订单通知到群机器人');
  const button = screen.getByText('创建 Webhook');
  fireEvent.change(input, { target: { value: '通知' } });
  fireEvent.change(screen.getByPlaceholderText('https://example.com/webhook'), { target: { value: 'https://example.test/hook' } });
  act(() => {
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.click(button);
  });
  expect(createWebhook).toHaveBeenCalledOnce();
  await act(async () => fail(new Error('稍后再试')));
  expect(close).not.toHaveBeenCalled();
  act(() => {
    fireEvent.click(button);
    fireEvent.click(button);
  });
  await waitFor(() => expect(close).toHaveBeenCalledOnce());
  expect(createWebhook).toHaveBeenCalledTimes(2);
});
