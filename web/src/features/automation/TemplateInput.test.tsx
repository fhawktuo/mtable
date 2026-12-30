import { useState } from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { TemplateInput } from './TemplateInput';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
afterEach(cleanup);

const variables = [
  { path: 'title', label: '标题' }, { path: 'record.id', label: '记录 ID' },
  { path: 'vars.amount', label: '变量 · 金额' }, { path: 'steps.find.count', label: '查询 · 数量' },
];

function Example() {
  const [value, setValue] = useState('提醒：待处理');
  return <TemplateInput value={value} onChange={setValue} insertable={variables} placeholder="通知" />;
}

describe('模板变量选择', () => {
  it('就地插入常用变量，替换选中的文字', () => {
    render(<Example />);
    const input = screen.getByPlaceholderText('通知') as HTMLInputElement;
    input.focus(); input.setSelectionRange(3, 6);
    fireEvent.select(input);
    fireEvent.click(screen.getByRole('button', { name: '标题' }));
    expect(input.value).toBe('提醒：{{title}}');
  });

  it('更多变量可按来源搜索并插入', async () => {
    render(<Example />);
    fireEvent.click(screen.getByRole('button', { name: '更多变量' }));
    const search = await screen.findByPlaceholderText('搜索变量');
    fireEvent.change(search, { target: { value: '数量' } });
    fireEvent.click(await screen.findByRole('button', { name: '查询 · 数量' }));
    expect((screen.getByPlaceholderText('通知') as HTMLInputElement).value).toBe('提醒：待处理 {{steps.find.count}}');
  });
});
