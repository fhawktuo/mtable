import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { App } from 'antd';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Field, FormView, Table, View } from '@/api';
import type { ViewFormConfig } from '@/api/types-m2-views';
import { uploadFile } from '@/api/files';
import { listMembers } from '@/api/members';
import { getView, revokeFormShare, rotateFormShare, shareForm, updateView } from '@/api/views';
import { FormViewEditor } from './FormViewEditor';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = () => {};
}

vi.mock('@/api/files', async (orig) => ({
  ...(await orig<typeof import('@/api/files')>()),
  uploadFile: vi.fn(),
}));
vi.mock('@/api/members', async (orig) => ({
  ...(await orig<typeof import('@/api/members')>()),
  listMembers: vi.fn(),
}));
vi.mock('@/api/views', async (orig) => ({
  ...(await orig<typeof import('@/api/views')>()),
  getView: vi.fn(),
  shareForm: vi.fn(),
  rotateFormShare: vi.fn(),
  revokeFormShare: vi.fn(),
  updateView: vi.fn(),
}));

const field = (id: string, over: Partial<Field> = {}): Field => ({
  id, tableId: 't', name: id, type: 'singleLineText', options: null, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '', ...over,
});
const fields = [
  field('title', { name: '姓名', isPrimary: true }),
  field('email', { name: '邮箱', options: { format: 'email' } }),
  field('note', { name: '备注' }),
  field('ai', { name: 'AI 摘要', options: { format: 'ai' } }),
];

function makeView(): FormView {
  return {
    id: 'v1', tableId: 't', name: '报名表单', type: 'form', position: 1, createdAt: '2026-12-25T00:00:00Z', updatedAt: '2026-12-25T00:00:00Z',
    config: { filter: null, sort: [], form: {
      title: '报名表单', description: null,
      fields: [{ fieldId: 'title', label: null, help: null, required: true }, { fieldId: 'email', label: null, help: null, required: false }],
      successMessage: null, submitAnother: false, closed: false, expiresAt: null,
    } },
  };
}

const png = () => new File([new Uint8Array([137, 80, 78, 71])], 'logo.png', { type: 'image/png' });
const formOf = (input: unknown) => (input as { config: { form: Record<string, unknown> } } | undefined)?.config.form as Record<string, unknown> | undefined;

beforeEach(() => {
  vi.mocked(listMembers).mockResolvedValue({ members: [{ userId: 'u2', name: '小王', email: 'wang@example.test', role: 'editor', joinedAt: '' }] });
  vi.mocked(uploadFile).mockImplementation(async (_tableId, file) => ({ id: `f-${file.name}`, name: file.name, size: file.size, mimeType: file.type, width: 1, height: 1, uploadedBy: 'u1', uploadedAt: '' }));
  vi.mocked(getView).mockImplementation(async (id) => ({ ...makeView(), id, shareToken: null }) as unknown as View);
  vi.mocked(shareForm).mockResolvedValue({ token: 'form-token-1' });
  vi.mocked(rotateFormShare).mockResolvedValue({ token: 'form-token-2' });
  vi.mocked(revokeFormShare).mockResolvedValue(undefined);
  vi.mocked(updateView).mockImplementation(async (id, input) => ({
    ...makeView(), id, configVersion: (input.configVersion ?? 0) + 1, updatedAt: '2026-12-25T00:00:01Z',
    config: { filter: null, sort: [], form: formOf(input) as unknown as ViewFormConfig },
  }));
});

afterEach(() => { cleanup(); vi.resetAllMocks(); });

describe('表单草稿', () => {
  const editor = (view: FormView) => (
    <MemoryRouter><App>
      <FormViewEditor table={{ id: 't', fields, views: [view] } as Table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} />
    </App></MemoryRouter>
  );
  const title = () => document.querySelector<HTMLInputElement>('[data-form-title]')!;
  const change = (value: string) => fireEvent.change(title(), { target: { value } });

  it('防抖内切到另一表单只提交原表单，草稿不串到下一张', async () => {
    const { rerender } = render(editor(makeView()));
    change('第一份');
    rerender(editor({ ...makeView(), id: 'v2' }));
    expect(updateView).toHaveBeenCalledWith('v1', expect.objectContaining({ config: { form: expect.objectContaining({ title: '第一份' }) } }));
    expect(title().value).toBe('报名表单');
    change('第二份');
    cleanup();
    expect(updateView).toHaveBeenCalledTimes(2);
    expect(vi.mocked(updateView).mock.calls[1]?.[0]).toBe('v2');
  });

  it('前一次写入未完成时合并编辑，卸载后用返回的新版本续写', async () => {
    let finish!: (view: FormView) => void;
    vi.mocked(updateView).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    const view = { ...makeView(), configVersion: 3 };
    const { unmount } = render(editor(view));
    change('第一版');
    await waitFor(() => expect(updateView).toHaveBeenCalledTimes(1));
    change('第二版');
    change('最后一版');
    unmount();
    expect(updateView).toHaveBeenCalledTimes(1);
    await act(async () => finish({ ...view, configVersion: 4 }));
    expect(vi.mocked(updateView).mock.calls.map(([, v]) => [v.configVersion, formOf(v)?.title])).toEqual([[3, '第一版'], [4, '最后一版']]);
  });

  it('分享先保存，失败阻止生成链接，重进还能看到未保存内容并重试', async () => {
    vi.mocked(updateView).mockRejectedValueOnce(new Error('请求失败'));
    const view = { ...makeView(), configVersion: 7 };
    const { unmount } = render(editor(view));
    await screen.findByText('未生成');
    fireEvent.click(document.querySelector('[data-view-toolbar] [data-tool-label]')!);
    const button = await screen.findByRole('button', { name: /生成链接/ });
    change('重要修改');
    fireEvent.click(button);
    expect(updateView).toHaveBeenCalledTimes(1);
    await screen.findByText('重试保存');
    expect(shareForm).not.toHaveBeenCalled();
    unmount();
    render(editor({ ...view, configVersion: 8 }));
    expect(title().value).toBe('重要修改');
    fireEvent.click(await screen.findByText('重试保存'));
    await screen.findByText('已保存');
    expect(vi.mocked(updateView).mock.calls.map(([, v]) => v.configVersion)).toEqual([7, 7]);
  });

  it('锁定时只修改预览，禁用生成链接，AI 字段不会出现在表单', async () => {
    render(editor({ ...makeView(), lock: { mode: 'locked' } }));
    await screen.findByText('未生成');
    change('本地标题');
    expect(title().value).toBe('本地标题');
    expect(screen.getByText('仅本页预览')).toBeTruthy();
    expect(screen.queryByText('AI 摘要')).toBeNull();
    fireEvent.click(document.querySelector('[data-view-toolbar] [data-tool-label]')!);
    expect((await screen.findByRole('button', { name: /生成链接/ }) as HTMLButtonElement).disabled).toBe(true);
    cleanup();
    expect(updateView).not.toHaveBeenCalled();
  });
});

describe('表单搭建器 X2：就地上传品牌图 / 跳转 / 回执', () => {
  it('生成分享后立即显示已生成链接，打开已有表单也能恢复分享状态', async () => {
    const table = { id: 't', baseId: 'b', name: '报名', description: null, primaryFieldId: 'title', position: 0, fields, views: [], createdAt: '', updatedAt: '' } as unknown as Table;
    render(<MemoryRouter><App><FormViewEditor table={table} view={makeView()} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);

    await screen.findByText('未生成');
    fireEvent.click(document.querySelector('[data-view-toolbar] [data-tool-label]')!);
    fireEvent.click(await screen.findByRole('button', { name: /生成链接/ }));
    await waitFor(() => expect(shareForm).toHaveBeenCalledWith('v1'));
    await screen.findByDisplayValue(`${window.location.origin}/f/form-token-1`);
    expect(document.querySelector('[data-view-toolbar] [data-tool-label]')?.textContent).toContain('已生成链接');

    cleanup();
    vi.mocked(getView).mockResolvedValue({ ...makeView(), shareToken: 'existing-token' } as unknown as View);
    render(<MemoryRouter><App><FormViewEditor table={table} view={makeView()} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);
    await screen.findByText('已生成链接');
    fireEvent.click(document.querySelector('[data-view-toolbar] [data-tool-label]')!);
    await screen.findByDisplayValue(`${window.location.origin}/f/existing-token`);
    expect(document.querySelector('[data-view-toolbar] [data-tool-label]')?.textContent).toContain('已生成链接');
  }, 15000);

  it('上传前先预检类型：不支持的前端直接拦，不发请求', async () => {
    const table = { id: 't', baseId: 'b', name: '报名', description: null, primaryFieldId: 'title', position: 0, fields, views: [], createdAt: '', updatedAt: '' } as unknown as Table;
    const view = makeView();
    render(<MemoryRouter><App><FormViewEditor table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);
    await screen.findByText('品牌图、跳转与回执', {}, { timeout: 8000 });
    expect(listMembers).toHaveBeenCalled();
    // 还没配：没有预览图
    expect(document.querySelector('[data-form-logo]')).toBeNull();
    const input = document.querySelector('[data-form-brand-input="logo"]') as HTMLInputElement;
    fireEvent.change(input, { target: { files: [new File(['<svg/>'], 'x.svg', { type: 'image/svg+xml' })] } });
    await screen.findByText('品牌图只能是 PNG、JPEG、WebP 或 GIF');
    expect(uploadFile).not.toHaveBeenCalled();
    expect(document.querySelector('[data-form-logo]')).toBeNull();
  }, 15000);

  it('上传 logo：上传后写回配置并出现在预览里；可移除', async () => {
    const table = { id: 't', baseId: 'b', name: '报名', description: null, primaryFieldId: 'title', position: 0, fields, views: [], createdAt: '', updatedAt: '' } as unknown as Table;
    const view = makeView();
    render(<MemoryRouter><App><FormViewEditor table={table} view={view} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);
    await screen.findByText('品牌图、跳转与回执', {}, { timeout: 8000 });
    const file = png();
    const input = document.querySelector('[data-form-brand-input="logo"]') as HTMLInputElement;
    fireEvent.change(input, { target: { files: [file] } });
    await waitFor(() => expect(uploadFile).toHaveBeenCalledWith('t', file));
    await waitFor(() => expect(vi.mocked(updateView).mock.calls.some(([, input]) => formOf(input)?.logoAssetId === 'f-logo.png')).toBe(true));
    await waitFor(() => expect(document.querySelector('[data-form-logo]')?.getAttribute('src')).toBe('/api/v1/files/f-logo.png'));
    expect(document.querySelector('[data-form-brand="logo"] img')?.getAttribute('src')).toBe('/api/v1/files/f-logo.png');

    // 移除：配置回到 null，预览图消失
    fireEvent.click(document.querySelector('[data-form-brand-remove="logo"]')!);
    await waitFor(() => expect(formOf(vi.mocked(updateView).mock.calls.at(-1)?.[1])?.logoAssetId).toBeNull());
    await waitFor(() => expect(document.querySelector('[data-form-logo]')).toBeNull());
  }, 15000);

  it('跳转地址：本地预检合法才保存；回执字段只能选邮箱字段', async () => {
    const table = { id: 't', baseId: 'b', name: '报名', description: null, primaryFieldId: 'title', position: 0, fields, views: [], createdAt: '', updatedAt: '' } as unknown as Table;
    const { rerender } = render(<MemoryRouter><App><FormViewEditor table={table} view={makeView()} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);
    await screen.findByText('品牌图、跳转与回执');
    // 中间态（ht / https:）本地预检拦下：不发 PATCH，不会每键一个 400
    const redirect = document.querySelector('[data-form-redirect]') as HTMLInputElement;
    const sent = vi.mocked(updateView).mock.calls.length;
    fireEvent.change(redirect, { target: { value: 'ht' } });
    fireEvent.change(redirect, { target: { value: 'https:' } });
    expect(vi.mocked(updateView).mock.calls.length).toBe(sent);
    // 反斜杠：就地提示，仍不发
    fireEvent.change(redirect, { target: { value: '/\\evil.example' } });
    expect(vi.mocked(updateView).mock.calls.length).toBe(sent);
    expect(document.querySelector('[data-form-redirect-error]')?.textContent).toContain('反斜杠');
    // 合法：去首尾空白后保存，提示消失
    fireEvent.change(redirect, { target: { value: ' /thanks ' } });
    await waitFor(() => expect(formOf(vi.mocked(updateView).mock.calls.at(-1)?.[1])?.redirectUrl).toBe('/thanks'));
    expect(document.querySelector('[data-form-redirect-error]')).toBeNull();

    // 外部重载（view prop 更新）：未聚焦时输入框跟随最新配置，不显示旧地址；聚焦期间保留用户输入
    const next = makeView();
    next.updatedAt = '2026-12-25T00:00:02Z';
    next.config.form.redirectUrl = '/elsewhere';
    rerender(<MemoryRouter><App><FormViewEditor table={table} view={next} setTable={vi.fn()} reloadTable={vi.fn()} /></App></MemoryRouter>);
    await waitFor(() => expect((document.querySelector('[data-form-redirect]') as HTMLInputElement).value).toBe('/elsewhere'));

    // 回执下拉：只有邮箱字段一个选项
    const receipt = document.querySelector('[data-form-receipt]')!;
    expect(receipt.className).not.toContain('ant-select-disabled');
    fireEvent.mouseDown(receipt.querySelector('input.ant-select-input')!);
    await waitFor(() => expect(document.querySelectorAll('.ant-select-item-option')).toHaveLength(1));
    expect(document.querySelector('.ant-select-item-option')?.textContent).toBe('邮箱');
    fireEvent.click(document.querySelector('.ant-select-item-option')!);
    await waitFor(() => expect(formOf(vi.mocked(updateView).mock.calls.at(-1)?.[1])?.receiptEmailFieldId).toBe('email'));
  }, 15000);
});
