// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App } from 'antd';
import type { Field, Table } from '@/api/types';
import { createField, listTables, updateField } from '@/api';
import { useUiStore } from '@/store/ui';
import { FieldDrawer } from './FieldDrawer';

vi.mock('@/api', () => ({
  createField: vi.fn(async (_tableId: string, input: unknown) => input),
  updateField: vi.fn(async (_id: string, input: unknown) => input),
  listAutomations: async () => ({ items: [] }),
  listTables: vi.fn(async () => ({ items: [] })),
}));

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = ((q: string) => ({ matches: false, media: q, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false })) as unknown as typeof window.matchMedia;
}

const field = (id: string, name: string, type: Field['type'], options: Field['options'] = null, tableId = 't1'): Field => ({
  id, tableId, name, type, options, isPrimary: id === 'title', isRequired: false, isUnique: false, defaultValue: null, description: null,
  position: 0, createdAt: '', updatedAt: '',
});
const table = {
  id: 't1', baseId: 'b1', name: '收支流水', description: null, primaryFieldId: 'title', position: 0, createdAt: '', updatedAt: '', views: [],
  fields: [field('title', '标题', 'singleLineText'), field('amount', '金额', 'number', { precision: 2, format: 'currency', symbol: '¥' })],
} as unknown as Table;

const open = (mode: 'create' | 'edit', presetType: Field['type'] = 'number', fieldId?: string) => {
  useUiStore.setState({ fieldDrawer: { open: true, mode, fieldId: fieldId ?? null, presetType } });
  render(<App><FieldDrawer table={table} onSaved={vi.fn(async () => undefined)} /></App>);
};
/** antd 6 的 Select 展开：combobox 输入框上的 mousedown，再点选项 */
const pick = async (scope: string, option: string) => {
  fireEvent.mouseDown(document.querySelector(`${scope} input[role="combobox"]`)!);
  fireEvent.click(await screen.findByText(option, { selector: '.ant-select-item-option-content' }));
  await waitFor(() => expect(document.querySelector(`${scope} .ant-select-content`)?.textContent).toBe(option));
};
const sample = () => document.querySelector('[data-number-sample], [data-display-sample]')?.textContent ?? '';
/** antd 的 Input / InputNumber 把 data-* 落在 <input> 上：取到的就是输入框本身 */
const inputOf = (selector: string) => document.querySelector(selector) as HTMLInputElement | null;
const nameIt = (name: string) => fireEvent.change(document.getElementById('field-drawer-name')!, { target: { value: name } });
const saveButton = () => screen.getByRole('button', { name: /创建字段/ });

beforeEach(() => { vi.mocked(createField).mockClear(); vi.mocked(updateField).mockClear(); });
afterEach(() => { cleanup(); useUiStore.setState({ fieldDrawer: { open: false, mode: 'create', fieldId: null, presetType: 'singleLineText' } }); });

describe('字段抽屉：数字格式的就地联动（合同 F1）', () => {
  it('新建数字字段默认普通数字；切到百分比后样例更新，符号 / 满值不出现', async () => {
    open('create');
    expect(document.querySelector('[data-number-format-block]')).toBeTruthy();
    expect(sample()).toBe('样例：1234.5 → 1234.50');
    expect(document.querySelector('[data-number-symbol]')).toBeNull();
    expect(document.querySelector('[data-number-max]')).toBeNull();
    await pick('[data-number-format]', '百分比');
    expect(sample()).toBe('样例：0.125 → 12.50%');
    expect(document.querySelector('[data-number-symbol]')).toBeNull();
    expect(document.querySelector('[data-number-max]')).toBeNull();
    // 小数位联动样例
    fireEvent.change(inputOf('[data-number-precision]')!, { target: { value: '1' } });
    expect(sample()).toBe('样例：0.125 → 12.5%');
    nameIt('使用率');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    expect(vi.mocked(createField).mock.calls[0]?.[1]).toMatchObject({ name: '使用率', type: 'number', options: { precision: 1, format: 'percent' } });
  });

  it('货币出现符号（默认 ¥）；进度出现满值（默认 1）；评分出现满分（默认 5）；切回数字两项都收起', async () => {
    open('create');
    await pick('[data-number-format]', '货币');
    expect(inputOf('[data-number-symbol]')?.value).toBe('¥');
    expect(sample()).toBe('样例：1234.5 → ¥1234.50');
    expect(document.querySelector('[data-number-max]')).toBeNull();
    await pick('[data-number-format]', '进度');
    expect(document.querySelector('[data-number-symbol]')).toBeNull();
    expect(inputOf('[data-number-max]')?.value).toBe('1');
    expect(sample()).toBe('样例：0.75 → 75%');
    await pick('[data-number-format]', '评分');
    expect(inputOf('[data-number-max]')?.value).toBe('5');
    expect(sample()).toBe('样例：3 → 3/5');
    nameIt('评分');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    expect(vi.mocked(createField).mock.calls[0]?.[1]).toMatchObject({ options: { precision: 2, format: 'rating', max: 5 } });
    await pick('[data-number-format]', '数字');
    expect(document.querySelector('[data-number-symbol]')).toBeNull();
    expect(document.querySelector('[data-number-max]')).toBeNull();
    expect(sample()).toBe('样例：1234.5 → 1234.50');
  });

  it('货币符号可改，保存时带上；编辑已有货币字段时符号回显', async () => {
    open('create');
    await pick('[data-number-format]', '货币');
    fireEvent.change(inputOf('[data-number-symbol]')!, { target: { value: ' € ' } });
    expect(sample()).toBe('样例：1234.5 → €1234.50');
    nameIt('金额');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    expect(vi.mocked(createField).mock.calls[0]?.[1]).toMatchObject({ options: { precision: 2, format: 'currency', symbol: '€' } });
    cleanup();
    open('edit', 'number', 'amount');
    await waitFor(() => expect(inputOf('[data-number-symbol]')?.value).toBe('¥'));
    expect(sample()).toBe('样例：1234.5 → ¥1234.50');
    // 切回普通数字保存：载荷不再带 format / symbol（服务端据此清掉不相关的键）
    await pick('[data-number-format]', '数字');
    fireEvent.click(screen.getByRole('button', { name: /保 存|保存/ }));
    await waitFor(() => expect(updateField).toHaveBeenCalled());
    expect(vi.mocked(updateField).mock.calls[0]?.[1]).toMatchObject({ options: { precision: 2 } });
    expect(vi.mocked(updateField).mock.calls[0]?.[1]).not.toHaveProperty('options.format');
  });

  it('符号为空、满值非法时就地拦住，不发请求', async () => {
    open('create');
    await pick('[data-number-format]', '货币');
    fireEvent.change(inputOf('[data-number-symbol]')!, { target: { value: '   ' } });
    nameIt('金额');
    fireEvent.click(saveButton());
    await waitFor(() => expect(screen.getAllByText('货币符号不能为空').length).toBeGreaterThan(0));
    expect(createField).not.toHaveBeenCalled();
    cleanup();
    open('create');
    await pick('[data-number-format]', '进度');
    fireEvent.change(inputOf('[data-number-max]')!, { target: { value: '0' } });
    nameIt('进度');
    fireEvent.click(saveButton());
    await waitFor(() => expect(screen.getAllByText('进度满值必须是大于 0 的数字').length).toBeGreaterThan(0));
    expect(createField).not.toHaveBeenCalled();
  });
});

describe('字段抽屉：公式 / 汇总的显示格式（合同 F1 §3）', () => {
  it('公式结果为数字时出现「显示格式」；切到文本结果后收起', async () => {
    open('create', 'formula');
    expect(document.querySelector('[data-display-format-block]')).toBeTruthy();
    expect(sample()).toBe('');
    await pick('[data-display-format]', '货币');
    expect(document.querySelector('[data-display-symbol]')).toBeTruthy();
    expect(sample()).toBe('样例：1234.5 → ¥1234.50');
    // 结果类型换成文本：显示格式随之收起（保存时不带 display）
    fireEvent.mouseDown(document.querySelector('.ant-drawer-open')!.querySelectorAll('input[role="combobox"]')[1]!);
    fireEvent.click(await screen.findByText('文本', { selector: '.ant-select-item-option-content' }));
    await waitFor(() => expect(document.querySelector('[data-display-format-block]')).toBeNull());
  });
});

describe('字段抽屉：汇总的显示格式随被汇总字段类型联动（合同 F1 §3）', () => {
  const targetTable = {
    id: 't2', baseId: 'b1', name: '流水', description: null, primaryFieldId: 'deadline', position: 1, createdAt: '', updatedAt: '', views: [],
    fields: [field('deadline', '期限', 'date'), field('num2', '笔数', 'number')],
  } as unknown as Table;
  const rollupTable = {
    ...table,
    fields: [...table.fields, field('lnk', '关联流水', 'link', { tableId: 't2' })],
  } as unknown as Table;
  /** 目标表是抽屉打开后异步拉的：等被汇总字段可选了再点 */
  const waitTargetReady = async () => {
    await waitFor(() => expect(document.querySelector('[data-rollup-target] input[role="combobox"]')?.hasAttribute('disabled')).toBe(false));
  };
  const openRollup = (mode: 'create' | 'edit', fieldId?: string) => {
    useUiStore.setState({ fieldDrawer: { open: true, mode, fieldId: fieldId ?? null, presetType: 'rollup' } });
    render(<App><FieldDrawer table={rollupTable} onSaved={vi.fn(async () => undefined)} /></App>);
  };

  it('date 目标的 min / max 不出现数字格式区；数字目标可以配，切回日期就地清掉，保存不带 display', async () => {
    vi.mocked(listTables).mockResolvedValueOnce({ items: [targetTable] });
    openRollup('create');
    await pick('[data-rollup-link]', '关联流水');
    await waitTargetReady();
    await pick('[data-rollup-target]', '期限（日期）');
    await pick('[data-rollup-agg]', '最小');
    expect(document.querySelector('[data-display-format-block]')).toBeNull();
    await pick('[data-rollup-agg]', '最大');
    expect(document.querySelector('[data-display-format-block]')).toBeNull();
    // 数字目标的 min 依旧可以配数字格式
    await pick('[data-rollup-target]', '笔数（数字）');
    expect(document.querySelector('[data-display-format-block]')).toBeTruthy();
    await pick('[data-display-format]', '百分比');
    expect(sample()).toBe('样例：0.125 → 12.50%');
    // 切回日期目标：display 就地清掉，保存时不带 display
    await pick('[data-rollup-target]', '期限（日期）');
    expect(document.querySelector('[data-display-format-block]')).toBeNull();
    nameIt('最早期限');
    fireEvent.click(saveButton());
    await waitFor(() => expect(createField).toHaveBeenCalled());
    const options = (vi.mocked(createField).mock.calls[0]?.[1] as unknown as { options: Record<string, unknown> }).options;
    expect(options).toMatchObject({ agg: 'max', targetFieldId: 'deadline' });
    expect(options).not.toHaveProperty('display');
  });

  it('存量字段带非法 display（日期 min 配了数字格式）：载入后按目标类型清掉，保存不带 display', async () => {
    vi.mocked(listTables).mockResolvedValueOnce({ items: [targetTable] });
    const legacyTable = {
      ...rollupTable,
      fields: [...rollupTable.fields, field('legacy', '最早期限', 'rollup', { linkFieldId: 'lnk', targetFieldId: 'deadline', agg: 'min', display: { format: 'percent', precision: 1 } })],
    } as unknown as Table;
    useUiStore.setState({ fieldDrawer: { open: true, mode: 'edit', fieldId: 'legacy', presetType: 'rollup' } });
    render(<App><FieldDrawer table={legacyTable} onSaved={vi.fn(async () => undefined)} /></App>);
    // 目标表就绪后：日期 min 没有数字格式区，草稿里的非法 display 已被清掉
    await waitFor(() => expect(document.querySelector('[data-rollup-target] .ant-select-content')?.textContent).toBe('期限（日期）'));
    expect(document.querySelector('[data-display-format-block]')).toBeNull();
    nameIt('最早期限2');
    fireEvent.click(screen.getByRole('button', { name: /保 存|保存/ }));
    await waitFor(() => expect(updateField).toHaveBeenCalled());
    const options = (vi.mocked(updateField).mock.calls[0]?.[1] as unknown as { options: Record<string, unknown> }).options;
    expect(options).toMatchObject({ linkFieldId: 'lnk', targetFieldId: 'deadline', agg: 'min' });
    expect(options).not.toHaveProperty('display');
  });
});
