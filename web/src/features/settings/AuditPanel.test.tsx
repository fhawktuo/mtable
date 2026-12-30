import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { App as AntApp } from 'antd';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AuditLogItem, AuditStatus } from '@/api/audit';
import { AuditPanel } from './AuditPanel';
import { AuditLogPanel } from './AuditLogPanel';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/audit', () => ({ getAuditStatus: vi.fn(), verifyAudit: vi.fn(), listAuditAnchors: vi.fn(), listAuditLogs: vi.fn() }));
vi.mock('@/api/bases', () => ({ listBases: vi.fn() }));

const { getAuditStatus, verifyAudit, listAuditAnchors, listAuditLogs } = vi.mocked(await import('@/api/audit'));
const { listBases } = vi.mocked(await import('@/api/bases'));

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

const chain = (name: string, over: Partial<AuditStatus['chains'][number]> = {}): AuditStatus['chains'][number] => ({
  chain: name,
  seq: 10,
  head: 'a'.repeat(64),
  verifiedSeq: 10,
  verifiedHead: 'a'.repeat(64),
  ok: 10,
  purged: 0,
  released: 0,
  brokenTotal: 0,
  broken: [],
  unlinked: 0,
  lastVerifiedAt: '2026-12-20T08:00:00Z',
  ...over,
});

const clean: AuditStatus = {
  chains: [chain('record_revision'), chain('app_setting_log'), chain('mcp_call'), chain('llm_call')],
  full: false,
  checkedAt: '2026-12-20T08:00:00Z',
  ok: true,
  error: null,
  anchor: { latestSeq: 2, latestAt: '2026-12-20T08:00:00Z', pending: false, overdue: false, sinks: ['objectLock'], unpublished: 0, error: null },
  external: null,
};

const tampered: AuditStatus = {
  ...clean,
  ok: false,
  chains: [
    chain('record_revision', { brokenTotal: 1, broken: [{ seq: 7, rowId: 'r-7', reason: 'ROW_CHANGED' }] }),
    chain('mcp_call', { unlinked: 1 }),
    chain('app_setting_log'),
    chain('llm_call'),
  ],
};

async function renderPanel(status: AuditStatus, anchors: Parameters<typeof listAuditAnchors> extends never ? never : Awaited<ReturnType<typeof listAuditAnchors>> = { anchors: [], nextCursor: null }) {
  listAuditLogs.mockResolvedValue({ items: [], nextCursor: null });
  listBases.mockResolvedValue({ items: [{ id: 'b-1', name: '客户台账' } as never] });
  getAuditStatus.mockResolvedValue(structuredClone(status));
  listAuditAnchors.mockResolvedValue(structuredClone(anchors));
  render(
    <AntApp>
      <AuditPanel />
    </AntApp>,
  );
  await waitFor(() => expect(document.querySelector('[data-audit-status]')).toBeTruthy());
  await waitFor(() => expect(document.querySelector('[data-audit-anchors]')?.textContent).not.toContain('加载中'));
}

describe('AuditPanel', () => {
  it('全部一致：四条链各一行，计数按列显示，没有断点列表', async () => {
    await renderPanel(clean);
    expect(document.querySelectorAll('[data-audit-chain]').length).toBe(4);
    expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('全部一致');
    expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('增量');
    expect(document.querySelector('[data-audit-chain="mcp_call"]')?.textContent).toContain('MCP 调用');
    expect(document.querySelector('[data-audit-broken-list]')).toBeNull();
    expect(document.querySelector('[data-audit-anchors]')?.textContent).toContain('还没有锚点');
  });

  it('有断点：总数、红字、每条断点说人话', async () => {
    await renderPanel(tampered);
    expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('发现 2 处断点');
    expect(document.querySelector('[data-audit-chain="record_revision"]')?.className).toContain('text-danger');
    expect(document.querySelector('[data-audit-broken="7"]')?.textContent).toContain('日志行被改过');
    expect(document.querySelector('[data-audit-broken="7"]')?.textContent).toContain('r-7');
    expect(document.querySelector('[data-audit-chain="record_revision"]')?.textContent).toContain('记录变更历史');
  });

  it('显示锚点哈希和链头不一致', async () => {
    await renderPanel({ ...clean, ok: false, anchorVerification: {
      ok: false, broken: [3], headMismatches: ['mcp_call'],
    } });
    expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('发现 2 处断点');
    expect(document.querySelector('[data-audit-anchor-health]')?.textContent).toContain('锚点 #3 的哈希或前身不一致');
    expect(document.querySelector('[data-audit-anchor-health]')?.textContent).toContain('mcp_call 与锚点记录的链头不一致');
  });

  it('点「从头校验」：带 full 调接口，结果替换屏幕上的状态', async () => {
    await renderPanel(tampered);
    const after: AuditStatus = { ...clean, full: true, checkedAt: '2026-12-20T09:00:00Z' };
    verifyAudit.mockResolvedValue(structuredClone(after));
    fireEvent.click(screen.getByRole('button', { name: /从头校验/ }));
    await waitFor(() => expect(verifyAudit).toHaveBeenCalledWith(true, false));
    await waitFor(() => expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('从头'));
    expect(document.querySelector('[data-audit-summary]')?.textContent).toContain('全部一致');
    expect(document.querySelector('[data-audit-broken-list]')).toBeNull();
  });

  it('校验没跑完：错误显示出来，不算通过', async () => {
    await renderPanel({ ...clean, ok: false, error: '数据库连接断了' });
    expect(document.querySelector('[data-audit-status]')?.textContent).toContain('校验没跑完：数据库连接断了');
  });

  it('锚点状况：最新锚点、欠着的链头、逾期红条、没写出去的锚点', async () => {
    await renderPanel({
      ...clean,
      anchor: { latestSeq: 2, latestAt: '2026-12-20T08:00:00Z', pending: true, overdue: true, sinks: ['objectLock'], unpublished: 3, error: null },
    });
    const card = document.querySelector('[data-audit-anchor-health]')!;
    expect(card.querySelector('[data-audit-anchor-summary]')?.textContent).toContain('最新锚点 #2');
    expect(card.querySelector('[data-audit-anchor-summary]')?.textContent).toContain('链头已变化');
    expect(card.querySelector('[data-audit-anchor-overdue]')).toBeTruthy();
    expect(card.textContent).toContain('有 3 个锚点还没写到 对象存储 Object Lock');
    expect(document.querySelector('[data-audit-external]')).toBeNull();
  });

  it('一个锚点目标都没启用：提示没有副本', async () => {
    await renderPanel({ ...clean, anchor: { ...clean.anchor, sinks: [] } });
    expect(document.querySelector('[data-audit-anchor-health]')?.textContent).toContain('没有启用任何锚点目标');
    expect(document.querySelector('[data-audit-anchor-overdue]')).toBeNull();
  });

  it('点「核对外部锚点」：带 external 调接口，结果显示在锚点卡里', async () => {
    await renderPanel(clean);
    const after: AuditStatus = { ...clean, external: { ok: true, checkedAt: '2026-12-20T09:00:00Z', compared: 2, mismatched: [], missing: [], extra: [], error: null } };
    verifyAudit.mockResolvedValue(structuredClone(after));
    fireEvent.click(screen.getByRole('button', { name: /核对外部锚点/ }));
    await waitFor(() => expect(verifyAudit).toHaveBeenCalledWith(false, true));
    const ok = document.querySelector('[data-audit-external="ok"]');
    expect(ok?.textContent).toContain('读回 2 个锚点，全部一致');
  });

  it('外部核对没通过：原因和哪几个锚点对不上', async () => {
    await renderPanel({
      ...clean,
      external: { ok: false, checkedAt: '2026-12-20T09:00:00Z', compared: 2, mismatched: [2], missing: [1], extra: [3], error: '桶里的锚点和库里对不上' },
    });
    const bad = document.querySelector('[data-audit-external="failed"]')!;
    expect(bad.textContent).toContain('桶里的锚点和库里对不上');
    expect(bad.textContent).toContain('内容：#2');
    expect(bad.textContent).toContain('库里有、桶里没有：#1');
    expect(bad.textContent).toContain('桶里有、库里没有（库里的锚点被删了）：#3');
  });

  it('锚点列表：序号、时间、哈希缩写、发布到哪', async () => {
    await renderPanel(clean, {
      anchors: [
        { seq: 3, heads: {}, prevHash: '0'.repeat(64), hash: 'abcdef0123456789ffff', createdAt: '2026-12-20T08:00:00Z', published: [{ sink: 'objectLock', at: '2026-12-20T08:00:00Z' }, { sink: 'dingtalk', at: '2026-12-20T08:05:00Z' }] },
        { seq: 2, heads: {}, prevHash: '0'.repeat(64), hash: '1'.repeat(64), createdAt: '2026-12-20T07:00:00Z', published: [] },
      ],
      nextCursor: null,
    });
    const card = document.querySelector('[data-audit-anchors]')!;
    expect(card.querySelector('[data-audit-anchor="3"]')?.textContent).toContain('abcdef0123456789…');
    expect(card.querySelector('[data-audit-anchor="3"]')?.textContent).toContain('已发布：对象存储 Object Lock');
    expect(card.querySelector('[data-audit-anchor="3"]')?.textContent).toContain('钉钉审计群');
    expect(card.querySelector('[data-audit-anchor="2"]')?.textContent).toContain('还没发布出去');
  });
});

describe('AuditLogPanel（系统设置里）', () => {
  it('列出操作，筛选走参数，「更早」接着翻页', async () => {
    const item = (id: string, over: Partial<AuditLogItem> = {}): AuditLogItem => ({
      id,
      createdAt: '2026-12-20T08:00:00Z',
      baseId: 'b-1',
      baseName: '客户台账',
      actor: { id: 'u-1', kind: 'user', name: '张三' },
      action: 'create',
      targetType: 'table',
      targetId: 't-1',
      targetName: '客户台账',
      before: null,
      after: { name: '客户台账' },
      source: null,
      requestId: null,
      ...over,
    });
    listAuditLogs.mockResolvedValueOnce({ items: [item('log-1'), item('log-2', { action: 'role_change', targetType: 'member', targetName: '王小明', baseId: null, baseName: null, before: { role: 'viewer' }, after: { role: 'editor' } })], nextCursor: 'c2' });
    listAuditLogs.mockResolvedValueOnce({ items: [item('log-0', { action: 'delete', targetType: 'view' })], nextCursor: null });
    renderPanel(clean);
    await waitFor(() => expect(document.querySelectorAll('[data-audit-log]')).toHaveLength(2));
    const rows = document.querySelectorAll('[data-audit-log]');
    expect(rows).toHaveLength(2);
    expect(rows[1]?.textContent).toContain('改角色 成员');
    expect(rows[1]?.textContent).toContain('角色');
    expect(rows[1]?.textContent).toContain('—');
    expect(listAuditLogs).toHaveBeenLastCalledWith({ baseId: undefined, action: undefined, targetType: undefined, limit: 50 });
    fireEvent.click(screen.getByText('更早的操作'));
    await waitFor(() => expect(document.querySelectorAll('[data-audit-log]')).toHaveLength(3));
    expect(listAuditLogs).toHaveBeenLastCalledWith({ baseId: undefined, action: undefined, targetType: undefined, limit: 50, cursor: 'c2' });
  });

  it('没有操作时说清楚', async () => {
    listAuditLogs.mockReset();
    listAuditLogs.mockResolvedValue({ items: [], nextCursor: null });
    renderPanel(clean);
    await waitFor(() => expect(document.querySelector('[data-audit-log-empty]')).not.toBeNull());
  });
});

describe('AuditLogPanel（Base 设置里）', () => {
  it('只查这个 Base，不画 Base 筛选和 Base 列', async () => {
    listAuditLogs.mockReset();
    listAuditLogs.mockResolvedValue({ items: [], nextCursor: null });
    render(
      <AntApp>
        <AuditLogPanel baseId="b-1" />
      </AntApp>,
    );
    await waitFor(() => expect(listAuditLogs).toHaveBeenCalledWith({ baseId: 'b-1', action: undefined, targetType: undefined, limit: 50 }));
    expect(document.querySelector('[data-audit-log-base]')).toBeNull();
    expect(screen.getByText('还没有这类操作。')).toBeTruthy();
  });
  it('按操作者筛选并清除时重新查询', async () => {
    listAuditLogs.mockReset();
    listAuditLogs.mockResolvedValue({ items: [], nextCursor: null });
    render(<AntApp><AuditLogPanel baseId="b-1" /></AntApp>);
    await screen.findByText('还没有这类操作。');
    fireEvent.mouseDown(screen.getByLabelText('筛选操作者'));
    fireEvent.click(await screen.findByText('自动化'));
    await waitFor(() => expect(listAuditLogs).toHaveBeenLastCalledWith(
      expect.objectContaining({ baseId: 'b-1', actorKind: 'automation' }),
    ));
    fireEvent.click(screen.getByText('清除筛选'));
    await waitFor(() => expect(listAuditLogs).toHaveBeenLastCalledWith(
      { baseId: 'b-1', action: undefined, targetType: undefined, limit: 50 },
    ));
  });
  it('对账：全部对得上是绿字，对不上列出明细', async () => {
    await renderPanel({
      ...clean,
      reconcile: { checkedAt: '2026-12-20T08:00:00Z', records: 128, gapTotal: 0, gaps: [], error: null },
    });
    await waitFor(() => expect(screen.getByText(/看了 128 条记录，version 和历史全部对得上/)).toBeTruthy());
    cleanup();
    await renderPanel({
      ...clean,
      reconcile: {
        checkedAt: '2026-12-20T08:00:00Z',
        records: 128,
        gapTotal: 2,
        gaps: [
          { tableId: 't-1', tableName: '任务', recordId: '01a2b3c4-aaaa-bbbb-cccc-000000000000', version: 3, revisions: 1 },
          { tableId: 't-1', tableName: '任务', recordId: '01a2b3c4-aaaa-bbbb-cccc-000000000001', version: 2, revisions: 0 },
        ],
        error: null,
      },
    });
    const card = await waitFor(() => {
      const el = document.querySelector('[data-audit-reconcile="gaps"]');
      if (!el) throw new Error('no gaps card');
      return el;
    });
    expect(card.textContent).toContain('128 条记录里有 2 条对不上');
    expect(card.textContent).toContain('任务 · 01a2b3c4 · version 3，历史 1 行');
  });

});
