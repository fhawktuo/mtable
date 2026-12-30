import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '@/api/client';
import { getRun, listAutomations } from '@/api/automations';
import { findAutomationRun } from './findAutomationRun';

vi.mock('@/api/automations', () => ({ getRun: vi.fn(), listAutomations: vi.fn() }));
beforeEach(() => vi.resetAllMocks());

describe('关联运行定位', () => {
  it('跳过不存在的运行并返回所属自动化', async () => {
    vi.mocked(listAutomations).mockResolvedValue({ items: [{ id: 'a' }, { id: 'b' }] } as never);
    vi.mocked(getRun).mockImplementation(async (id) => {
      if (id === 'a') throw new ApiError(404, 'RESOURCE_NOT_FOUND', '不存在');
      return {} as never;
    });
    expect(await findAutomationRun('base', 'run')).toBe('b');
    expect(getRun).toHaveBeenCalledWith('b', 'run');
  });
  it('运行已删除时返回空，网络错误继续抛出', async () => {
    vi.mocked(listAutomations).mockResolvedValue({ items: [{ id: 'a' }] } as never);
    vi.mocked(getRun).mockRejectedValueOnce(new ApiError(404, 'RESOURCE_NOT_FOUND', '不存在'));
    expect(await findAutomationRun('base', 'run')).toBeNull();
    vi.mocked(getRun).mockRejectedValueOnce(new Error('网络错误'));
    await expect(findAutomationRun('base', 'run')).rejects.toThrow('网络错误');
  });
});
