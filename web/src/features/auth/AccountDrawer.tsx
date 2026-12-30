import { useCallback, useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { useNavigate } from 'react-router';
import { Alert, App, Button, Drawer, Input, Select, Tabs, Tag } from 'antd';
import { CopyOutlined, PlusOutlined } from '@ant-design/icons';
import { clearDiag, diagEntries, diagText, subscribeDiag, type DiagEntry } from '@/shared/diag';
import {
  changePassword,
  createToken,
  listSessions,
  listTokens,
  patchMe,
  revokeSession,
  revokeToken,
  ROLE_LABEL,
  type ApiToken,
  type SessionInfo,
} from '@/api/auth';
import { ApiError, errorMessage } from '@/api/client';
import { LoadError, Loading } from '@/components/LoadState';
import { useAuthStore } from '@/store/auth';
import { relativeTime } from '@/features/notification/notificationModel';
import { expiryLabel, DEFAULT_TOKEN_LIFE_DAYS, scopeLabel, TOKEN_LIFE_DAYS, tokenExpiry } from './authModel';
import { Avatar } from './AccountMenu';

/** 账号设置：资料 / 密码 / 登录会话 / 个人令牌（合同 §1）/ 诊断（前端日志缓冲） */
export function AccountDrawer({ open, onClose }: { open: boolean; onClose: () => void }) {
  // 记着当前页签：会话 / 令牌列表每次切回来都重取（页签不卸载，光靠挂载时取一次会看到旧数据）
  const [tab, setTab] = useState('profile');
  return (
    <Drawer title="账号设置" size="min(480px, 100vw)" open={open} onClose={onClose} destroyOnHidden className="mt-account-drawer">
      {open && (
        <Tabs
          activeKey={tab}
          onChange={setTab}
          items={[
            { key: 'profile', label: '资料', children: <ProfileTab /> },
            { key: 'password', label: '密码', children: <PasswordTab /> },
            { key: 'sessions', label: '登录会话', children: <SessionsTab active={tab === 'sessions'} onSelfRevoked={onClose} /> },
            { key: 'tokens', label: '个人令牌', children: <TokensTab active={tab === 'tokens'} /> },
            { key: 'diag', label: '诊断', children: <DiagTab active={tab === 'diag'} /> },
          ]}
        />
      )}
    </Drawer>
  );
}

/** 接口按字段报的错（details.field）：currentPassword 对不上时给一句人话 */
function fieldOf(err: unknown): string | undefined {
  if (!(err instanceof ApiError) || typeof err.details !== 'object' || err.details === null) return undefined;
  const field = (err.details as { field?: unknown }).field;
  return typeof field === 'string' ? field : undefined;
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="flex flex-col gap-1 text-sm text-text-2">
      {label}
      {children}
    </label>
  );
}

function ProfileTab() {
  const { message } = App.useApp();
  const me = useAuthStore((s) => s.me);
  const setMe = useAuthStore((s) => s.setMe);
  const [name, setName] = useState(me?.user.name ?? '');
  const [email, setEmail] = useState(me?.user.email ?? '');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!me) return null;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setMe(await patchMe({ name: name.trim(), email: email.trim() }));
      message.success('已保存');
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3 pt-2" data-account-profile>
      <div className="flex items-center gap-3">
        <Avatar name={me.user.name} email={me.user.email} size={40} />
        <div className="min-w-0">
          <div className="text-text font-medium">{me.user.name}</div>
          <div className="text-xs text-text-3">
            {me.workspace ? `${me.workspace.name} · ${ROLE_LABEL[me.workspace.role]}` : '不在任何空间里'}
          </div>
        </div>
      </div>
      {error && <Alert type="error" showIcon message={error} />}
      <Field label="名字">
        <Input value={name} onChange={(e) => setName(e.target.value)} maxLength={50} autoComplete="nickname" disabled={busy} />
      </Field>
      <Field label="邮箱（登录用）">
        <Input type="email" value={email} onChange={(e) => setEmail(e.target.value)} disabled={busy} />
      </Field>
      <div>
        <Button type="primary" htmlType="submit" loading={busy}>
          保存
        </Button>
      </div>
    </form>
  );
}

function PasswordTab() {
  const { message } = App.useApp();
  // 密码在目录里的账号本地改不了（合同 API-M6 §2.4）：接口会回 409 LDAP_MANAGED，
  // 但没必要让人白填一遍，直接把话说明白
  const me = useAuthStore((s) => s.me);
  const ldapManaged = me?.user.source === 'ldap';
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (next !== confirm) {
      setError('两次输入的新密码不一样');
      return;
    }
    setBusy(true);
    try {
      await changePassword(current, next);
      setCurrent('');
      setNext('');
      setConfirm('');
      message.success('密码已更新，其它设备上的登录已退出');
    } catch (err) {
      setError(fieldOf(err) === 'currentPassword' ? '当前密码不对' : errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  if (ldapManaged) {
    return (
      <Alert
        type="info"
        showIcon
        data-account-password-ldap
        message="密码由目录管理"
        description="这个账号用目录（LDAP）的账号登录，改密码请到目录里改；这里不用填。"
      />
    );
  }

  return (
    <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3 pt-2" data-account-password>
      <p className="text-sm text-text-3">改完后其它设备上的登录会被退出，这台保持登录。</p>
      {error && <Alert type="error" showIcon message={error} />}
      <Field label="当前密码">
        <Input type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} disabled={busy} />
      </Field>
      <Field label="新密码（至少 8 位）">
        <Input type="password" autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} disabled={busy} />
      </Field>
      <Field label="再输一次新密码">
        <Input type="password" autoComplete="new-password" value={confirm} onChange={(e) => setConfirm(e.target.value)} disabled={busy} />
      </Field>
      <div>
        <Button type="primary" htmlType="submit" loading={busy}>
          更新密码
        </Button>
      </div>
    </form>
  );
}

function SessionsTab({ active, onSelfRevoked }: { active: boolean; onSelfRevoked: () => void }) {
  const { message } = App.useApp();
  const navigate = useNavigate();
  const logout = useAuthStore((s) => s.logout);
  const [items, setItems] = useState<SessionInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setItems((await listSessions()).items);
    } catch (err) {
      setError(errorMessage(err));
    }
  }, []);
  useEffect(() => {
    if (active) void load();
  }, [active, load]);

  const revoke = async (s: SessionInfo) => {
    try {
      if (s.current) {
        // 把自己踢下线 = 退出登录
        await logout();
        navigate('/login', { replace: true });
        onSelfRevoked();
        return;
      }
      await revokeSession(s.id);
      setItems((prev) => prev?.filter((x) => x.id !== s.id) ?? null);
      message.success('已让那台设备下线');
    } catch (err) {
      message.error(`操作失败：${errorMessage(err)}`);
    }
  };

  if (error) return <LoadError message={error} onRetry={() => void load()} />;
  if (!items) return <Loading />;
  return (
    <div className="flex flex-col gap-2 pt-2" data-account-sessions>
      {items.length === 0 && <div className="text-sm text-text-3">没有其它登录。</div>}
      {items.map((s) => (
        <div key={s.id} className="rounded-lg border border-border px-3 py-2 flex items-start justify-between gap-3" data-session={s.id} data-current={s.current ? 'true' : undefined}>
          <div className="min-w-0 text-sm">
            <div className="flex items-center gap-2">
              {s.current ? <Tag color="blue">当前这台</Tag> : null}
              <span className="text-text truncate">{describeAgent(s.userAgent)}</span>
            </div>
            <div className="text-xs text-text-3 mt-0.5">
              {s.ip ? `${s.ip} · ` : ''}登录于 {relativeTime(s.createdAt)} · 最近活动 {relativeTime(s.lastSeenAt)}
            </div>
            <div className="text-xs text-text-4 mt-0.5">闲置到 {expiryLabel(s.expiresAt).text} 自动退出</div>
          </div>
          <Button size="small" danger={!s.current} onClick={() => void revoke(s)}>
            {s.current ? '退出登录' : '下线'}
          </Button>
        </div>
      ))}
    </div>
  );
}

function TokensTab({ active }: { active: boolean }) {
  const { message } = App.useApp();
  const [items, setItems] = useState<ApiToken[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<ApiToken | null>(null);
  const [name, setName] = useState('');
  const [write, setWrite] = useState(false);
  const [days, setDays] = useState<number>(DEFAULT_TOKEN_LIFE_DAYS);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    setError(null);
    try {
      setItems((await listTokens()).items);
    } catch (err) {
      setError(errorMessage(err));
    }
  }, []);
  useEffect(() => {
    if (active) void load();
  }, [active, load]);

  const create = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const t = await createToken({ name: name.trim(), scopes: write ? ['read', 'write'] : ['read'], expiresAt: tokenExpiry(days) });
      setCreated(t);
      setName('');
      await load();
    } catch (err) {
      message.error(`创建失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (t: ApiToken) => {
    try {
      await revokeToken(t.id);
      if (created?.id === t.id) setCreated(null);
      setItems((prev) => prev?.filter((x) => x.id !== t.id) ?? null);
      message.success('已删除');
    } catch (err) {
      message.error(`删除失败：${errorMessage(err)}`);
    }
  };

  if (error) return <LoadError message={error} onRetry={() => void load()} />;
  if (!items) return <Loading />;
  return (
    <div className="flex flex-col gap-4 pt-2" data-account-tokens>
      {created?.token && (
        <Alert
          type="success"
          showIcon
          data-token-created
          message="令牌已创建，只显示这一次"
          description={
            <div className="flex items-center gap-2">
              <code className="font-mono text-xs break-all select-all">{created.token}</code>
              <Button
                size="small"
                icon={<CopyOutlined />}
                onClick={() => {
                  void navigator.clipboard?.writeText(created.token ?? '');
                  message.success('已复制');
                }}
              />
            </div>
          }
        />
      )}
      <div className="flex flex-col gap-2">
        {items.length === 0 && <div className="text-sm text-text-3">还没有令牌。</div>}
        {items.map((t) => (
          <div key={t.id} className="rounded-lg border border-border px-3 py-2 flex items-start justify-between gap-3" data-token={t.id}>
            <div className="min-w-0 text-sm">
              <div className="text-text truncate">
                {t.name} <Tag>{scopeLabel(t.scopes)}</Tag>
              </div>
              <div className="text-xs text-text-3 mt-0.5">
                {expiryLabel(t.expiresAt).text} 到期 · {t.lastUsedAt ? `最近使用 ${relativeTime(t.lastUsedAt)}` : '还没用过'}
              </div>
            </div>
            <Button size="small" danger onClick={() => void remove(t)}>
              删除
            </Button>
          </div>
        ))}
      </div>
      <form onSubmit={(e) => void create(e)} className="rounded-lg bg-panel-2 border border-border p-3 flex flex-col gap-2">
        <div className="text-sm text-text font-medium">新建令牌</div>
        <p className="text-xs text-text-3">给脚本或别的程序调接口用（请求头 Authorization: Bearer mt_…）。令牌最多有编辑者权限，管理账号的接口不认它。</p>
        <div className="flex gap-2">
          <Input placeholder="名字，例如「记账脚本」" value={name} onChange={(e) => setName(e.target.value)} maxLength={50} disabled={busy} data-token-name />
          <Select<('read' | 'write') | undefined>
            value={write ? 'write' : 'read'}
            onChange={(v) => setWrite(v === 'write')}
            disabled={busy}
            style={{ width: 96 }}
            options={[
              { value: 'read', label: '只读' },
              { value: 'write', label: '读写' },
            ]}
          />
          <Select<number | undefined>
            value={days}
            onChange={(v) => setDays(v ?? DEFAULT_TOKEN_LIFE_DAYS)}
            disabled={busy}
            style={{ width: 116 }}
            options={TOKEN_LIFE_DAYS.map((d) => ({ value: d, label: d === 365 ? '1 年' : `${d} 天` }))}
          />
        </div>
        <div>
          <Button type="primary" htmlType="submit" loading={busy} icon={<PlusOutlined />}>
            创建
          </Button>
        </div>
      </form>
    </div>
  );
}

const LEVEL_COLOR: Record<DiagEntry['level'], string> = { info: 'default', warn: 'orange', error: 'red' };

/** 前端诊断（方案 §4.3）：接口失败、未捕获异常都在这个缓冲里；只在本机内存，不上报。
 *  报问题时点「复制」把整段贴给管理员——接口失败带请求 ID，能对上服务端日志。 */
function DiagTab({ active }: { active: boolean }) {
  const { message } = App.useApp();
  const [items, setItems] = useState<readonly DiagEntry[]>(diagEntries());
  useEffect(() => {
    if (!active) return;
    setItems(diagEntries());
    return subscribeDiag(() => setItems(diagEntries()));
  }, [active]);

  const copy = () => {
    void navigator.clipboard?.writeText(diagText(items));
    message.success('已复制');
  };

  return (
    <div className="flex flex-col gap-2 pt-2" data-account-diag>
      <p className="text-xs text-text-3">
        这台浏览器最近的接口失败和脚本错误（最多 200 条，刷新页面清空，不上报服务器）。接口失败后面的请求 ID 可以在服务端日志里找到对应记录。
      </p>
      <div className="flex gap-2">
        <Button size="small" icon={<CopyOutlined />} onClick={copy} disabled={items.length === 0} data-diag-copy>
          复制全部
        </Button>
        <Button size="small" onClick={() => clearDiag()} disabled={items.length === 0} data-diag-clear>
          清空
        </Button>
        <span className="text-xs text-text-3 leading-6">{items.length} 条</span>
      </div>
      <ul className="flex flex-col gap-1 max-h-80 overflow-auto text-xs font-mono" data-diag-list>
        {items.length === 0 && <li className="text-text-3 font-sans">还没有记录。</li>}
        {[...items].reverse().map((e) => (
          <li key={e.seq} className="flex items-start gap-2 rounded bg-panel-2 border border-border px-2 py-1" data-diag-level={e.level}>
            <Tag color={LEVEL_COLOR[e.level]} className="m-0 shrink-0">
              {e.level}
            </Tag>
            <span className="min-w-0 flex-1 break-all text-text">
              {e.message}
              {e.requestId && <span className="text-text-3"> · {e.requestId}</span>}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** 浏览器的 UA 串里挑出浏览器和系统；认不出来就说「未知设备」 */
export function describeAgent(ua: string | null): string {
  if (!ua) return '未知设备';
  const browser = /Edg\//.test(ua) ? 'Edge' : /Chrome\//.test(ua) ? 'Chrome' : /Firefox\//.test(ua) ? 'Firefox' : /Safari\//.test(ua) ? 'Safari' : '浏览器';
  const os = /Windows/.test(ua) ? 'Windows' : /Mac OS X/.test(ua) ? 'macOS' : /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Linux/.test(ua) ? 'Linux' : '';
  return os ? `${browser} · ${os}` : browser;
}
