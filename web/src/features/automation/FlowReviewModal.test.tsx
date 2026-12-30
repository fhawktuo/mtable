import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { App as AntApp } from 'antd';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FlowReviewModal } from './FlowReviewModal';

// antd 的 Table / Modal 要用 ResizeObserver 和 matchMedia，jsdom 里没有
if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = (media) => ({ matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false });
}

const api = vi.hoisted(() => ({
  flowPreview: vi.fn(), retryFlowRow: vi.fn(), editFlowRow: vi.fn(), editFlowRows: vi.fn(), skipFlowRow: vi.fn(), skipFlowRows: vi.fn(),
  unskipFlowRow: vi.fn(), approveFlow: vi.fn(),
}));
vi.mock('@/api/automations', () => api);

const failed = {
  number: 1, cells: { 分类: '' }, data: {}, action: 'review', status: 'review', reason: '节点「llm」：模型返回了允许范围外的类别',
  issue: { step: 'llm', stepName: null, column: '分类', message: '模型返回了允许范围外的类别' }, plannedLinks: [], retryable: true,
};
const failedToo = { ...failed, number: 3 };
const fixed = {
  ...failed, cells: { 分类: '交通' }, action: 'create', status: 'ready', reason: null, issue: null, retryable: false,
};
const ready = {
  number: 2, cells: { 分类: '餐饮' }, data: {}, action: 'create', status: 'ready', reason: null, issue: null, plannedLinks: [], retryable: false,
};
type Row = Record<string, unknown> & { number: number; status: string };
/** 按后端的语义出预览：counts 是整份的，rows 只有当前筛选下、行号大于 after 的 */
const pageOf = (rows: Row[], query: { after?: number; q?: string; status?: string } = {}, columns?: object[]) => {
  const matched = rows.filter((r) => (!query.status || r.status === query.status) && (!query.q || JSON.stringify(r.cells).includes(query.q)));
  return {
    stepKey: 'write', stepName: '导入', tableId: 't',
    columns: columns ?? [{ fieldId: 'f1', name: '分类', source: '分类', type: 'singleLineText' }],
    rows: matched.filter((r) => r.number > (query.after ?? 0)),
    counts: rows.reduce<Record<string, number>>((acc, r) => { acc[r.status] = (acc[r.status] ?? 0) + 1; return acc; }, {}),
    matched: matched.length, next: null, canUpdate: true,
  };
};
/** 让 flowPreview 一直按 rows 回；rows 是变量，测试中途改它模拟后端状态变了 */
const serve = (rows: () => Row[], columns?: object[]) =>
  api.flowPreview.mockImplementation(async (_id: string, _run: string, query = {}) => pageOf(rows(), query, columns));
const open = (onApproved: () => void = () => {}) =>
  render(<AntApp><FlowReviewModal automationId="a" runId="r" onClose={() => {}} onApproved={onApproved} /></AntApp>);
const row = (n: number) => document.querySelector('[data-flow-row="' + n + '"]') as HTMLElement | null;
const approveButton = () => screen.getByRole('button', { name: '确认并继续' }) as HTMLButtonElement;
/** antd 6 的 Select 没有 .ant-select-selector 了，展开靠 combobox 输入框上的 mousedown */
const pick = async (scope: string, option: string) => {
  fireEvent.mouseDown(document.querySelector(scope + ' input[role="combobox"]')!);
  fireEvent.click(await screen.findByText(option, { selector: '.ant-select-item-option-content' }));
};
const check = (n: number) => fireEvent.click(row(n)!.querySelector('input.ant-checkbox-input')!);

afterEach(() => { cleanup(); vi.resetAllMocks(); });

it('已重新发布时提示将按原版本继续，仍可确认', async () => {
  api.flowPreview.mockResolvedValue({ ...pageOf([ready]), previousVersion: true });
  open();
  await screen.findByText(/按运行开始时的版本继续/);
  expect(approveButton().disabled).toBe(false);
});

describe('核对页重试模型分类', () => {
  it('只有模型分类出错的行有「重试」，成功后只换这一行；待核对清零后自动回到全部', async () => {
    let rows: Row[] = [failed, ready];
    serve(() => rows);
    api.retryFlowRow.mockImplementation(async () => { rows = [fixed, ready]; return fixed; });
    open();
    const retry = await screen.findByRole('button', { name: '重试' });
    expect(screen.getAllByRole('button', { name: '重试' })).toHaveLength(1);
    fireEvent.click(retry);
    await waitFor(() => expect(api.retryFlowRow).toHaveBeenCalledWith('a', 'r', 1));
    await waitFor(() => expect(screen.queryByRole('button', { name: '重试' })).toBeNull());
    // 重试成功后表格会重新拉取，行可能还没回来（CI 慢机放大了这个竞态）：等行出现再断言
    await waitFor(() => expect(within(row(1)!).getByText('待写入')).toBeTruthy());
    // 待核对清零 → 筛选自动回到「全部」，重新拉一次，本来就好的一行也列出来了，确认按钮可以点
    await waitFor(() => expect(row(2)).toBeTruthy());
    expect(approveButton().disabled).toBe(false);
    expect(api.flowPreview).toHaveBeenLastCalledWith('a', 'r', { after: 0, q: undefined, status: undefined });
  });

  it('模型还是没给出结果时显示原因，行保持待核对', async () => {
    serve(() => [failed, ready]);
    api.retryFlowRow.mockRejectedValueOnce(new Error('调用模型失败：模型未返回分类'));
    open();
    fireEvent.click(await screen.findByRole('button', { name: '重试' }));
    await screen.findByText('调用模型失败：模型未返回分类');
    expect(screen.getByRole('button', { name: '重试' })).toBeTruthy();
    expect(api.flowPreview).toHaveBeenCalledTimes(1);
  });
});

const selectColumns = [{ fieldId: 'f1', name: '分类', source: '分类', type: 'singleSelect', options: ['交通', '餐饮'] }];

describe('核对页按字段类型编辑', () => {
  it('旧预览展示关联正文，编辑其他字段保留原始 ID', async () => {
    const linked = { ...failed, cells: { 原始消息: 'record-id', 分类: '' }, displayCells: { 原始消息: '支付成功，金额 28 元' } };
    serve(() => [linked], [
      { fieldId: 'f1', name: '原始消息', source: '原始消息', type: 'singleLineText' },
      { fieldId: 'f2', name: '分类', source: '分类', type: 'singleLineText' },
    ]);
    api.editFlowRow.mockResolvedValueOnce(linked);
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    expect(within(row(1)!).getByText('支付成功，金额 28 元')).toBeTruthy();
    expect(screen.getByText('旧预览仍保存关联 ID')).toBeTruthy();
    fireEvent.click(row(1)!.querySelector('[data-edit-cell="分类"]')!);
    const input = row(1)!.querySelector('input[aria-label="编辑单元格"]')!;
    fireEvent.change(input, { target: { value: '交通' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(api.editFlowRow).toHaveBeenCalledWith('a', 'r', 1, { 原始消息: 'record-id', 分类: '交通' }, 'create'));
  });

  it('单选字段点开是下拉，从选项里选一个就保存', async () => {
    let rows: Row[] = [failed];
    serve(() => rows, selectColumns);
    api.editFlowRow.mockImplementation(async () => { rows = [fixed]; return fixed; });
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    fireEvent.click(row(1)!.querySelector('[data-edit-cell="分类"]')!);
    fireEvent.click(await screen.findByText('餐饮', { selector: '.ant-select-item-option-content' }));
    await waitFor(() => expect(api.editFlowRow).toHaveBeenCalledWith('a', 'r', 1, { 分类: '餐饮' }, 'create'));
    await waitFor(() => expect(within(row(1)!).getByText('待写入')).toBeTruthy());
  });

  it('更新行在值下面标出原值，值没变的格不标', async () => {
    serve(() => [
      { ...ready, number: 1, action: 'update', cells: { 分类: '餐饮', 备注: '旧备注' }, before: { 分类: '交通', 备注: '旧备注' } },
    ], [...selectColumns, { fieldId: 'f2', name: '备注', source: '备注', type: 'singleLineText' }]);
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    expect(row(1)!.textContent).toContain('原 交通');
    expect(row(1)!.textContent).not.toContain('原 旧备注');
  });

  it('保存被拒时原因写明是哪一列：那一格标红并悬停可见', async () => {
    serve(() => [failed]);
    api.editFlowRow.mockRejectedValueOnce(new Error('分类：没有这个选项：不存在'));
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    fireEvent.click(row(1)!.querySelector('[data-edit-cell="分类"]')!);
    const input = row(1)!.querySelector('input[aria-label="编辑单元格"]')!;
    fireEvent.change(input, { target: { value: '不存在' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await screen.findByText('分类：没有这个选项：不存在');
    const cell = row(1)!.querySelector('[data-edit-cell="分类"]') as HTMLElement;
    expect(cell.title).toBe('分类：没有这个选项：不存在');
    expect(cell.className).toContain('text-danger');
  });
});

describe('核对页的筛选、搜索与操作', () => {
  it('有待核对的行时默认只列这些行（后端按状态筛），确认按钮先不可点', async () => {
    serve(() => [ready, failed]);
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    expect(row(2)).toBeNull();
    expect(api.flowPreview).toHaveBeenLastCalledWith('a', 'r', { after: 0, q: undefined, status: 'review' });
    expect(approveButton().disabled).toBe(true);
    // 顶部计数 chip 点一下就看全部
    fireEvent.click(screen.getByText('全部 2'));
    await waitFor(() => expect(row(2)).toBeTruthy());
    expect(api.flowPreview).toHaveBeenLastCalledWith('a', 'r', { after: 0, q: undefined, status: undefined });
  });

  it('搜索走后端：在整份预览里搜，防抖后带 q 重新拉，顶部写明匹配几行', async () => {
    serve(() => [failed, { ...ready, data: { 备注: ' taxi ' } }]);
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    fireEvent.change(document.querySelector('input[placeholder^="搜索"]')!, { target: { value: 'taxi' } });
    await waitFor(() => expect(api.flowPreview).toHaveBeenLastCalledWith('a', 'r', { after: 0, q: 'taxi', status: 'review' }), { timeout: 3000 });
    expect(document.querySelector('[data-flow-review]')!.textContent).toContain('匹配 0 行');
  });

  it('改一格只提交这一行，回车后焦点落到下一行同一列，改好的行从「待核对」里消失', async () => {
    serve(() => [failed, failedToo]);
    api.editFlowRow.mockResolvedValueOnce(fixed);
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    fireEvent.click(row(1)!.querySelector('[data-edit-cell="分类"]')!);
    const input = row(1)!.querySelector('input[aria-label="编辑单元格"]')!;
    fireEvent.change(input, { target: { value: '交通' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(api.editFlowRow).toHaveBeenCalledWith('a', 'r', 1, { 分类: '交通' }, 'create'));
    await waitFor(() => expect(row(1)).toBeNull());
    expect(within(row(3)!).getByText('待核对')).toBeTruthy();
    expect(api.flowPreview).toHaveBeenCalledTimes(1);
  });

  it('待核对的行直接跳过；待写入的行跳过前要确认；跳过后可以撤销', async () => {
    serve(() => [failed, ready]);
    api.skipFlowRow.mockResolvedValue(undefined);
    open();
    fireEvent.click(await screen.findByText('全部 2'));
    await waitFor(() => expect(row(2)).toBeTruthy());
    fireEvent.click(row(2)!.querySelector('[data-flow-skip]')!);
    const ok = await waitFor(() => {
      const b = document.querySelector('.ant-popover .ant-btn-primary') as HTMLButtonElement | null;
      expect(b).toBeTruthy();
      return b!;
    });
    expect(api.skipFlowRow).not.toHaveBeenCalled();
    fireEvent.click(ok);
    await waitFor(() => expect(api.skipFlowRow).toHaveBeenCalledWith('a', 'r', 2));
    await waitFor(() => expect(within(row(2)!).getByText('已跳过')).toBeTruthy());
    expect(within(row(2)!).getByRole('button', { name: '撤销跳过' })).toBeTruthy();
    fireEvent.click(row(1)!.querySelector('[data-flow-skip]')!);
    await waitFor(() => expect(api.skipFlowRow).toHaveBeenCalledWith('a', 'r', 1));
    await waitFor(() => expect(within(row(1)!).getByText('已跳过')).toBeTruthy());
    expect(api.flowPreview).toHaveBeenCalledTimes(2);
    expect(approveButton().disabled).toBe(false);
  });

  it('撤销跳过：恢复成跳之前的写入方式，行回到待写入', async () => {
    serve(() => [{ ...ready, status: 'skip', action: 'skip', reason: '手动跳过', canUnskip: true }]);
    api.unskipFlowRow.mockResolvedValueOnce(ready);
    open();
    await waitFor(() => expect(row(2)).toBeTruthy());
    fireEvent.click(within(row(2)!).getByRole('button', { name: '撤销跳过' }));
    await waitFor(() => expect(api.unskipFlowRow).toHaveBeenCalledWith('a', 'r', 2));
    await waitFor(() => expect(within(row(2)!).getByText('待写入')).toBeTruthy());
    expect(screen.queryByRole('button', { name: '撤销跳过' })).toBeNull();
  });

  it('勾选几行后批量把一列设成同一个值：一条请求，行就地更新，勾选清掉', async () => {
    let rows: Row[] = [failed, ready, failedToo];
    serve(() => rows, selectColumns);
    api.editFlowRows.mockImplementation(async () => {
      const next = [{ ...fixed, cells: { 分类: '餐饮' } }, ready, { ...fixed, number: 3, cells: { 分类: '餐饮' } }];
      rows = next;
      return { rows: [next[0], next[2]] };
    });
    open();
    await waitFor(() => expect(row(3)).toBeTruthy());
    fireEvent.click(screen.getByText('全部 3'));
    await waitFor(() => expect(row(2)).toBeTruthy());
    check(1);
    check(3);
    await waitFor(() => expect(document.querySelector('[data-flow-bulk]')!.textContent).toContain('已选 2 行'));
    // 待写入的行也能勾（批量设值 / 跳过对它们同样有效），已跳过的行勾不了
    expect((row(2)!.querySelector('input.ant-checkbox-input') as HTMLInputElement).disabled).toBe(false);
    await pick('[data-flow-bulk-field]', '分类');
    await pick('[data-flow-bulk-value]', '餐饮');
    fireEvent.click(screen.getByRole('button', { name: '设为该值' }));
    await waitFor(() => expect(api.editFlowRows).toHaveBeenCalledWith('a', 'r', [
      { number: 1, cells: { 分类: '餐饮' }, action: 'create' }, { number: 3, cells: { 分类: '餐饮' }, action: 'create' },
    ]));
    await waitFor(() => expect(within(row(3)!).getByText('待写入')).toBeTruthy());
    expect(within(row(1)!).getByText('待写入')).toBeTruthy();
    await waitFor(() => expect(document.querySelector('[data-flow-bulk]')).toBeNull());
    expect(api.editFlowRow).not.toHaveBeenCalled();
  });

  it('批量保存有一行不过就整批不保存：错误带行号，那一格标红', async () => {
    serve(() => [failed, failedToo], selectColumns);
    api.editFlowRows.mockRejectedValueOnce(new Error('第 3 行：分类：没有这个选项：x'));
    open();
    await waitFor(() => expect(row(3)).toBeTruthy());
    fireEvent.click(screen.getByText('全部 2'));
    await waitFor(() => expect(api.flowPreview).toHaveBeenLastCalledWith('a', 'r', { after: 0, q: undefined, status: undefined }));
    check(1);
    check(3);
    await pick('[data-flow-bulk-field]', '分类');
    await pick('[data-flow-bulk-value]', '交通');
    fireEvent.click(screen.getByRole('button', { name: '设为该值' }));
    await screen.findByText('第 3 行：分类：没有这个选项：x');
    const cell = row(3)!.querySelector('[data-edit-cell="分类"]') as HTMLElement;
    expect(cell.title).toBe('分类：没有这个选项：x');
    expect(cell.className).toContain('text-danger');
    expect(within(row(3)!).getByText('待核对')).toBeTruthy();
  });

  it('批量跳过勾选的行：一条请求，都标成已跳过', async () => {
    serve(() => [failed, failedToo, ready]);
    api.skipFlowRows.mockResolvedValue(undefined);
    open();
    await waitFor(() => expect(row(3)).toBeTruthy());
    fireEvent.click(screen.getByText('全部 3'));
    await waitFor(() => expect(row(2)).toBeTruthy());
    check(1);
    check(3);
    fireEvent.click(screen.getByRole('button', { name: '跳过选中' }));
    const ok = await waitFor(() => {
      const b = document.querySelector('.ant-popover .ant-btn-primary') as HTMLButtonElement | null;
      expect(b).toBeTruthy();
      return b!;
    });
    expect(api.skipFlowRows).not.toHaveBeenCalled();
    fireEvent.click(ok);
    await waitFor(() => expect(api.skipFlowRows).toHaveBeenCalledWith('a', 'r', [1, 3]));
    await waitFor(() => expect(within(row(1)!).getByText('已跳过')).toBeTruthy());
    expect(within(row(3)!).getByText('已跳过')).toBeTruthy();
  });

  it('写入方式就地选：选「更新匹配记录」就按更新重新核对', async () => {
    let rows: Row[] = [failed];
    serve(() => rows, selectColumns);
    api.editFlowRow.mockImplementation(async () => { rows = [{ ...failed, status: 'ready', action: 'update', reason: null, issue: null }]; return rows[0]; });
    open();
    await waitFor(() => expect(row(1)).toBeTruthy());
    await pick('[data-flow-action]', '更新匹配记录');
    await waitFor(() => expect(api.editFlowRow).toHaveBeenCalledWith('a', 'r', 1, failed.cells, 'update'));
    await waitFor(() => expect(within(row(1)!).getByText('更新匹配记录')).toBeTruthy());
  });

  it('确认并继续先弹确认框，写明要写入几行', async () => {
    serve(() => [ready]);
    api.approveFlow.mockResolvedValue(undefined);
    const onApproved = vi.fn();
    open(onApproved);
    await waitFor(() => expect(row(2)).toBeTruthy());
    fireEvent.click(approveButton());
    const dialog = await waitFor(() => {
      const d = document.querySelector('.ant-modal-confirm');
      expect(d?.textContent).toContain('将写入 1 行');
      return d!;
    });
    expect(api.approveFlow).not.toHaveBeenCalled();
    fireEvent.click(dialog.querySelector('.ant-btn-primary')!);
    await waitFor(() => expect(api.approveFlow).toHaveBeenCalledWith('a', 'r'));
    await waitFor(() => expect(onApproved).toHaveBeenCalled());
  });
});

describe('审核导航与详情', () => {
  it('下一处问题依次聚焦待核对行，行详情展示来源列', async () => {
    serve(() => [{ ...failed, cells: { 分类: '', 摘要: 'record-id' }, displayCells: { 摘要: '地铁充值' } }, failedToo], selectColumns);
    open();
    await waitFor(() => expect(row(3)).toBeTruthy());
    const next = screen.getByRole('button', { name: '下一处问题' });
    fireEvent.click(next);
    expect(document.activeElement).toBe(row(1)!.querySelector('[data-edit-cell]'));
    fireEvent.click(next);
    expect(document.activeElement).toBe(row(3)!.querySelector('[data-edit-cell]'));
    fireEvent.click(within(row(1)!).getByRole('button', { name: '行详情' }));
    const detail = await waitFor(() => document.querySelector('[data-flow-row-detail]') as HTMLElement);
    expect(within(detail).getByText('地铁充值')).toBeTruthy();
    expect(within(detail).getByText('来源列')).toBeTruthy();
  });
});
