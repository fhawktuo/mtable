import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Field, FilterGroup, RecordItem, SortItem, Table } from '@/api/types';
import { ApiError } from '@/api/client';
import { searchTableRecords } from '@/api/records';
import { LookupTablesProvider } from '@/shared/lookup';
import { DrilldownDrawer, DrilldownTable, drillTarget } from './DrilldownDrawer';

vi.mock('@/api/records', () => ({ searchTableRecords: vi.fn() }));

afterEach(cleanup);

const field = (id: string, type: Field['type']): Field => ({
  id, tableId: 'table', name: id, type, options: null, isPrimary: false, isRequired: false,
  isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
});

describe('下钻表格', () => {
  it('查看全部沿用表格排序、私有和全局筛选，保留首屏顺序与总数并可续页', async () => {
    const sort: SortItem[] = [{ fieldId: '名称', direction: 'desc' }];
    const own: FilterGroup = { conj: 'or', children: Array(50).fill({ fieldId: '名称', op: 'is_not_empty' }) };
    const global: FilterGroup = { conj: 'and', children: [{ fieldId: '名称', op: 'contains', value: '记录' }] };
    const target = drillTarget({
      id: 'widget', type: 'table', title: '最近 5 条', source: { tableId: 'table', filter: own, sort, limit: 5 },
    }, global, null, '全部记录');
    const records = Array.from({ length: 101 }, (_, i): RecordItem => ({
      id: 'record-' + i, tableId: 'table', version: 1, data: { 名称: '记录' + String(101 - i).padStart(3, '0') },
      createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
    }));
    vi.mocked(searchTableRecords)
      .mockResolvedValueOnce({ records: records.slice(0, 100), page: { limit: 100, nextCursor: 'next', total: 101 } })
      .mockResolvedValueOnce({ records: records.slice(-1), page: { limit: 100, nextCursor: null, total: null } });
    const table = { id: 'table', fields: [field('名称', 'singleLineText')] } as Table;
    render(<DrilldownDrawer target={target} table={table} timeZone="UTC" onClose={vi.fn()} />);
    await screen.findByText('共 101 条，已显示 100 条');
    const query = { widgetId: 'widget', filter: global, sort, limit: 100, timeZone: 'UTC' };
    expect(searchTableRecords).toHaveBeenCalledWith('table', expect.objectContaining({ ...query, cursor: null }));
    expect([...document.querySelectorAll('tbody tr')].slice(0, 5).map((tr) => tr.textContent)).toEqual(records.slice(0, 5).map((r) => r.data.名称));
    fireEvent.click(screen.getByText('加载更多'));
    await screen.findByText('记录001');
    expect(searchTableRecords).toHaveBeenLastCalledWith('table', expect.objectContaining({ ...query, cursor: 'next' }));
    expect(document.querySelectorAll('tbody tr')).toHaveLength(101);
    expect(screen.getByText('共 101 条')).toBeTruthy();
    expect(screen.queryByText('加载更多')).toBeNull();
  });

  it('续页遇到网络错误可重试原页，组件筛选变化使游标失效后改为重取首页', async () => {
    const filter: FilterGroup = { conj: 'and', children: [{ fieldId: '名称', op: 'is_not_empty' }] };
    const target = drillTarget({
      id: 'widget', type: 'table', title: '明细', source: { tableId: 'table', filter },
    }, null, null, '全部记录');
    const table = { id: 'table', fields: [field('名称', 'singleLineText')] } as Table;
    const row = (name: string): RecordItem => ({
      id: name, tableId: 'table', version: 1, data: { 名称: name },
      createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
    });
    const search = vi.mocked(searchTableRecords).mockClear()
      .mockResolvedValueOnce({ records: [row('旧记录')], page: { limit: 100, nextCursor: 'old', total: 2 } })
      .mockRejectedValueOnce(new ApiError(0, 'NETWORK_ERROR', '网络错误'))
      .mockRejectedValueOnce(new ApiError(400, 'CURSOR_STALE', '游标已失效'))
      .mockResolvedValueOnce({ records: [row('新记录')], page: { limit: 100, nextCursor: null, total: 1 } });
    render(<DrilldownDrawer target={target} table={table} timeZone="UTC" onClose={vi.fn()} />);
    fireEvent.click(await screen.findByText('加载更多'));
    fireEvent.click(await screen.findByText('重试'));
    await screen.findByText('新记录');
    expect(screen.queryByText('旧记录')).toBeNull();
    expect(screen.getByText('共 1 条')).toBeTruthy();
    expect(search.mock.calls.map(([, query]) => [query.widgetId, query.cursor])).toEqual([
      ['widget', null], ['widget', 'old'], ['widget', 'old'], ['widget', null],
    ]);
  });

  it.each([
    { op: 'is_within' as const, value: 'today', requests: 2 },
    { op: 'eq' as const, value: '2026-12-29', requests: 1 },
  ])('组件私有筛选 $op 跨日后共查询 $requests 次', async ({ op, value, requests }) => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
    try {
      vi.setSystemTime(new Date('2026-12-29T23:59:55Z'));
      const filter: FilterGroup = { conj: 'and', children: [{ fieldId: '日期', op, value }] };
      const target = drillTarget({
        id: 'widget', type: 'table', title: '明细', source: { tableId: 'table', filter },
      }, null, null, '全部记录');
      const search = vi.mocked(searchTableRecords).mockClear().mockResolvedValue({
        records: [], page: { limit: 100, nextCursor: null, total: 0 },
      });
      await act(async () => { render(<DrilldownDrawer target={target} timeZone="UTC" onClose={vi.fn()} />); });
      expect(search).toHaveBeenCalledTimes(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
      expect(search).toHaveBeenCalledTimes(requests);
      expect(search).toHaveBeenLastCalledWith('table', expect.objectContaining({ widgetId: 'widget', filter: null, cursor: null }));
    } finally {
      vi.useRealTimers();
    }
  });

  it('图表按指标值排序时不将图表排序写入明细查询', () => {
    const extra = { fieldId: 'name', op: 'eq' as const, value: '甲' };
    const target = drillTarget({
      id: 'chart', type: 'bar', title: '分类', source: { tableId: 't', groupBy: { fieldId: 'name' }, sort: 'value_desc', aggregate: { fieldId: 'name', fn: 'count' } },
    }, null, extra, '甲');
    expect(target.sort).toEqual([]);
    expect(target.widgetId).toBeUndefined();
    expect(target.filter).toEqual({ conj: 'and', children: [extra] });
  });
  it('无私有筛选的多系列图表下钻时，50 条全局规则和三个维度分开提交', async () => {
    const global: FilterGroup = { conj: 'and', children: Array(50).fill({ fieldId: 'name', op: 'is_not_empty' }) };
    const drill: FilterGroup = { conj: 'and', children: ['name', 'shop', 'category'].map((fieldId) => ({ fieldId, op: 'eq', value: '甲' })) };
    const target = drillTarget({
      id: 'chart', type: 'bar', title: '分类', source: {
        tableId: 't', groupBy: { fieldId: 'name' }, seriesBy: [{ fieldId: 'shop' }, { fieldId: 'category' }],
        aggregate: { fieldId: 'name', fn: 'count' },
      },
    }, global, drill, '甲');
    vi.mocked(searchTableRecords).mockResolvedValueOnce({ records: [], page: { limit: 100, nextCursor: null, total: 0 } });
    render(<DrilldownDrawer target={target} timeZone="UTC" onClose={vi.fn()} />);
    await screen.findByText('没有记录');
    expect(searchTableRecords).toHaveBeenLastCalledWith('t', expect.objectContaining({ widgetId: 'chart', filter: global, drill }));
  });
  it('普通字段从 data 读取，汇总与条件汇总从 derived 读取', () => {
    const fields = [field('名称', 'singleLineText'), field('汇总', 'rollup'), field('条件汇总', 'conditionalRollup')];
    fields[2]!.options = { tableId: 'target', targetFieldId: '城市', agg: 'values' };
    const tables = [{ id: 'target', fields: [field('城市', 'singleLineText')] }] as Table[];
    const record: RecordItem = {
      id: 'record', tableId: 'table', version: 1,
      data: { '名称': '订单甲', '汇总': 999 }, derived: { '汇总': 123, '条件汇总': ['上海', '北京'] },
      createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
    };
    render(<LookupTablesProvider tables={tables}><DrilldownTable fields={fields} records={[record]} timeZone="Asia/Shanghai" /></LookupTablesProvider>);
    const row = screen.getAllByRole('row')[1]!;
    expect(within(row).getByText('订单甲')).toBeTruthy();
    expect(within(row).getByText('123')).toBeTruthy();
    expect(within(row).getByText('上海, 北京')).toBeTruthy();
    expect(within(row).queryByText('999')).toBeNull();
  });
});
