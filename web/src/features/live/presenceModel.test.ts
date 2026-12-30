import { describe, expect, it } from 'vitest';
import { applyPresence, cellKey, presenceKey, presenceView, prunePresence, type PresenceMap } from './presenceModel';

const frame = (over: Partial<Parameters<typeof applyPresence>[1]> = {}) => ({
  tableId: 't1',
  recordId: null,
  fieldId: null,
  userId: 'u1',
  userName: '张三',
  state: 'viewing' as const,
  ...over,
});

describe('applyPresence', () => {
  it('新来的人进表；同一人的心跳不换 Map 引用；走了删掉', () => {
    let map: PresenceMap = new Map();
    const first = applyPresence(map, frame(), 1);
    expect(first).not.toBe(map);
    expect(first.size).toBe(1);
    map = first;
    const beat = applyPresence(map, frame(), 2);
    expect(beat).toBe(map);
    expect(beat.get(presenceKey(frame()))?.at).toBe(2);
    const gone = applyPresence(map, frame({ state: 'gone' }));
    expect(gone).not.toBe(map);
    expect(gone.size).toBe(0);
    expect(applyPresence(new Map(), frame({ state: 'gone' })).size).toBe(0);
  });

  it('同一个人换格子算两条；状态变了换新 Map', () => {
    const base = applyPresence(new Map(), frame(), 1);
    const editing = applyPresence(base, frame({ recordId: 'r1', fieldId: 'f1', state: 'editing' }), 2);
    expect(editing.size).toBe(2);
    const moved = applyPresence(editing, frame({ recordId: 'r1', fieldId: 'f1', state: 'editing', userName: '李四' }), 3);
    expect(moved).not.toBe(editing);
    expect(moved.get(presenceKey(frame({ recordId: 'r1', fieldId: 'f1' })))?.userName).toBe('李四');
    expect(cellKey('t1', 'r1', null)).toBe('t1|r1|');
  });
});

describe('prunePresence / presenceView', () => {
  it('过期才清，没过期的原样返回', () => {
    const map = applyPresence(new Map(), frame(), 1_000);
    expect(prunePresence(map, 2_000)).toBe(map);
    const pruned = prunePresence(map, 1_000 + 180_001);
    expect(pruned).not.toBe(map);
    expect(pruned.size).toBe(0);
  });

  it('按人去重、去掉自己，正在编辑的排前面', () => {
    let map = applyPresence(new Map(), frame({ userId: 'me', userName: '我' }), 1);
    map = applyPresence(map, frame({ userId: 'u2', userName: '王五' }), 1);
    map = applyPresence(map, frame({ userId: 'u3', recordId: 'r1', fieldId: 'f1', state: 'editing', userName: '赵六' }), 1);
    map = applyPresence(map, frame({ tableId: 't2', userId: 'u4', userName: '别的表' }), 1);
    const view = presenceView(map, 't1', 'me');
    expect(view.users.map((u) => u.userName)).toEqual(['赵六', '王五']);
    expect(view.editing.map((e) => e.userName)).toEqual(['赵六']);
    expect(presenceView(map, null, 'me').users).toEqual([]);
  });
});
