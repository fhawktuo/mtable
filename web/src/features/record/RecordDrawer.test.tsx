import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App, ConfigProvider } from 'antd';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '@/api/client';
import type { Field, GridView, RecordItem, Table } from '@/api/types';
import { RecordDrawerProvider, useRecordDrawer } from './RecordDrawerProvider';

const api = vi.hoisted(() => ({ get: vi.fn(), create: vi.fn(), update: vi.fn() }));
vi.mock('@/api/records', () => ({ getRecord: api.get, createRecord: api.create, updateRecord: api.update }));
vi.mock('./WatchButton', () => ({ WatchButton: () => null }));
vi.mock('@/features/live/presence', () => ({ useReportEditing: () => {}, useEditingLabel: () => '' }));
vi.mock('@/features/live/useLive', () => ({ useLiveEvent: () => {} }));

const field = (id: string, type: Field['type'] = 'singleLineText') => ({
  id, name: id, type, tableId: 't', isPrimary: id === 'title', options: null,
} as Field);
const grid = (id: string, hiddenFieldIds: string[]) => ({ id, type: 'grid', config: { hiddenFieldIds } } as GridView);
const row = (version = 1, note = '初始说明', title = '标题'): RecordItem => ({
  id: 'r', tableId: 't', version, data: { title, note }, createdBy: 'u', updatedBy: 'u',
  createdAt: '2026-12-28T12:00:00Z', updatedAt: '2026-12-28T12:00:00Z',
});
const conflict = () => new ApiError(409, 'WRITE_CONFLICT', '冲突', { currentVersion: 2, current: row(2, '他人的内容') });

beforeEach(() => {
  // rc-component 在 test 环境会让所有弹层使用同一个 test-id，导致 Esc 栈无法区分抽屉和弹窗。
  vi.stubEnv('NODE_ENV', 'development');
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  api.get.mockResolvedValue(row());
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
  vi.resetAllMocks();
});

function Controls() {
  const drawer = useRecordDrawer();
  return <>
    <button onClick={() => drawer.open('r')}>打开</button>
    <button onClick={() => drawer.openNew({ title: '标题' })}>新建</button>
    <button onClick={() => drawer.setPageView(grid('second', []))}>临时显示全部</button>
  </>;
}

function mount({ create = false, view = 'first', extra = [] as Field[] } = {}) {
  const table = {
    id: 't', name: '采购计划与关联跟踪', fields: [field('title'), field('note'), ...extra],
    views: [grid('first', []), grid('second', ['title', 'note'])],
  } as Table;
  render(
    <ConfigProvider theme={{ token: { motion: false } }}>
      <App>
        <MemoryRouter initialEntries={['/t/' + view]}>
          <Routes>
            <Route path="/t/:viewId" element={<RecordDrawerProvider table={table}><Controls /></RecordDrawerProvider>} />
          </Routes>
        </MemoryRouter>
      </App>
    </ConfigProvider>,
  );
  fireEvent.click(screen.getByText(create ? '新建' : '打开'));
}

const button = (name: string) => document.querySelector<HTMLButtonElement>('[data-' + name + ']')!;
const input = (id: string) => document.querySelector<HTMLInputElement>('[data-field="' + id + '"] input')!;
const edit = (value: string, id = 'note') => fireEvent.change(input(id), { target: { value } });
const esc = () => fireEvent.keyDown(document.body, { key: 'Escape', keyCode: 27 });
const save = () => fireEvent.click(button('record-save'));
const ready = () => screen.findByDisplayValue('标题', {}, { timeout: 5000 });

function delay() {
  let resolve!: (value: RecordItem) => void;
  let reject!: (err: Error) => void;
  const promise = new Promise<RecordItem>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

async function triggerConflict() {
  api.update.mockRejectedValueOnce(conflict());
  mount();
  await ready();
  edit('我的内容');
  save();
  await screen.findByText('他人的内容');
}

describe('记录抽屉', () => {
  it('GET 返回前和加载失败时都不能将已有记录作为新记录提交，重试后可编辑', async () => {
    const get = delay();
    api.get.mockReturnValueOnce(get.promise);
    mount();
    expect(button('record-save').disabled).toBe(true);
    save();
    await act(async () => get.reject(new Error('加载错误')));
    expect(screen.getByRole('alert').textContent).toContain('加载错误');
    expect(button('record-save').disabled).toBe(true);
    save();
    expect(api.create).not.toHaveBeenCalled();
    expect(api.update).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText('重试'));
    await ready();
    edit('新说明');
    expect(button('record-save').disabled).toBe(false);
  });

  it('Esc 每次只关闭最上层，冲突和放弃弹窗都不触发覆盖，关闭后不留下冲突框', async () => {
    await triggerConflict();
    esc();
    await waitFor(() => expect(button('conflict-overwrite')).toBeNull());
    expect(button('record-discard')).toBeNull();
    expect(input('note').value).toBe('我的内容');
    esc();
    expect(button('record-discard')).toBeTruthy();
    esc();
    await waitFor(() => expect(button('record-discard')).toBeNull());
    expect(input('note').value).toBe('我的内容');
    esc();
    fireEvent.click(button('record-discard'));
    esc();
    expect(document.querySelector('[data-record-drawer]')).toBeNull();
    expect(api.update).toHaveBeenCalledTimes(1);
  });

  it('展开选择框时 Esc 先收起选项，保留抽屉中的草稿', async () => {
    mount({ extra: [field('status', 'singleSelect')] });
    await ready();
    edit('未保存');
    const select = screen.getByRole('combobox');
    fireEvent.mouseDown(select);
    await waitFor(() => expect(select.getAttribute('aria-expanded')).toBe('true'));
    fireEvent.keyDown(select, { key: 'Escape', keyCode: 27 });
    await waitFor(() => expect(select.getAttribute('aria-expanded')).toBe('false'));
    expect(button('record-discard')).toBeNull();
    expect(input('note').value).toBe('未保存');
  });

  it('只在明确点覆盖时以冲突返回的版本提交', async () => {
    await triggerConflict();
    api.update.mockResolvedValueOnce(row(3, '我的内容'));
    fireEvent.click(button('conflict-overwrite'));
    await screen.findByText(/版本 3/);
    expect(api.update.mock.calls.map((call) => call[2])).toEqual([1, 2]);
    expect(api.update.mock.calls[1]?.[1]).toEqual({ note: '我的内容' });
    expect(button('record-save').disabled).toBe(true);
  });

  it('重新载入显示对方版本，不重试写入', async () => {
    await triggerConflict();
    api.get.mockResolvedValueOnce(row(2, '他人的内容'));
    fireEvent.click(button('conflict-reload'));
    await screen.findByDisplayValue('他人的内容');
    expect(api.update).toHaveBeenCalledTimes(1);
    expect(button('record-save').disabled).toBe(true);
  });

  it('PATCH 期间改回初值或修改别的字段，保留新草稿并用已保存的版本继续编辑', async () => {
    const patch = delay();
    api.update.mockReturnValueOnce(patch.promise).mockResolvedValueOnce(row(3, '初始说明', '新标题'));
    mount();
    await ready();
    edit('已提交的说明');
    save();
    edit('初始说明');
    edit('新标题', 'title');
    await act(async () => patch.resolve(row(2, '已提交的说明')));
    expect(input('note').value).toBe('初始说明');
    expect(input('title').value).toBe('新标题');
    expect(button('record-save').disabled).toBe(false);
    save();
    await screen.findByText(/版本 3/);
    expect(api.update.mock.calls[1]).toEqual(['r', { note: '初始说明', title: '新标题' }, 2, expect.any(String)]);
    expect(button('record-save').disabled).toBe(true);
  });

  it('POST 期间的修改跨新建转编辑保留，后续仅 PATCH 未提交的值', async () => {
    const post = delay();
    api.create.mockReturnValueOnce(post.promise);
    api.update.mockResolvedValueOnce(row(2, '继续输入'));
    api.get.mockResolvedValueOnce(row(1, '初稿'));
    mount({ create: true });
    edit('初稿');
    save();
    edit('继续输入');
    await act(async () => post.resolve(row(1, '初稿')));
    expect(input('note').value).toBe('继续输入');
    save();
    await screen.findByText(/版本 2/);
    expect(api.create).toHaveBeenCalledTimes(1);
    expect(api.update.mock.calls[0]).toEqual(['r', { note: '继续输入' }, 1, expect.any(String)]);
  });

  it('按当前视图折叠字段，主字段不隐藏，锁定视图的临时配置优先', async () => {
    mount({ view: 'second' });
    await ready();
    expect(input('note')).toBeNull();
    expect(button('record-hidden').textContent).toContain('1 个隐藏字段');
    fireEvent.click(button('record-hidden'));
    expect(input('note').value).toBe('初始说明');
    fireEvent.click(button('record-hidden'));
    fireEvent.click(screen.getByText('临时显示全部'));
    expect(input('note').value).toBe('初始说明');
    expect(button('record-hidden')).toBeNull();
  });

  it('不同字段的附件都上传完才能保存，上传时不能无提示关闭或切走', async () => {
    const uploads: PendingUpload[] = [];
    class PendingUpload {
      upload = {};
      status = 201;
      responseText = '';
      onload!: () => void;
      open() {}
      send() { uploads.push(this); }
      finish(id: string) {
        this.responseText = JSON.stringify({ id, name: id + '.txt', size: 1, mimeType: 'text/plain' });
        this.onload();
      }
    }
    vi.stubGlobal('XMLHttpRequest', PendingUpload);
    mount({ extra: [field('a', 'attachment'), field('b', 'attachment')] });
    await ready();
    for (const drop of document.querySelectorAll('[data-attachment-drop]')) {
      fireEvent.drop(drop, { dataTransfer: { files: [new File(['x'], '文件.txt')] } });
    }
    expect(uploads.length).toBe(2);
    esc();
    expect(screen.getByText(/附件仍在上传/)).toBeTruthy();
    esc();
    await waitFor(() => expect(button('record-discard')).toBeNull());
    await act(async () => uploads[0]!.finish('a'));
    expect(button('record-save').disabled).toBe(true);
    fireEvent.click(screen.getByText('评论'));
    expect(input('note')).toBeTruthy();
    await act(async () => uploads[1]!.finish('b'));
    expect(button('record-save').disabled).toBe(false);
    api.update.mockResolvedValueOnce(row(2));
    save();
    await screen.findByText(/版本 2/);
    expect(api.update.mock.calls[0]?.[1]).toMatchObject({ a: [{ id: 'a' }], b: [{ id: 'b' }] });
  });
});
