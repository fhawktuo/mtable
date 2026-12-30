import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { Field, KanbanStack, KanbanView, RecordItem, Table } from '@/api';
import { getKanban } from '@/api/views';
import { updateRecord } from '@/api/records';
import { ApiError } from '@/api/client';
import { KanbanBoard } from './KanbanBoard';

vi.mock('@/api/views', () => ({ getKanban: vi.fn() }));
vi.mock('@/api/records', () => ({ updateRecord: vi.fn() }));
const openNew = vi.hoisted(() => vi.fn());
vi.mock('@/features/record/RecordDrawerProvider', () => ({ useRecordDrawer: () => ({ subscribe: () => () => {}, openNew }) }));

const keys = ['甲', '乙', '丙', null];
const name: Field = {
  id: 'name', name: '名称', tableId: 'table', type: 'singleLineText', options: null,
  isPrimary: true, isRequired: false, isUnique: false, defaultValue: null, description: null,
  position: 0, createdAt: '', updatedAt: '',
};
const tags: Field = {
  ...name, id: 'tags', type: 'multiSelect', name: '标签', isPrimary: false,
  options: { choices: keys.filter((id) => id !== null).map((id) => ({ id, name: id, color: null })) },
};
const table = {
  id: 'table', allowImport: false, allowExport: false, fields: [name, tags],
} as Table;
const view = { id: 'view', type: 'kanban', config: { groupFieldId: 'tags', cardFieldIds: ['tags'] } } as KanbanView;
const record: RecordItem = {
  id: 'task', tableId: 'table', version: 3, data: { name: '待办', tags: ['甲', '乙'] },
  createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
};
const stacks = keys.map((key, i) => ({
  key, value: key, label: key, count: i < 2 ? 1 : 0, records: i < 2 ? [record] : [],
})) as KanbanStack[];

function columns() {
  return [...document.querySelectorAll('section[data-stack]')];
}

beforeEach(async () => {
  vi.mocked(getKanban).mockResolvedValue({ stacks });
  // 保持写入未决，直接检查刷新前各列的数量和卡片内容。
  vi.mocked(updateRecord).mockImplementation(() => new Promise(() => {}));
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const column = this.closest('section[data-stack]');
    if (!column) return new DOMRect(0, 0, 1500, 800);
    const x = columns().indexOf(column) * 300;
    return this.hasAttribute('data-card') ? new DOMRect(x + 8, 40, 272, 80) : new DOMRect(x, 40, 288, 100);
  });
  render(<KanbanBoard table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} />);
  await screen.findAllByText('待办');
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

it.each([
  [0, 2, ['乙', '丙'], [0, 1, 1, 0]],
  [1, 2, ['甲', '丙'], [1, 0, 1, 0]],
  [0, 1, ['乙'], [0, 1, 0, 0]],
  [0, 3, ['乙'], [0, 1, 0, 0]],
] as const)('第 %i 列拖到第 %i 列，正确更新所有副本与计数', async (from, to, tags, counts) => {
  const card = columns()[from]!.querySelector('[data-card]')!;
  const pointer = (index: number) => ({ isPrimary: true, button: 0, clientX: index * 300 + 100, clientY: 70 });
  fireEvent.pointerDown(card, pointer(from));
  fireEvent.pointerMove(document, { ...pointer(from), clientY: 80 });
  fireEvent.pointerMove(document, pointer(to));
  await waitFor(() => expect(columns()[to]!.querySelector('[data-drop-target]')).toBeTruthy());
  fireEvent.pointerUp(document, pointer(to));
  expect(updateRecord).toHaveBeenCalledExactlyOnceWith('task', { tags }, 3, expect.any(String));
  expect(columns().map((el) => Number(el.querySelector('header span:nth-child(3)')!.textContent))).toEqual(counts);
  expect(columns().map((el) => el.querySelectorAll('[data-card]').length)).toEqual(counts);
  for (const card of document.querySelectorAll('[data-card]')) {
    expect([...card.querySelectorAll('span.mt-ellipsis')].map((el) => el.textContent)).toEqual(tags);
  }
});

it('用键盘从甲列经过同一记录的乙列移动至丙列', async () => {
  const card = columns()[0]!.querySelector<HTMLElement>('[data-card]')!;
  card.focus();
  fireEvent.keyDown(card, { code: 'Space' });
  await waitFor(() => expect(card.dataset.dragging).toBe('true'));
  for (const to of [1, 2]) {
    fireEvent.keyDown(document, { code: 'ArrowRight' });
    await waitFor(() => expect(columns()[to]!.querySelector('[data-drop-target]')).toBeTruthy());
  }
  fireEvent.keyDown(document, { code: 'Space' });
  expect(updateRecord).toHaveBeenCalledExactlyOnceWith('task', { tags: ['乙', '丙'] }, 3, expect.any(String));
});

it('切换隐藏空列只重置本地展开状态，仍可就地新增，修改排序才重新读取', async () => {
  cleanup();
  const empty = stacks.slice(0, 3).map((s) => ({ ...s, count: 0, records: [] }));
  vi.mocked(getKanban).mockResolvedValue({ stacks: empty });
  const folded = { ...view, config: { ...view.config, hideEmptyStacks: true } };
  const { rerender } = render(<KanbanBoard table={table} view={folded} setTable={vi.fn()} reloadTable={vi.fn()} />);
  await screen.findByText('已折叠 3 个空分组');
  const target = document.querySelectorAll('[data-collapsed]')[1]!;
  fireEvent.click(target);
  expect(columns()).toHaveLength(1);
  fireEvent.click(columns()[0]!.querySelector('footer button')!);
  expect(openNew).toHaveBeenCalledWith({ tags: ['乙'] });
  const requests = vi.mocked(getKanban).mock.calls.length;
  rerender(<KanbanBoard table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} />);
  expect(columns()).toHaveLength(3);
  rerender(<KanbanBoard table={table} view={folded} setTable={vi.fn()} reloadTable={vi.fn()} />);
  expect(await screen.findByText('已折叠 3 个空分组')).toBeTruthy();
  expect(columns()).toHaveLength(0);
  expect(getKanban).toHaveBeenCalledTimes(requests);
  const sorted = { ...folded, config: { ...folded.config, sort: [{ fieldId: 'name', direction: 'asc' as const }] } };
  rerender(<KanbanBoard table={table} view={sorted} setTable={vi.fn()} reloadTable={vi.fn()} />);
  await waitFor(() => expect(getKanban).toHaveBeenCalledTimes(requests + 1));
});

it('保存空列设置与实时回读的属性顺序不同时保留续页，筛选值变化仍重取', async () => {
  cleanup();
  const first = { ...stacks[0]!, count: 2, nextCursor: 'next' };
  const second = { ...first, records: [{ ...record, id: 'second', data: { name: '待办二' } }], nextCursor: null };
  const load = vi.mocked(getKanban).mockClear().mockResolvedValueOnce({ stacks: [first] }).mockResolvedValueOnce({ stacks: [second] });
  const rule = { fieldId: 'name', op: 'contains' as const, value: '待办' };
  const sort = [{ direction: 'asc' as const, fieldId: 'name' }, { direction: 'desc' as const, fieldId: 'tags' }];
  const initial = { ...view.config, filter: { children: [rule], conj: 'and' as const }, sort };
  const board = (config: KanbanView['config']) => (
    <KanbanBoard table={table} view={{ ...view, config }} setTable={vi.fn()} reloadTable={vi.fn()} />
  );
  const { rerender } = render(board(initial));
  fireEvent.click(await screen.findByText(/加载更多/));
  await screen.findByText('待办二');
  rerender(board({
    ...initial, hideEmptyStacks: true, filter: { conj: 'and', children: [rule] },
    sort: sort.map(({ fieldId, direction }) => ({ fieldId, direction })),
  }));
  rerender(board({ ...initial, hideEmptyStacks: true }));
  expect(load).toHaveBeenCalledTimes(2);
  expect(screen.getByText('待办二')).toBeTruthy();
  const filtered = { ...initial, filter: { ...initial.filter, children: [{ ...rule, value: '其他' }] } };
  rerender(board(filtered));
  await waitFor(() => expect(load).toHaveBeenCalledTimes(3));
  rerender(board({ ...filtered, sort: [...sort].reverse() }));
  await waitFor(() => expect(load).toHaveBeenCalledTimes(4));
});

it.each(['游标失效', '列已清空'])('续页时%s，重取首页并丢弃旧卡片', async (reason) => {
  cleanup();
  const first = { ...stacks[0]!, count: 2, nextCursor: 'next' };
  const empty = { ...first, count: 0, records: [], nextCursor: null };
  const load = vi.mocked(getKanban).mockResolvedValueOnce({ stacks: [first] });
  if (reason === '游标失效') load.mockRejectedValueOnce(new ApiError(400, 'CURSOR_STALE', '游标已失效'));
  else load.mockResolvedValueOnce({ stacks: [empty] });
  load.mockResolvedValueOnce({ stacks: [empty] });
  render(<KanbanBoard table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} />);
  fireEvent.click(await screen.findByText(/加载更多/));
  await waitFor(() => expect(screen.queryByText('待办')).toBeNull());
  expect(load.mock.calls.at(-2)?.[1]?.page).toEqual({ key: '甲', cursor: 'next' });
  expect(load.mock.calls.at(-1)?.[1]?.page).toBeUndefined();
  expect(columns()).toHaveLength(1);
});

it('隐藏空列时拖走最后一张卡片，空列可以重新展开新增', async () => {
  cleanup();
  render(<KanbanBoard table={table} view={{ ...view, config: { ...view.config, hideEmptyStacks: true } }}
    setTable={vi.fn()} reloadTable={vi.fn()} />);
  await screen.findAllByText('待办');
  const card = columns()[0]!.querySelector<HTMLElement>('[data-card]')!;
  card.focus();
  fireEvent.keyDown(card, { code: 'Space' });
  await waitFor(() => expect(card.dataset.dragging).toBe('true'));
  fireEvent.keyDown(document, { code: 'ArrowRight' });
  await waitFor(() => expect(columns()[1]!.querySelector('[data-drop-target]')).toBeTruthy());
  fireEvent.keyDown(document, { code: 'Space' });
  await screen.findByText('已折叠 3 个空分组');
  fireEvent.click(document.querySelector('[data-collapsed]')!);
  fireEvent.click(columns()[0]!.querySelector('footer button')!);
  expect(openNew).toHaveBeenCalledWith({ tags: ['甲'] });
});
