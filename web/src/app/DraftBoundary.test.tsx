import { afterEach, beforeAll, expect, it } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { DraftBoundary } from './DraftBoundary';
import { useUnsavedChanges } from './useUnsavedChanges';

beforeAll(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
});
afterEach(cleanup);

function Editor({ record = false, settings = false }: { record?: boolean; settings?: boolean }) {
  useUnsavedChanges(record, 'record');
  useUnsavedChanges(settings, 'settings');
  return <span>正在编辑</span>;
}

function mount(entries: string[], editor: React.ReactNode) {
  const router = createMemoryRouter([{ path: '*', element: <DraftBoundary>{editor}</DraftBoundary> }], {
    initialEntries: entries,
  });
  render(<RouterProvider router={router} />);
  return router;
}

it('后退离开记录时可以继续编辑，确认放弃才改变 URL', async () => {
  const router = mount(['/table', '/table?record=1'], <Editor record />);
  await act(async () => { await router.navigate(-1); });
  fireEvent.click(await screen.findByText('继续编辑'));
  expect(router.state.location.search).toBe('?record=1');
  await act(async () => { await router.navigate(-1); });
  fireEvent.click(await screen.findByText('放弃并离开'));
  await waitFor(() => expect(router.state.location.search).toBe(''));
});

it('设置内切页、记录内切评论不拦截，离开和刷新有提示，卸载后清理', async () => {
  const router = mount(['/settings/general'], <Editor settings />);
  await act(async () => { await router.navigate('/settings/notifications'); });
  expect(router.state.location.pathname).toBe('/settings/notifications');
  expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(false);
  await act(async () => { await router.navigate('/'); });
  expect(await screen.findByText('放弃并离开')).toBeTruthy();
  cleanup();
  expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(true);
  const table = mount(['/table?record=1'], <Editor record />);
  await act(async () => { await table.navigate('/table?record=1&comments=1'); });
  expect(table.state.location.search).toContain('comments=1');
  await act(async () => { await table.navigate('/table?record=2'); });
  expect(await screen.findByText('放弃并离开')).toBeTruthy();
});
