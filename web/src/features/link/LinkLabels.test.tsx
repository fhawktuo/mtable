import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Field, Table } from '@/api/types';
import type { ChartSource, PivotData, PivotSource } from '@/api/types-m2-dash';
import { ChartWidget } from '@/features/dashboard/ChartWidget';
import { PivotWidget } from '@/features/dashboard/PivotWidget';
import { GroupHeaderLabel } from '@/features/grid/GroupHeaderLabel';
import { LinkChips } from './LinkChips';
import { clearLinkLabels, invalidateLinkLabels } from './linkLabels';

const api = vi.hoisted(() => ({ labels: vi.fn() }));
vi.mock('@/api/records', () => ({ recordLabels: api.labels }));
vi.mock('@/features/dashboard/EChart', () => ({ EChart: ({ option }: { option: unknown }) => <pre data-testid="chart">{JSON.stringify(option)}</pre> }));
vi.mock('@/features/dashboard/chartOptions', () => ({ barOption: (points: unknown) => points, lineOption: (points: unknown) => points }));

afterEach(() => { cleanup(); clearLinkLabels(); vi.resetAllMocks(); });

const field = { id: 'link', type: 'link', options: { tableId: 'target' } } as Field;
const table = { fields: [field] } as Table;
const item = (id: string, primary: string) => ({ id, primary });

describe('关联名称', () => {
  it('按当前关联 id 合并请求，替换同长度关联并响应目标改名', async () => {
    const names = new Map([['a', '甲公司'], ['b', '乙公司']]);
    api.labels.mockImplementation(async (_table: string, ids: string[]) => ({
      items: ids.filter((id) => names.has(id)).map((id) => item(id, names.get(id)!)),
    }));
    const { rerender } = render(<><LinkChips field={field} value={['a']} /><LinkChips field={field} value={['b']} /></>);
    await screen.findByText('甲公司');
    await screen.findByText('乙公司');
    expect(api.labels).toHaveBeenCalledTimes(1);
    expect(new Set(api.labels.mock.calls[0]![1])).toEqual(new Set(['a', 'b']));
    names.set('c', '丙公司');
    rerender(<><LinkChips field={field} value={['c']} /><LinkChips field={field} value={['b']} /></>);
    await screen.findByText('丙公司');
    names.set('b', '乙公司改名');
    act(() => invalidateLinkLabels('target', ['b']));
    await screen.findByText('乙公司改名');
    expect(screen.queryByText('乙公司')).toBeNull();
  });

  it('变更期间忽略旧请求，缺失记录显示不可用', async () => {
    let finish!: (v: { items: ReturnType<typeof item>[] }) => void;
    api.labels.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce({ items: [item('a', '新名称')] })
      .mockResolvedValueOnce({ items: [] });
    render(<><LinkChips field={field} value={['a']} /></>);
    await waitFor(() => expect(api.labels).toHaveBeenCalledTimes(1));
    act(() => invalidateLinkLabels('target', ['a']));
    await screen.findByText('新名称');
    await act(async () => finish({ items: [item('a', '旧名称')] }));
    expect(screen.queryByText('旧名称')).toBeNull();
    render(<LinkChips field={field} value={['missing']} />);
    await screen.findByText('记录不可用');
  });

  it('网络暂时失败后自动重试并显示名称', async () => {
    api.labels.mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({ items: [item('retry', '恢复后的名称')] });
    render(<LinkChips field={field} value={['retry']} />);
    await screen.findByText('名称加载失败，正在重试…');
    await screen.findByText('恢复后的名称', {}, { timeout: 4000 });
    expect(api.labels).toHaveBeenCalledTimes(2);
  });

  it('离开失败的关联后停止重试', async () => {
    api.labels.mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({ items: [item('other', '其他名称')] });
    const failed = render(<LinkChips field={field} value={['failed']} />);
    await screen.findByText('名称加载失败，正在重试…');
    render(<LinkChips field={field} value={['other']} />);
    await screen.findByText('其他名称');
    failed.unmount();
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 1200)); });
    expect(api.labels).toHaveBeenCalledTimes(2);
  });

  it('网格关联分组显示主字段', async () => {
    api.labels.mockResolvedValue({ items: [item('group', '分组名称')] });
    render(<GroupHeaderLabel field={field} header={{ key: 'group', label: 'group', color: null, count: 1, values: {} }} />);
    await screen.findByText('分组名称');
  });

  it('仪表盘图表和交叉表使用关联名称并随改名更新', async () => {
    let name = '客户名称';
    api.labels.mockImplementation(async () => ({ items: [item('customer', name)] }));
    const point = { key: 'customer', label: 'customer', color: null, count: 1, agg: 1, filter: null };
    const source = { tableId: 'source', groupBy: { fieldId: 'link' }, aggregate: { fieldId: 'link', fn: 'count' } } as ChartSource;
    const pivotSource = { tableId: 'source', rowFieldId: 'link', colFieldId: 'link', aggregate: { fieldId: 'link', fn: 'count' } } as PivotSource;
    const pivot: PivotData = { columns: [point], rows: [{ ...point, values: { customer: 1 } }] };
    render(<>
      <ChartWidget type="bar" data={{ points: [point] }} source={source} table={table} timeZone="Asia/Shanghai" onDrill={() => {}} />
      <PivotWidget data={pivot} source={pivotSource} table={table} timeZone="Asia/Shanghai" onDrill={() => {}} />
    </>);
    await waitFor(() => expect(screen.getByTestId('chart').textContent).toContain('客户名称'));
    expect(screen.getAllByText('客户名称')).toHaveLength(2);
    name = '客户新名称';
    act(() => invalidateLinkLabels('target', ['customer']));
    await waitFor(() => expect(screen.getAllByText('客户新名称')).toHaveLength(2));
    expect(screen.getByTestId('chart').textContent).toContain('客户新名称');
  });
});
