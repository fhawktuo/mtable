import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App as AntApp } from 'antd';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { LlmCallsPanel } from './LlmCallsPanel';
import { useAuthStore } from '@/store/auth';

const api = vi.hoisted(() => ({ getLlmCallStats: vi.fn(), listLlmCalls: vi.fn(), exportLlmCalls: vi.fn() }));
vi.mock('@/api/llmCalls', () => api);
vi.mock('@/features/llmCalls/findAutomationRun', () => ({ findAutomationRun: vi.fn() }));
vi.mock('@/api', async (original) => ({ ...await original<typeof import('@/api')>(), downloadBlob: vi.fn() }));

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) window.matchMedia = (media) => ({
  matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false,
});
const call = {
  id: 'c1', createdAt: '2026-12-21T00:00:00Z', origin: 'automation', runId: null, rowNumber: 1,
  stepName: '分类步骤', stepId: 'step', outputColumn: '分类', attempt: 1, model: 'model', endpointHost: 'example.test',
  responseModel: null, responseId: null, input: { 摘要: '地铁' }, instructions: '选择分类',
  candidates: [{ id: 'a', name: '交通', path: ['交通'] }], status: 'success', httpStatus: 200,
  rawContent: '交通', category: '交通', categoryPath: ['交通'], errorCode: null, error: null,
  latencyMs: 800, promptTokens: 20, completionTokens: 3, overridden: true, finalValue: '餐饮',
};
const mount = (role: string) => {
  useAuthStore.setState({ me: { user: { id: 'u' }, workspace: { id: 'w', role } } as never });
  return render(<MemoryRouter><AntApp><LlmCallsPanel baseId="base" /></AntApp></MemoryRouter>);
};
afterEach(() => { cleanup(); vi.resetAllMocks(); });
describe('模型调用记录', () => {
  it('无权限时不请求记录', () => {
    mount('viewer');
    expect(screen.getByText('只有管理员能看模型分类调用记录。')).toBeTruthy();
    expect(api.getLlmCallStats).not.toHaveBeenCalled();
  });
  it('查看分区详情并按当前筛选导出', async () => {
    api.getLlmCallStats.mockResolvedValue({ total: { calls: 1, success: 1, p50Ms: 800, p95Ms: 800, overridden: 1 }, tasks: [] });
    api.listLlmCalls.mockResolvedValue({ items: [call], next: null });
    api.exportLlmCalls.mockResolvedValue({ blob: new Blob(), fileName: 'calls.ndjson', limit: 100000 });
    mount('admin');
    expect(screen.getByText('模型分类调用概览')).toBeTruthy();
    expect(screen.getByText(/不含 AI 单元格生成/)).toBeTruthy();
    fireEvent.click(await screen.findByRole('button', { name: '查看' }));
    expect(await screen.findByText('请求内容')).toBeTruthy();
    expect(screen.getByText('模型响应')).toBeTruthy();
    fireEvent.click(document.querySelector('.ant-drawer-close')!);
    await waitFor(() => expect(document.querySelector('.ant-drawer-open')).toBeNull());
    fireEvent.mouseDown(document.querySelector('[data-llm-filter-overridden] input[role="combobox"]')!);
    fireEvent.click(await screen.findByText('只看被人工改过的', { selector: '.ant-select-item-option-content' }));
    await waitFor(() => expect(api.listLlmCalls).toHaveBeenLastCalledWith(expect.objectContaining({ overridden: true }), undefined));
    fireEvent.click(await screen.findByRole('button', { name: /导出 NDJSON/ }));
    await waitFor(() => expect(api.exportLlmCalls).toHaveBeenCalledWith(expect.objectContaining({ baseId: 'base', overridden: true })));
  });
});
