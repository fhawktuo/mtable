import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { getMe, type Me } from '@/api/auth';
import { useAuthStore } from '@/store/auth';
import { NoWorkspacePage } from './NoWorkspacePage';

vi.mock('@/api/auth', () => ({ getMe: vi.fn() }));
const member: Me = {
  user: { id: 'u', name: '小明', email: null, createdAt: '', source: 'local' },
  workspace: { id: 'w', name: '团队', role: 'viewer', slug: 'team' }, via: 'session',
};
function visit() {
  render(<MemoryRouter initialEntries={['/no-workspace']}><Routes>
    <Route path="/no-workspace" element={<NoWorkspacePage />} />
    <Route path="/login" element={<div>登录页</div>} />
    <Route path="/" element={<div>工作台</div>} />
  </Routes></MemoryRouter>);
}

afterEach(() => {
  cleanup();
  useAuthStore.setState({ ready: false, me: null });
  vi.clearAllMocks();
});

it('直接访问先识别身份，已有空间到工作台，不闪现等待提示', async () => {
  vi.mocked(getMe).mockResolvedValueOnce(member);
  visit();
  expect(screen.queryByText('你还没有加入任何空间')).toBeNull();
  await screen.findByText('工作台');
});

it('未登录访问重定向到登录页', async () => {
  vi.mocked(getMe).mockRejectedValueOnce(new Error('未登录'));
  visit();
  await screen.findByText('登录页');
});

it('未加入时显示当前账号，刷新发现已加入则退出等待页', async () => {
  vi.mocked(getMe).mockResolvedValueOnce({ ...member, workspace: null }).mockResolvedValueOnce(member);
  visit();
  await screen.findByText('小明');
  fireEvent.click(screen.getByText('我已加入，刷新'));
  await screen.findByText('工作台');
  expect(getMe).toHaveBeenCalledTimes(2);
});
