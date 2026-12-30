import { describe, expect, it, vi } from 'vitest';
import { renderHook } from '@testing-library/react';
import { useGridKeyboard } from './useGridKeyboard';

function setup(over: Partial<Parameters<typeof useGridKeyboard>[0]> = {}) {
  const onSelect = vi.fn();
  const onStartEdit = vi.fn();
  const onToggle = vi.fn();
  const onClear = vi.fn();
  const onCancelEdit = vi.fn();
  const { result } = renderHook(() =>
    useGridKeyboard({
      rowCount: 2,
      colCount: 2,
      selected: { row: 0, col: 0 },
      editing: false,
      fieldAt: (row, col) => ({ type: row === 0 && col === 1 ? 'checkbox' : 'singleLineText', editable: true }),
      onSelect,
      onStartEdit,
      onToggle,
      onClear,
      onCancelEdit,
      ...over,
    }),
  );
  const fire = (key: string, mods: Partial<{ shiftKey: boolean; ctrlKey: boolean }> = {}, target: HTMLElement = document.body) => {
    const e = { key, shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, preventDefault: vi.fn(), stopPropagation: vi.fn(), target, ...mods } as unknown as React.KeyboardEvent<HTMLElement>;
    result.current(e);
  };
  return { fire, onSelect, onStartEdit, onToggle, onClear, onCancelEdit };
}

describe('useGridKeyboard', () => {
  it('方向键调用 onSelect 移动', () => {
    const h = setup();
    h.fire('ArrowRight');
    expect(h.onSelect).toHaveBeenCalledWith(0, 1);
    h.fire('ArrowDown');
    expect(h.onSelect).toHaveBeenCalledWith(1, 0);
    expect(h.onStartEdit).not.toHaveBeenCalled();
  });

  it('可打印字符进入编辑并带预填；Enter 进入编辑；复选框 Enter 切换', () => {
    const h = setup();
    h.fire('a');
    expect(h.onStartEdit).toHaveBeenCalledWith('a');
    h.fire('Enter');
    expect(h.onStartEdit).toHaveBeenCalledWith(undefined);
    const c = setup({ selected: { row: 0, col: 1 } });
    c.fire('Enter');
    expect(c.onToggle).toHaveBeenCalled();
    c.fire('Delete');
    expect(c.onClear).toHaveBeenCalled();
  });

  it('编辑中只响应 Esc 取消；表单控件内的按键忽略', () => {
    const h = setup({ editing: true });
    h.fire('ArrowDown');
    h.fire('a');
    expect(h.onSelect).not.toHaveBeenCalled();
    expect(h.onStartEdit).not.toHaveBeenCalled();
    h.fire('Escape');
    expect(h.onCancelEdit).toHaveBeenCalledTimes(1);
    const input = document.createElement('input');
    const i = setup();
    i.fire('ArrowDown', {}, input);
    expect(i.onSelect).not.toHaveBeenCalled();
  });

  it('没有选中时按方向键选中左上角', () => {
    const h = setup({ selected: null });
    h.fire('ArrowDown');
    expect(h.onSelect).toHaveBeenCalledWith(0, 0);
  });
});
