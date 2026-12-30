import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field, FilterGroup } from '@/api';
import { WidgetFilterEditor } from './WidgetFilterEditor';

vi.mock('@/features/link/LinkPicker', () => ({ LinkFieldInput: () => <div>关联</div> }));
afterEach(cleanup);

const amount: Field = {
  id: 'amount', tableId: 't', name: '金额', type: 'number', options: { precision: 2 },
  isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null,
  position: 0, createdAt: '', updatedAt: '',
};
const saved = (value: unknown): FilterGroup => ({ conj: 'and', children: [{ fieldId: 'amount', op: 'gte', value }] });
const insertable = [{ path: 'vars.threshold', label: '变量 · 阈值' }, { path: 'steps.find.count', label: 'find · 数量' }];

describe('筛选条件值引用流程里的值', () => {
  it('没给可插入的占位符时不出现模板切换，照旧是固定值', () => {
    render(<WidgetFilterEditor fields={[amount]} filter={saved(100)} onChange={vi.fn()} />);
    expect(screen.queryByLabelText('用模板取值')).toBeNull();
    expect(screen.getByRole('spinbutton')).toBeTruthy();
  });

  it('数字条件切成模板后插入变量，按模板字符串保存；重新打开仍认得出，切回固定值', () => {
    const change = vi.fn();
    render(<WidgetFilterEditor fields={[amount]} filter={saved(100)} insertable={insertable} onChange={change} />);
    fireEvent.click(screen.getByLabelText('用模板取值'));
    // 空模板还不完整，filter 先清空
    expect(change).toHaveBeenLastCalledWith(null);
    expect(screen.queryByRole('spinbutton')).toBeNull();
    fireEvent.click(screen.getByText('变量 · 阈值'));
    expect(change).toHaveBeenLastCalledWith(saved('{{vars.threshold}}'));
    fireEvent.change(screen.getByPlaceholderText('{{…}} 或文字里夹 {{…}}'), { target: { value: '{{vars.threshold}} 以上' } });
    expect(change).toHaveBeenLastCalledWith(saved('{{vars.threshold}} 以上'));
    cleanup();
    render(<WidgetFilterEditor fields={[amount]} filter={saved('{{vars.threshold}}')} insertable={insertable} onChange={change} />);
    expect(screen.getByLabelText('改回固定值')).toBeTruthy();
    fireEvent.click(screen.getByLabelText('改回固定值'));
    expect(screen.getByRole('spinbutton')).toBeTruthy();
    expect(change).toHaveBeenLastCalledWith(null);
  });
});

describe('嵌套筛选分组', () => {
  it('编辑子分组时保留各层的满足方式和顺序', () => {
    const filter: FilterGroup = { conj: 'and', children: [
      { fieldId: 'amount', op: 'gte', value: '{{vars.min}}' },
      { conj: 'or', children: [
        { fieldId: 'amount', op: 'gte', value: '{{vars.a}}' },
        { conj: 'and', children: [{ fieldId: 'amount', op: 'gte', value: '{{vars.b}}' }] },
      ] },
    ] };
    const change = vi.fn();
    render(<WidgetFilterEditor fields={[amount]} filter={filter} insertable={insertable} onChange={change} />);
    fireEvent.change(screen.getByDisplayValue('{{vars.b}}'), { target: { value: '{{vars.c}}' } });
    expect(change).toHaveBeenLastCalledWith({ ...filter, children: [
      filter.children[0],
      { conj: 'or', children: [
        { fieldId: 'amount', op: 'gte', value: '{{vars.a}}' },
        { conj: 'and', children: [{ fieldId: 'amount', op: 'gte', value: '{{vars.c}}' }] },
      ] },
    ] });
  });

  it('编辑其他条件时保留已保存的空分组', () => {
    const filter: FilterGroup = { conj: 'or', children: [
      { fieldId: 'amount', op: 'gte', value: '{{vars.a}}' }, { conj: 'and', children: [] },
    ] };
    const change = vi.fn();
    render(<WidgetFilterEditor fields={[amount]} filter={filter} insertable={insertable} onChange={change} />);
    fireEvent.change(screen.getByDisplayValue('{{vars.a}}'), { target: { value: '{{vars.b}}' } });
    expect(change).toHaveBeenLastCalledWith({ ...filter, children: [
      { fieldId: 'amount', op: 'gte', value: '{{vars.b}}' }, { conj: 'and', children: [] },
    ] });
  });

  it('新条件使用首个字段支持的运算符', () => {
    const multi: Field = { ...amount, id: 'tags', type: 'multiSelect' };
    const change = vi.fn();
    render(<WidgetFilterEditor fields={[multi]} filter={null} insertable={insertable} onChange={change} />);
    fireEvent.click(screen.getByText('添加条件'));
    fireEvent.click(screen.getByLabelText('用模板取值'));
    fireEvent.click(screen.getByText('变量 · 阈值'));
    expect(change).toHaveBeenLastCalledWith({ conj: 'and', children: [
      { fieldId: 'tags', op: 'contains', value: '{{vars.threshold}}' },
    ] });
  });

  it('可就地添加分组，最多五层，空条件不写入筛选', () => {
    const change = vi.fn();
    const { container } = render(<WidgetFilterEditor fields={[amount]} filter={null} insertable={insertable} onChange={change} />);
    for (let depth = 1; depth < 5; depth++) {
      const button = container.querySelector(`[data-filter-depth="${depth}"] > .mt-filter-actions button:last-child`);
      expect(button?.textContent).toContain('添加分组');
      fireEvent.click(button!);
    }
    expect(container.querySelector('[data-filter-depth="5"] > .mt-filter-actions button:last-child')?.textContent).toContain('添加条件');
    expect(container.querySelector('[data-filter-depth="6"]')).toBeNull();
    expect(change).toHaveBeenLastCalledWith(null);
    const deepest = container.querySelector('[data-filter-depth="5"]')!;
    fireEvent.click(deepest.querySelector('[aria-label="用模板取值"]')!);
    fireEvent.click(screen.getByText('变量 · 阈值'));
    expect(change).toHaveBeenLastCalledWith({ conj: 'and', children: [
      { conj: 'and', children: [{ conj: 'and', children: [{ conj: 'and', children: [
        { conj: 'and', children: [{ fieldId: 'amount', op: 'eq', value: '{{vars.threshold}}' }] },
      ] }] }] },
    ] });
  });
});
