import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { LinkFieldInput, LinkPickerEditor } from './LinkPicker';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = (media) => ({ matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false });
}
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const mocks = vi.hoisted(() => ({ candidates: vi.fn(), publicCandidates: vi.fn() }));
vi.mock('@/api/records', () => ({
  linkCandidates: mocks.candidates,
  recordLabels: vi.fn(async () => ({ items: [] })),
  searchTableRecords: vi.fn(async () => ({ records: [], page: { limit: 1000, nextCursor: null, total: 0 } })),
}));
vi.mock('@/api/tables', () => ({ getTable: vi.fn(async () => ({ fields: [] })) }));
vi.mock('@/api/views', () => ({ publicFormLinkCandidates: mocks.publicCandidates }));

const field = { id: 'f-link', tableId: 't-source', options: { tableId: 't-target' } };
const page = (items: { id: string; primary: string }[], nextCursor: string | null = null) => ({ items, nextCursor });
const options = () => [...document.querySelectorAll<HTMLElement>('.ant-select-dropdown:not(.ant-select-dropdown-hidden) .ant-select-item-option')];
const pick = async (label: string) => {
  await waitFor(() => expect(options().some((el) => el.textContent?.includes(label))).toBe(true));
  fireEvent.click(options().find((el) => el.textContent?.includes(label))!);
};
const open = () => fireEvent.mouseDown(screen.getByRole('combobox'));

describe('关联下拉框', () => {
  it('单选直接替换并支持清空', async () => {
    mocks.candidates.mockResolvedValue(page([{ id: 'r1', primary: '甲' }, { id: 'r2', primary: '乙' }]));
    const change = vi.fn();
    function Example() {
      const [value, setValue] = useState<string[] | null>(null);
      return <LinkFieldInput field={{ ...field, options: { ...field.options, multiple: false } }} value={value}
        onChange={(v) => { setValue(v); change(v); }} />;
    }
    render(<Example />);
    open();
    await pick('甲');
    expect(change).toHaveBeenLastCalledWith(['r1']);
    open();
    await pick('乙');
    expect(change).toHaveBeenLastCalledWith(['r2']);
    const clear = document.querySelector<HTMLElement>('.ant-select-clear');
    expect(clear).toBeTruthy();
    fireEvent.mouseDown(clear!);
    fireEvent.click(clear!);
    expect(change).toHaveBeenLastCalledWith(null);
  });

  it('多选保留选择，搜索传给候选接口', async () => {
    mocks.candidates.mockResolvedValue(page([{ id: 'r1', primary: '甲' }, { id: 'r2', primary: '乙' }]));
    const change = vi.fn();
    function Example() {
      const [value, setValue] = useState<string[] | null>(null);
      return <LinkFieldInput field={field} value={value} onChange={(v) => { setValue(v); change(v); }} />;
    }
    render(<Example />);
    open();
    await pick('甲');
    await pick('乙');
    expect(change).toHaveBeenLastCalledWith(['r1', 'r2']);
    fireEvent.change(screen.getByRole('combobox'), { target: { value: '张' } });
    await waitFor(() => expect(mocks.candidates).toHaveBeenLastCalledWith('t-source', expect.objectContaining({ q: '张', linkFieldId: 'f-link' })));
  });

  it('公开表单使用公开候选接口，失效字段不可编辑', async () => {
    mocks.publicCandidates.mockResolvedValue(page([{ id: 'r1', primary: '甲' }]));
    const change = vi.fn();
    const { rerender } = render(<LinkFieldInput field={{ ...field, publicToken: 'token' }} value={null} onChange={change} />);
    open();
    await pick('甲');
    expect(mocks.publicCandidates).toHaveBeenCalledWith('token', 'f-link', expect.objectContaining({ q: '' }));
    rerender(<LinkFieldInput field={{ ...field, invalidated: true }} value={null} onChange={change} />);
    expect(screen.getByText(/已失效/)).toBeTruthy();
    expect(screen.queryByRole('combobox')).toBeNull();
  });

  it('网格单选立即提交，Esc 取消多选草稿', async () => {
    mocks.candidates.mockResolvedValue(page([{ id: 'r1', primary: '甲' }]));
    const commit = vi.fn();
    const cancel = vi.fn();
    const { unmount } = render(<LinkPickerEditor field={{ ...field, options: { ...field.options, multiple: false } }} value={null} onCommit={commit} onCancel={cancel} />);
    await pick('甲');
    expect(commit).toHaveBeenCalledWith(['r1']);
    unmount();
    const multi = render(<LinkPickerEditor field={field} value={null} onCommit={commit} onCancel={cancel} />);
    await pick('甲');
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    expect(cancel).toHaveBeenCalledOnce();
    expect(commit).toHaveBeenCalledTimes(1);
    multi.unmount();
    render(<LinkPickerEditor field={field} value={null} onCommit={commit} onCancel={cancel} />);
    await pick('甲');
    expect(commit).toHaveBeenCalledTimes(1);
    fireEvent.blur(screen.getByRole('combobox'));
    expect(commit).toHaveBeenLastCalledWith(['r1']);
  });

  it('编辑器把 excludeId 传下去：被禁选的记录选项禁用并提示（甘特前置字段禁选自己）', async () => {
    mocks.candidates.mockResolvedValue(page([{ id: 'r1', primary: '甲' }, { id: 'r2', primary: '乙' }]));
    render(<LinkPickerEditor field={field} value={null} excludeId="r1" onCommit={() => {}} onCancel={() => {}} />);
    await waitFor(() => expect(options().length).toBe(2));
    const self = options().find((el) => el.textContent?.includes('甲'))!;
    expect(self.classList.contains('ant-select-item-option-disabled')).toBe(true);
    expect(self.getAttribute('title') ?? document.title).toBe('不能选自己');
  });
});