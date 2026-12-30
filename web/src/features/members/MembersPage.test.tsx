import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { App } from 'antd';
import { createInvite, type Invite } from '@/api';
import { MembersPage } from './MembersPage';

vi.mock('@/features/notification/NotificationBell', () => ({ NotificationBell: () => null }));
vi.mock('@/features/auth/AccountMenu', () => ({ AccountMenu: () => null }));
vi.mock('@/store/auth', () => ({
  useAuthStore: (select: (state: unknown) => unknown) => select({ me: { workspace: { role: 'owner' }, user: { id: 'u' } } }),
}));
vi.mock('@/api', () => ({
  createInvite: vi.fn(), listMembers: async () => ({ members: [] }), listInvites: async () => ({ items: [] }),
}));
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it('邀请输入框连续回车和点击只提交一次，失败可重新提交', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} }));
  let fail!: (error: Error) => void;
  vi.mocked(createInvite).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockResolvedValueOnce({ id: 'i', url: '/invites/new' } as Invite);
  render(<MemoryRouter><App><MembersPage /></App></MemoryRouter>);
  const input = screen.getByPlaceholderText('谁拿到链接都能用') as HTMLInputElement;
  const button = screen.getByText('生成链接');
  fireEvent.change(input, { target: { value: 'recipient@example.test' } });
  act(() => {
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.click(button);
  });
  expect(createInvite).toHaveBeenCalledOnce();
  await act(async () => fail(new Error('稍后再试')));
  expect(input.value).toBe('recipient@example.test');
  act(() => {
    fireEvent.click(button);
    fireEvent.click(button);
  });
  await screen.findByText('/invites/new');
  expect(createInvite).toHaveBeenCalledTimes(2);
  expect(input.value).toBe('');
});
