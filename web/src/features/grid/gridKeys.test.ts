import { describe, expect, it } from 'vitest';
import { nextPosition, resolveGridKey, type KeyContext } from './gridKeys';

const noMods = { shift: false, ctrl: false, meta: false, alt: false };

function ctx(p: Partial<KeyContext> = {}): KeyContext {
  return { rowCount: 3, colCount: 3, row: 1, col: 1, fieldType: 'singleLineText', editable: true, ...p };
}

describe('resolveGridKey', () => {
  it('方向键移动选中', () => {
    expect(resolveGridKey('ArrowUp', noMods, ctx())).toEqual({ type: 'move', row: 0, col: 1 });
    expect(resolveGridKey('ArrowDown', noMods, ctx())).toEqual({ type: 'move', row: 2, col: 1 });
    expect(resolveGridKey('ArrowLeft', noMods, ctx())).toEqual({ type: 'move', row: 1, col: 0 });
    expect(resolveGridKey('ArrowRight', noMods, ctx())).toEqual({ type: 'move', row: 1, col: 2 });
  });

  it('边界处夹住不动', () => {
    expect(resolveGridKey('ArrowUp', noMods, ctx({ row: 0 }))).toEqual({ type: 'move', row: 0, col: 1 });
    expect(resolveGridKey('ArrowDown', noMods, ctx({ row: 2 }))).toEqual({ type: 'move', row: 2, col: 1 });
  });

  it('Tab 右移，行尾折到下一行；Shift+Tab 左移，行首折到上一行', () => {
    expect(resolveGridKey('Tab', noMods, ctx({ col: 2 }))).toEqual({ type: 'move', row: 2, col: 0 });
    expect(resolveGridKey('Tab', { ...noMods, shift: true }, ctx({ col: 0, row: 2 }))).toEqual({ type: 'move', row: 1, col: 2 });
    expect(resolveGridKey('Tab', noMods, ctx({ col: 2, row: 2 }))).toEqual({ type: 'none' });
  });

  it('Enter 进入编辑；复选框按 Enter / 空格切换', () => {
    expect(resolveGridKey('Enter', noMods, ctx())).toEqual({ type: 'start-edit', seed: undefined });
    expect(resolveGridKey('Enter', noMods, ctx({ fieldType: 'checkbox' }))).toEqual({ type: 'toggle' });
    expect(resolveGridKey(' ', noMods, ctx({ fieldType: 'checkbox' }))).toEqual({ type: 'toggle' });
    expect(resolveGridKey(' ', noMods, ctx())).toEqual({ type: 'none' });
  });

  it('直接输入进入编辑并预填字符；带修饰键或非字符键忽略', () => {
    expect(resolveGridKey('a', noMods, ctx())).toEqual({ type: 'start-edit', seed: 'a' });
    expect(resolveGridKey('5', noMods, ctx({ fieldType: 'number' }))).toEqual({ type: 'start-edit', seed: '5' });
    expect(resolveGridKey('a', noMods, ctx({ fieldType: 'number' }))).toEqual({ type: 'none' });
    expect(resolveGridKey('a', { ...noMods, ctrl: true }, ctx())).toEqual({ type: 'none' });
    expect(resolveGridKey('a', noMods, ctx({ fieldType: 'date' }))).toEqual({ type: 'none' });
    // C1：Ctrl/Cmd+Z 不进编辑、不拦——交给窗口级的撤销栈（useUndo）
    expect(resolveGridKey('z', { ...noMods, ctrl: true }, ctx())).toEqual({ type: 'none' });
    expect(resolveGridKey('z', { ...noMods, meta: true }, ctx())).toEqual({ type: 'none' });
  });

  it('只读字段不可编辑、不可清空', () => {
    const ro = ctx({ fieldType: 'createdAt', editable: false });
    expect(resolveGridKey('Enter', noMods, ro)).toEqual({ type: 'none' });
    expect(resolveGridKey('Delete', noMods, ro)).toEqual({ type: 'none' });
    expect(resolveGridKey('x', noMods, { ...ro, editable: true })).toEqual({ type: 'none' });
  });

  it('Delete / Backspace 清空', () => {
    expect(resolveGridKey('Delete', noMods, ctx())).toEqual({ type: 'clear' });
    expect(resolveGridKey('Backspace', noMods, ctx())).toEqual({ type: 'clear' });
  });

  it('空表不响应', () => {
    expect(resolveGridKey('ArrowDown', noMods, ctx({ rowCount: 0 }))).toEqual({ type: 'none' });
  });
});

describe('nextPosition', () => {
  it('按 advance 推进并在边界夹住', () => {
    expect(nextPosition(0, 0, 'right', 3, 2)).toEqual({ row: 0, col: 1 });
    expect(nextPosition(0, 1, 'right', 3, 2)).toEqual({ row: 1, col: 0 });
    expect(nextPosition(2, 1, 'right', 3, 2)).toBeNull();
    expect(nextPosition(2, 0, 'down', 3, 2)).toEqual({ row: 2, col: 0 });
    expect(nextPosition(1, 1, 'stay', 3, 2)).toBeNull();
  });
});
