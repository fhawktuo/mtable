import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { Field, FilterGroup, SortItem } from '@/api/types';
import { GroupEditor } from './GroupEditor';
import { SortDropdown } from './SortDropdown';
import { isFilterable, newRule } from './filterDraft';

const make = (type: Field['type'], id: string = type): Field => ({
  id, name: id, type, options: null, isPrimary: false, tableId: 't',
  isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
});
const unsupported = [make('attachment'), make('button'), make('rollup'), make('conditionalRollup')];
const empty: FilterGroup = { conj: 'and', children: [] };

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it('添加条件和条件组均跳过无算子的字段，保留有效关联和公式条件', () => {
  const fields = [...unsupported, { ...make('link', '失效关联'), invalidated: true }, make('link'), make('formula')];
  expect(fields.filter(isFilterable).map((f) => f.id)).toEqual(['link', 'formula']);
  expect(newRule(fields, 'attachment')).toMatchObject({ fieldId: 'link', op: 'contains' });
  const change = vi.fn();
  const { rerender } = render(<GroupEditor fields={fields} group={empty} onChange={change} />);
  fireEvent.click(screen.getByText('添加条件'));
  expect(change.mock.calls[0]?.[0].children).toMatchObject([{ fieldId: 'link', op: 'contains', value: [] }]);
  fireEvent.click(screen.getByText('添加条件组'));
  expect(change.mock.calls[1]?.[0].children).toMatchObject([{ children: [{ fieldId: 'link', op: 'contains' }] }]);
  rerender(<GroupEditor fields={unsupported} group={empty} onChange={change} />);
  expect(screen.getByText('添加条件').closest('button')?.disabled).toBe(true);
  expect(screen.getByText('添加条件组').closest('button')?.disabled).toBe(true);
});

it('排序不能选择附件、按钮、成员、关联及汇总，保留公式和日期，最多十个排序键', () => {
  const fields = [
    ...unsupported, make('collaborator'), make('createdBy'), make('updatedBy'), make('link'), make('formula'),
    ...Array.from({ length: 10 }, (_, i) => make('dateTime', String(i))),
  ];
  const change = vi.fn();
  const panel = (value: SortItem[]) => <SortDropdown fields={fields} saved={[]} value={value}
    onChange={change} onSave={vi.fn()} open onOpenChange={vi.fn()} processing={false} />;
  const { rerender } = render(panel([]));
  fireEvent.click(screen.getByText('添加排序'));
  expect(change).toHaveBeenCalledWith([{ fieldId: 'formula', direction: 'asc' }]);
  rerender(panel([{ fieldId: 'formula', direction: 'asc' }]));
  fireEvent.click(screen.getByText('添加排序'));
  expect(change.mock.calls[1]?.[0][1]).toMatchObject({ fieldId: '0', direction: 'asc' });
  rerender(panel(Array.from({ length: 10 }, (_, i) => ({ fieldId: String(i), direction: 'desc' }))));
  expect(screen.getByText('添加排序').closest('button')?.disabled).toBe(true);
});
