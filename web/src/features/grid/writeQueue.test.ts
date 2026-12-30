import { describe, expect, it, vi } from 'vitest';
import type { RecordItem } from '@/api/types';
import { ApiError } from '@/api/client';
import { createGridWriteQueue } from './writeQueue';

const row = (version: number) => ({ version } as RecordItem);

describe('网格同行连续写入', () => {
  it('Tab 连改同一行，第二格先排队。第三格在响应前开始编辑、响应后提交，也能续上自己的版本', async () => {
    const enqueue = createGridWriteQueue();
    let finish!: (value: RecordItem) => void;
    const first = vi.fn(() => new Promise<RecordItem>((resolve) => { finish = resolve; }));
    const write = vi.fn(async (expected: number) => row(expected + 1));
    const firstResult = enqueue('a', 1, first);
    const secondResult = enqueue('a', 1, write);
    await Promise.resolve();
    expect(first).toHaveBeenCalledWith(1);
    expect(write).not.toHaveBeenCalled();
    await enqueue('b', 1, write);
    finish(row(2));
    await Promise.all([firstResult, secondResult]);
    await enqueue('a', 1, write);
    expect(write.mock.calls).toEqual([[1], [2], [3]]);
  });

  it('409 不推进版本，另一人写入后，不能跨过远端版本串联原先打开的编辑器', async () => {
    const enqueue = createGridWriteQueue();
    const write = vi.fn(async (expected: number) => row(expected + 1));
    await enqueue('a', 1, write);
    const conflict = new ApiError(409, 'WRITE_CONFLICT', '冲突', { currentVersion: 3 });
    const fail = vi.fn(async () => { throw conflict; });
    await expect(enqueue('a', 1, fail)).rejects.toBe(conflict);
    await expect(enqueue('a', 1, fail)).rejects.toBe(conflict);
    expect(fail.mock.calls).toEqual([[2], [2]]);
    // 取到他人的 v3 后新开一格保存成功。此前基于 v2 的编辑仍应按 v2 报冲突。
    await enqueue('a', 3, write);
    await expect(enqueue('a', 2, fail)).rejects.toBe(conflict);
    expect(fail).toHaveBeenLastCalledWith(2);
  });

  it('前一格校验失败不影响下一格，服务端版本跳号时不自动越过中间版本', async () => {
    const enqueue = createGridWriteQueue();
    const first = enqueue('a', 1, async () => { throw new Error('校验失败'); });
    const write = vi.fn(async () => row(4));
    const next = enqueue('a', 1, write);
    await expect(first).rejects.toThrow('校验失败');
    await next;
    await enqueue('a', 1, write);
    expect(write.mock.calls).toEqual([[1], [1]]);
  });
});
