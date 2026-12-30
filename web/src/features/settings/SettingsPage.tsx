import { useEffect, useState } from 'react';
import { Link, Navigate, useNavigate, useParams } from 'react-router';
import { Alert, App, Button, Dropdown, Input } from 'antd';
import { getSettings, saveSettings, testNotificationChannel, type RuntimeInfo, type SettingsDoc, type SettingIssue, type SettingLogItem, type StorageBackend } from '@/api/settings';
import { ApiError, errorMessage } from '@/api/client';
import { useUnsavedChanges } from '@/app/useUnsavedChanges';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { AccountMenu } from '@/features/auth/AccountMenu';
import { roleAtLeast } from '@/features/members/membersModel';
import { relativeTime } from '@/features/notification/notificationModel';
import { useLiveEvent } from '@/features/live/useLive';
import { useAuthStore } from '@/store/auth';
import { SettingsForm } from './SettingsForm';
import { StorageTestCard } from './StorageTestCard';
import { StorageMigrateCard } from './StorageMigrateCard';
import { AuditPanel } from './AuditPanel';
import { SettingsNavigation } from './SettingsNavigation';
import { conflictVersion, diffPaths, issuesByPath, setPath, settingsSlugForPath } from './settingsModel';
import { SECTIONS, SETTINGS_TABS, type SettingsSlug } from './settingsSchema';

const SLUGS = SETTINGS_TABS.map((t) => t.slug);
const isSlug = (v: string): v is SettingsSlug => (SLUGS as readonly string[]).includes(v);

/** 系统设置页（合同 API-M9 §3）：/settings/:slug。管理员能看，只有所有者能改；改完整体保存，立即生效。 */
export function SettingsPage() {
  const { slug = 'general' } = useParams();
  const me = useAuthStore((s) => s.me);
  const role = me?.workspace?.role;
  const canView = roleAtLeast(role, 'admin');
  const canEdit = role === 'owner';

  if (!isSlug(slug)) return <Navigate to="/settings/general" replace />;

  return (
    <div className="h-full flex flex-col bg-bg">
      <header className="h-[var(--mt-topbar-h)] shrink-0 flex items-center justify-between px-5 bg-panel border-b border-border">
        <Link to="/" className="flex items-center gap-2.5 text-text">
          <span className="size-6 rounded-md bg-primary text-on-color text-sm font-bold flex items-center justify-center">m</span>
          <span className="font-semibold text-md">mtable</span>
          <span className="text-border-2 mx-1">/</span>
          <span className="text-text-2">系统设置</span>
        </Link>
        <div className="flex items-center gap-3">
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
        </div>
      </header>
      {canView ? <SettingsBody slug={slug} canEdit={canEdit} /> : <NotAdmin />}
    </div>
  );
}

function NotAdmin() {
  return (
    <main className="flex-1 overflow-auto p-6">
      <div className="max-w-3xl mx-auto">
        <Alert type="warning" showIcon message="系统设置只有管理员能看" description="让所有者在「成员与邀请」里把你改成管理员，或者用所有者账号登录。" />
      </div>
    </main>
  );
}

function SettingsBody({ slug, canEdit }: { slug: SettingsSlug; canEdit: boolean }) {
  const { message } = App.useApp();
  const navigate = useNavigate();
  const out = useResource(() => getSettings(), []);
  // 只记用户改过的路径，服务端返回的规范化值和脱敏密钥不被旧草稿覆盖。
  const [changes, setChanges] = useState<Record<string, unknown>>({});
  const draft = out.data ? Object.entries(changes).reduce(
    (doc, [path, value]) => setPath(doc, path, value), out.data.doc,
  ) : null;
  const [issues, setIssues] = useState<Record<string, string[]>>({});
  const [conflict, setConflict] = useState<number | null>(null);
  const [stale, setStale] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [targetPath, setTargetPath] = useState<string | null>(null);
  const [testRecipient, setTestRecipient] = useState('');
  const [testingChannel, setTestingChannel] = useState<string | null>(null);
  const goToPath = (path: string) => {
    const target = settingsSlugForPath(path);
    if (!target) return;
    setTargetPath(path);
    if (target !== slug) navigate(`/settings/${target}`);
  };
  useEffect(() => {
    if (!targetPath || settingsSlugForPath(targetPath) !== slug) return;
    const field = [...document.querySelectorAll<HTMLElement>('[data-setting]')].find((el) => el.dataset.setting === targetPath);
    if (!field) return;
    field.scrollIntoView?.({ block: 'center' });
    field.querySelector<HTMLElement>('input, button, [role="switch"], [role="combobox"]')?.focus();
    setTargetPath(null);
  }, [targetPath, slug, draft]);

  const dirty = draft && out.data ? diffPaths(draft, out.data.doc, draft) : [];
  useUnsavedChanges(dirty.length > 0 || busy, 'settings');
  const change = (path: string, value: unknown) => {
    setChanges((current) => ({ ...current, [path]: value }));
  };

  useLiveEvent((ev) => {
    if (ev.type !== 'settings.changed' || !out.data || ev.version <= out.data.version) return;
    setStale((previous) => Math.max(previous ?? 0, ev.version));
  });

  // 改回原值、主动放弃或保存成功后，若仍落后于实时通知，重新读取权威版本。
  useEffect(() => {
    if (dirty.length || busy || out.loading || !out.data || (stale === null && conflict === null)) return;
    setChanges({});
    setStale(null);
    setConflict(null);
    setIssues({});
    if (Math.max(stale ?? 0, conflict ?? 0) > out.data.version) void out.reload();
  }, [dirty.length, busy, out.loading, out.data, stale, conflict, out.reload]);

  const discard = () => {
    setChanges({});
    setIssues({});
  };

  /** 按版本保存这份文档；成功 true。切换后端也走这里（不用再点保存条） */
  const saveDoc = async (doc: SettingsDoc): Promise<boolean> => {
    if (busy || !out.data || out.loading) return false;
    setBusy(true);
    try {
      const res = await saveSettings(doc, conflict ?? out.data.version);
      // 请求期间可能又改了同一个字段，甚至改回保存前的值。
      setChanges((latest) => Object.fromEntries(Object.entries(latest).filter(
        ([path, value]) => !(path in changes) || !Object.is(value, changes[path]),
      )));
      out.setData(res);
      setIssues({});
      setConflict(null);
      setStale((pending) => pending && pending > res.version ? pending : null);
      message.success('已保存，立即生效');
      return true;
    } catch (err) {
      if (err instanceof ApiError && err.status === 412) {
        const cur = conflictVersion(err.details);
        if (cur !== null) {
          setConflict(cur);
          message.warning('别人刚改过设置。你的改动还在，核对后再保存一次');
        } else message.error(errorMessage(err));
      } else if (err instanceof ApiError && err.details && typeof err.details === 'object' && Array.isArray((err.details as { issues?: unknown }).issues)) {
        const list = (err.details as { issues: SettingIssue[] }).issues;
        setIssues(issuesByPath(list));
        if (list[0]?.path) goToPath(list[0].path);
        message.error(`有 ${list.length} 项不合法，看字段下面的提示`);
      } else {
        message.error(`保存失败：${errorMessage(err)}`);
      }
      return false;
    } finally {
      setBusy(false);
    }
  };
  const save = () => draft && saveDoc(draft);

  // 切换存储后端：只改这一项并立即保存；没保存的改动先处理掉（按钮已禁用）
  const switchBackend = async (backend: StorageBackend): Promise<boolean> => {
    if (!draft || dirty.length > 0) return false;
    const next = setPath(draft, 'storage.backend', backend);
    return saveDoc(next);
  };

  const testChannel = async (channel: 'email' | 'dingtalk' | 'wecom') => {
    if (!draft || !canEdit) return;
    setTestingChannel(channel);
    try {
      const result = await testNotificationChannel(draft.notifications, channel, channel === 'email' ? testRecipient.trim() : undefined);
      if (result.ok) message.success(`连接成功，用时 ${result.latencyMs} ms`);
      else message.error(result.error ?? '连接测试失败');
    } catch (err) {
      message.error(`连接测试失败：${errorMessage(err)}`);
    } finally {
      setTestingChannel(null);
    }
  };

  const tab = SETTINGS_TABS.find((t) => t.slug === slug)!;
  const sectionCount = dirty.length;

  return (
    <>
      <main className="flex-1 overflow-auto p-6 pb-24">
        <div className="max-w-[1120px] mx-auto flex flex-col gap-6">
          <div>
            <h1 className="text-xl font-semibold text-text mb-1">系统设置</h1>
            <p className="text-sm text-text-3 mb-4">
              {out.data?.updatedAt && out.data.updatedBy ? `上次 ${out.data.updatedBy.name} ${relativeTime(out.data.updatedAt)}改的 · 版本 ${out.data.version}` : '还没改过，用的都是默认值'}
              {!canEdit && ' · 只有所有者能改'}
            </p>
          </div>
          <div className="mt-settings-layout">
            <SettingsNavigation active={slug} items={SETTINGS_TABS.map((t) => ({
              key: t.slug,
              label: t.label,
              to: `/settings/${t.slug}`,
              invalid: Object.keys(issues).some((path) => settingsSlugForPath(path) === t.slug),
            }))} />
            <section className="min-w-0 flex flex-col gap-5">
          {out.error ? (
            <LoadError message={out.error} onRetry={() => void out.reload()} />
          ) : !out.data || !draft ? (
            <Loading />
          ) : (
            <>
              <p className="text-sm text-text-3">{tab.description}</p>
              {(conflict !== null || stale !== null) && (
                <Alert type="warning" showIcon message={`服务器上的设置已经是版本 ${conflict ?? stale}（你开始改的时候是 ${out.data.version}）`} description="你的改动还在；再点保存会以你的为准，不想覆盖就点「放弃」。" />
              )}
              {slug === 'general' && <RuntimeCard runtime={out.data.runtime} smtp={out.data.doc.notifications.smtp.enabled} />}
              {slug === 'audit' && <AuditPanel />}
              <SettingsForm sections={SECTIONS[slug]} draft={draft} secrets={out.data.secrets} issues={issues} readOnly={!canEdit || out.loading} onChange={change} />
              {slug === 'notifications' && (
                <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3" data-notification-test>
                  <div>
                    <h3 className="text-sm font-medium text-text">测试连接</h3>
                    <p className="text-xs text-text-3 mt-1">使用当前草稿配置发送一条测试消息；未保存的密钥也会用于本次测试。</p>
                  </div>
                  <div className="flex flex-col sm:flex-row gap-2">
                    <Input aria-label="测试邮件收件地址" type="email" value={testRecipient} onChange={(e) => setTestRecipient(e.target.value)} placeholder="测试邮件收件地址" disabled={!canEdit || testingChannel !== null} />
                    <Button disabled={!canEdit || !draft.notifications.smtp.enabled || !testRecipient.trim() || testingChannel !== null} loading={testingChannel === 'email'} onClick={() => void testChannel('email')}>测试邮件</Button>
                    <Button disabled={!canEdit || !draft.notifications.dingtalk.enabled || testingChannel !== null} loading={testingChannel === 'dingtalk'} onClick={() => void testChannel('dingtalk')}>测试钉钉</Button>
                    <Button disabled={!canEdit || !draft.notifications.wecom.enabled || testingChannel !== null} loading={testingChannel === 'wecom'} onClick={() => void testChannel('wecom')}>测试企业微信</Button>
                  </div>
                </section>
              )}
              {slug === 'storage' && <StorageTestCard draft={draft} activeStorage={out.data.activeStorage} canEdit={canEdit} dirty={dirty.length > 0} />}
              {slug === 'storage' && <StorageMigrateCard out={out.data} canEdit={canEdit && !out.loading} dirty={dirty.length > 0 || busy} onSwitch={switchBackend} />}
              {slug === 'general' && <RecentCard recent={out.data.recent} />}
            </>
          )}
            </section>
          </div>
        </div>
      </main>
      {canEdit && sectionCount > 0 && (
        <div className="sticky bottom-0 shrink-0 border-t border-border bg-panel/95 backdrop-blur px-6 py-3" data-settings-savebar>
          <div className="max-w-[1120px] mx-auto flex items-center justify-between gap-4">
            <span className="text-sm text-text-2">
              有 <b className="text-text">{sectionCount}</b> 处改动还没保存
            </span>
            <div className="flex gap-2">
              <Dropdown trigger={['click']} menu={{ items: dirty.map((path) => ({ key: path, label: path })),
                onClick: ({ key }) => goToPath(key) }}>
                <Button>查看改动</Button>
              </Dropdown>
              <Button onClick={discard} disabled={busy}>
                放弃
              </Button>
              <Button type="primary" loading={busy} onClick={() => void save()} data-settings-save>
                保存
              </Button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

function Row({ k, v }: { k: string; v: React.ReactNode }) {
  return (
    <div className="flex gap-3 text-sm">
      <span className="w-32 shrink-0 text-text-3">{k}</span>
      <span className="text-text break-all">{v}</span>
    </div>
  );
}

/** 启动信息：环境变量来的，改了要重启（合同 API-M9 §2.1） */
function RuntimeCard({ runtime, smtp }: { runtime: RuntimeInfo; smtp: boolean }) {
  return (
    <details className="rounded-xl border border-border bg-panel p-4" data-settings-runtime>
      <summary className="text-sm font-semibold text-text cursor-pointer">运行信息</summary>
      <div className="flex flex-col gap-2 mt-3">
      <p className="text-xs text-text-3">这些来自环境变量，改了要重启才生效。</p>
      <Row k="版本" v={runtime.git ? `${runtime.version} (${runtime.git.slice(0, 7)})` : runtime.version} />
      <Row k="监听" v={runtime.bind} />
      <Row k="实例数" v={runtime.instances} />
      <Row k="连接池上限" v={`meta ${runtime.poolMax.meta} · data ${runtime.poolMax.data} · ddl ${runtime.poolMax.ddl}`} />
      <Row k="前端目录" v={runtime.webDir ?? '不托管前端'} />
      <Row k="日志" v={`${runtime.logFormat}${runtime.accessLog ? ' · 带访问日志' : ''}`} />
      {runtime.reportPdfIssue !== undefined && (
        <Row k="日报 PDF" v={runtime.reportPdfIssue ?? '启动时日报 PDF 试渲染通过，生成结果见日报记录'} />
      )}
      <Row k="邮件通知" v={smtp ? '已启用 SMTP，可在通知设置中测试' : 'SMTP 未启用，请在通知设置中配置'} />
      {runtime.reportOriginSet !== undefined && (
        <Row k="日报邮件" v={!runtime.reportOriginSet ? '请将 MT_REPORT_ORIGIN 设为 HTTPS 站点根地址' : smtp ? '已配置站点与 SMTP，订阅账号需有邮箱' : '已配置站点，需启用 SMTP'} />
      )}
      {runtime.pushConfigured !== undefined && (
        <Row k="浏览器推送" v={runtime.pushConfigured ? '已配置，需用户允许通知' : '请检查 MT_PUSH_PKCS8 和 MT_PUSH_CONTACT'} />
      )}
      <Row k="根密钥" v={runtime.modelKeySet ? '已设置（MT_MODEL_SECRET_KEY）' : '没设置：存不了密钥类设置（S3 密钥、LDAP 密码）'} />
      </div>
    </details>
  );
}

/** 最近改了什么：只有路径，没有值 */
function RecentCard({ recent }: { recent: SettingLogItem[] }) {
  return (
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-2" data-settings-recent>
      <h3 className="text-sm font-medium text-text">最近的修改</h3>
      {recent.length === 0 && <p className="text-xs text-text-3">还没有记录。</p>}
      <ul className="flex flex-col gap-2">
        {recent.map((r) => (
          <li key={r.version} className="text-xs text-text-2 flex flex-col gap-0.5" data-setting-log={r.version}>
            <span>
              <span className="text-text">版本 {r.version}</span> · {r.updatedBy ? '有人' : '首次导入'} · {relativeTime(r.createdAt)}
            </span>
            <span className="text-text-3 break-all">{r.changedPaths.length > 0 ? r.changedPaths.join('、') : '（没记下改了什么）'}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
