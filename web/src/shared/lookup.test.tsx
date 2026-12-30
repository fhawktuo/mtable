import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { Field, RecordItem, Table } from '@/api/types';
import { CellDisplay } from '@/features/grid/CellDisplay';
import { copyCells } from '@/features/grid/clipboard';
import { LookupTablesProvider, lookupField, lookupText } from './lookup';

const field = (id: string, tableId: string, type: Field['type'], options: Field['options']): Field =>
  ({ id, tableId, type, options } as Field);
const link = field('link', 'source', 'link', { tableId: 'target' });
const lookup = field('lookup', 'source', 'rollup', { linkFieldId: 'link', targetFieldId: 'status', agg: 'values' });
const conditional = field('conditional', 'source', 'conditionalRollup', { tableId: 'target', targetFieldId: 'tags', agg: 'values' });
const status = field('status', 'target', 'singleSelect', { choices: [{ id: 'a', name: '完成', color: null }, { id: 'b', name: '待办', color: null }] });
const tags = field('tags', 'target', 'multiSelect', { choices: [{ id: 'a', name: '完成', color: null }, { id: 'b', name: '待办', color: null }] });
const tables = [{ id: 'source', fields: [link, lookup, conditional] }, { id: 'target', fields: [status, tags] }] as Table[];
afterEach(cleanup);

describe('查找引用显示', () => {
  it('解析关联和条件汇总的目标字段并显示选项名称', () => {
    expect(lookupField(lookup, tables)).toBe(status);
    expect(lookupField(conditional, tables)).toBe(tags);
    expect(lookupText(status, ['a', 'b'], 'Asia/Shanghai')).toBe('完成, 待办');
    expect(lookupText(tags, [['a', 'b']] as never, 'Asia/Shanghai')).toBe('完成, 待办');
    expect(lookupText(undefined, ['a'], 'Asia/Shanghai')).toBe('查找引用不可用');
  });
  it('网格和复制使用相同的目标选项名称', () => {
    render(<LookupTablesProvider tables={tables}><CellDisplay field={lookup} value={['a', 'b']} timeZone="Asia/Shanghai" /></LookupTablesProvider>);
    expect(screen.getByText('完成, 待办')).toBeTruthy();
    const record = { data: {}, derived: { lookup: ['a', 'b'] } } as unknown as RecordItem;
    expect(copyCells([record], [lookup], undefined, { tables, timeZone: 'Asia/Shanghai' })).toBe('完成, 待办');
  });
});
