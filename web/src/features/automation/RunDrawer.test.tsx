import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import type { NotificationDeliveryStatus } from '@/api/automations';
import type { Run } from '@/api';
import { RunDrawer } from './RunDrawer';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const run: Run = {
  id: 'run-1', automationId: 'auto-1', status: 'success',
  trigger: { type: 'manual', recordId: null, fieldId: null, time: null, date: null, viewId: null, manual: true },
  steps: [], error: null, createdAt: '2026-12-24T08:00:00Z', startedAt: '2026-12-24T08:00:00Z', finishedAt: '2026-12-24T08:00:01Z',
};

const failedDelivery: NotificationDeliveryStatus = {
  id: 'delivery-1', stepPath: 'notify', channel: 'email', recipientKey: 'user-1', status: 'failed',
  attempts: 5, error: 'SMTP 连接超时', createdAt: '2026-12-24T08:00:00Z', finishedAt: '2026-12-24T08:00:10Z',
};

function jsonResponse(value: unknown, status = 200): Response {
  return {
    status, ok: status >= 200 && status < 300,
    headers: { get: () => null },
    text: async () => JSON.stringify(value),
  } as unknown as Response;
}

describe('运行详情中的单项通知重试', () => {
  it('只将失败投递重新排队并刷新该运行的状态', async () => {
    let delivery: NotificationDeliveryStatus = { ...failedDelivery };
    const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/runs?')) return jsonResponse({ runs: [run], nextCursor: null });
      if (url.endsWith('/deliveries/delivery-1/retry') && init?.method === 'POST') {
        delivery = { ...delivery, status: 'queued', attempts: 0, error: null, finishedAt: null };
        return jsonResponse({ deliveryId: delivery.id }, 202);
      }
      if (url.endsWith('/deliveries')) return jsonResponse([delivery]);
      throw new Error(`unexpected request ${init?.method} ${url}`);
    });
    vi.stubGlobal('fetch', fetcher);

    render(<App><RunDrawer automationId="auto-1" open watchId={null} onClose={() => {}} /></App>);

    const runRow = await waitFor(() => {
      const button = document.querySelector('[data-run-id="run-1"] > button');
      if (!button) throw new Error('run row is not rendered yet');
      return button;
    });
    fireEvent.click(runRow);
    const retry = await screen.findByRole('button', { name: '重试投递' });
    fireEvent.click(retry);

    await waitFor(() => expect(fetcher).toHaveBeenCalledWith(
      '/api/v1/automations/auto-1/runs/run-1/deliveries/delivery-1/retry',
      expect.objectContaining({ method: 'POST' }),
    ));
    await waitFor(() => expect(screen.getByText('排队中')).toBeTruthy());
    expect(screen.queryByRole('button', { name: '重试投递' })).toBeNull();
  });
});

it('读取子运行状态后打开指定的子运行', async () => {
  const parent = { ...run, steps: [{
    key: 'child', name: '调用子规则', type: 'run_automation', status: 'success', ms: 5,
    detail: { childRunId: 'child-run', automationId: 'child-rule' },
  }] };
  const fetcher = vi.fn(async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes('/runs?')) return jsonResponse({ runs: [parent], nextCursor: null });
    if (url.endsWith('/automations/child-rule/runs/child-run')) return jsonResponse({ ...run, status: 'failed' });
    if (url.endsWith('/deliveries')) return jsonResponse([]);
    throw new Error(`unexpected request ${url}`);
  });
  vi.stubGlobal('fetch', fetcher);
  const open = vi.fn();
  render(<App><RunDrawer automationId="auto-1" open watchId={null} onClose={() => {}} onOpenChild={open} /></App>);
  fireEvent.click(await screen.findByRole('button', { name: /手动/ }));
  expect(screen.getByText('已提交')).toBeTruthy();
  fireEvent.click(await screen.findByRole('button', { name: '查看子运行（失败）' }));
  expect(open).toHaveBeenCalledWith('child-rule', 'child-run');
});
