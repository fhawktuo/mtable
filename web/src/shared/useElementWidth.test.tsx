import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useElementWidth } from './useElementWidth';

function WidthProbe({ mounted }: { mounted: boolean }) {
  const { ref, width } = useElementWidth<HTMLDivElement>();
  return <>{mounted && <div ref={ref} data-testid="probe" />}<output>{width}</output></>;
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('容器宽度观察', () => {
  it('容器延迟挂载后开始观察，尺寸变化时更新并在卸载时断开', () => {
    let notify: (() => void) | undefined;
    const observe = vi.fn();
    const disconnect = vi.fn();
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { notify = callback; }
      observe = observe;
      disconnect = disconnect;
    });
    const { rerender, unmount } = render(<WidthProbe mounted={false} />);
    expect(observe).not.toHaveBeenCalled();
    rerender(<WidthProbe mounted />);
    const probe = screen.getByTestId('probe');
    expect(observe).toHaveBeenCalledWith(probe);
    Object.defineProperty(probe, 'clientWidth', { configurable: true, value: 420 });
    act(() => notify?.());
    expect(screen.getByRole('status').textContent).toBe('420');
    unmount();
    expect(disconnect).toHaveBeenCalled();
  });
});
