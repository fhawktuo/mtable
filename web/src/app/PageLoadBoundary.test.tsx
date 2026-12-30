import { useState } from 'react';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { PageLoadBoundary } from './PageLoadBoundary';

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function FailingPage(): never {
  throw new Error('load failed');
}

function Counter() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setCount((n) => n + 1)}>{count}</button>;
}

describe('页面错误恢复', () => {
  it('显示恢复提示，导航后恢复正常', () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const { rerender } = render(<PageLoadBoundary resetKey="/a"><FailingPage /></PageLoadBoundary>);
    expect(screen.getByRole('alert').textContent).toContain('页面暂时无法显示');
    rerender(<PageLoadBoundary resetKey="/b"><Counter /></PageLoadBoundary>);
    expect(screen.getByRole('button').textContent).toBe('0');
  });

  it('正常导航时不重建已有页面状态', () => {
    const { rerender } = render(<PageLoadBoundary resetKey="/a"><Counter /></PageLoadBoundary>);
    fireEvent.click(screen.getByRole('button'));
    rerender(<PageLoadBoundary resetKey="/b"><Counter /></PageLoadBoundary>);
    expect(screen.getByRole('button').textContent).toBe('1');
  });
});
