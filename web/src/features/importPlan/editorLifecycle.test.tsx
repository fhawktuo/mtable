import { afterEach, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { createMemoryRouter, Link, MemoryRouter, RouterProvider, type BlockerFunction } from 'react-router';
import { App } from 'antd';
import { getAutomation, replaceAutomation, type Automation, type Table } from '@/api';
import { plansApi, type ImportPlan } from '@/api/importPlans';
import { DraftGuards } from '@/app/useUnsavedChanges';
import { DraftBoundary } from '@/app/DraftBoundary';
import { AutomationEditor } from '@/features/automation/AutomationEditor';
import { ImportPlanPage } from './ImportPlanPage';

vi.mock('@/api', async (importOriginal) => ({
  ...await importOriginal<typeof import('@/api')>(), getAutomation: vi.fn(), replaceAutomation: vi.fn(),
}));
vi.mock('@/features/automation/FlowCanvas', () => ({ FlowCanvas: () => null }));
vi.mock('./PlanConfiguration', () => ({ PlanConfiguration: () => null }));
vi.mock('./ModelConnectionsDrawer', () => ({ ModelConnectionsDrawer: () => null }));
vi.mock('@/features/automation/RunDrawer', () => ({ RunDrawer: () => null }));
vi.mock('@/features/automation/HookEndpointModal', () => ({ HookEndpointModal: () => null }));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

const table = { id: 't', fields: [], views: [] } as unknown as Table;
const flow: Automation = {
  id: 'a', baseId: 'b', tableId: 't', name: '最初名称', description: null, trigger: { type: 'manual', config: {} },
  steps: [{ key: 'n', type: 'send_notification', name: null, config: { to: { kind: 'base' }, title: '提醒', body: null, recordId: null } }],
  active: false, publishedAt: null, hasDraft: false, lastRunAt: null, lastRunStatus: null, nextRunAt: null, createdAt: '', updatedAt: '',
};
const plan: ImportPlan = {
  id: 'p', baseId: 'b', name: '最初名称', published: null, version: 0, revision: 5,
  draft: { tableId: 't', mappings: [], steps: [], matchGroups: [], onMatch: 'skip', onMissing: 'create', updateFields: [],
    executionMode: 'confirm', createLinkedRecords: false },
};

function page(kind: string) {
  vi.spyOn(plansApi, 'models').mockResolvedValue({ items: [] });
  vi.spyOn(plansApi, 'get').mockResolvedValue(plan);
  vi.mocked(getAutomation).mockResolvedValue(flow);
  const props = { baseId: 'b', tables: [table], onChanged: async () => {} };
  return kind === '自动化'
    ? <AutomationEditor {...props} automationId="a" onDeleted={() => {}} />
    : <ImportPlanPage {...props} planId="p" />;
}

function editor(kind: string) {
  const guards = new Set<BlockerFunction>();
  render(<MemoryRouter><DraftGuards.Provider value={guards}><App>{page(kind)}</App></DraftGuards.Provider></MemoryRouter>);
  return guards;
}

it.each(['自动化', '旧导入方案'])('%s 保存期间继续输入，响应只更新保存基线，离开保护持续到第二次保存', async (kind) => {
  const guards = editor(kind);
  let finish!: () => void;
  const wait = new Promise<void>((done) => { finish = done; });
  const put = vi.mocked(replaceAutomation).mockImplementation(async (_, input) => {
    await wait;
    return { ...flow, name: input.name };
  });
  const patch = vi.spyOn(plansApi, 'save').mockImplementation(async (_, name, draft, revision) => {
    await wait;
    return { ...plan, name, draft, revision: revision + 1 };
  });
  const input = await screen.findByDisplayValue('最初名称') as HTMLInputElement;
  const save = () => kind === '自动化' ? document.querySelector<HTMLButtonElement>('[data-save]')!
    : screen.getByText('保存草稿').closest('button')!;
  expect(guards.size).toBe(0);
  fireEvent.change(input, { target: { value: '名称甲' } });
  expect(guards.size).toBe(1);
  fireEvent.click(save());
  expect(kind === '自动化' ? put : patch).toHaveBeenCalledOnce();
  fireEvent.change(input, { target: { value: '名称乙' } });
  await act(async () => finish());
  expect(input.value).toBe('名称乙');
  expect(screen.getByText('未保存')).toBeTruthy();
  expect(guards.size).toBe(1);
  expect(save().disabled).toBe(false);
  fireEvent.click(save());
  await waitFor(() => expect(guards.size).toBe(0));
  expect(screen.queryByText('未保存')).toBeNull();
  if (kind === '自动化') expect(put).toHaveBeenLastCalledWith('a', expect.objectContaining({ name: '名称乙' }));
  else expect(patch).toHaveBeenLastCalledWith('p', '名称乙', plan.draft, 6);
});

it('旧方案发布回包不重置发布期间的新编辑', async () => {
  const guards = editor('旧导入方案');
  let finish!: (result: ImportPlan) => void;
  const publish = vi.spyOn(plansApi, 'publish').mockReturnValue(new Promise((done) => { finish = done; }));
  const input = await screen.findByDisplayValue('最初名称') as HTMLInputElement;
  fireEvent.click(screen.getByText('发布版本'));
  await waitFor(() => expect(publish).toHaveBeenCalledWith('p', 5));
  fireEvent.change(input, { target: { value: '新草稿' } });
  await act(async () => finish({ ...plan, version: 1, revision: 6, published: plan.draft }));
  expect(input.value).toBe('新草稿');
  expect(guards.size).toBe(1);
  expect(screen.getByText('已发布 · v1')).toBeTruthy();
});

it.each(['自动化', '旧导入方案'])('%s 从编辑页跳转时可取消，确认离开或删除后只跳转一次', async (kind) => {
  const remove = vi.spyOn(plansApi, 'remove').mockResolvedValue(undefined);
  const router = createMemoryRouter([
    { path: '/edit', element: <DraftBoundary><Link to="/bases/b">去表格</Link>{page(kind)}</DraftBoundary> },
    { path: '/bases/b', element: <div>数据空间首页</div> },
  ], { initialEntries: ['/edit'] });
  render(<App><RouterProvider router={router} /></App>);
  const input = await screen.findByDisplayValue('最初名称') as HTMLInputElement;
  fireEvent.change(input, { target: { value: '尚未提交' } });
  const leave = () => fireEvent.click(kind === '自动化' ? screen.getByLabelText('返回') : screen.getByText('去表格'));
  leave();
  fireEvent.click(await screen.findByText('继续编辑'));
  await waitFor(() => expect(screen.queryByText('继续编辑')).toBeNull());
  expect(input.value).toBe('尚未提交');
  if (kind === '自动化') {
    leave();
    fireEvent.click(await screen.findByText('放弃并离开'));
  } else {
    fireEvent.click(screen.getByLabelText('删除方案'));
    fireEvent.click(await screen.findByText('删除方案'));
    await waitFor(() => expect(remove).toHaveBeenCalledWith('p'));
  }
  await screen.findByText('数据空间首页');
  expect(screen.queryByText('继续编辑')).toBeNull();
});
