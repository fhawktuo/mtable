// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';
import type { Field, Table } from '@/api/types';
import { Cell } from './Cell';
import { CellDisplay } from './CellDisplay';
import { LookupTablesProvider } from '@/shared/lookup';

vi.mock('@/features/members/MemberPicker', () => ({ useMemberNames: () => undefined }));
vi.mock('./CommentBadge', () => ({ CommentBadge: () => null }));
afterEach(cleanup);

const field = (id: string, type: Field['type'], options: Field['options'] = null, tableId = 't'): Field => ({
  id, tableId, name: id, type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);
const TZ = 'Asia/Shanghai';
const show = (f: Field, value: unknown, tables?: Table[]) => render(
  tables ? <LookupTablesProvider tables={tables}><CellDisplay field={f} value={value as never} timeZone={TZ} /></LookupTablesProvider>
    : <CellDisplay field={f} value={value as never} timeZone={TZ} />,
).container.textContent ?? '';
const img = () => document.querySelector('[role="img"]');
const fillWidth = () => (document.querySelector('[data-progress-fill]') as HTMLElement | null)?.style.width;

/** 流水（金额 ¥，精度 0）↔ 预算表：预算表上的汇总列继承金额的格式 */
const amount = field('amount', 'number', { precision: 0, format: 'currency', symbol: '¥' }, 'flow');
const flow = { id: 'flow', fields: [amount], views: [] } as unknown as Table;
const back = field('back', 'link', { tableId: 'flow', multiple: true, bidirectional: false, filter: null }, 'budget');
const total = field('total', 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg: 'sum', filter: null }, 'budget');
const list = field('list', 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg: 'values', filter: null }, 'budget');
const budget = { id: 'budget', fields: [back, total, list], views: [] } as unknown as Table;

describe('派生列的逐行错误提示', () => {
  it.each([
    ['rollup', '汇总失效', '汇总引用的表或字段已失效'],
    ['conditionalRollup', '汇总失效', '筛选字段已失效'],
    ['formula', '公式错误', '除数不能为零'],
  ] as const)('%s 在网格和下钻表格中都显示对应类型和原因', (type, label, error) => {
    const f = field('result', type);
    const record = {
      id: 'row', tableId: 't', version: 1, data: {}, derived: { result: null }, formulaErrors: { result: error },
      createdAt: '', updatedAt: '', createdBy: '', updatedBy: '',
    };
    render(<>
      <Cell field={f} record={record} timeZone={TZ} width={160} selected={false} editing={false}
        onSelect={vi.fn()} onStartEdit={vi.fn()} onCancel={vi.fn()} onCommit={vi.fn()} />
      <CellDisplay field={f} value={null} timeZone={TZ} error={error} />
    </>);
    const messages = screen.getAllByTitle(error);
    expect(messages.map((item) => item.textContent)).toEqual([label, label]);
  });
});

describe('F1-2 数值格子的展示', () => {
  it('货币与百分比只出文字，零、负数、空值都对', () => {
    show(field('c', 'number', { precision: 2, format: 'currency', symbol: '¥' }), 12.5);
    expect(screen.getByText('¥12.50')).toBeTruthy();
    expect(img()).toBeNull();
    cleanup();
    show(field('c', 'number', { precision: 2, format: 'currency', symbol: '¥' }), 0);
    expect(screen.getByText('¥0.00')).toBeTruthy();
    cleanup();
    show(field('c', 'number', { precision: 2, format: 'currency', symbol: '¥' }), -1.5);
    expect(screen.getByText('-¥1.50')).toBeTruthy();
    cleanup();
    show(field('p', 'number', { precision: 1, format: 'percent' }), 0.125);
    expect(screen.getByText('12.5%')).toBeTruthy();
    cleanup();
    expect(show(field('c', 'number', { precision: 2, format: 'currency', symbol: '¥' }), null)).toBe('');
    expect(img()).toBeNull();
  });

  it('进度：1.2 满格且文字是 120%，图形带无障碍名称；空值不画', () => {
    const progress = field('g', 'number', { precision: 2, format: 'progress', max: 1 });
    show(progress, 1.2);
    expect(screen.getByRole('img', { name: '进度 120%' })).toBeTruthy();
    expect(fillWidth()).toBe('100%');
    cleanup();
    show(progress, 0.5);
    expect(screen.getByRole('img', { name: '进度 50%' })).toBeTruthy();
    expect(fillWidth()).toBe('50%');
    cleanup();
    show(progress, null);
    expect(img()).toBeNull();
  });

  it('评分：3/5 键盘可读，三颗实心星、两颗空星；超界只截断星数', () => {
    const rating = field('r', 'number', { precision: 2, format: 'rating', max: 5 });
    show(rating, 3);
    expect(screen.getByRole('img', { name: '评分 3/5' })).toBeTruthy();
    expect(document.querySelectorAll('.anticon-star')).toHaveLength(5);
    expect(document.querySelectorAll('[data-rating-star="filled"]')).toHaveLength(3);
    expect(document.querySelectorAll('[data-rating-star="empty"]')).toHaveLength(2);
    cleanup();
    show(rating, 7);
    expect(screen.getByRole('img', { name: '评分 7/5' })).toBeTruthy();
    expect(document.querySelectorAll('[data-rating-star="filled"]')).toHaveLength(5);
  });

  it('旧 {"precision":0} 仍显示整数；公式列没有 display 就是普通数字', () => {
    show(field('n', 'number', { precision: 0 }), 12);
    expect(screen.getByText('12')).toBeTruthy();
    cleanup();
    show(field('f', 'formula', { expression: 'a + b', resultType: 'number' }), 42);
    expect(screen.getByText('42.00')).toBeTruthy();
    cleanup();
    show(field('f', 'formula', { expression: 'a / b', resultType: 'number', display: { format: 'percent', precision: 0 } }), 0.25);
    expect(screen.getByText('25%')).toBeTruthy();
    cleanup();
    show(field('a', 'autoNumber'), 7);
    expect(screen.getByText('7')).toBeTruthy();
  });

  it('汇总列在可见 schema 里继承来源的 ¥；来源不可见降级普通数字；查找引用逐项带单位', () => {
    show(total, 28, [flow, budget]);
    expect(screen.getByText('¥28')).toBeTruthy();
    cleanup();
    show(total, 28, [budget]);
    expect(screen.getByText('28.00')).toBeTruthy();
    cleanup();
    show(field('k', 'rollup', { linkFieldId: 'back', targetFieldId: 'amount', agg: 'count', filter: null }, 'budget'), 3, [flow, budget]);
    expect(screen.getByText('3')).toBeTruthy();
    cleanup();
    show(list, [1, 2], [flow, budget]);
    expect(screen.getByText('¥1, ¥2')).toBeTruthy();
    cleanup();
    show(field('d', 'rollup', { linkFieldId: 'back', targetFieldId: 'when', agg: 'max', filter: null }, 'budget'), '2026-11-05T00:00:00.000Z', [budget]);
    expect(screen.getByText('2026-11-05T00:00:00.000Z')).toBeTruthy();
  });
});
