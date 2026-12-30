import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { Field, FilterGroup, GanttView, RecordItem, Table } from '@/api';
import { searchRecords } from '@/api';
import { getDependencies } from '@/api/views';
import { matchesFilter } from '@/shared/filterEval';
import { GanttBoard } from './GanttBoard';

vi.mock('@/api/records', () => ({ searchRecords: vi.fn() }));
vi.mock('@/api/views', () => ({ getDependencies: vi.fn() }));
vi.mock('@/features/record/RecordDrawerProvider', () => ({ useRecordDrawer: () => ({ subscribe: () => () => {} }) }));

const field = (id: string, type: Field['type'], options: Field['options'] = null): Field => ({
  id, name: id, type, tableId: 't', options, isPrimary: id === 'title', isRequired: false,
  isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
});
const fields = [field('title', 'singleLineText'), field('start', 'date'), field('pre', 'link', { tableId: 't', multiple: true })];
const table = { id: 't', fields, allowImport: false, allowExport: false } as Table;
const row = (id: string, start: string | null): RecordItem => ({
  id, tableId: 't', version: 1, data: { title: id, start }, createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
});

function show(filter: FilterGroup | null, predecessorFieldId: string | null = null) {
  const view: GanttView = {
    id: 'v', type: 'gantt', tableId: 't', name: '排期', position: 0, createdAt: '', updatedAt: '',
    config: { startFieldId: 'start', endFieldId: null, displayFieldId: null, predecessorFieldId, includeWeekends: true, filter, sort: [] },
  };
  return render(<GanttBoard table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} />);
}

afterEach(() => { cleanup(); vi.clearAllMocks(); });

it('服务端先合并原 OR 筛选和非空日期，前 1000 条无日期也能看到第 1001 条', async () => {
  const all = [
    ...Array.from({ length: 1000 }, (_, i) => row('任务' + i, null)),
    row('任务1001', '2026-12-29'), row('无关记录', '2026-12-30'),
  ];
  const base: FilterGroup = { conj: 'or', children: [{ fieldId: 'title', op: 'starts_with', value: '任务' }] };
  vi.mocked(searchRecords).mockImplementationOnce(async (_, params) => {
    const rows = all.filter((r) => matchesFilter(r, params.filter!, { fields, nowMs: 0, timeZone: 'UTC' }));
    return { records: rows.slice(0, params.limit), page: { limit: 1000, nextCursor: null, total: rows.length } };
  });
  show(base);
  await screen.findByText('1 条记录');
  expect(searchRecords).toHaveBeenCalledWith('v', expect.objectContaining({
    filter: { conj: 'and', children: [base, { fieldId: 'start', op: 'is_not_empty' }] }, limit: 1000,
  }));
  expect(document.querySelector('[data-gantt-bar="任务1001"]')).toBeTruthy();
});

it('续页前不报空，跨页前置线和截断提示随记录一起显示', async () => {
  const first = row('a', '2026-12-28');
  const second = row('b', '2026-12-29');
  vi.mocked(searchRecords)
    .mockResolvedValueOnce({ records: [first], page: { limit: 1000, nextCursor: 'more', total: 2 } })
    .mockResolvedValueOnce({ records: [second], page: { limit: 1000, nextCursor: null, total: null } });
  vi.mocked(getDependencies).mockResolvedValueOnce({
    fieldId: 'pre', truncated: true, conflicts: [],
    dependencies: [{ fieldId: 'pre', fromRecordId: 'a', toRecordId: 'b', kind: 'FS', lagDays: 0 }],
  });
  show(null, 'pre');
  expect(document.querySelector('[data-gantt-empty]')).toBeNull();
  await waitFor(() => expect(document.querySelector('[data-dep-line="a>b"]')).toBeTruthy());
  const filter = { conj: 'and', children: [{ fieldId: 'start', op: 'is_not_empty' }] };
  expect(searchRecords).toHaveBeenLastCalledWith('v', expect.objectContaining({ filter, cursor: 'more' }));
  expect(getDependencies).toHaveBeenCalledWith('v', expect.objectContaining({ filter, limit: 5000 }), expect.any(AbortSignal));
  expect(screen.getByText('2 条记录')).toBeTruthy();
  expect(screen.getByText(/依赖线和冲突仅覆盖/)).toBeTruthy();
});

it('原筛选已满 50 条时保留原查询，读完没有日期的首页后继续翻页', async () => {
  const base: FilterGroup = { conj: 'and', children: Array.from({ length: 50 }, () => ({ fieldId: 'title', op: 'is_not_empty' })) };
  vi.mocked(searchRecords)
    .mockResolvedValueOnce({ records: [row('无日期', null)], page: { limit: 1000, nextCursor: 'next', total: 2 } })
    .mockResolvedValueOnce({ records: [row('有日期', '2026-12-29')], page: { limit: 1000, nextCursor: null, total: null } });
  show(base);
  await screen.findByText('1 条记录');
  expect(searchRecords).toHaveBeenLastCalledWith('v', expect.objectContaining({ filter: base, cursor: 'next' }));
});
