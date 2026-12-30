// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { FieldInput, type FieldLike } from './FieldInput';

afterEach(cleanup);

const number = (options: FieldLike['options']): FieldLike => ({ id: 'f', tableId: 't', type: 'number', options });
const hint = () => document.querySelector('[data-number-hint]')?.textContent ?? null;
const inputValue = () => (screen.getByRole('spinbutton') as HTMLInputElement).value;

/** 带边框的编辑器显示原值，不按精度舍入展示与提交（0.125 保持 0.125）：百分比列里输入的就是比例 */
describe('数值编辑器的单位提示（合同 F1）', () => {
  it('编辑的始终是原值；百分比 / 进度 / 评分在输入框下说明按比例输入', () => {
    const { unmount } = render(<FieldInput field={number({ precision: 2, format: 'percent' })} value={0.25} onChange={vi.fn()} />);
    expect(inputValue()).toBe('0.25');
    expect(hint()).toBe('按比例输入，0.25 显示为 25.00%');
    unmount();
    render(<FieldInput field={number({ precision: 2, format: 'progress', max: 1 })} value={0.5} onChange={vi.fn()} />);
    expect(inputValue()).toBe('0.5');
    expect(hint()).toBe('满值 1，按比例输入：0.5 显示为 50%');
    cleanup();
    render(<FieldInput field={number({ precision: 2, format: 'rating', max: 5 })} value={3} onChange={vi.fn()} />);
    expect(inputValue()).toBe('3');
    expect(hint()).toBe('满分 5');
  });

  it('货币用前缀符号当提示；普通数字没有提示', () => {
    render(<FieldInput field={number({ precision: 2, format: 'currency', symbol: '$' })} value={-12.5} onChange={vi.fn()} />);
    expect(inputValue()).toBe('-12.5');
    expect(document.querySelector('.ant-input-number-prefix')?.textContent).toBe('$');
    expect(hint()).toBeNull();
    cleanup();
    render(<FieldInput field={number({ precision: 0 })} value={12} onChange={vi.fn()} />);
    expect(inputValue()).toBe('12');
    expect(hint()).toBeNull();
  });

  it('precision=1 百分比列输入 0.125，onChange 收原值 0.125，提示仍在', () => {
    const onChange = vi.fn();
    render(<FieldInput field={number({ precision: 1, format: 'percent' })} value={null} onChange={onChange} />);
    const input = screen.getByRole('spinbutton');
    fireEvent.change(input, { target: { value: '0.125' } });
    expect(onChange).toHaveBeenLastCalledWith(0.125);
    expect(hint()).toBe('按比例输入，0.25 显示为 25.0%');
  });
});
