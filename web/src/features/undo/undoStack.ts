/**
 * C1 撤销栈（实施方案 12 · C1）：纯函数部分，便于单测。
 * 栈只在当前标签页（sessionStorage）、按用户分键；最多保留 UNDO_STACK_LIMIT 条，满了淘汰最早的。
 * 服务端另有 50 条 / 24 小时的限制，这里两边都对齐。
 */
export const UNDO_STACK_LIMIT = 50;
/** 服务端只保留 24 小时；前端加载时顺手把过期的丢掉，免得提示能撤、按下去却 410 */
export const UNDO_TTL_MS = 24 * 60 * 60 * 1000;

export interface UndoEntry {
  /** 服务端签发的事务 id（X-MT-Transaction-Id） */
  id: string;
  /** 给人看的动作名，工具栏提示用 */
  label: string;
  at: number;
}

/** 只有记录的交互写入才入栈：返回提示文字；其它接口返回 null */
export function labelFor(method: string, path: string, body: unknown): string | null {
  if (method === 'POST' && /^\/tables\/[^/]+\/records$/.test(path)) return '新增记录';
  if (method === 'PATCH' && /^\/records\/[^/]+$/.test(path)) return '修改记录';
  if (method === 'DELETE' && /^\/records\/[^/]+$/.test(path)) return '删除记录';
  if (method === 'POST' && /^\/tables\/[^/]+\/records\/bulk$/.test(path)) {
    const b = (body ?? {}) as { inserts?: unknown[]; updates?: unknown[]; deletes?: unknown[] };
    const n = (b.inserts?.length ?? 0) + (b.updates?.length ?? 0) + (b.deletes?.length ?? 0);
    // 空批量服务端不签发事务 id；真到了这里也不该压一个撤无可撤的动作
    return n > 0 ? `批量处理 ${n} 条` : null;
  }
  return null;
}

/** 压栈（新的在顶 = 数组末尾），超过上限淘汰最早的 */
export function pushUndo(entries: readonly UndoEntry[], entry: UndoEntry): UndoEntry[] {
  const next = [...entries, entry];
  return next.length > UNDO_STACK_LIMIT ? next.slice(next.length - UNDO_STACK_LIMIT) : next;
}

export function storageKey(userId: string): string {
  return `mt.undo.${userId}`;
}

export function loadStack(userId: string, storage: Storage | null = safeStorage()): UndoEntry[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(storageKey(userId));
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const fresh = Date.now() - UNDO_TTL_MS;
    return parsed.filter((e) => isEntry(e) && e.at > fresh).slice(-UNDO_STACK_LIMIT);
  } catch {
    return [];
  }
}

export function saveStack(
  userId: string,
  entries: readonly UndoEntry[],
  storage: Storage | null = safeStorage(),
): void {
  if (!storage) return;
  try {
    if (!entries.length) storage.removeItem(storageKey(userId));
    else storage.setItem(storageKey(userId), JSON.stringify(entries.slice(-UNDO_STACK_LIMIT)));
  } catch {
    // 隐私模式 / 配额满：栈只在内存里，这次会话照样能撤
  }
}

function safeStorage(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

/** 退出账号清栈：登录态模块（任何页面都加载）直接调，不依赖撤销栈所在的路由块有没有加载 */
export function clearStack(userId: string, storage: Storage | null = safeStorage()): void {
  if (!storage) return;
  try {
    storage.removeItem(storageKey(userId));
  } catch {
    // 拿不到 storage 就没什么可清的
  }
}

function isEntry(v: unknown): v is UndoEntry {
  if (!v || typeof v !== 'object') return false;
  const e = v as Partial<UndoEntry>;
  return typeof e.id === 'string' && typeof e.label === 'string' && typeof e.at === 'number';
}

/** 输入框、下拉、可编辑区域里 Ctrl/Cmd+Z 留给原生撤销 */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  return Boolean(
    target.closest(
      'input, textarea, select, [contenteditable=""], [contenteditable="true"], [role="combobox"], [role="textbox"], [role="searchbox"]',
    ),
  );
}

/** Ctrl/Cmd+Z（不带 Shift / Alt，不在输入法组合中）= 撤销最近一次写入 */
export function isUndoShortcut(
  e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'altKey' | 'ctrlKey' | 'metaKey' | 'isComposing'>,
): boolean {
  if (e.isComposing || e.shiftKey || e.altKey) return false;
  if (e.key.toLowerCase() !== 'z') return false;
  return e.ctrlKey || e.metaKey;
}
