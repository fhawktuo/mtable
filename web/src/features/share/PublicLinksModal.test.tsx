import { App as AntApp } from 'antd';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Field, PublicLinkCreated, PublicLinkInfo, Table, View } from '@/api';
import { createPublicLink, listPublicLinks, publicShareUrl, revokePublicLink, rotatePublicLink } from '@/api/publicShares';
import { PublicLinksModal } from './PublicLinksModal';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/publicShares', async (orig) => ({
  ...(await orig<typeof import('@/api/publicShares')>()),
  createPublicLink: vi.fn(),
  listPublicLinks: vi.fn(),
  rotatePublicLink: vi.fn(),
  revokePublicLink: vi.fn(),
}));

const field = (id: string, name: string, type: Field['type']): Field =>
  ({ id, tableId: 't1', name, type, options: null, isPrimary: id === 'f1', isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '' }) as Field;

const table = {
  id: 't1', baseId: 'b1', name: '任务',
  fields: [field('f1', '标题', 'singleLineText'), field('f2', '金额', 'number'), field('f3', '负责人', 'collaborator'), field('f4', '项目', 'link')],
} as unknown as Table;
const view = { id: 'v1', tableId: 't1', type: 'grid', name: '本月' } as unknown as View;

const link = (over: Partial<PublicLinkInfo> = {}): PublicLinkInfo => ({
  id: 'l1', viewId: 'v1', version: 1, fieldIds: ['f1', 'f2'], hasPassword: false, expiresAt: null,
  createdAt: '2026-12-24T08:00:00Z', updatedAt: '2026-12-24T08:00:00Z', createdBy: { id: 'u1', name: '小王' }, ...over,
});

let openSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  openSpy = vi.spyOn(window, 'open').mockImplementation(() => null);
  Object.assign(navigator, { clipboard: { writeText: vi.fn().mockResolvedValue(undefined) } });
});

afterEach(() => { cleanup(); vi.resetAllMocks(); openSpy.mockRestore(); });

describe('公开链接管理', () => {
  it('列表里没有 token；轮换要确认，轮换后只显示一次新链接，可复制与在新标签页预览', async () => {
    vi.mocked(listPublicLinks).mockResolvedValue({ items: [link()] });
    const rotated: PublicLinkCreated = { ...link({ version: 2 }), token: 'fresh-token-0123456789' };
    vi.mocked(rotatePublicLink).mockResolvedValue({ id: 'l1', version: 2, token: rotated.token });
    render(<AntApp><PublicLinksModal table={table} view={view} open onClose={() => {}} /></AntApp>);
    await screen.findByText('版本 1');
    expect(screen.queryByText(/token/)).toBeNull();
    fireEvent.click(screen.getByText('轮换'));
    // 高影响操作先确认：没点「轮换」之前不发请求
    await screen.findByText('轮换这条链接？');
    expect(rotatePublicLink).not.toHaveBeenCalled();
    const confirmation = document.querySelector('.ant-popconfirm-buttons') as HTMLElement;
    fireEvent.click(within(confirmation).getByText(/轮\s*换/));
    await screen.findByText(/只显示这一次/);
    const url = screen.getByDisplayValue(publicShareUrl('http://localhost:3000', rotated.token)) as HTMLInputElement;
    expect(url.value).toContain('/public/shares#token=fresh-token');
    fireEvent.click(screen.getByText('复制链接'));
    await waitFor(() => expect(navigator.clipboard.writeText).toHaveBeenCalledWith(url.value));
    fireEvent.click(screen.getByText('在新标签页预览'));
    expect(openSpy).toHaveBeenCalledWith(url.value, '_blank', 'noopener');
    expect(screen.getByText(/新标签页与当前浏览器共用登录态/)).toBeTruthy();
    // 点「完成」后链接不再显示
    fireEvent.click(screen.getByRole('button', { name: /完\s*成/ }));
    expect(screen.queryByDisplayValue(/fresh-token/)).toBeNull();
    await screen.findByText('版本 2');
  });

  it('过期链接留在管理列表并标明过期；不再显示为有效数，也不能轮换出不可用链接', async () => {
    const expired = link({ expiresAt: new Date(Date.now() - 60_000).toISOString() });
    vi.mocked(listPublicLinks).mockResolvedValue({ items: [expired] });
    render(<AntApp><PublicLinksModal table={table} view={view} open onClose={() => {}} /></AntApp>);

    await screen.findByText('版本 1');
    expect(screen.getByText('1 条未撤销链接')).toBeTruthy();
    expect(screen.getByText(/^已过期于 /)).toBeTruthy();
    expect((screen.getByRole('button', { name: /轮换/ }) as HTMLButtonElement).disabled).toBe(true);
    expect(rotatePublicLink).not.toHaveBeenCalled();
  });

  it('撤销要确认；撤销后列表移除，空列表有提示', async () => {
    vi.mocked(listPublicLinks).mockResolvedValue({ items: [link()] });
    vi.mocked(revokePublicLink).mockResolvedValue(undefined);
    render(<AntApp><PublicLinksModal table={table} view={view} open onClose={() => {}} /></AntApp>);
    await screen.findByText('版本 1');
    fireEvent.click(screen.getByText('撤销'));
    await screen.findByText('撤销这条链接？');
    expect(revokePublicLink).not.toHaveBeenCalled();
    // 点「取消」什么都不做
    const confirmation = document.querySelector('.ant-popconfirm-buttons') as HTMLElement;
    fireEvent.click(within(confirmation).getByText(/取\s*消/));
    expect(revokePublicLink).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText('撤销'));
    await screen.findByText('撤销这条链接？');
    const again = document.querySelector('.ant-popconfirm-buttons') as HTMLElement;
    fireEvent.click(within(again).getByText(/撤\s*销/));
    await screen.findByText('还没有公开链接');
    expect(revokePublicLink).toHaveBeenCalledWith('l1');
  });

  it('新建：关联需明确勾选，成员不可公开，创建后显示一次链接', async () => {
    vi.mocked(listPublicLinks).mockResolvedValue({ items: [] });
    const created: PublicLinkCreated = { ...link({ fieldIds: ['f1'], hasPassword: true }), token: 'created-token-abcdefghij' };
    vi.mocked(createPublicLink).mockResolvedValue(created);
    render(<AntApp><PublicLinksModal table={table} view={view} open onClose={() => {}} /></AntApp>);
    await screen.findByText('还没有公开链接');
    fireEvent.click(screen.getByText('新建公开链接'));
    await screen.findByText('公开的字段（访客只能看到勾选的列）');
    expect(screen.queryByText('负责人')).toBeNull();
    const relation = screen.getByText('项目').closest('label')?.querySelector('input') as HTMLInputElement;
    expect(relation.checked).toBe(false);
    const amount = screen.getByText('金额').closest('label')?.querySelector('input') as HTMLInputElement;
    expect(amount.checked).toBe(true);
    fireEvent.click(screen.getByText('金额'));
    await waitFor(() => expect((screen.getByText('金额').closest('label')?.querySelector('input') as HTMLInputElement).checked).toBe(false));
    fireEvent.click(screen.getByText('需要密码'));
    const pw = await screen.findByPlaceholderText('4–64 个字符');
    fireEvent.change(pw, { target: { value: 'open-sesame' } });
    fireEvent.click(screen.getByText('创建并显示链接'));
    await screen.findByText(/只显示这一次/);
    expect(createPublicLink).toHaveBeenCalledTimes(1);
    const input = vi.mocked(createPublicLink).mock.calls[0]![1];
    expect(input.fieldIds).toEqual(['f1']);
    expect(input.password).toBe('open-sesame');
    expect(input.expiresAt).toMatch(/^\d{4}-\d{2}-\d{2}T/);
    expect(screen.getByDisplayValue(/#token=created-token/)).toBeTruthy();
  });

  it('创建失败时显示接口错误，不生成链接', async () => {
    vi.mocked(listPublicLinks).mockResolvedValue({ items: [] });
    vi.mocked(createPublicLink).mockRejectedValue(new (await import('@/api/client')).ApiError(400, 'VALIDATION_FAILED', 'filter：含「当前用户」条件', { field: 'filter' }));
    render(<AntApp><PublicLinksModal table={table} view={view} open onClose={() => {}} /></AntApp>);
    await screen.findByText('还没有公开链接');
    fireEvent.click(screen.getByText('新建公开链接'));
    await screen.findByText('公开的字段（访客只能看到勾选的列）');
    fireEvent.click(screen.getByText('创建并显示链接'));
    await screen.findByText(/创建失败：filter：含「当前用户」条件/);
    expect(screen.queryByText(/只显示这一次/)).toBeNull();
  });
});
