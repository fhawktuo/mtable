import { App } from 'antd';
import { act, cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { listStorageJobs, type SettingsOut, type StorageJob } from '@/api/settings';
import { emitLive } from '@/features/live/liveBus';
import { StorageMigrateCard } from './StorageMigrateCard';

vi.mock('@/api/settings', () => ({ listStorageJobs: vi.fn() }));
afterEach(cleanup);

it('重连后刷新存储任务，旧请求不会把已完成的迁移重新标为进行中', async () => {
  const out = { activeStorage: 'local:/files', otherStorage: 's3://example', otherBackend: 's3' } as SettingsOut;
  const job: StorageJob = {
    id: 'm1', jobType: 'storageMigrate', status: 'running', fileName: 'local:/files → s3://example',
    requestedBy: { id: 'u1', kind: 'user', name: '管理员' }, createdAt: '2026-12-29T00:00:00Z',
    finishedAt: null, progress: null, size: null, error: null,
  };
  const running = { items: [job] };
  let resolve!: (value: typeof running) => void;
  vi.mocked(listStorageJobs)
    .mockResolvedValueOnce(running)
    .mockReturnValueOnce(new Promise((finish) => { resolve = finish; }))
    .mockResolvedValueOnce({ items: [{ ...job, status: 'done', failed: 0, migrated: 1 }] });
  render(<App><StorageMigrateCard out={out} canEdit dirty={false} onSwitch={vi.fn()} /></App>);
  const switchButton = document.querySelector<HTMLButtonElement>('[data-settings-switch-btn]')!;
  await waitFor(() => expect(switchButton.disabled).toBe(true));
  const changed = { type: 'jobs.changed', jobType: job.jobType, jobId: job.id, status: 'running', progress: null } as const;
  act(() => emitLive({ ...changed, baseId: 'b1' }));
  expect(listStorageJobs).toHaveBeenCalledTimes(1);
  act(() => emitLive({ ...changed, baseId: null }));
  await act(async () => emitLive({ type: 'ready' }));
  expect(listStorageJobs).toHaveBeenCalledTimes(3);
  expect(switchButton.disabled).toBe(false);
  await act(async () => resolve(running));
  expect(document.querySelector('[data-storage-job]')?.getAttribute('data-status')).toBe('done');
  expect(switchButton.disabled).toBe(false);
});
