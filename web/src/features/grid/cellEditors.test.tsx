import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field } from '@/api/types';
import { LongTextEditor, NumberEditor, TextEditor } from './cellEditors';

// jsdom 没有 ResizeObserver（antd TextArea 的自适应高度依赖它）
if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
afterEach(cleanup);

const text = (over: Partial<Field> = {}): Field => ({ id: 'f1', tableId: 't1', name: '事项', type: 'singleLineText', options: null, isPrimary: true, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '', ...over });

describe('cellEditors', () => {
  it('TextEditor：直接输入的字符作为初始值，紧接着 Enter 提交的是新内容', () => {
    const onCommit = vi.fn();
    render(<TextEditor field={text()} value="旧值" seed="我" onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('输入内容') as HTMLInputElement;
    expect(input.value).toBe('我');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCommit).toHaveBeenCalledWith('我', 'down');
  });

  it('TextEditor：没有 seed 时以原值开始，继续输入后提交完整文本', () => {
    const onCommit = vi.fn();
    render(<TextEditor field={text()} value="旧值" onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('输入内容') as HTMLInputElement;
    fireEvent.change(input, { target: { value: '旧值新' } });
    fireEvent.keyDown(input, { key: 'Tab' });
    expect(onCommit).toHaveBeenCalledWith('旧值新', 'right');
  });

  it('TextEditor：清空后提交 null', () => {
    const onCommit = vi.fn();
    render(<TextEditor field={text()} value="旧值" onCommit={onCommit} onCancel={vi.fn()} />);
    fireEvent.change(screen.getByPlaceholderText('输入内容'), { target: { value: '  ' } });
    fireEvent.keyDown(screen.getByPlaceholderText('输入内容'), { key: 'Enter', shiftKey: true });
    expect(onCommit).toHaveBeenCalledWith(null, 'up');
  });

  it('NumberEditor：seed 作为起点，提交原值不按精度缩放（F1）', () => {
    const onCommit = vi.fn();
    render(<NumberEditor field={text({ type: 'number', options: { precision: 2 } })} value={null} seed="1" onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('0') as HTMLInputElement;
    expect(input.value).toBe('1');
    fireEvent.change(input, { target: { value: '12.567' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCommit).toHaveBeenCalledWith(12.567, 'down');
  });

  it('NumberEditor：precision=1 百分比列存 0.125，进编辑不改直接回车提交原值 0.125（F1）', async () => {
    const onCommit = vi.fn();
    const percent = text({ type: 'number', options: { precision: 1, format: 'percent' } });
    render(<NumberEditor field={percent} value={0.125} onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('0') as HTMLInputElement;
    expect(input.value).toBe('0.125');
    // 单位提示仍在：展示层按精度格式化，不影响提交值
    expect(await screen.findByText('按比例输入，0.25 显示为 25.0%')).toBeTruthy();
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith(0.125, 'down');
  });

  it('NumberEditor：百分比列编辑的是原值，反复进出编辑、保存、取消都不缩放（F1-2）', async () => {
    const onCommit = vi.fn();
    const onCancel = vi.fn();
    const percent = text({ type: 'number', options: { precision: 3, format: 'percent' } });
    const edit = () => render(<NumberEditor field={percent} value={0.125} onCommit={onCommit} onCancel={onCancel} />);
    const { unmount } = edit();
    const input = screen.getByPlaceholderText('0') as HTMLInputElement;
    expect(input.value).toBe('0.125');
    // 单位提示按格式给：按比例输入，不是输入 12.5
    expect(await screen.findByText('按比例输入，0.25 显示为 25.000%')).toBeTruthy();
    fireEvent.blur(input);
    expect(onCommit).toHaveBeenLastCalledWith(0.125, 'stay');
    unmount();
    edit();
    fireEvent.blur(screen.getByPlaceholderText('0'));
    expect(onCommit).toHaveBeenLastCalledWith(0.125, 'stay');
    cleanup();
    edit();
    fireEvent.change(screen.getByPlaceholderText('0'), { target: { value: '0.5' } });
    fireEvent.keyDown(screen.getByPlaceholderText('0'), { key: 'Enter' });
    expect(onCommit).toHaveBeenLastCalledWith(0.5, 'down');
    cleanup();
    edit();
    fireEvent.change(screen.getByPlaceholderText('0'), { target: { value: '9' } });
    fireEvent.keyDown(screen.getByPlaceholderText('0'), { key: 'Escape' });
    fireEvent.blur(screen.getByPlaceholderText('0'));
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledTimes(3);
    // 货币的前缀符号就是单位提示；普通数字没有提示
    cleanup();
    render(<NumberEditor field={text({ type: 'number', options: { precision: 2, format: 'currency', symbol: '¥' } })} value={-1.5} onCommit={vi.fn()} onCancel={vi.fn()} />);
    expect((screen.getByPlaceholderText('0') as HTMLInputElement).value).toBe('-1.5');
    expect(screen.getByText('¥')).toBeTruthy();
  });

  it.each([['-', '5', -5], ['.', '7', 0.7], ['-', '.7', -0.7], ['0', '', 0]] as const)('数字从 %s 开始键入 %s，按原值提交', (seed, rest, expected) => {
    const onCommit = vi.fn();
    render(<NumberEditor field={text({ type: 'number' })} value={42} seed={seed} onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('0') as HTMLInputElement;
    expect(input.value).toBe(seed);
    fireEvent.change(input, { target: { value: input.value + rest } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCommit).toHaveBeenCalledWith(expected, 'down');
  });

  it('不完整数字不能提交或清空旧值，仍可继续输入，清空才提交 null', () => {
    const onCommit = vi.fn();
    render(<NumberEditor field={text({ type: 'number' })} value={42} seed="-" onCommit={onCommit} onCancel={vi.fn()} />);
    const input = screen.getByPlaceholderText('0');
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.change(input, { target: { value: '1e9999' } });
    fireEvent.keyDown(input, { key: 'Tab' });
    expect(onCommit).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: '' } });
    fireEvent.blur(input);
    expect(onCommit).toHaveBeenCalledWith(null, 'stay');
  });

  it('Esc 取消：改了一半的值不提交，编辑器卸载时的失焦也不提交', () => {
    const onCommit = vi.fn();
    const onCancel = vi.fn();
    render(<TextEditor field={text()} value="旧值" onCommit={onCommit} onCancel={onCancel} />);
    const input = screen.getByPlaceholderText('输入内容') as HTMLInputElement;
    fireEvent.change(input, { target: { value: '改了一半' } });
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(onCancel).toHaveBeenCalledTimes(1);
    // 取消后编辑器卸载 → 输入框失焦，这次失焦不能把值提交上去
    fireEvent.blur(input);
    expect(onCommit).not.toHaveBeenCalled();
  });

  it('NumberEditor：Esc 取消后失焦不提交', () => {
    const onCommit = vi.fn();
    const onCancel = vi.fn();
    render(<NumberEditor field={text({ type: 'number', options: { precision: 0 } })} value={300} onCommit={onCommit} onCancel={onCancel} />);
    const input = screen.getByPlaceholderText('0') as HTMLInputElement;
    fireEvent.change(input, { target: { value: '3001' } });
    fireEvent.keyDown(input, { key: 'Escape' });
    fireEvent.blur(input);
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onCommit).not.toHaveBeenCalled();
  });

  it('LongTextEditor：Esc 和「取消」都只是取消，不保存改了一半的文本', () => {
    const onCommit = vi.fn();
    const onCancel = vi.fn();
    render(<LongTextEditor field={text({ type: 'longText' })} value="旧" onCommit={onCommit} onCancel={onCancel} />);
    const area = screen.getByPlaceholderText('输入多行文本，Ctrl/⌘+Enter 保存') as HTMLTextAreaElement;
    fireEvent.change(area, { target: { value: '改了一半' } });
    // antd 会在两个汉字的按钮文字中间插一个空格
    fireEvent.click(screen.getByRole('button', { name: /取\s*消/ }));
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onCommit).not.toHaveBeenCalled();
    cleanup();
    const onCommit2 = vi.fn();
    const onCancel2 = vi.fn();
    render(<LongTextEditor field={text({ type: 'longText' })} value="旧" onCommit={onCommit2} onCancel={onCancel2} />);
    fireEvent.change(screen.getByPlaceholderText('输入多行文本，Ctrl/⌘+Enter 保存'), { target: { value: '改了一半' } });
    fireEvent.keyDown(screen.getByPlaceholderText('输入多行文本，Ctrl/⌘+Enter 保存'), { key: 'Escape' });
    expect(onCancel2).toHaveBeenCalledTimes(1);
    expect(onCommit2).not.toHaveBeenCalled();
  });

  it('LongTextEditor：seed 作为初始文本', () => {
    const onCommit = vi.fn();
    render(<LongTextEditor field={text({ type: 'longText' })} value="旧" seed="新" onCommit={onCommit} onCancel={vi.fn()} />);
    const area = screen.getByPlaceholderText('输入多行文本，Ctrl/⌘+Enter 保存') as HTMLTextAreaElement;
    expect(area.value).toBe('新');
  });

  it('Markdown 保持段落，点浮层内不关闭，点外部只保存一次', () => {
    const onCommit = vi.fn();
    const value = '标题\n\n- 第一行\n- 第二行';
    render(<LongTextEditor field={text({ options: { format: 'markdown' } })} value={value} onCommit={onCommit} onCancel={vi.fn()} />);
    const area = screen.getByRole('textbox') as HTMLTextAreaElement;
    expect(area.maxLength).toBe(10000);
    fireEvent.mouseDown(area);
    fireEvent.change(area, { target: { value: value + '。' } });
    expect(onCommit).not.toHaveBeenCalled();
    fireEvent.mouseDown(document.body);
    fireEvent.mouseDown(document.body);
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith(value + '。', 'stay');
  });
});
