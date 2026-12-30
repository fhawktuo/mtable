import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import type { Widget, WidgetDataItem } from '@/api/types-m2-dash';
import { WidgetCard } from './WidgetCard';

// jsdom 里没有这些浏览器 API（antd 的 Modal 要用）
if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = ((q: string) => ({ matches: false, media: q, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
}
afterEach(cleanup);

const widget: Widget = {
  id: 'w1', dashboardId: 'd1', type: 'text', title: '使用说明', layout: { x: 0, y: 0, w: 6, h: 2 }, createdAt: '', updatedAt: '',
  source: { text: '## 月度说明\n\n每月 1 号更新。' },
};
const noop = vi.fn();

/** 文本组件不依赖表结构和图表画布，正好只用来看卡片与浮层本身的行为 */
function renderCard(item: WidgetDataItem = { id: 'w1', data: null }, editing = false, onChooseFilter = noop) {
  return render(
    <MemoryRouter>
      <WidgetCard widget={widget} item={item} loading={false} editing={editing} canEdit timeZone="Asia/Shanghai"
        onConfigure={noop} onDelete={noop} onRefresh={noop} onDrill={noop} onDrillFilter={noop} onChooseFilter={onChooseFilter} />
    </MemoryRouter>,
  );
}

/** jsdom 不跑 CSS 动画：关浮层后要等收起动画进入 active 再补一个 transitionend，Modal 才会真正卸载 */
async function settleClose() {
  const dialog = screen.getByRole('dialog');
  await waitFor(() => expect(dialog.classList.contains('ant-zoom-leave-active')).toBe(true));
  fireEvent.transitionEnd(dialog);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
}

describe('组件卡片：最大化查看', () => {
  it('查看态和编辑态的标题栏都有「最大化」；打开后浮层里是组件名 + 同一份正文，卡片本身不变；关闭按钮和 Esc 都能收起', async () => {
    const { container, unmount } = renderCard();
    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '最大化' }));
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('使用说明')).toBeTruthy();
    expect(within(dialog).getByText('月度说明')).toBeTruthy();
    expect(within(dialog).getByText('每月 1 号更新。')).toBeTruthy();
    // 卡片自己的正文还在，最大化只是多开一份
    expect(container.querySelector('[data-widget-id="w1"]')?.textContent).toContain('月度说明');
    expect(screen.getAllByText('月度说明')).toHaveLength(2);

    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
    await settleClose();
    expect(screen.getAllByText('月度说明')).toHaveLength(1);

    fireEvent.click(screen.getByRole('button', { name: '最大化' }));
    await screen.findByRole('dialog');
    fireEvent.keyDown(window, { key: 'Escape' });
    await settleClose();
    unmount();

    cleanup();
    renderCard(undefined, true);
    expect(screen.getByRole('button', { name: '最大化' })).toBeTruthy();
    expect(screen.getByRole('button', { name: '配置组件' })).toBeTruthy();
  });

  it('浮层里点「去选择」先收起浮层再打开对应筛选（筛选栏在浮层后面，不收起点不到）', async () => {
    const choose = vi.fn();
    renderCard({ id: 'w1', needsValue: { filterId: 'f1', filterLabel: '月份' } }, false, choose);
    fireEvent.click(screen.getByRole('button', { name: '最大化' }));
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('请选择月份')).toBeTruthy();
    fireEvent.click(within(dialog).getByRole('button', { name: '去选择' }));
    expect(choose).toHaveBeenCalledWith('f1');
    await settleClose();
  });
});