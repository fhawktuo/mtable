import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { App as AntApp } from 'antd';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { Me } from '@/api/auth';
import { ApiError } from '@/api/client';
import type { SettingsOut, StorageJob } from '@/api/settings';
import { useAuthStore } from '@/store/auth';
import type { AuditStatus } from '@/api/audit';
import { SettingsPage } from './SettingsPage';

vi.mock('@/api/audit', () => ({ getAuditStatus: vi.fn(), verifyAudit: vi.fn(), listAuditAnchors: vi.fn() }));
vi.mock('@/api/settings', () => ({ getSettings: vi.fn(), saveSettings: vi.fn(), testNotificationChannel: vi.fn(), testStorage: vi.fn(), listStorageJobs: vi.fn(), startMigrate: vi.fn(), startCleanup: vi.fn(), cancelStorageJob: vi.fn() }));
vi.mock('@/features/notification/NotificationBell', () => ({ NotificationBell: () => <span /> }));
vi.mock('@/features/auth/AccountMenu', () => ({ AccountMenu: () => <span /> }));

const { getSettings, saveSettings, testNotificationChannel, testStorage, listStorageJobs, startMigrate, startCleanup, cancelStorageJob } = vi.mocked(await import('@/api/settings'));
const { getAuditStatus, listAuditAnchors } = vi.mocked(await import('@/api/audit'));
const AUDIT_STATUS: AuditStatus = {
  chains: [],
  full: false,
  checkedAt: null,
  ok: false,
  error: null,
  anchor: { latestSeq: 0, latestAt: null, pending: false, overdue: false, sinks: [], unpublished: 0, error: null },
  external: null,
};

// antd Select 下拉在 jsdom 里要 ResizeObserver
beforeAll(() => {
  (globalThis as unknown as { ResizeObserver: unknown }).ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

const OUT: SettingsOut = {
  version: 3,
  doc: {
    general: { defaultTz: 'Asia/Shanghai', allowedOrigins: [], maxUploadBytes: 209715200 },
    storage: { backend: 'local', localDir: 'data/storage', s3: { endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', sessionToken: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '', partMb: 8 } },
    ldap: { url: '', baseDn: '', bindDn: '', bindPassword: '', userFilter: '(|(mail={login})(uid={login}))', attrMail: 'mail', attrName: 'displayName', emailDomain: '', defaultRole: 'editor', loginHint: '', startTls: false, noTlsVerify: false, timeoutSecs: 5 },
    importExport: { importMaxMb: 50, importMaxRows: 500000, importSyncRows: 10000, importTempHours: 24, exportSyncRows: 10000, exportMaxRows: 1000000, exportPerView: 2, exportFileDays: 7 },
    automation: { webhookAllowPrivate: false, drainBatch: 200, deliverBatch: 20, runBatch: 20 },
    notifications: { smtp: { enabled: false, host: '', port: 587, security: 'start_tls', username: '', password: '', from: '', timeoutSecs: 10 }, dingtalk: { enabled: false, webhook: '', secret: '' }, wecom: { enabled: false, webhook: '' } },
    models: { allowPrivate: false, llmCallRecord: true, planMaxRows: 20000, planMaxLlmCalls: 2000 },
    mcp: { ratePerMin: 120 },
    audit: { anchorMinutes: 5, witnessMinutes: 60, alertMinutes: 30, sinks: { objectLock: { enabled: false, endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '' }, dingtalk: { enabled: false, webhook: '', secret: '' } } },
    retention: { historyDays: 730, eventDays: 7, deliveryDays: 30, runDays: 30, notificationDays: 90, jobDays: 365, fileOrphanHours: 24, fileDays: 30, trashDays: 30, llmCallDays: 730, mcpCallDays: 90 },
  },
  secrets: { 'storage.s3.secretAccessKey': false, 'storage.s3.sessionToken': false, 'ldap.bindPassword': false, 'audit.sinks.objectLock.secretAccessKey': false, 'audit.sinks.dingtalk.secret': false, 'notifications.smtp.password': false, 'notifications.dingtalk.webhook': false, 'notifications.dingtalk.secret': false, 'notifications.wecom.webhook': false },
  updatedBy: { id: 'u1', name: '老板' },
  updatedAt: '2026-12-20T08:00:00Z',
  runtime: { version: '0.1.0', git: 'abcdef1234567', bind: '0.0.0.0:8180', instances: 1, poolMax: { meta: 4, data: 8, ddl: 2 }, webDir: null, logFormat: 'text', accessLog: true, modelKeySet: false },
  activeStorage: 'local:/srv/files',
  // 默认：S3 没配，另一个后端建不出实例
  otherBackend: 's3',
  otherStorage: null,
  otherStorageError: '用 S3 得填 bucket、Access Key ID 和 Secret Access Key',
  recent: [{ version: 3, changedPaths: ['general.defaultTz'], updatedBy: { id: 'u1' }, createdAt: '2026-12-20T08:00:00Z' }],
};

function login(role: 'viewer' | 'admin' | 'owner') {
  useAuthStore.setState({
    me: { user: { id: 'u1', name: '我', email: null }, workspace: { id: 'w1', name: '空间', role } } as unknown as Me,
    ready: true,
  });
}

async function renderAt(path: string, out: SettingsOut = OUT) {
  getSettings.mockResolvedValue(structuredClone(out));
  listStorageJobs.mockResolvedValue({ items: [] });
  getAuditStatus.mockResolvedValue(structuredClone(AUDIT_STATUS));
  listAuditAnchors.mockResolvedValue({ anchors: [], nextCursor: null });
  const utils = render(
    <MemoryRouter initialEntries={[path]}>
      <AntApp>
        <Routes>
          <Route path="/settings/:slug" element={<SettingsPage />} />
        </Routes>
      </AntApp>
    </MemoryRouter>,
  );
  await waitFor(() => expect(document.querySelector('[data-setting]')).toBeTruthy());
  return utils;
}

const field = (path: string) => document.querySelector(`[data-setting="${path}"]`) as HTMLElement;
const input = (path: string) => field(path).querySelector('input') as HTMLInputElement;

describe('系统设置页', () => {
  it('运行信息分别列明日报资源、邮件和推送配置，不把可选依赖当作已启用', async () => {
    login('admin');
    await renderAt('/settings/general', {
      ...OUT,
      runtime: { ...OUT.runtime, reportPdfIssue: '缺少日报脚本或样式，请检查 MT_REPORT_WEB_DIR', reportOriginSet: false, pushConfigured: false },
    });
    const info = within(document.querySelector<HTMLElement>('[data-settings-runtime]')!);
    for (const message of [/MT_REPORT_WEB_DIR/, /SMTP 未启用/, /MT_REPORT_ORIGIN/, /MT_PUSH_PKCS8 和 MT_PUSH_CONTACT/]) {
      expect(info.getByText(message)).toBeTruthy();
    }
  });

  it('提示日报文件就绪与投递必须的账号条件', async () => {
    login('owner');
    const out = structuredClone(OUT);
    Object.assign(out.runtime, { reportPdfIssue: null, reportOriginSet: true, pushConfigured: true });
    out.doc.notifications.smtp.enabled = true;
    await renderAt('/settings/general', out);
    expect(screen.getByText(/启动时日报 PDF 试渲染通过/)).toBeTruthy();
    expect(screen.getByText(/订阅账号需有邮箱/)).toBeTruthy();
    expect(screen.getByText(/需用户允许通知/)).toBeTruthy();
  });

  it('不是管理员：一句话说明，不去取', async () => {
    login('viewer');
    render(
      <MemoryRouter initialEntries={['/settings/general']}>
        <AntApp>
          <SettingsPage />
        </AntApp>
      </MemoryRouter>,
    );
    expect(screen.getByText('系统设置只有管理员能看')).toBeTruthy();
    expect(getSettings).not.toHaveBeenCalled();
  });

  it('管理员能看不能改：输入框都禁用', async () => {
    login('admin');
    await renderAt('/settings/general');
    expect(screen.getByText(/只有所有者能改/)).toBeTruthy();
    expect(input('general.defaultTz').disabled).toBe(true);
    expect(document.querySelector('[data-setting="general.maxUploadBytes"] input')?.hasAttribute('disabled')).toBe(true);
    expect(document.querySelector('[data-settings-savebar]')).toBeNull();
  });

  it('存储页签：显示当前生效的存储；测试连接用屏幕上的设置，结果就地显示', async () => {
    login('owner');
    await renderAt('/settings/storage');
    expect(document.querySelector('[data-settings-active-storage]')?.textContent).toBe('local:/srv/files');
    testStorage.mockResolvedValue({ ok: false, latencyMs: 12, error: '文件存储不可用：连不上', code: 'STORAGE_UNAVAILABLE' });
    fireEvent.click(screen.getByRole('button', { name: /测试连接/ }));
    await waitFor(() => expect(document.querySelector('[data-settings-storage-test-result="fail"]')?.textContent).toContain('文件存储不可用'));
    // 发过去的是屏幕上的 storage 段
    expect(testStorage.mock.calls[0]![0].backend).toBe('local');
    expect(testStorage.mock.calls[0]![0].localDir).toBe('data/storage');
    testStorage.mockResolvedValue({ ok: true, latencyMs: 5 });
    fireEvent.click(screen.getByRole('button', { name: /测试连接/ }));
    await waitFor(() => expect(document.querySelector('[data-settings-storage-test-result="ok"]')?.textContent).toContain('可以用，5 ms'));
    expect(document.querySelector('[data-settings-storage-test-result="ok"]')?.textContent).not.toContain('还没保存');
  });

  it('存储页签：管理员只读，测试连接按钮禁用', async () => {
    login('admin');
    await renderAt('/settings/storage');
    expect((screen.getByRole('button', { name: /测试连接/ }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('所有者改字段 → 出现保存条 → 保存带版本号 → 保存条消失', async () => {
    login('owner');
    await renderAt('/settings/import-export');
    expect(document.querySelector('[data-settings-savebar]')).toBeNull();
    fireEvent.change(input('importExport.importMaxMb'), { target: { value: '100' } });
    await waitFor(() => expect(document.querySelector('[data-settings-savebar]')?.textContent).toContain('1 处改动'));
    const saved = { ...structuredClone(OUT), version: 4, doc: { ...structuredClone(OUT.doc), importExport: { ...OUT.doc.importExport, importMaxMb: 100 } } };
    saveSettings.mockResolvedValue(saved);
    fireEvent.click(screen.getByRole('button', { name: /保\s*存/ }));
    await waitFor(() => expect(saveSettings).toHaveBeenCalledOnce());
    const [doc, version] = saveSettings.mock.calls[0]!;
    expect(version).toBe(3);
    expect(doc.importExport.importMaxMb).toBe(100);
    expect(doc.general.defaultTz).toBe('Asia/Shanghai');
    await waitFor(() => expect(document.querySelector('[data-settings-savebar]')).toBeNull());
    expect(input('importExport.importMaxMb').value).toBe('100');
  });

  it('保存期间改回原值仍是下一次改动，再次保存使用回包版本', async () => {
    login('owner');
    await renderAt('/settings/mcp');
    const path = 'mcp.ratePerMin';
    let finish!: (saved: SettingsOut) => void;
    saveSettings.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    fireEvent.change(input(path), { target: { value: '60' } });
    fireEvent.click(document.querySelector('[data-settings-save]')!);
    fireEvent.change(input(path), { target: { value: '120' } });
    const saved = structuredClone(OUT);
    saved.version = 4;
    saved.doc.mcp.ratePerMin = 60;
    await act(async () => finish(saved));
    expect(input(path).value).toBe('120');
    saveSettings.mockResolvedValueOnce({ ...structuredClone(OUT), version: 5 });
    fireEvent.click(document.querySelector('[data-settings-save]')!);
    await waitFor(() => expect(saveSettings.mock.calls[1]?.[1]).toBe(4));
    expect(saveSettings.mock.calls[1]?.[0].mcp.ratePerMin).toBe(120);
  });

  it('冲突后放弃会重新读取服务器，并使用新版本继续编辑', async () => {
    login('owner');
    await renderAt('/settings/mcp');
    const path = 'mcp.ratePerMin';
    fireEvent.change(input(path), { target: { value: '60' } });
    saveSettings.mockRejectedValueOnce(new ApiError(412, 'VERSION_CONFLICT', '冲突', { current: 7 }));
    fireEvent.click(document.querySelector('[data-settings-save]')!);
    await screen.findByText(/版本 7/);
    const remote = structuredClone(OUT);
    remote.version = 8;
    remote.doc.mcp.ratePerMin = 80;
    getSettings.mockResolvedValueOnce(remote);
    fireEvent.click(screen.getByRole('button', { name: /放\s*弃/ }));
    await waitFor(() => expect(input(path).value).toBe('80'));
    expect(document.querySelector('[data-settings-savebar]')).toBeNull();
    fireEvent.change(input(path), { target: { value: '99' } });
    saveSettings.mockResolvedValueOnce({ ...remote, version: 9 });
    fireEvent.click(document.querySelector('[data-settings-save]')!);
    await waitFor(() => expect(saveSettings.mock.calls[1]?.[1]).toBe(8));
  });

  it('跨页签保存会定位并标记错误的通知设置', async () => {
    login('owner');
    await renderAt('/settings/notifications');
    fireEvent.click(field('notifications.smtp.enabled').querySelector('button')!);
    fireEvent.click(document.querySelector('[data-settings-tab="general"]')!);
    await waitFor(() => expect(field('general.defaultTz')).toBeTruthy());
    saveSettings.mockRejectedValueOnce(new ApiError(400, 'VALIDATION_FAILED', '通知设置错误', {
      issues: [{ path: 'notifications.smtp.host', message: '需填写主机' }],
    }));
    fireEvent.click(document.querySelector('[data-settings-save]')!);
    await screen.findByText('需填写主机', {}, { timeout: 4000 });
    expect(document.querySelector('[data-settings-tab="notifications"] [aria-label="有校验错误"]')).toBeTruthy();
    expect(document.activeElement).toBe(input('notifications.smtp.host'));
  });

  it('接口按字段报错：提示挂在字段下面，改动还在', async () => {
    login('owner');
    await renderAt('/settings/general');
    const tz = input('general.defaultTz');
    fireEvent.change(tz, { target: { value: 'Mars/Olympus' } });
    fireEvent.blur(tz);
    saveSettings.mockRejectedValue(new ApiError(400, 'VALIDATION_FAILED', '设置有不合法的项', { issues: [{ path: 'general.defaultTz', message: '不认识的时区' }] }));
    await waitFor(() => expect(document.querySelector('[data-settings-savebar]')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: /保\s*存/ }));
    await waitFor(() => expect(field('general.defaultTz').getAttribute('data-invalid')).toBe('true'));
    expect(field('general.defaultTz').textContent).toContain('不认识的时区');
    expect(document.querySelector('[data-settings-savebar]')?.textContent).toContain('1 处改动');
  });

  it('版本冲突：改成服务器上的版本号，改动留着，再保存用新版本', async () => {
    login('owner');
    await renderAt('/settings/mcp');
    fireEvent.change(input('mcp.ratePerMin'), { target: { value: '60' } });
    await waitFor(() => expect(document.querySelector('[data-settings-savebar]')).toBeTruthy());
    saveSettings.mockRejectedValueOnce(new ApiError(412, 'VERSION_CONFLICT', '别人已经改过了', { current: 7 }));
    fireEvent.click(screen.getByRole('button', { name: /保\s*存/ }));
    await waitFor(() => expect(screen.getByText(/版本 7/)).toBeTruthy());
    expect(input('mcp.ratePerMin').value).toBe('60');
    saveSettings.mockResolvedValueOnce({ ...structuredClone(OUT), version: 8 });
    fireEvent.click(screen.getByRole('button', { name: /保\s*存/ }));
    await waitFor(() => expect(saveSettings).toHaveBeenCalledTimes(2));
    expect(saveSettings.mock.calls[1]![1]).toBe(7);
  });

  it('放弃：草稿回到服务器上的值', async () => {
    login('owner');
    await renderAt('/settings/retention');
    fireEvent.change(input('retention.trashDays'), { target: { value: '7' } });
    await waitFor(() => expect(document.querySelector('[data-settings-savebar]')).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: /放\s*弃/ }));
    await waitFor(() => expect(input('retention.trashDays').value).toBe('30'));
    expect(document.querySelector('[data-settings-savebar]')).toBeNull();
  });

  it('通知渠道按草稿配置测试；非所有者不能发送测试消息', async () => {
    login('owner');
    const out = structuredClone(OUT);
    out.doc.notifications.smtp.enabled = true;
    testNotificationChannel.mockResolvedValue({ ok: true, latencyMs: 12 });
    await renderAt('/settings/notifications', out);
    fireEvent.change(screen.getByRole('textbox', { name: '测试邮件收件地址' }), { target: { value: 'person@example.com' } });
    fireEvent.click(screen.getByRole('button', { name: '测试邮件' }));
    await waitFor(() => expect(testNotificationChannel).toHaveBeenCalledWith(out.doc.notifications, 'email', 'person@example.com'));

    cleanup();
    login('admin');
    await renderAt('/settings/notifications', out);
    expect((screen.getByRole('button', { name: '测试邮件' }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole('button', { name: '测试钉钉' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('存储切成 S3 才出现 S3 字段；密钥留空的提示', async () => {
    login('owner');
    await renderAt('/settings/storage');
    expect(document.querySelector('[data-setting="storage.s3.bucket"]')).toBeNull();
    // 选后端
    const backend = (field('storage.backend').querySelector('.ant-select-selector') ?? field('storage.backend').querySelector('.ant-select')) as HTMLElement;
    fireEvent.mouseDown(backend);
    const option = await screen.findByText('S3 兼容对象存储');
    fireEvent.click(option);
    await waitFor(() => expect(document.querySelector('[data-setting="storage.s3.bucket"]')).toBeTruthy());
    const secret = document.querySelector('[data-setting="storage.s3.secretAccessKey"] input') as HTMLInputElement;
    // 没设过密钥：没有「已设置」提示；设过的才提示留空保持不变
    expect(secret.getAttribute('placeholder')).toBeNull();
    expect(field('storage.s3.endpoint')).toBeTruthy();
    expect(field('storage.localDir')).toBeNull();
  });

  it('审计页签：状态面板在上、配置在下；开了 Object Lock 才出桶的字段', async () => {
    login('owner');
    await renderAt('/settings/audit');
    await waitFor(() => expect(document.querySelector('[data-audit-anchor-health]')).toBeTruthy());
    const panel = document.querySelector('[data-audit-panel]')!;
    const firstSetting = document.querySelector('[data-setting]')!;
    // 面板在表单前面
    expect(panel.compareDocumentPosition(firstSetting) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(field('audit.anchorMinutes')).toBeTruthy();
    expect(document.querySelector('[data-setting="audit.sinks.objectLock.bucket"]')).toBeNull();
    fireEvent.click(field('audit.sinks.objectLock.enabled').querySelector('.ant-switch') as HTMLElement);
    await waitFor(() => expect(document.querySelector('[data-setting="audit.sinks.objectLock.bucket"]')).toBeTruthy());
    expect(document.querySelector('[data-setting="audit.sinks.dingtalk.webhook"]')).toBeNull();
    fireEvent.click(field('audit.sinks.dingtalk.enabled').querySelector('.ant-switch') as HTMLElement);
    await waitFor(() => expect(document.querySelector('[data-setting="audit.sinks.dingtalk.webhook"]')).toBeTruthy());
    expect(field('audit.witnessMinutes')).toBeTruthy();
  });

  it('存储页签：迁移卡片说明另一个后端没配好，迁移 / 切换 / 清理都禁用', async () => {
    login('owner');
    await renderAt('/settings/storage');
    const card = document.querySelector('[data-settings-migrate-card]')!;
    expect(card.textContent).toContain('local:/srv/files');
    expect(document.querySelector('[data-settings-other-storage-error]')?.textContent).toContain('bucket');
    expect((screen.getByRole('button', { name: /开始迁移/ }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole('button', { name: /切换到S3/ }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole('button', { name: /清理S3/ }) as HTMLButtonElement).disabled).toBe(true);
    expect(listStorageJobs).toHaveBeenCalled();
  });

  it('开始迁移：确认后从当前后端拷到另一个；有任务在跑时能取消、不能切换', async () => {
    login('owner');
    listStorageJobs.mockResolvedValueOnce({ items: [] });
    const running: StorageJob = {
      id: 'j1',
      jobType: 'storageMigrate',
      fileName: 'local:/srv/files → s3://minio:9000/mtable',
      requestedBy: { id: 'u1', kind: 'user', name: '我' },
      status: 'running',
      progress: { processed: 2, total: 5 },
      size: null,
      error: null,
      createdAt: '2026-12-20T08:00:00Z',
      startedAt: '2026-12-20T08:00:01Z',
      finishedAt: null,
    };
    startMigrate.mockResolvedValue({ ...running, status: 'queued', progress: null, startedAt: null });
    await renderAt('/settings/storage', { ...structuredClone(OUT), otherStorage: 's3://minio:9000/mtable', otherStorageError: null });
    // 开始之后的刷新能看到进行中的任务
    listStorageJobs.mockResolvedValue({ items: [running] });
    expect(document.querySelector('[data-settings-other-storage]')?.textContent).toBe('s3://minio:9000/mtable');
    fireEvent.click(screen.getByRole('button', { name: /开始迁移/ }));
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('拷完不会自动切换');
    fireEvent.click(within(dialog).getByRole('button', { name: /开始迁移/ }));
    await waitFor(() => expect(startMigrate).toHaveBeenCalledWith('local', OUT.version));
    // 列表刷新后看到进行中的任务：进度、取消、切换禁用
    await waitFor(() => expect(document.querySelector('[data-settings-storage-job-running]')?.getAttribute('data-settings-storage-job-running')).toBe('j1'));
    expect(document.querySelector('[data-settings-storage-job-running]')?.textContent).toContain('已处理 2 / 5 个文件');
    expect((screen.getByRole('button', { name: /切换到S3/ }) as HTMLButtonElement).disabled).toBe(true);
    cancelStorageJob.mockResolvedValue({ ...running, status: 'cancelled' });
    fireEvent.click(screen.getByRole('button', { name: /取\s*消/ }));
    await waitFor(() => expect(cancelStorageJob).toHaveBeenCalledWith('j1'));
  });

  it('切换到另一个后端：确认后直接保存（不出保存条），当前生效跟着变', async () => {
    login('owner');
    saveSettings.mockResolvedValue({
      ...structuredClone(OUT),
      version: 4,
      doc: { ...structuredClone(OUT.doc), storage: { ...OUT.doc.storage, backend: 's3' } },
      activeStorage: 's3://minio:9000/mtable',
      otherBackend: 'local',
      otherStorage: 'local:data/storage',
      otherStorageError: null,
    });
    await renderAt('/settings/storage', { ...structuredClone(OUT), otherStorage: 's3://minio:9000/mtable', otherStorageError: null });
    fireEvent.click(screen.getByRole('button', { name: /切换到S3/ }));
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('立即生效');
    fireEvent.click(within(dialog).getByRole('button', { name: /切\s*换/ }));
    await waitFor(() => expect(saveSettings).toHaveBeenCalledOnce());
    const [doc, version] = saveSettings.mock.calls[0]!;
    expect(version).toBe(3);
    expect(doc.storage.backend).toBe('s3');
    expect(doc.storage.s3.bucket).toBe('');
    await waitFor(() => expect(document.querySelector('[data-settings-active-storage]')?.textContent).toBe('s3://minio:9000/mtable'));
    expect(document.querySelector('[data-settings-savebar]')).toBeNull();
    expect(field('storage.backend').textContent).toContain('S3');
  });

  it('清理另一个后端：高影响确认后才发请求', async () => {
    login('owner');
    await renderAt('/settings/storage', { ...structuredClone(OUT), otherStorage: 's3://minio:9000/mtable', otherStorageError: null });
    // 任务清单异步到达，在确认不存在失败的迁移之前清理按钮会禁用。
    const cleanupButton = screen.getByRole('button', { name: /清理S3/ }) as HTMLButtonElement;
    await waitFor(() => expect(cleanupButton.disabled).toBe(false));
    fireEvent.click(cleanupButton);
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('删了找不回来');
    expect(startCleanup).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole('button', { name: /清\s*理/ }));
    await waitFor(() => expect(startCleanup).toHaveBeenCalledWith('s3', OUT.version));
  });

});

it('迁移全败时显示真实接口的失败数并阻止清理源端', async () => {
  login('owner');
  const other = 's3://minio:9000/mtable';
  listStorageJobs.mockResolvedValueOnce({ items: [{
    id: 'partial', jobType: 'storageMigrate', status: 'done', fileName: other + ' → ' + OUT.activeStorage,
    requestedBy: { id: 'u1', kind: 'user', name: '老板' }, createdAt: OUT.updatedAt!, finishedAt: OUT.updatedAt!,
    size: 0, progress: null, error: null, failed: 1, total: 1, migrated: 0, errors: [{ key: 'files/a', error: '写入失败' }],
  }] });
  await renderAt('/settings/storage', { ...structuredClone(OUT), otherStorage: other, otherStorageError: null });
  await waitFor(() => expect(document.querySelector('[data-storage-job]')?.textContent).toContain('全部失败'));
  expect(document.querySelector('[data-storage-job]')?.textContent).toContain('写入失败');
  expect(document.querySelector<HTMLButtonElement>('[data-settings-cleanup-btn]')?.disabled).toBe(true);
});
