import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field } from '@/api/types';
import { FilterValueEditor } from './FilterValueEditor';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
import { browserTimeZone } from '@/shared/format';
import { daysDateRange } from '@/shared/time';


const option = (label: string) => [...document.querySelectorAll<HTMLElement>('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')].find((o) => o.textContent === label);
const chooseRange = (label: string) => {
  fireEvent.mouseDown(screen.getByLabelText('时间范围'));
  const opt = option(label);
  expect(opt, `下拉里要有「${label}」`).toBeTruthy();
  fireEvent.click(opt!);
};

afterEach(cleanup);

const field: Field = {
  id: 'rate', tableId: 'table', name: '使用率', type: 'number',
  options: { precision: 1, format: 'percent' }, isPrimary: false, isRequired: false, isUnique: false,
  position: 0, defaultValue: null, description: null, createdAt: '', updatedAt: '',
};

const dateField: Field = { ...field, id: 'due', name: '截止日', type: 'date', options: null };

it('按百分比筛选仍使用原始比例，显示精度不舍入等值或区间条件', () => {
  const onChange = vi.fn();
  const onChange2 = vi.fn();
  const { rerender } = render(<FilterValueEditor field={field} op="eq" value={0.125} value2={null} onChange={onChange} />);
  expect((screen.getByRole('spinbutton') as HTMLInputElement).value).toBe('0.125');
  fireEvent.change(screen.getByRole('spinbutton'), { target: { value: '0.135' } });
  expect(onChange).toHaveBeenLastCalledWith(0.135);

  rerender(<FilterValueEditor field={field} op="is_between" value={0.125} value2={0.875} onChange={onChange} onChange2={onChange2} />);
  const [lower, upper] = screen.getAllByRole<HTMLInputElement>('spinbutton');
  expect([lower?.value, upper?.value]).toEqual(['0.125', '0.875']);
  fireEvent.change(upper!, { target: { value: '0.925' } });
  expect(onChange2).toHaveBeenLastCalledWith(0.925);
});
describe('Q1 未来 / 过去 N 天：条件菜单就地输入 N', () => {
  afterEach(() => vi.useRealTimers());

  it('选方向后出现天数输入，输入 3 回车保存 { kind, n }，并显示实际起止日期', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
    vi.setSystemTime(new Date('2026-12-30T04:30:00.000Z'));
    const onChange = vi.fn();
    const { rerender } = render(<FilterValueEditor field={dateField} op="is_within" value="" onChange={onChange} value2={null} />);
    chooseRange('未来 N 天');
    expect(onChange).toHaveBeenLastCalledWith({ kind: 'next_days' });
    rerender(<FilterValueEditor field={dateField} op="is_within" value={{ kind: 'next_days' }} onChange={onChange} value2={null} />);
    const input = screen.getByLabelText('天数') as HTMLInputElement;
    expect(input.value).toBe('');
    expect(screen.queryByTestId('days-range')).toBeNull();
    fireEvent.change(input, { target: { value: '3' } });
    expect(onChange).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onChange).toHaveBeenLastCalledWith({ kind: 'next_days', n: 3 });
    rerender(<FilterValueEditor field={dateField} op="is_within" value={{ kind: 'next_days', n: 3 }} onChange={onChange} value2={null} />);
    const r = daysDateRange('next_days', 3, Date.now(), browserTimeZone());
    expect(screen.getByTestId('days-range').textContent).toBe(`${r.startDate} ~ ${r.endDate}（不含今天）`);
  });

  it('输入 0 被拒（标红不保存），Esc 恢复为上次保存的值；失焦保存', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
    const onChange = vi.fn();
    render(<FilterValueEditor field={dateField} op="is_within" value={{ kind: 'past_days', n: 5 }} onChange={onChange} value2={null} />);
    const input = screen.getByLabelText('天数') as HTMLInputElement;
    expect(input.value).toBe('5');
    fireEvent.change(input, { target: { value: '0' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByText('N 应为 1–1000 的整数')).toBeTruthy();
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(input.value).toBe('5');
    expect(screen.queryByText('N 应为 1–1000 的整数')).toBeNull();
    fireEvent.change(input, { target: { value: '1001' } });
    fireEvent.blur(input);
    expect(onChange).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: '7' } });
    fireEvent.blur(input);
    expect(onChange).toHaveBeenLastCalledWith({ kind: 'past_days', n: 7 });
  });

  it('N 不合法标红时仍显示上次保存的起止日期（当前生效的区间不变）；1e2 / 0x10 / 3.0 这类写法不认', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
    vi.setSystemTime(new Date('2026-12-30T04:30:00.000Z'));
    const onChange = vi.fn();
    render(<FilterValueEditor field={dateField} op="is_within" value={{ kind: 'next_days', n: 3 }} onChange={onChange} value2={null} />);
    const input = screen.getByLabelText('天数') as HTMLInputElement;
    const shown = daysDateRange('next_days', 3, Date.now(), browserTimeZone());
    expect(screen.getByTestId('days-range').textContent).toBe(`${shown.startDate} ~ ${shown.endDate}（不含今天）`);
    for (const bad of ['0', '1e2', '0x10', '3.0', '+3', '-1', '1001']) {
      fireEvent.change(input, { target: { value: bad } });
      fireEvent.keyDown(input, { key: 'Enter' });
      expect(screen.getByText('N 应为 1–1000 的整数'), bad).toBeTruthy();
      expect(screen.getByTestId('days-range').textContent, bad).toBe(`${shown.startDate} ~ ${shown.endDate}（不含今天）`);
      expect(onChange, bad).not.toHaveBeenCalled();
    }
  });

  it('切回固定桶时不携带 N，值就是桶名；固定桶不显示天数输入', () => {
    const onChange = vi.fn();
    const { rerender } = render(<FilterValueEditor field={dateField} op="is_within" value={{ kind: 'next_days', n: 3 }} onChange={onChange} value2={null} />);
    expect(screen.getByLabelText('天数')).toBeTruthy();
    chooseRange('本月');
    expect(onChange).toHaveBeenLastCalledWith('this_month');
    rerender(<FilterValueEditor field={dateField} op="is_within" value="this_month" onChange={onChange} value2={null} />);
    expect(screen.queryByLabelText('天数')).toBeNull();
    expect(screen.queryByTestId('days-range')).toBeNull();
  });
});
it.each(['dateTime', 'createdAt', 'updatedAt'] as const)('%s 的区间值从本地时间转换为 RFC3339，保留时分秒', (type) => {
  const onChange = vi.fn();
  const onChange2 = vi.fn();
  const { container } = render(<FilterValueEditor field={{ ...dateField, type }} op="is_between"
    value={null} value2={null} onChange={onChange} onChange2={onChange2} />);
  const inputs = container.querySelectorAll('input[type="datetime-local"]');
  fireEvent.change(inputs[0]!, { target: { value: '2026-12-28T01:02:03' } });
  fireEvent.change(inputs[1]!, { target: { value: '2026-12-29T15:30' } });
  expect(onChange).toHaveBeenCalledWith(new Date(2026, 11, 28, 1, 2, 3).toISOString());
  expect(onChange2).toHaveBeenCalledWith(new Date(2026, 11, 29, 15, 30).toISOString());
});
