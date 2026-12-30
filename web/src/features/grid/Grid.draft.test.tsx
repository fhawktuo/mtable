import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App, ConfigProvider } from 'antd';
import { createMemoryRouter, Link, RouterProvider } from 'react-router';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import { DraftBoundary } from '@/app/DraftBoundary';
import { useUiStore } from '@/store/ui';
import { Grid } from './Grid';
import { buildRows } from './rowModel';

vi.mock('./CommentBadge', () => ({ CommentBadge: () => null }));
vi.mock('@/features/live/presence', () => ({ useEditingBy: () => undefined }));

const field = {
  id: 'name', tableId: 't1', type: 'singleLineText', name: '名称', options: null,
  isPrimary: true, defaultValue: '默认名称',
} as Field;

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(360);
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(720);
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockReturnValue(3600);
  if (!Element.prototype.scrollIntoView) Element.prototype.scrollIntoView = () => {};
});
afterEach(() => {
  cleanup();
  useUiStore.getState().select(null);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function openGrid(count: number) {
  const records = Array.from({ length: count }, (_, i) => ({
    id: 'r' + i, tableId: 't1', version: 1, createdAt: '', updatedAt: '', createdBy: 'u', updatedBy: 'u', data: { name: '记录' + i },
  } as RecordItem));
  const onCommit = vi.fn();
  const onCreate = vi.fn(async () => true);
  const router = createMemoryRouter([
    { path: '/', element: <DraftBoundary>
      <Link to="/next">切换视图</Link>
      <Grid columns={[{ field, width: 180 }]} fields={[field]} rows={buildRows(records, undefined, [])}
        tableId="t1" rowHeight={36} loading={false} loadingMore={false} error={null} timeZone="UTC"
        pendingKeys={new Set()} onCommit={onCommit} onCreate={onCreate} onBulk={vi.fn()}
        onLoadMore={vi.fn()} onRetry={vi.fn()} onDelete={vi.fn()} onOpenRecord={vi.fn()}
        onEditField={vi.fn()} onHideField={vi.fn()} onDeleteField={vi.fn()} onResizeColumn={vi.fn()} onReorderColumn={vi.fn()} />
    </DraftBoundary> },
    { path: '/next', element: <div>第二视图</div> },
  ]);
  render(<ConfigProvider theme={{ token: { motion: false } }}><App><RouterProvider router={router} /></App></ConfigProvider>);
  return { onCommit, onCreate };
}

it('滚动离开再返回，虚拟列表保留同一个编辑器，只有提交时才保存', async () => {
  const { onCommit } = openGrid(100);
  const scroll = document.querySelector('[data-grid-scroll]')!;
  fireEvent.mouseDown(document.querySelector('[data-cell="r0:name"]')!);
  fireEvent.keyDown(scroll, { key: 'Enter' });
  const editor = screen.getByDisplayValue('记录0');
  fireEvent.change(editor, { target: { value: '未保存的文字' } });
  fireEvent.scroll(scroll, { target: { scrollTop: 1800 } });
  await waitFor(() => expect(document.querySelector('[data-cell="r50:name"]')).toBeTruthy());
  expect(document.querySelector('[data-cell="r1:name"]')).toBeNull();
  expect(screen.getByDisplayValue('未保存的文字')).toBe(editor);
  fireEvent.scroll(scroll, { target: { scrollTop: 0 } });
  expect(screen.getByDisplayValue('未保存的文字')).toBe(editor);
  expect(onCommit).not.toHaveBeenCalled();
  fireEvent.keyDown(editor, { key: 'Enter' });
  expect(onCommit).toHaveBeenCalledWith(expect.objectContaining({ id: 'r0' }), 'name', '未保存的文字', 1);
});

it('切换视图时可以保留新增草稿继续填写，提交成功后可以直接离开', async () => {
  const { onCreate } = openGrid(0);
  fireEvent.click(screen.getByText('新增记录'));
  const editor = screen.getByDisplayValue('默认名称');
  fireEvent.change(editor, { target: { value: '草稿' } });
  fireEvent.click(screen.getByText('切换视图'));
  fireEvent.click(await screen.findByText('继续编辑'));
  expect(screen.getByDisplayValue('草稿')).toBe(editor);
  expect(onCreate).not.toHaveBeenCalled();
  fireEvent.keyDown(editor, { key: 'Enter' });
  await waitFor(() => expect(document.querySelector('[data-grid-draft]')).toBeNull());
  expect(onCreate).toHaveBeenCalledWith({ name: '草稿' });
  fireEvent.click(screen.getByText('切换视图'));
  await screen.findByText('第二视图');
});

it('仅打开空白新增行或改回默认值不阻挡切换视图', async () => {
  openGrid(0);
  fireEvent.click(screen.getByText('新增记录'));
  const editor = screen.getByDisplayValue('默认名称');
  fireEvent.change(editor, { target: { value: '草稿' } });
  fireEvent.change(editor, { target: { value: '默认名称' } });
  fireEvent.click(screen.getByText('切换视图'));
  await screen.findByText('第二视图');
});
