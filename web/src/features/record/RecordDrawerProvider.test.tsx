import { StrictMode, useState } from 'react';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, useLocation, useNavigate } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Table } from '@/api/types';
import type { DrawerProps } from './RecordDrawer';
import { RecordDrawerProvider, useRecordDrawer } from './RecordDrawerProvider';

vi.mock('./RecordDrawer', () => ({
  RecordDrawer: ({ recordId, initialTab, commentsAnchor, onClose }: DrawerProps) => (
    <div data-testid="drawer">
      <span>{[recordId, initialTab, commentsAnchor?.commentId].join('/')}</span>
      <button onClick={onClose}>关闭</button>
    </div>
  ),
}));

afterEach(cleanup);

function Controls() {
  const location = useLocation();
  const navigate = useNavigate();
  const { open } = useRecordDrawer();
  return (
    <>
      <output data-testid="url">{location.pathname + location.search}</output>
      <button onClick={() => navigate('/table/view?record=r1&comments=1&comment=c2&filter=mine')}>另一条提及</button>
      <button onClick={() => navigate('/table/view?filter=mine')}>离开链接</button>
      <button onClick={() => open('r2')}>打开记录</button>
    </>
  );
}

function Example() {
  const [generation, setGeneration] = useState(0);
  return (
    <>
      <button onClick={() => setGeneration((n) => n + 1)}>重挂载</button>
      <RecordDrawerProvider key={generation} table={{ id: 't1', views: [] as Table['views'] } as Table}>
        <Controls />
      </RecordDrawerProvider>
    </>
  );
}

describe('记录深链接', () => {
  it('重挂载后恢复提及，关闭时清理链接并保留其他参数', async () => {
    render(
      <StrictMode>
        <MemoryRouter initialEntries={['/table/view?record=r1&comments=1&comment=c1&filter=mine']}>
          <Example />
        </MemoryRouter>
      </StrictMode>,
    );
    await screen.findByText('r1/comments/c1');
    expect(screen.getByTestId('url').textContent).toContain('comment=c1');
    fireEvent.click(screen.getByText('重挂载'));
    await screen.findByText('r1/comments/c1');
    fireEvent.click(screen.getByText('关闭'));
    await waitFor(() => expect(screen.getByTestId('url').textContent).toBe('/table/view?filter=mine'));
    expect(screen.queryByTestId('drawer')).toBeNull();
    fireEvent.click(screen.getByText('重挂载'));
    expect(screen.queryByTestId('drawer')).toBeNull();
  });

  it('同一记录的另一条提及更新定位，离开链接后关闭抽屉', async () => {
    render(
      <MemoryRouter initialEntries={['/table/view?record=r1&comments=1&comment=c1&filter=mine']}>
        <Example />
      </MemoryRouter>,
    );
    await screen.findByText('r1/comments/c1');
    fireEvent.click(screen.getByText('另一条提及'));
    await screen.findByText('r1/comments/c2');
    fireEvent.click(screen.getByText('离开链接'));
    await waitFor(() => expect(screen.queryByTestId('drawer')).toBeNull());
    fireEvent.click(screen.getByText('打开记录'));
    await screen.findByText('r2//');
    fireEvent.click(screen.getByText('关闭'));
    expect(screen.queryByTestId('drawer')).toBeNull();
  });
});
