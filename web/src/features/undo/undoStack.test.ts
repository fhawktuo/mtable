import { describe, expect, it } from 'vitest';
import {
  UNDO_STACK_LIMIT,
  UNDO_TTL_MS,
  isEditableTarget,
  isUndoShortcut,
  labelFor,
  loadStack,
  pushUndo,
  saveStack,
  storageKey,
  type UndoEntry,
} from './undoStack';

const entry = (i: number, at = Date.now()): UndoEntry => ({ id: `txn-${i}`, label: '修改记录', at });

/** 测试用的 sessionStorage 替身（jsdom 的也行，这里要能看进去） */
function fakeStorage() {
  const map = new Map<string, string>();
  const s = {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
    clear: () => map.clear(),
    get length() {
      return map.size;
    },
    key: (i: number) => [...map.keys()][i] ?? null,
  };
  return { s: s as Storage, map };
}

describe('C1 撤销栈 · 纯函数', () => {
  it('labelFor：只有记录的交互写入给提示文字，批量按条数，空批量与其它接口不入栈', () => {
    expect(labelFor('POST', '/tables/t1/records', { data: {} })).toBe('新增记录');
    expect(labelFor('PATCH', '/records/r1', { data: { a: 1 } })).toBe('修改记录');
    expect(labelFor('DELETE', '/records/r1', undefined)).toBe('删除记录');
    expect(labelFor('POST', '/tables/t1/records/bulk', { inserts: [{}, {}], updates: [{}], deletes: [] })).toBe('批量处理 3 条');
    expect(labelFor('POST', '/tables/t1/records/bulk', {})).toBeNull();
    // 导入、结构变更、评论、自动化自己的写入……都不是记录写入
    expect(labelFor('POST', '/tables/t1/fields', { name: 'x' })).toBeNull();
    expect(labelFor('POST', '/tables/t1/records/import', {})).toBeNull();
    expect(labelFor('POST', '/records/r1/comments', { text: 'hi' })).toBeNull();
    expect(labelFor('PUT', '/records/r1', {})).toBeNull();
  });

  it('pushUndo：新的在顶，第 51 次淘汰最早的（C1-4）', () => {
    let entries: UndoEntry[] = [];
    for (let i = 1; i <= UNDO_STACK_LIMIT + 1; i += 1) entries = pushUndo(entries, entry(i));
    expect(entries).toHaveLength(UNDO_STACK_LIMIT);
    expect(entries[0]?.id).toBe('txn-2');
    expect(entries.at(-1)?.id).toBe(`txn-${UNDO_STACK_LIMIT + 1}`);
  });

  it('栈按用户分键存在 sessionStorage；退出（空栈）即删键；坏数据 / 过期条目读不出来', () => {
    const { s, map } = fakeStorage();
    saveStack('u1', [entry(1)], s);
    saveStack('u2', [entry(2)], s);
    expect(map.has(storageKey('u1'))).toBe(true);
    expect(map.has(storageKey('u2'))).toBe(true);
    expect(loadStack('u1', s).map((e) => e.id)).toEqual(['txn-1']);
    expect(loadStack('u2', s).map((e) => e.id)).toEqual(['txn-2']);
    // 清栈 = 删键
    saveStack('u1', [], s);
    expect(map.has(storageKey('u1'))).toBe(false);
    expect(loadStack('u1', s)).toEqual([]);
    // 过期（24 小时前）的条目丢掉；形状不对的也丢掉
    saveStack('u3', [entry(1, Date.now() - UNDO_TTL_MS - 1), entry(2, Date.now() - 1000)], s);
    expect(loadStack('u3', s).map((e) => e.id)).toEqual(['txn-2']);
    s.setItem(storageKey('u4'), JSON.stringify([{ id: 1 }, 'x', entry(9)]));
    expect(loadStack('u4', s).map((e) => e.id)).toEqual(['txn-9']);
    s.setItem(storageKey('u5'), '{not json');
    expect(loadStack('u5', s)).toEqual([]);
    expect(loadStack('nobody')).toEqual([]);
  });

  it('isUndoShortcut：Ctrl/Cmd+Z 算，Shift（重做）/ Alt / 输入法组合 / 单按 z 不算', () => {
    const key = (o: Partial<Parameters<typeof isUndoShortcut>[0]>) => ({ key: 'z', shiftKey: false, altKey: false, ctrlKey: false, metaKey: false, isComposing: false, ...o });
    expect(isUndoShortcut(key({ ctrlKey: true }))).toBe(true);
    expect(isUndoShortcut(key({ metaKey: true, key: 'Z' }))).toBe(true);
    expect(isUndoShortcut(key({ ctrlKey: true, shiftKey: true }))).toBe(false);
    expect(isUndoShortcut(key({ ctrlKey: true, altKey: true }))).toBe(false);
    expect(isUndoShortcut(key({ ctrlKey: true, isComposing: true }))).toBe(false);
    expect(isUndoShortcut(key({}))).toBe(false);
    expect(isUndoShortcut(key({ ctrlKey: true, key: 'y' }))).toBe(false);
  });

  it('isEditableTarget：输入框 / 下拉 / 可编辑区域里让给原生撤销，网格与工具栏上归我们', () => {
    document.body.innerHTML = `
      <div id="grid" tabindex="-1"><span class="cell">甲</span></div>
      <div class="ant-select"><input role="combobox" id="sel" /></div>
      <div id="rich" contenteditable="true"><b id="rich-b">x</b></div>
      <textarea id="ta"></textarea>
      <button id="btn">撤销</button>
    `;
    const q = (s: string) => document.querySelector(s)!;
    expect(isEditableTarget(document.querySelector('#grid .cell'))).toBe(false);
    expect(isEditableTarget(q('#btn'))).toBe(false);
    expect(isEditableTarget(document.body)).toBe(false);
    expect(isEditableTarget(null)).toBe(false);
    expect(isEditableTarget(q('textarea'))).toBe(true);
    expect(isEditableTarget(q('#sel'))).toBe(true);
    expect(isEditableTarget(q('#rich-b'))).toBe(true);
    // 动态设的 isContentEditable 也算
    const d = document.createElement('div');
    document.body.appendChild(d);
    Object.defineProperty(d, 'isContentEditable', { value: true });
    expect(isEditableTarget(d)).toBe(true);
  });
});
