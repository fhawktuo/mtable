import { App as AntApp } from 'antd';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Automation, HookEndpointCreated, HookEndpointInfo } from '@/api';
import { ApiError } from '@/api/client';
import { createHookEndpoint, disableHookEndpoint, getHookEndpoint, rotateHookEndpoint } from '@/api/hookEndpoints';
import { HookEndpointModal, hookSnippet } from './HookEndpointModal';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/hookEndpoints', async (orig) => ({
  ...(await orig<typeof import('@/api/hookEndpoints')>()),
  createHookEndpoint: vi.fn(),
  getHookEndpoint: vi.fn(),
  rotateHookEndpoint: vi.fn(),
  disableHookEndpoint: vi.fn(),
}));

const automation = (over: Partial<Automation> = {}): Automation => ({
  id: 'a1', baseId: 'b1', tableId: 't1', name: '入账', description: null,
  trigger: { type: 'webhook_received', config: { fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', required: false, maxLength: 50 }], retentionDays: 7 } },
  steps: [], graph: null, active: true, publishedAt: '2026-12-24T08:00:00Z', hasDraft: false, lastRunAt: null, lastRunStatus: null, nextRunAt: null,
  createdAt: '2026-12-24T08:00:00Z', updatedAt: '2026-12-24T08:00:00Z', ...over,
});

const info = (over: Partial<HookEndpointInfo> = {}): HookEndpointInfo => ({
  endpointId: 'e1', automationId: 'a1', mode: 'bearer', status: 'enabled', version: 1,
  fields: [{ name: 'amount', type: 'number', required: true }, { name: 'memo', type: 'string', required: false }], retentionDays: 7,
  path: '/api/v1/public/hooks/e1', createdAt: '2026-12-24T08:00:00Z', rotatedAt: null, disabledAt: null, createdBy: { id: 'u1', name: '小王' }, ...over,
});

const notFound = () => new ApiError(404, 'RESOURCE_NOT_FOUND', '入站端点不存在或已删除');

/** antd Input 可能带 wrapper：data 属性在 input 上或在外层 */
function shown(selector: string): string | null {
  const el = document.querySelector(selector);
  if (!el) return null;
  const input = el instanceof HTMLInputElement ? el : el.querySelector('input');
  return input?.value ?? null;
}

beforeEach(() => {
  Object.assign(navigator, { clipboard: { writeText: vi.fn().mockResolvedValue(undefined) } });
});
afterEach(() => { cleanup(); vi.resetAllMocks(); });

describe('入站端点管理', () => {
  it('没发布 / 不是 Webhook 触发器：只提示，不能生成', async () => {
    render(<AntApp><HookEndpointModal automation={automation({ publishedAt: null })} open onClose={() => {}} /></AntApp>);
    await screen.findByText('先发布自动化，再生成入站端点。');
    expect(getHookEndpoint).not.toHaveBeenCalled();
    expect(screen.queryByRole('button', { name: '生成端点' })).toBeNull();
    cleanup();
    render(<AntApp><HookEndpointModal automation={automation({ trigger: { type: 'manual', config: {} } })} open onClose={() => {}} /></AntApp>);
    await screen.findByText(/只有「收到 Webhook」触发器的自动化才有入站端点/);
  });

  it('首次生成：选模式 → 凭据只显示这一次，可复制；完成后只剩元数据', async () => {
    vi.mocked(getHookEndpoint).mockRejectedValue(notFound());
    const created: HookEndpointCreated = { ...info({ mode: 'signature' }), credential: 'k'.repeat(43) };
    vi.mocked(createHookEndpoint).mockResolvedValue(created);
    render(<AntApp><HookEndpointModal automation={automation()} open onClose={() => {}} /></AntApp>);
    await screen.findByRole('button', { name: /生成端点/ });
    fireEvent.click(screen.getByText('HMAC 签名'));
    fireEvent.click(screen.getByRole('button', { name: /生成端点/ }));
    expect(createHookEndpoint).toHaveBeenCalledWith('a1', 'signature');
    await screen.findByText(/只显示这一次/);
    const url = screen.getByDisplayValue('http://localhost:3000/api/v1/public/hooks/e1') as HTMLInputElement;
    expect(shown('[data-hook-credential]')).toBe(created.credential);
    fireEvent.click(document.querySelector('[data-hook-copy-credential]') as HTMLElement);
    await waitFor(() => expect(navigator.clipboard.writeText).toHaveBeenCalledWith(created.credential));
    expect(url.value).toBe('http://localhost:3000/api/v1/public/hooks/e1');
    expect(screen.getByText(/X-Mt-Signature/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '我已保存，完成' }));
    expect(document.querySelector('[data-hook-credential]')).toBeNull();
    await screen.findByText('版本 1');
    expect(screen.queryByDisplayValue(created.credential)).toBeNull();
    expect(screen.getByText(/amount · number · 必填/)).toBeTruthy();
    expect(screen.getByText(/去重保留 7 天/)).toBeTruthy();
  });

  it('轮换与停用都要先确认；停用后凭据作废、可重新生成并启用', async () => {
    vi.mocked(getHookEndpoint).mockResolvedValue(info());
    vi.mocked(rotateHookEndpoint).mockResolvedValue({ endpointId: 'e1', version: 2, credential: 'mthk_' + 'n'.repeat(43) });
    vi.mocked(disableHookEndpoint).mockResolvedValue(undefined);
    render(<AntApp><HookEndpointModal automation={automation()} open onClose={() => {}} /></AntApp>);
    await screen.findByText('版本 1');
    expect(document.querySelector('[data-hook-credential]')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /轮换凭据/ }));
    await screen.findByText('轮换凭据？');
    expect(rotateHookEndpoint).not.toHaveBeenCalled();
    fireEvent.click(within(document.querySelector('.ant-popconfirm-buttons') as HTMLElement).getByText(/轮\s*换/));
    await screen.findByText(/只显示这一次/);
    expect(rotateHookEndpoint).toHaveBeenCalledWith('a1');
    expect(shown('[data-hook-credential]')).toMatch(/^mthk_/);
    fireEvent.click(screen.getByRole('button', { name: '我已保存，完成' }));
    await screen.findByText('版本 2');

    fireEvent.click(screen.getByRole('button', { name: /停\s*用/ }));
    await screen.findByText('停用这个端点？');
    expect(disableHookEndpoint).not.toHaveBeenCalled();
    fireEvent.click(within(document.querySelector('.ant-popconfirm-buttons') as HTMLElement).getByText(/停\s*用/));
    await screen.findByText('端点已停用：外部投递会收到 401，凭据已作废。');
    expect(screen.queryByRole('button', { name: /轮换凭据/ })).toBeNull();
    const regenerated: HookEndpointCreated = { ...info({ status: 'enabled', version: 3 }), credential: 'mthk_' + 'r'.repeat(43) };
    vi.mocked(createHookEndpoint).mockResolvedValue(regenerated);
    fireEvent.click(screen.getByRole('button', { name: /重新生成并启用/ }));
    expect(createHookEndpoint).toHaveBeenCalledWith('a1', 'bearer');
    await screen.findByText(/只显示这一次/);
  });

  it('自动化停用时提示投递会被拒绝；读取失败给出错误', async () => {
    vi.mocked(getHookEndpoint).mockResolvedValue(info());
    render(<AntApp><HookEndpointModal automation={automation({ active: false })} open onClose={() => {}} /></AntApp>);
    await screen.findByText(/自动化已停用：端点仍在线，但投递会被拒绝/);
    expect(hookSnippet('bearer', 'http://x/api/v1/public/hooks/e1', info().fields)).toContain("curl -X POST 'http://x/api/v1/public/hooks/e1'");
    expect(hookSnippet('bearer', 'http://x/p', info().fields)).toContain('"eventId":"evt-20261224-001","amount":38.5');
    expect(hookSnippet('signature', 'http://x/p', info().fields)).toContain('sha256=<hex(HMAC_SHA256(密钥, input))>');
  });
});
