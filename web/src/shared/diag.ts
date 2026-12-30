/** 前端最小日志（方案 docs/LLM调用数据与日志方案.md §4.3）：一个环形缓冲，不上报后端。
 *  接口失败、未捕获异常、Promise 拒绝都记一条；账号设置 →「诊断」里能看、能复制，报问题的时候把这段贴给管理员。
 *  不记请求体、单元格值、Cookie / 令牌这类东西——调用方传 message 时自己注意。 */
export type DiagLevel = 'info' | 'warn' | 'error';
export type DiagSource = 'api' | 'window' | 'unhandled' | 'manual';

export interface DiagEntry {
  seq: number;
  /** 毫秒时间戳 */
  at: number;
  level: DiagLevel;
  source: DiagSource;
  message: string;
  /** 后端观测中间件给的 X-Request-Id；拿它在服务端日志里对上这次请求 */
  requestId?: string;
}

/** 最多留几条（内存里，刷新页面就没了） */
export const DIAG_MAX = 200;

let entries: DiagEntry[] = [];
let seq = 0;
const listeners = new Set<() => void>();

export function recordDiag(e: Omit<DiagEntry, 'seq' | 'at'> & { at?: number }): DiagEntry {
  const entry: DiagEntry = { seq: ++seq, at: e.at ?? Date.now(), level: e.level, source: e.source, message: e.message, requestId: e.requestId };
  entries.push(entry);
  if (entries.length > DIAG_MAX) entries = entries.slice(entries.length - DIAG_MAX);
  for (const fn of listeners) fn();
  return entry;
}

/** 新的在后 */
export function diagEntries(): readonly DiagEntry[] {
  return entries;
}

export function clearDiag(): void {
  entries = [];
  for (const fn of listeners) fn();
}

/** 有新条目时回调；返回取消函数 */
export function subscribeDiag(fn: () => void): () => void {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
}

function pad(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

function clock(at: number): string {
  const d = new Date(at);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** 一行一条，给复制用 */
export function diagText(list: readonly DiagEntry[] = entries, now: Date = new Date()): string {
  const head = `mtable 前端诊断 · ${now.toISOString()} · ${list.length} 条（最多 ${DIAG_MAX}，刷新页面清空）`;
  return [head, ...list.map((e) => `${clock(e.at)} [${e.level}] ${e.source} ${e.message}${e.requestId ? ` · 请求 ID ${e.requestId}` : ''}`)].join('\n');
}

/** 记一条并照常打到控制台（开发时看得见） */
function log(entry: DiagEntry, err?: unknown): void {
  const line = `[${entry.source}] ${entry.message}`;
  if (entry.level === 'error') console.error(line, err ?? '');
  else console.warn(line);
}

/** 接上 window 的 error / unhandledrejection。返回取消函数（测试用）。 */
export function installGlobalDiag(w: Pick<Window, 'addEventListener' | 'removeEventListener'> = window): () => void {
  const onError = (ev: ErrorEvent) => {
    log(recordDiag({ level: 'error', source: 'window', message: `${ev.message || '脚本错误'}（${ev.filename}:${ev.lineno}）` }));
  };
  const onRejection = (ev: PromiseRejectionEvent) => {
    const reason: unknown = ev.reason;
    const message = reason instanceof Error ? `${reason.name}: ${reason.message}` : typeof reason === 'string' ? reason : '未处理的 Promise 拒绝';
    log(recordDiag({ level: 'error', source: 'unhandled', message }), reason);
  };
  w.addEventListener('error', onError);
  w.addEventListener('unhandledrejection', onRejection);
  return () => {
    w.removeEventListener('error', onError);
    w.removeEventListener('unhandledrejection', onRejection);
  };
}

/** 接口失败：记一条，带请求 ID（方案 §4.3）。启动时没登录问身份的 401 是正常流程，不记。 */
export function recordApiFailure(input: { method: string; path: string; status: number; code: string; requestId?: string }): void {
  if (input.status === 401 && input.path === '/auth/me') return;
  const entry = recordDiag({
    level: input.status >= 500 || input.status === 0 ? 'error' : 'warn',
    source: 'api',
    message: `${input.method} ${input.path} → ${input.status === 0 ? '网络错误' : input.status} ${input.code}`,
    requestId: input.requestId,
  });
  log(entry);
}
