import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import type { Step } from '@/api';
import { StepEditor } from './StepEditor';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
afterEach(cleanup);

function Example({ onChange }: { onChange: (step: Step) => void }) {
  const [step, setStep] = useState<Step>({ key: 'request', name: null, type: 'http_request',
    config: { method: 'POST', url: 'https://example.com', headers: null, body: null } });
  const prior: Step[] = [{ key: 'find', name: '查询', type: 'find_records',
    config: { tableId: 't', filter: null, sort: [], limit: 10 } }];
  return <StepEditor step={step} tables={[]} ctxTable={null} prior={prior} issue={null} models={[]}
    onModels={() => {}} rowFields={[]} onChange={(next) => { setStep(next); onChange(next); }} />;
}

describe('HTTP 节点配置', () => {
  it('按名称和值编辑请求头，未填写的行保留在编辑区', () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByText('请求详情'));
    fireEvent.click(screen.getByRole('button', { name: '添加请求头' }));
    const name = screen.getByLabelText('请求头名称 1');
    fireEvent.change(name, { target: { value: 'Auth' } });
    fireEvent.change(name, { target: { value: 'Authorization' } });
    fireEvent.change(screen.getByLabelText('请求头值 1'), { target: { value: 'Bearer test' } });
    expect(change.mock.lastCall?.[0].config.headers).toEqual({ Authorization: 'Bearer test' });
    fireEvent.click(screen.getByLabelText('删除请求头'));
    expect(change.mock.lastCall?.[0].config.headers).toBeNull();
  });

  it('请求头值可直接插入上游节点变量', () => {
    const change = vi.fn();
    const { container } = render(<Example onChange={change} />);
    fireEvent.click(screen.getByText('请求详情'));
    fireEvent.click(screen.getByLabelText('添加请求头'));
    fireEvent.change(screen.getByLabelText('请求头名称 1'), { target: { value: 'X-Count' } });
    const header = container.querySelector('.flow-header-card') as HTMLElement;
    fireEvent.click(within(header).getByLabelText('更多变量'));
    fireEvent.click(screen.getByText('查询 · 条数'));
    expect(change.mock.lastCall?.[0].config.headers).toEqual({ 'X-Count': '{{steps.find.count}}' });
  });
});
