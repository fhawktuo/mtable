import { cleanup, render, screen } from '@testing-library/react';
import { App as AntApp } from 'antd';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Table } from '@/api/types';
import { clearLinkLabels } from '@/features/link/linkLabels';
import { RunResults } from './RunResults';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) window.matchMedia = () => ({
  matches: false, media: '', onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => true,
} as MediaQueryList);

const api = vi.hoisted(() => ({ status: vi.fn(), rows: vi.fn(), labels: vi.fn() }));
vi.mock('@/api/importPlans', () => ({ plansApi: { status: api.status, rows: api.rows } }));
vi.mock('@/api/records', () => ({ recordLabels: api.labels }));
afterEach(() => { cleanup(); clearLinkLabels(); vi.resetAllMocks(); });

describe('导入处理方案核对', () => {
  it('部分完成后只允许核对未写入的行', async () => {
    api.status.mockResolvedValue({ run: { status: 'review', config: { tableId: 't', mappings: [] } }, counts: {} });
    const items = ['created', 'updated', 'review', 'ready', 'skip'].map((status, i) => ({
      rowNumber: i + 1, source: {}, result: { status, cells: {}, matchData: {}, reason: '结果-' + status },
    }));
    api.rows.mockResolvedValue({ items, next: null });
    const { container } = render(<AntApp><RunResults runId="run" tables={[]} onChanged={() => {}} /></AntApp>);
    await screen.findByText('结果-created');
    const editableRows = [...container.querySelectorAll('tr[data-row-key]')]
      .filter((r) => r.querySelector('button')).map((r) => r.getAttribute('data-row-key'));
    expect(editableRows).toEqual(['3', '4', '5']);
  });

  it('更新对照使用关联名称，保留来源文本', async () => {
    api.status.mockResolvedValue({ run: { status: 'review', config: { tableId: 'source', mappings: [{ fieldId: 'link', source: '客户列' }] } }, counts: {} });
    api.rows.mockResolvedValue({ items: [{ rowNumber: 1, source: {}, result: {
      status: 'review', action: 'review', cells: { 客户列: '新公司' },
      matchData: { link: ['new-id'] }, before: { link: ['old-id'] },
    } }], next: null });
    api.labels.mockResolvedValue({ items: [{ id: 'old-id', primary: '旧公司' }] });
    const tables = [{ id: 'source', fields: [{ id: 'link', name: '客户', type: 'link', options: { tableId: 'target' } }] }] as Table[];
    const { container } = render(<AntApp><RunResults runId="run" tables={tables} onChanged={() => {}} /></AntApp>);
    await screen.findByText('新公司');
    await screen.findByText('旧公司');
    expect(container.textContent).not.toMatch(/old-id|new-id/);
  });
});
