// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import type { Field, Table } from '@/api/types';
import { createField, updateField } from '@/api';
import { useUiStore } from '@/store/ui';
import { FieldDrawer } from './FieldDrawer';

vi.mock('@/api', () => ({
  createField: vi.fn(async (_tableId: string, input: unknown) => input),
  updateField: vi.fn(async (_id: string, input: unknown) => input),
  listAutomations: async () => ({ items: [] }),
  listTables: vi.fn(async () => ({ items: [] })),
}));

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = ((q: string) => ({ matches: false, media: q, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
}

const field = (id: string, name: string, type: Field['type'], options: Field['options'] = null, tableId = 't1'): Field => ({
  id, tableId, name, type, options, isPrimary: id === 'title', isRequired: false, isUnique: false, defaultValue: null, description: null,
  position: 0, createdAt: '', updatedAt: '',
});
const table = {
  id: 't1', baseId: 'b1', name: '联系人', description: null, primaryFieldId: 'title', position: 0, createdAt: '', updatedAt: '', views: [],
  fields: [field('title', '标题', 'singleLineText'), field('email', '邮箱', 'singleLineText', { format: 'email' }), field('amount', '金额', 'number', { precision: 2, format: 'currency', symbol: '¥' })],
} as unknown as Table;

const open = (mode: 'create' | 'edit', presetType: Field['type'] = 'singleLineText', fieldId?: string) => {
  useUiStore.setState({ fieldDrawer: { open: true, mode, fieldId: fieldId ?? null, presetType } });
  render(<App><FieldDrawer table={table} onSaved={vi.fn(async () => undefined)} /></App>);
};
/** antd 6 的 Select 展开：combobox 输入框上的 mousedown，再点选项 */
const pick = async (scope: string, option: string) => {
  fireEvent.mouseDown(document.querySelector(`${scope} input[role="combobox"]`)!);
  fireEvent.click(await screen.findByText(option, { selector: '.ant-select-item-option-content' }));
  await waitFor(() => expect(document.querySelector(`${scope} .ant-select-content`)?.textContent).toBe(option));
};
const shownFormat = () => document.querySelector('[data-text-format] .ant-select-content')?.textContent ?? '';
const hint = () => document.querySelector('[data-text-format-hint]')?.textContent ?? '';
const nameIt = (name: string) => fireEvent.change(document.getElementById('field-drawer-name')!, { target: { value: name } });
/** antd 会在两个汉字的按钮文字里插空格（「保 存」） */
const saveButton = () => screen.getByRole('button', { name: /创建字段|保\s*存/ });

beforeEach(() => { vi.mocked(createField).mockClear(); vi.mocked(updateField).mockClear(); });
afterEach(() => { cleanup(); useUiStore.setState({ fieldDrawer: { open: false, mode: 'create', fieldId: null, presetType: 'singleLineText' } }); });

/** 合同 F3：单行文本的格式下拉（单选）；plain 发空 options，等于放宽校验、不重写历史值 */
describe('字段抽屉：单行文本格式（合同 F3）', () => {
  it('新建单行文本默认「文本」且没有提示；切到邮箱出现提示；保存带 options.format', async () => {
    open('create', 'singleLineText');
    expect(document.querySelector('[data-text-format-block]')).toBeTruthy();
    expect(shownFormat()).toBe('文本');
    expect(hint()).toBe('');
    await pick('[data-text-format]', '邮箱');
    expect(hint()).toContain('邮箱');
    expect(hint()).not.toContain('数据不会被改动');
    await pick('[data-text-format]', '电话');
    expect(hint()).toContain('前导零');
    nameIt('手机');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    expect(vi.mocked(createField).mock.calls[0]?.[1]).toMatchObject({ name: '手机', type: 'singleLineText', options: { format: 'phone' } });
  });

  it('只有单行文本有格式下拉；切回「文本」发空 options', async () => {
    open('create', 'number');
    expect(document.querySelector('[data-text-format-block]')).toBeNull();
    cleanup();
    open('create', 'singleLineText');
    await pick('[data-text-format]', '网址');
    await pick('[data-text-format]', '文本');
    expect(hint()).toBe('');
    nameIt('主页');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    expect(vi.mocked(createField).mock.calls[0]?.[1]).toMatchObject({ options: {} });
  });

  it('编辑邮箱字段：回显「邮箱」并提示收紧规则；不改就保存仍发 {format:"email"}；切回「文本」发 {}（放宽）', async () => {
    open('edit', 'singleLineText', 'email');
    await waitFor(() => expect(shownFormat()).toBe('邮箱'));
    expect(hint()).toContain('数据不会被改动');
    fireEvent.click(saveButton());
    await waitFor(() => expect(updateField).toHaveBeenCalled());
    expect(vi.mocked(updateField).mock.calls[0]?.[1]).toMatchObject({ options: { format: 'email' } });
    cleanup();
    open('edit', 'singleLineText', 'email');
    await waitFor(() => expect(shownFormat()).toBe('邮箱'));
    await pick('[data-text-format]', '文本');
    expect(hint()).toBe('');
    fireEvent.click(saveButton());
    await waitFor(() => expect(updateField).toHaveBeenCalled());
    expect(vi.mocked(updateField).mock.calls[0]?.[1]).toMatchObject({ options: {} });
  });
});

describe('表结构实时刷新', () => {
  it.each(['create', 'edit'] as const)('%s 时新增无关字段不清空名称和选项', async (mode) => {
    useUiStore.getState().openFieldDrawer(mode, mode === 'edit' ? 'email' : undefined);
    const drawer = (source: Table) => <App><FieldDrawer table={source} onSaved={vi.fn()} /></App>;
    const { rerender } = render(drawer(table));
    nameIt('我正在编辑的名称');
    await pick('[data-text-format]', '电话');
    const refreshed = structuredClone(table);
    refreshed.fields.push(field('other', '新列', 'singleLineText'));
    rerender(drawer(refreshed));
    expect(screen.getByDisplayValue('我正在编辑的名称')).toBeTruthy();
    expect(shownFormat()).toBe('电话');
    fireEvent.click(saveButton());
    const send = mode === 'edit' ? updateField : createField;
    await waitFor(() => expect(send).toHaveBeenCalledWith(mode === 'edit' ? 'email' : 't1',
      expect.objectContaining({ name: '我正在编辑的名称', options: { format: 'phone' } })));
  });

  it('目标本身被修改时保留草稿，重新载入后显示最新值。目标被删除时禁止误新建', () => {
    useUiStore.getState().openFieldDrawer('edit', 'email');
    const drawer = (source: Table) => <App><FieldDrawer table={source} onSaved={vi.fn()} /></App>;
    const { rerender } = render(drawer(table));
    nameIt('本地输入');
    const refreshed = structuredClone(table);
    refreshed.fields[1]!.name = '别处改名';
    rerender(drawer(refreshed));
    expect(screen.getByDisplayValue('本地输入')).toBeTruthy();
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    fireEvent.click(document.querySelector('[data-field-reload]')!);
    expect(screen.getByDisplayValue('别处改名')).toBeTruthy();
    expect(saveButton().hasAttribute('disabled')).toBe(false);
    rerender(drawer({ ...table, fields: [table.fields[0]!] }));
    expect(saveButton().hasAttribute('disabled')).toBe(true);
    fireEvent.keyDown(screen.getByDisplayValue('别处改名'), { key: 'Enter', keyCode: 13 });
    expect(updateField).not.toHaveBeenCalled();
    expect(createField).not.toHaveBeenCalled();
  });
});
