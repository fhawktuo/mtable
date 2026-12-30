import { describe, expect, it, vi } from 'vitest';
import { DIAG_MAX, clearDiag, diagEntries, diagText, installGlobalDiag, recordDiag, subscribeDiag } from './diag';

describe('前端诊断缓冲', () => {
  it('环形：超过上限只留最新的', () => {
    clearDiag();
    for (let i = 0; i < DIAG_MAX + 10; i++) recordDiag({ level: 'info', source: 'manual', message: `m${i}` });
    const list = diagEntries();
    expect(list).toHaveLength(DIAG_MAX);
    expect(list[0]?.message).toBe('m10');
    expect(list.at(-1)?.message).toBe(`m${DIAG_MAX + 9}`);
  });

  it('订阅：有新条目 / 清空时通知，退订后不再通知', () => {
    clearDiag();
    const fn = vi.fn();
    const off = subscribeDiag(fn);
    recordDiag({ level: 'warn', source: 'api', message: 'a', requestId: 'r1' });
    expect(fn).toHaveBeenCalledTimes(1);
    off();
    recordDiag({ level: 'warn', source: 'api', message: 'b' });
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it('文本：一行一条，时间 hh:mm:ss，带请求 ID', () => {
    clearDiag();
    recordDiag({ level: 'warn', source: 'api', message: 'GET /x → 500 E', requestId: 'abc', at: Date.parse('2026-12-20T04:05:06Z') });
    const text = diagText(diagEntries(), new Date('2026-12-20T04:05:07Z'));
    const lines = text.split('\n');
    expect(lines[0]).toContain('1 条');
    expect(lines[0]).toContain('2026-12-20T04:05:07.000Z');
    expect(lines[1]).toMatch(/^\d\d:\d\d:\d\d \[warn\] api GET \/x → 500 E · 请求 ID abc$/);
  });

  it('全局钩子：error / unhandledrejection 记一条并退订干净', () => {
    clearDiag();
    const handlers = new Map<string, (ev: never) => void>();
    const w = {
      addEventListener: (type: string, fn: (ev: never) => void) => void handlers.set(type, fn),
      removeEventListener: (type: string) => void handlers.delete(type),
    };
    const off = installGlobalDiag(w as unknown as Window);
    handlers.get('error')?.({ message: 'boom', filename: 'app.js', lineno: 3 } as never);
    handlers.get('unhandledrejection')?.({ reason: new TypeError('nope') } as never);
    expect(diagEntries().map((e) => e.message)).toEqual(['boom（app.js:3）', 'TypeError: nope']);
    off();
    expect(handlers.size).toBe(0);
  });
});
