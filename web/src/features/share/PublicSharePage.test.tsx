import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PublicShareMeta, PublicRowsPage, PublicStats } from '@/api';
import { ApiError } from '@/api/client';
import { getPublicShareMeta, getPublicShareRows, getPublicShareStats, openPublicShare } from '@/api/publicShares';
import { PublicSharePage } from './PublicSharePage';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

vi.mock('@/api/publicShares', async (orig) => ({
  ...(await orig<typeof import('@/api/publicShares')>()),
  openPublicShare: vi.fn(),
  getPublicShareMeta: vi.fn(),
  getPublicShareRows: vi.fn(),
  getPublicShareStats: vi.fn(),
}));

const meta: PublicShareMeta = {
  share: { id: 's1', kind: 'view', version: 1, expiresAt: null },
  title: '本月任务',
  columns: [
    { id: 'f1', name: '标题', type: 'singleLineText', primary: true, options: null },
    { id: 'f2', name: '金额', type: 'number', primary: false, options: { precision: 0 } },
  ],
  summaries: [{ fieldId: 'f2', fn: 'sum' }],
};
const page: PublicRowsPage = {
  records: [{ id: 'r1', cells: { f1: '甲', f2: 10 } }, { id: 'r2', cells: { f1: '乙', f2: 20 } }],
  page: { limit: 50, nextCursor: null, total: 2 },
};
const stats: PublicStats = { items: [{ fieldId: 'f2', fn: 'sum', value: 30 }], count: 2 };

const opened = { grant: 'ms1.payload.sig', expiresAt: new Date(Date.now() + 3600_000).toISOString(), kind: 'view' as const, shareId: 's1', version: 1 };

beforeEach(() => {
  sessionStorage.clear();
  window.history.replaceState(null, '', '/public/shares');
});

afterEach(() => { cleanup(); vi.resetAllMocks(); vi.unstubAllGlobals(); });

describe('视图公开页', () => {
  it('报告按每个指标的格式显示金额、百分比和计数，旧报告也不展示浮点尾数', async () => {
    window.history.replaceState(null, '', '/public/shares#token=report');
    vi.mocked(openPublicShare).mockResolvedValue({ ...opened, kind: 'dashboard' });
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ cards: [{
      title: '收支',
      numberFormats: [
        { format: 'number', precision: 2 }, { format: 'currency', precision: 2, symbol: '¥' },
        { format: 'percent', precision: 1 }, { format: 'number', precision: 0 }, { format: 'formula' },
      ],
      rows: [
        { label: '支出', value: 11930.5 }, { label: '水电煤', value: 2068.2000000000003, formatIndex: 1 },
        { label: '比例', value: 0.125, formatIndex: 2 }, { label: '笔数', value: 1234, formatIndex: 3 },
        { label: '公式', value: 1 / 3, formatIndex: 4 },
      ],
    }, { title: '历史', rows: [{ label: '餐饮', value: 1595.3999999999999 }] }] })));
    render(<PublicSharePage />);
    await screen.findByText('收支');
    for (const value of ['11,930.50', '¥2,068.20', '12.5%', '1,234', '0.3333', '1,595.4']) {
      expect(screen.getByText(value)).toBeTruthy();
    }
  });

  it('同一标签页切换链接，复选框和多选沿用内部看板分组，清除上一个链接的游标', async () => {
    const board = (title: string, type: 'checkbox' | 'multiSelect'): PublicShareMeta => ({
      ...meta, title, viewType: 'kanban', groupFieldId: 'group',
      columns: [meta.columns[0]!, {
        id: 'group', primary: false, name: '分组', type,
        options: type === 'checkbox' ? null : { choices: [{ id: 'a', name: '甲', color: null }, { id: 'b', name: '乙', color: null }] },
      }],
    });
    const cards = (values: unknown[], nextCursor: string | null): PublicRowsPage => ({
      records: values.map((group, i) => ({ id: 'r' + i, cells: { f1: '卡片' + i, group } })),
      page: { limit: 50, nextCursor, total: values.length },
    });
    const columns = () => [...document.querySelectorAll('[data-stack]')].map((el) => [
      el.querySelector('h2')?.textContent, ...[...el.querySelectorAll('[data-card]')].map((card) => card.getAttribute('data-card')),
    ]);
    vi.mocked(openPublicShare).mockImplementation(async ({ token }) => ({ ...opened, grant: token }));
    vi.mocked(getPublicShareMeta).mockImplementation(async (grant) => grant === 'A' ? board('任务标签', 'multiSelect') : board('任务完成', 'checkbox'));
    vi.mocked(getPublicShareRows).mockImplementation(async (grant) => grant === 'A'
      ? cards([[], [], ['a', 'a', 'b'], null], 'more') : cards([false, true, null, undefined], null));
    vi.mocked(getPublicShareStats).mockResolvedValue(stats);
    window.history.replaceState(null, '', '/public/shares#token=A');
    render(<PublicSharePage />);
    await screen.findByText('任务标签');
    expect(columns()).toEqual([['甲', 'r2'], ['乙', 'r2'], ['未分组', 'r0', 'r1', 'r3']]);
    expect(screen.getByText('加载更多')).toBeTruthy();
    window.location.hash = 'token=B';
    await screen.findByText('任务完成');
    expect(window.location.hash).toBe('');
    expect(columns()).toEqual([['已勾选', 'r1'], ['未勾选', 'r0', 'r2', 'r3']]);
    expect(screen.queryByText('加载更多')).toBeNull();
    window.location.hash = 'token=A';
    await screen.findByText('任务标签');
    expect(columns()).toHaveLength(3);
  });

  it('旧分享的迟到授权不会覆盖新页面或刷新时使用的授权', async () => {
    let resolve!: (result: typeof opened) => void;
    const delayed = new Promise<typeof opened>((done) => { resolve = done; });
    vi.mocked(openPublicShare).mockReturnValueOnce(delayed).mockResolvedValueOnce({ ...opened, grant: 'new' });
    vi.mocked(getPublicShareMeta).mockResolvedValue(meta);
    vi.mocked(getPublicShareRows).mockResolvedValue(page);
    vi.mocked(getPublicShareStats).mockResolvedValue(stats);
    window.history.replaceState(null, '', '/public/shares#token=old');
    render(<PublicSharePage />);
    await waitFor(() => expect(openPublicShare).toHaveBeenCalledOnce());
    window.location.hash = 'token=new';
    await screen.findByText(meta.title);
    await act(async () => { resolve(opened); });
    expect(getPublicShareMeta).toHaveBeenCalledExactlyOnceWith('new');
    expect(JSON.parse(sessionStorage.getItem('mt:share:grant')!).grant).toBe('new');
  });
  it('百分比和多选的列底计数按整数显示，金额平均值保留货币格式', async () => {
    window.history.replaceState(null, '', '/public/shares#token=stats');
    vi.mocked(openPublicShare).mockResolvedValue(opened);
    const items: PublicStats['items'] = [
      { fieldId: 'p', fn: 'count', value: 1 },
      { fieldId: 'm', fn: 'distinct', value: 2 },
      { fieldId: 'amount', fn: 'avg', value: 1.5 },
    ];
    vi.mocked(getPublicShareMeta).mockResolvedValue({
      ...meta,
      columns: [
        { id: 'p', name: '比例', type: 'number', primary: false, options: { format: 'percent', precision: 1 } },
        { id: 'm', name: '标签', type: 'multiSelect', primary: false, options: { choices: [] } },
        { id: 'amount', name: '金额', type: 'number', primary: false, options: { format: 'currency', symbol: '¥', precision: 0 } },
      ],
      summaries: items,
    });
    vi.mocked(getPublicShareRows).mockResolvedValue(page);
    vi.mocked(getPublicShareStats).mockResolvedValue({ items, count: 2 });
    render(<PublicSharePage />);
    await screen.findByText('本月任务');
    expect([...document.querySelectorAll('[data-share-summary-cell]')].map((td) => td.textContent)).toEqual(['1', '2', '¥1.50']);
  });

  it('从 URL 片段取 token 后立刻清掉地址栏；只读网格与列底统计', async () => {
    window.history.replaceState(null, '', '/public/shares#token=abc-token');
    vi.mocked(openPublicShare).mockResolvedValue(opened);
    vi.mocked(getPublicShareMeta).mockResolvedValue(meta);
    vi.mocked(getPublicShareRows).mockResolvedValue(page);
    vi.mocked(getPublicShareStats).mockResolvedValue(stats);
    render(<PublicSharePage />);
    await screen.findByText('本月任务');
    expect(openPublicShare).toHaveBeenCalledWith({ token: 'abc-token', password: undefined });
    expect(window.location.hash).toBe('');
    expect(window.location.pathname).toBe('/public/shares');
    expect(getPublicShareMeta).toHaveBeenCalledWith('ms1.payload.sig');
    expect(getPublicShareRows).toHaveBeenCalledWith('ms1.payload.sig', expect.objectContaining({ limit: 50 }));
    expect(document.querySelector('[data-public-share]')?.getAttribute('data-share-status')).toBe('ready');
    expect(document.querySelectorAll('[data-share-row]')).toHaveLength(2);
    // 列底统计：金额列显示合计
    const cell = document.querySelector('[data-share-summary-cell="f2"]');
    expect(cell?.textContent).toContain('30');
    expect(screen.getByText('共 2 条')).toBeTruthy();
    // 没有工具栏 / 导出 / 抽屉
    expect(screen.queryByText('导出')).toBeNull();
    expect(document.querySelector('[data-view-tabs]')).toBeNull();
  });

  it('需要密码：先显示密码框，输对后加载；密码错显示提示且不泄露', async () => {
    window.history.replaceState(null, '', '/public/shares#token=pw-token');
    vi.mocked(openPublicShare)
      .mockRejectedValueOnce(new ApiError(403, 'VIEW_SHARE_RESTRICTED', '这个分享需要密码', { reason: 'password_required' }))
      .mockRejectedValueOnce(new ApiError(403, 'VIEW_SHARE_RESTRICTED', '密码不对', { reason: 'password_invalid' }))
      .mockResolvedValueOnce(opened);
    vi.mocked(getPublicShareMeta).mockResolvedValue(meta);
    vi.mocked(getPublicShareRows).mockResolvedValue(page);
    vi.mocked(getPublicShareStats).mockResolvedValue(stats);
    render(<PublicSharePage />);
    await screen.findByText('这个分享需要密码');
    const input = await screen.findByPlaceholderText('请输入密码');
    fireEvent.change(input, { target: { value: 'wrong' } });
    fireEvent.click(screen.getByText('打 开'));
    await screen.findByText('密码不对');
    expect(openPublicShare).toHaveBeenLastCalledWith({ token: 'pw-token', password: 'wrong' });
    fireEvent.change(screen.getByPlaceholderText('请输入密码'), { target: { value: 'right-pw' } });
    fireEvent.click(screen.getByText('打 开'));
    await screen.findByText('本月任务');
    expect(openPublicShare).toHaveBeenLastCalledWith({ token: 'pw-token', password: 'right-pw' });
    // token 不在地址栏、也不在页面文字里
    expect(window.location.hash).toBe('');
    expect(document.body.textContent).not.toContain('pw-token');
  });

  it('关闭 / 不存在：显示原因，不发数据请求', async () => {
    window.history.replaceState(null, '', '/public/shares#token=dead');
    vi.mocked(openPublicShare).mockRejectedValue(new ApiError(403, 'VIEW_SHARE_CLOSED', '分享已关闭或失效', { reason: 'revoked' }));
    render(<PublicSharePage />);
    await screen.findByText('发布人已撤销这条链接。');
    expect(getPublicShareMeta).not.toHaveBeenCalled();
    expect(document.querySelector('[data-public-share]')?.getAttribute('data-share-status')).toBe('closed');
  });

  it('没有 token：提示链接不完整', async () => {
    render(<PublicSharePage />);
    await screen.findByText('链接不完整');
    expect(openPublicShare).not.toHaveBeenCalled();
  });

  it('同一标签页里刷新：授权还在就直接加载，不再 open；链接被撤销后刷新显示已关闭', async () => {
    sessionStorage.setItem('mt:share:grant', JSON.stringify({ grant: 'ms1.saved.sig', shareId: 's1', version: 1, expiresAt: opened.expiresAt }));
    vi.mocked(getPublicShareMeta).mockResolvedValue(meta);
    vi.mocked(getPublicShareRows).mockResolvedValue(page);
    vi.mocked(getPublicShareStats).mockResolvedValue(stats);
    render(<PublicSharePage />);
    await screen.findByText('本月任务');
    expect(openPublicShare).not.toHaveBeenCalled();
    expect(getPublicShareMeta).toHaveBeenCalledWith('ms1.saved.sig');
    cleanup();
    vi.mocked(getPublicShareRows).mockClear();
    // 发布人撤销了：再刷新时 meta 回 VIEW_SHARE_CLOSED → 显示原因
    vi.mocked(getPublicShareMeta).mockRejectedValue(new ApiError(403, 'VIEW_SHARE_CLOSED', '分享已关闭或失效', { reason: 'revoked' }));
    render(<PublicSharePage />);
    await screen.findByText('发布人已撤销这条链接。');
    expect(getPublicShareRows).not.toHaveBeenCalled();
    expect(document.querySelector('[data-public-share]')?.getAttribute('data-share-status')).toBe('closed');
  });

  it('授权失效（轮换 / 撤销后）：提示重新打开，旧页面不再显示数据', async () => {
    window.history.replaceState(null, '', '/public/shares#token=gone');
    vi.mocked(openPublicShare).mockResolvedValue(opened);
    vi.mocked(getPublicShareMeta).mockRejectedValue(new ApiError(403, 'VIEW_SHARE_RESTRICTED', '授权无效，请重新打开分享链接', { reason: 'grant_invalid' }));
    render(<PublicSharePage />);
    // 有 token 会自动重开一次：第二次 open 失效 → 关闭
    vi.mocked(openPublicShare).mockRejectedValue(new ApiError(403, 'VIEW_SHARE_CLOSED', '分享已关闭或失效', { reason: 'revoked' }));
    await screen.findByText('发布人已撤销这条链接。', {}, { timeout: 3000 });
    expect(document.querySelectorAll('[data-share-row]')).toHaveLength(0);
  });
});
