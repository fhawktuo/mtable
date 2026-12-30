import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ProcessingStep } from '@/api/importPlans';
import { StepConfiguration } from './StepConfiguration';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
afterEach(cleanup);

const initial: ProcessingStep = {
  id: 'rules', type: 'rules', output: '分类', fallback: '其他',
  rules: [
    { value: '交通', conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '地铁' }],
      groups: [{ any: true, rules: [{ field: '金额', op: 'greater', value: '100' }] }] } },
    { value: '餐饮', conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '餐' }] } },
  ],
};

function Example({ onChange }: { onChange: (step: ProcessingStep) => void }) {
  const [step, setStep] = useState(initial);
  return <StepConfiguration step={step} index={0} total={1} keys={['摘要', '金额']} variables={['阈值']}
    models={[]} embedded onMove={() => {}} onRemove={() => {}}
    onChange={(next) => { setStep(next); onChange(next); }} />;
}

describe('规则分类配置', () => {
  it('在面板内切换公式，实时同步有效规则并保留无效输入', async () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByText('公式'));
    const editor = screen.getByLabelText('规则公式') as HTMLTextAreaElement;
    expect(editor.value).toContain('IF(');
    expect(editor.value).toContain('OR(');
    fireEvent.change(editor, { target: { value: 'IF(' } });
    expect(change).not.toHaveBeenCalled();
    expect(screen.getByText(/公式有效后才能保存/)).toBeTruthy();
    expect(screen.getByText('可视化').closest('label')?.className).toContain('disabled');
    fireEvent.change(editor, { target: { value: 'IF(OR([摘要] = "地铁", CONTAINS([摘要], "公交")), "交通", "其他")' } });
    expect(change).toHaveBeenLastCalledWith({ ...initial, fallback: '其他', rules: [{
      value: '交通', conditions: { any: true, rules: [
        { field: '摘要', op: 'equals', value: '地铁' }, { field: '摘要', op: 'contains', value: '公交' },
      ] },
    }] });
    fireEvent.click(screen.getByText('可视化'));
    await waitFor(() => expect(screen.getByPlaceholderText('填写分类')).toBeTruthy());
    expect((screen.getByPlaceholderText('填写分类') as HTMLInputElement).value).toBe('交通');
  });

  it('可恢复上次有效规则并返回可视化', () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByText('公式'));
    fireEvent.change(screen.getByLabelText('规则公式'), { target: { value: 'IF(' } });
    fireEvent.click(screen.getByText('恢复有效规则'));
    expect(screen.queryByLabelText('规则公式')).toBeNull();
    expect(screen.getByText('子分组 · 第 2 层')).toBeTruthy();
    expect(change).not.toHaveBeenCalled();
  });

  it('收起规则后可调整匹配顺序，并保留嵌套条件', () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByLabelText('收起规则 1'));
    expect(screen.getByText('交通 · 2 条条件')).toBeTruthy();
    fireEvent.click(screen.getByLabelText('上移规则 2'));
    expect(change).toHaveBeenLastCalledWith({ ...initial, rules: [initial.rules[1], initial.rules[0]] });
    fireEvent.click(screen.getByLabelText('展开规则 2'));
    expect(screen.getByText('子分组 · 第 2 层')).toBeTruthy();
    fireEvent.click(screen.getByText('收起全部'));
    expect(screen.queryByText('子分组 · 第 2 层')).toBeNull();
    fireEvent.click(screen.getByText('展开全部'));
    expect(screen.getByText('子分组 · 第 2 层')).toBeTruthy();
  });

  it('删除子分组前确认，取消时保留条件', async () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByLabelText('删除分组'));
    await waitFor(() => expect(screen.getByRole('button', { name: /^取\s*消$/ })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: /^取\s*消$/ }));
    expect(change).not.toHaveBeenCalled();
    cleanup();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByLabelText('删除分组'));
    await waitFor(() => expect(screen.getByRole('button', { name: /^删\s*除$/ })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: /^删\s*除$/ }));
    expect(change).toHaveBeenLastCalledWith({ ...initial, rules: [
      { ...initial.rules[0], conditions: { ...initial.rules[0]!.conditions, groups: [] } }, initial.rules[1],
    ] });
  });

  it('在当前规则内添加条件和分组', () => {
    const change = vi.fn();
    const { container } = render(<Example onChange={change} />);
    const first = container.querySelector('[data-classification-rule]')!;
    const root = first.querySelector('[data-condition-depth="0"]')!;
    fireEvent.click(within(root as HTMLElement).getAllByText('添加分组').at(-1)!);
    expect(change.mock.lastCall?.[0].rules[0].conditions.groups).toHaveLength(2);
  });

  it('可收起子分组并复制规则，副本保留独立的嵌套条件', () => {
    const change = vi.fn();
    render(<Example onChange={change} />);
    fireEvent.click(screen.getByLabelText('收起分组'));
    expect(screen.getByText('任一满足 · 1 条条件')).toBeTruthy();
    fireEvent.click(screen.getByLabelText('展开分组'));
    expect(screen.getByText('子分组 · 第 2 层')).toBeTruthy();
    fireEvent.click(screen.getByLabelText('复制规则 1'));
    const rules = change.mock.lastCall?.[0].rules;
    expect(rules).toHaveLength(3);
    expect(rules[1]).toEqual(initial.rules[0]);
    expect(rules[1].conditions.groups[0]).not.toBe(rules[0].conditions.groups[0]);
  });
});
