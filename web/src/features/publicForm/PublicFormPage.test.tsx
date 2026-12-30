import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { ApiError } from '@/api/client';
import type { FormPublic } from '@/api/types-m2-views';
import { getPublicForm, submitPublicForm } from '@/api/views';
import { PublicFormPage } from './PublicFormPage';

if (!Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = () => {};
}

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/views', async (orig) => ({
  ...(await orig<typeof import('@/api/views')>()),
  getPublicForm: vi.fn(),
  submitPublicForm: vi.fn(),
}));

// jsdom 不许改写 location：换成普通对象，只为了看最终有没有跳
const assign = vi.fn();
beforeAll(() => {
  const real = window.location;
  Object.defineProperty(window, 'location', {
    value: { ...real, assign, href: real.href },
    configurable: true,
    writable: true,
  });
});

const pub = (over: Partial<FormPublic> = {}): FormPublic => ({
  title: '活动报名',
  description: null,
  fields: [
    { fieldId: 'title', name: '姓名', type: 'singleLineText', options: null, invalidated: false, label: null, help: null, required: true },
    { fieldId: 'email', name: '邮箱', type: 'singleLineText', options: { format: 'email' }, invalidated: false, label: null, help: null, required: true },
  ],
  successMessage: '我们收到了',
  submitAnother: true,
  closed: false,
  expiresAt: null,
  table: { id: 't', name: '报名' },
  ...over,
});

function mount(token = 'tok') {
  window.history.replaceState(null, '', `/f/${token}`);
  return render(
    <MemoryRouter initialEntries={[`/f/${token}`]}>
      <Routes>
        <Route path="/f/:token" element={<PublicFormPage />} />
      </Routes>
    </MemoryRouter>,
  );
}

async function fillAndSubmit() {
  fireEvent.change(await screen.findByLabelText(/姓名/), { target: { value: '小张' } });
  fireEvent.change(screen.getByLabelText(/邮箱/), { target: { value: 'guest@example.test' } });
  fireEvent.click(screen.getByRole('button', { name: /提\s*交/ }));
}

afterEach(() => { cleanup(); vi.resetAllMocks(); vi.useRealTimers(); });

describe('公开表单页 X2：品牌图 / 回执提示 / 成功页跳转', () => {
  it('品牌图与回执提示；配了跳转时成功页显示目标域与倒计时，取消后还能再填一份', async () => {
    vi.mocked(getPublicForm).mockResolvedValue(pub({
      logoUrl: '/api/v1/public/forms/tok/assets/logo/a1',
      bannerUrl: '/api/v1/public/forms/tok/assets/banner/b1',
      redirectUrl: 'https://partner.example.com/thanks',
      receipt: true,
    }));
    vi.mocked(submitPublicForm).mockResolvedValue({ recordId: 'r1' });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    mount();
    await screen.findByText('活动报名');
    expect(document.querySelector('[data-form-logo]')?.getAttribute('src')).toBe('/api/v1/public/forms/tok/assets/logo/a1');
    expect(document.querySelector('[data-form-banner]')?.getAttribute('src')).toBe('/api/v1/public/forms/tok/assets/banner/b1');
    await fillAndSubmit();
    const redirect = (await screen.findByText('已收到！')).closest('[data-form-success]')!.querySelector('[data-form-redirect]') as HTMLElement;
    expect(redirect.getAttribute('data-form-redirect-host')).toBe('partner.example.com');
    expect(screen.getByText('确认邮件会发送到您填写的邮箱')).toBeTruthy();
    expect(document.querySelector('[data-form-redirect-countdown]')?.textContent?.trim()).toBe('5');
    // 倒计时期间不给「再填一份 / 返回首页」
    expect(screen.queryByText('再填一份')).toBeNull();
    expect(screen.queryByText('返回首页')).toBeNull();
    // 倒计时在走
    await act(async () => { vi.advanceTimersByTime(1000); });
    expect(document.querySelector('[data-form-redirect-countdown]')?.textContent?.trim()).toBe('4');
    // 取消：停住，不再跳，并且按 submitAnother 给出「再填一份」
    fireEvent.click(screen.getByText('取消跳转'));
    expect(document.querySelector('[data-form-redirect]')).toBeNull();
    await act(async () => { vi.advanceTimersByTime(10_000); });
    expect(assign).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText('再填一份'));
    expect(document.querySelector('[data-form-success]')).toBeNull();
    expect(screen.getByRole('button', { name: /提\s*交/ })).toBeTruthy();
  });

  it('倒计时归零才跳转；跳转目标只信站内路径或 https', async () => {
    vi.mocked(getPublicForm).mockResolvedValue(pub({ redirectUrl: '/thanks?from=form' }));
    vi.mocked(submitPublicForm).mockResolvedValue({ recordId: 'r2' });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    mount();
    await fillAndSubmit();
    await screen.findByText('已收到！');
    expect(document.querySelector('[data-form-redirect]')?.getAttribute('data-form-redirect-host')).toBe('本站');
    expect(assign).not.toHaveBeenCalled();
    for (let i = 0; i < 5; i += 1) await act(async () => { vi.advanceTimersByTime(1000); });
    expect(assign).toHaveBeenCalledWith('/thanks?from=form');
  });

  it('不安全的跳转地址当没有；没配跳转的成功页与以前一样', async () => {
    vi.mocked(getPublicForm).mockResolvedValue(pub({ redirectUrl: 'javascript:alert(1)' }));
    vi.mocked(submitPublicForm).mockResolvedValue({ recordId: 'r3' });
    mount();
    await fillAndSubmit();
    await screen.findByText('已收到！');
    expect(document.querySelector('[data-form-redirect]')).toBeNull();
    expect(screen.getByText('我们收到了')).toBeTruthy();
    expect(screen.getByText('再填一份')).toBeTruthy();
    expect(screen.getByText('返回首页')).toBeTruthy();
  });

  it('提交失败与已停收绝不跳转', async () => {
    vi.mocked(getPublicForm).mockResolvedValue(pub({ redirectUrl: 'https://partner.example.com/thanks' }));
    vi.mocked(submitPublicForm)
      .mockRejectedValueOnce(new ApiError(400, 'VALIDATION_FAILED', '应是单个邮箱地址', { field: 'data.email' }))
      .mockRejectedValueOnce(new ApiError(403, 'FORM_CLOSED', '表单已停收'));
    mount();
    await fillAndSubmit();
    await screen.findByText('应是单个邮箱地址', {}, { timeout: 5000 });
    expect(document.querySelector('[data-form-success]')).toBeNull();
    // 等提交按钮从 loading 回来再点
    await waitFor(() => expect((screen.getByRole('button', { name: /提\s*交/ }) as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(screen.getByRole('button', { name: /提\s*交/ }));
    await screen.findByText('已停收', {}, { timeout: 5000 });
    expect(document.querySelector('[data-form-success]')).toBeNull();
    expect(assign).not.toHaveBeenCalled();
  });
});
