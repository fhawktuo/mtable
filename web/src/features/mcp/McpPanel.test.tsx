import { App as AntApp } from 'antd';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { listMcpKeys, revokeMcpKey, type McpKey } from '@/api/mcp';
import type { Me } from '@/api/auth';
import { useAuthStore } from '@/store/auth';
import { McpPanel } from './McpPanel';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/mcp', () => ({ listMcpKeys: vi.fn(), createMcpKey: vi.fn(), revokeMcpKey: vi.fn(), listMcpKeyCalls: vi.fn() }));

function login(role: string) {
  useAuthStore.setState({ me: { user: { id: 'u1' }, workspace: { role } } as Me });
}
const key = (id: string, name: string): McpKey => ({
  id, baseId: 'b1', name, scopes: ['read'], createdAt: '2026-12-20T08:00:00Z', expiresAt: '2099-01-01T00:00:00Z',
  revokedAt: null, lastUsedAt: null, createdBy: { id: 'u1', name: '张三' },
});

afterEach(() => { cleanup(); vi.resetAllMocks(); });

describe('MCP 密钥', () => {
  it('只读成员不请求密钥列表', () => {
    login('viewer');
    render(<AntApp><McpPanel baseId="b1" /></AntApp>);
    expect(screen.getByText(/只有编辑者以上/)).toBeTruthy();
    expect(listMcpKeys).not.toHaveBeenCalled();
  });

  it('按名称筛选并恢复全部密钥', async () => {
    login('editor');
    vi.mocked(listMcpKeys).mockResolvedValue({ items: [key('1', '助手'), key('2', '客户端')] });
    render(<AntApp><McpPanel baseId="b1" /></AntApp>);
    await screen.findByText('助手');
    fireEvent.change(screen.getByLabelText('搜索密钥'), { target: { value: '助手' } });
    expect(screen.queryByText('客户端')).toBeNull();
    fireEvent.click(screen.getByText('清除筛选'));
    expect(screen.getByText('客户端')).toBeTruthy();
  });
  it('撤销密钥前确认', async () => {
    login('editor');
    vi.mocked(listMcpKeys).mockResolvedValue({ items: [key('1', '助手')] });
    vi.mocked(revokeMcpKey).mockResolvedValue();
    render(<AntApp><McpPanel baseId="b1" /></AntApp>);
    await screen.findByText('助手');
    fireEvent.click(screen.getByText('撤销'));
    expect(revokeMcpKey).not.toHaveBeenCalled();
    await screen.findByText('撤销这个密钥？');
    const confirmation = document.querySelector('.ant-popconfirm-buttons') as HTMLElement;
    fireEvent.click(within(confirmation).getByRole('button', { name: /撤\s*销/ }));
    await waitFor(() => expect(revokeMcpKey).toHaveBeenCalledWith('1'));
  });
});
