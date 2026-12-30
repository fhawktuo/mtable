import { App } from 'antd';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, useLocation } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, http } from '@/api/client';
import { BaseArchive } from './BaseArchive';

vi.mock('@/api/members', () => ({ listMembers: async () => ({ members: [{ userId: 'user', name: '小徐' }] }) }));

function Location() {
  return <div data-testid="path">{useLocation().pathname}</div>;
}

async function preview() {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  const { container } = render(<MemoryRouter><App><Location /><BaseArchive baseId="base" /></App></MemoryRouter>);
  const file = { size: 80, text: async () => JSON.stringify({ manifest: '{"name":"客户"}', tag: 'tag' }) };
  fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file] } });
  fireEvent.click(await screen.findByRole('button', { name: /校验并试运行/ }));
}

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe('迁移试运行', () => {
  it('已导入的副本须由用户打开，二次校验遇到已删除时可以就地改名', async () => {
    const post = vi.spyOn(http, 'post').mockResolvedValueOnce({ baseId: 'existing' })
      .mockRejectedValueOnce(new ApiError(409, 'RESTORE_CONFLICT', '之前导入的空间已删除'));
    await preview();
    const open = await screen.findByRole('button', { name: /打开已有空间/ });
    expect(screen.getByTestId('path').textContent).toBe('/');
    await waitFor(() => expect(open.classList.contains('ant-btn-loading')).toBe(false));
    fireEvent.click(open);
    await screen.findByText(/之前导入的空间已删除/);
    expect(post).toHaveBeenLastCalledWith('/archives/restore', expect.objectContaining({ commit: false }));
    expect(screen.getByTestId('path').textContent).toBe('/');
    fireEvent.change(screen.getByLabelText('新空间名称'), { target: { value: '新名字' } });
    expect(screen.getByRole('button', { name: /校验并试运行/ })).toBeTruthy();
  });

  it('展示必填行数，禁止跳过唯一人选，选择后按映射提交', async () => {
    const post = vi.spyOn(http, 'post').mockResolvedValueOnce({
      counts: {}, exclusions: [], sourceMembers: [{ id: 'old', name: '原成员', requiredRows: 2 }],
    }).mockResolvedValueOnce({ baseId: 'created' });
    await preview();
    await screen.findByText('2 条记录必填');
    const commit = screen.getByRole('button', { name: /创建新空间/ }) as HTMLButtonElement;
    expect(commit.disabled).toBe(true);
    fireEvent.mouseDown(screen.getByRole('combobox').closest('.ant-select')!);
    fireEvent.click(await screen.findByText('小徐'));
    expect(screen.queryByText('跳过此成员')).toBeNull();
    await waitFor(() => expect(commit.disabled).toBe(false));
    fireEvent.click(commit);
    await waitFor(() => expect(screen.getByTestId('path').textContent).toBe('/bases/created'));
    expect(post).toHaveBeenLastCalledWith('/archives/restore', expect.objectContaining({ commit: true, memberMap: { old: 'user' } }));
  });
});
