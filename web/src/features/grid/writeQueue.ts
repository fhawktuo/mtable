import type { RecordItem } from '@/api/types';

interface OwnWrites {
  from: number;
  to: number;
}

/**
 * 每行独立串行。编辑器可能在上一笔 PATCH 返回前打开、返回后才提交。
 * 仅当编辑起始版本落在本页连续成功的写入区间时才前进，SSE、重取和 409 都不能续接。
 */
export function createGridWriteQueue() {
  const tails = new Map<string, Promise<OwnWrites | undefined>>();
  return (recordId: string, baseVersion: number, write: (expectedVersion: number) => Promise<RecordItem>) => {
    const previous = tails.get(recordId) ?? Promise.resolve(undefined);
    const task = previous.then(async (own) => {
      const chain = own && baseVersion >= own.from && baseVersion <= own.to ? own : undefined;
      const expected = chain?.to ?? baseVersion;
      const saved = await write(expected);
      const accepted = saved.version === expected + 1
        ? { from: chain?.from ?? baseVersion, to: saved.version }
        : undefined;
      return { accepted, saved };
    });
    // 失败时保留此前成功写入的区间，不能把失败响应中的服务端版本当成自己的。
    tails.set(recordId, task.then(({ accepted }) => accepted, () => previous));
    return task.then(({ saved }) => saved);
  };
}
