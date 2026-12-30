
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import type { Field, Table } from '@/api/types';
import type { Widget } from '@/api/types-m2-dash';
import { WidgetConfigDrawer } from './WidgetConfigDrawer';

import { updateWidget } from '@/api/dashboards';
import { searchTableRecords } from '@/api/records';

vi.mock('@/api/dashboards', () => ({ updateWidget: vi.fn() }));
vi.mock('@/api/records', () => ({ searchTableRecords: vi.fn() }));

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = ((q: string) => ({ matches: false, media: q, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
}
afterEach(() => { cleanup(); vi.mocked(updateWidget).mockReset(); });

const AMOUNT = '00000000-0000-4000-8000-000000000001';
const TITLE = '00000000-0000-4000-8000-000000000002';
const KIND = '00000000-0000-4000-8000-000000000003';
const field = (id: string, name: string, type: Field['type']): Field => ({
  id, tableId: 't1', name, type, options: null, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null,
  position: 0, createdAt: '', updatedAt: '',
});
const table = { id: 't1', baseId: 'b1', name: '收支流水', fields: [field(AMOUNT, '金额', 'number'), field(TITLE, '摘要', 'singleLineText'), field(KIND, '类型', 'singleLineText')] } as unknown as Table;

function openDrawer(source: Widget['source'], type: Widget['type'] = 'metric') {
  const widget: Widget = { id: 'w1', dashboardId: 'd1', type, title: '客单价', layout: { x: 0, y: 0, w: 4, h: 6 }, createdAt: '', updatedAt: '', source };
  vi.mocked(searchTableRecords).mockResolvedValue({ records: [], total: 0 } as never);
  render(
    <App>
      <WidgetConfigDrawer open widget={widget} tables={[table]} timeZone="Asia/Shanghai" filters={[]} filterState={{}} onClose={vi.fn()} onSaved={vi.fn()} onDelete={vi.fn()} />
    </App>,
  );
  return widget;
}

const saveButton = () => screen.getByRole('button', { name: /保 存|保存/ });

describe('指标卡配置：单字段 ↔ 聚合公式', () => {
  it('单字段组件切到公式，输入合法公式后保存为 {expr}', async () => {
    const widget = openDrawer({ tableId: 't1', aggregate: { fieldId: AMOUNT, fn: 'sum' } });
    expect(screen.queryByLabelText('聚合公式')).toBeNull();
    fireEvent.click(screen.getByText('公式'));
    const input = screen.getByLabelText('聚合公式') as HTMLTextAreaElement;
    expect(input.value).toBe('');
    fireEvent.change(input, { target: { value: 'SUM([金额]) / COUNT()' } });
    expect(screen.queryByText(/字段只能写在汇总函数里/)).toBeNull();
    expect(saveButton().hasAttribute('disabled')).toBe(false);
    fireEvent.click(saveButton());
    await waitFor(() => expect(updateWidget).toHaveBeenCalledWith('w1', { title: '客单价', source: { tableId: 't1', aggregate: { expr: `SUM({${AMOUNT}}) / COUNT()` } } }));
    expect(widget.source).toEqual({ tableId: 't1', aggregate: { fieldId: AMOUNT, fn: 'sum' } });
  });

  it('公式组件重新打开时显示 [字段名] 写法；写错了就地报错并禁用保存', () => {
    openDrawer({ tableId: 't1', aggregate: { expr: `SUM({${AMOUNT}}) / COUNT()` } });
    const input = screen.getByLabelText('聚合公式') as HTMLTextAreaElement;
    expect(input.value).toBe('SUM([金额]) / COUNT()');
    fireEvent.change(input, { target: { value: '[金额] + 1' } });
    expect(screen.getByText('字段只能写在汇总函数里，如 SUM([字段])')).toBeTruthy();
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    fireEvent.change(input, { target: { value: 'SUM([不存在])' } });
    expect(screen.getByText('字段「不存在」不存在或名称不唯一')).toBeTruthy();
  });
});

describe('图表配置：配色', () => {
  const bar = (patch: Record<string, unknown>) => ({ tableId: 't1', groupBy: { fieldId: TITLE }, aggregate: { fieldId: AMOUNT, fn: 'sum' }, ...patch });

  it('单系列柱状图：旧组件缺省单色，可切到深浅并挑主色，保存时带上 colorMode 与 color', async () => {
    openDrawer(bar({}), 'bar');
    expect((screen.getByRole('radio', { name: '单色' }) as HTMLInputElement).checked).toBe(true);
    fireEvent.click(screen.getByText('深浅'));
    fireEvent.click(screen.getByRole('button', { name: 'green' }));
    fireEvent.click(saveButton());
    await waitFor(() => expect(updateWidget).toHaveBeenCalledWith('w1', { title: '客单价', source: bar({ sort: 'value_desc', colorMode: 'gradient', color: 'green' }) }));
  });

  it('饼图只有按分类 / 突出最大；多系列图表没有配色选项，保存时也不带 colorMode', async () => {
    openDrawer(bar({}), 'pie');
    expect(screen.queryByText('单色')).toBeNull();
    expect(screen.queryByRole('radio', { name: '按分类' })).toBeTruthy();
    cleanup();
    openDrawer(bar({ seriesBy: [{ fieldId: KIND }], aggregate: { fieldId: AMOUNT, fn: 'count' }, colorMode: 'category' }), 'bar');
    expect(screen.queryByText('配色')).toBeNull();
    fireEvent.click(saveButton());
    await waitFor(() => expect(vi.mocked(updateWidget).mock.calls[0]![1].source).not.toHaveProperty('colorMode'));
  });
});
