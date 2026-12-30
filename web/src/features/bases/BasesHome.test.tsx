import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { App } from 'antd';
import { createBase, listBases, type Base } from '@/api';
import type { Me, Role } from '@/api/auth';
import { useAuthStore } from '@/store/auth';
import { BasesHome } from './BasesHome';

vi.mock('@/features/auth/AccountMenu', () => ({ AccountMenu: () => null }));
vi.mock('@/features/notification/NotificationBell', () => ({ NotificationBell: () => null }));
vi.mock('@/api', () => ({ listBases: vi.fn(), createBase: vi.fn() }));
const base: Base = { id: 'b1', name: '工作计划', icon: '', color: 'blue', createdAt: '', updatedAt: '2026-12-21T00:00:00Z' };

function home(role: Role, items = [base]) {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} }));
  vi.mocked(listBases).mockResolvedValue({ items });
  useAuthStore.setState({ me: { user: { id: 'u' }, workspace: { id: 'w', role } } as Me });
  render(<MemoryRouter><App><Routes>
    <Route path="/" element={<BasesHome />} />
    <Route path="/bases/b1" element={<div>已打开空间</div>} />
  </Routes></App></MemoryRouter>);
}

afterEach(() => {
  cleanup();
  localStorage.clear();
  useAuthStore.setState({ me: null });
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it.each(['viewer', 'commenter'] as const)('%s 无新建与卡片菜单，仍能搜索、收藏和打开', async (role) => {
  home(role);
  await screen.findByText('工作计划');
  expect(screen.queryByText('新建数据空间')).toBeNull();
  expect(screen.queryByLabelText('工作计划 的菜单')).toBeNull();
  fireEvent.click(screen.getByLabelText('收藏 工作计划'));
  expect(screen.getByLabelText('取消收藏 工作计划')).toBeTruthy();
  fireEvent.change(screen.getByLabelText('搜索数据空间'), { target: { value: '其他' } });
  expect(screen.getByText('没有匹配的数据空间')).toBeTruthy();
  fireEvent.click(screen.getByText('查看全部'));
  fireEvent.click(screen.getByLabelText('打开 工作计划'));
  await screen.findByText('已打开空间');
});

it('只读成员在空工作台也看不到新建按钮', async () => {
  home('viewer', []);
  await screen.findByText('还没有数据空间');
  expect(screen.queryByText('新建数据空间')).toBeNull();
});

it('编辑者可以管理和新建数据空间', async () => {
  home('editor');
  vi.mocked(createBase).mockResolvedValue(base);
  await screen.findByText('工作计划');
  fireEvent.click(screen.getByLabelText('工作计划 的菜单'));
  await screen.findByText('重命名');
  expect(screen.getByText('图标和颜色')).toBeTruthy();
  fireEvent.click(screen.getByText('新建数据空间'));
  fireEvent.change(await screen.findByPlaceholderText('例如：家庭经营'), { target: { value: '团队计划' } });
  fireEvent.click(screen.getByRole('button', { name: /创\s*建/ }));
  await screen.findByText('已打开空间');
  expect(createBase).toHaveBeenCalledWith(expect.objectContaining({ name: '团队计划' }));
});
