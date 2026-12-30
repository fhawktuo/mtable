import { useEffect, useState, type FormEvent } from 'react';
import { Link, useNavigate, useParams } from 'react-router';
import { Alert, Button, Input } from 'antd';
import { acceptInvite, getInvite, type InviteInfo } from '@/api';
import { ROLE_LABEL } from '@/api/auth';
import { ApiError } from '@/api/client';
import { Loading } from '@/components/LoadState';
import { AuthShell } from '@/features/auth/AuthShell';
import { LogoutButton } from '@/features/auth/LogoutButton';
import { useAuthStore } from '@/store/auth';
import { inviteWho } from './membersModel';

/**
 * 公开的邀请页 /invite/:token（合同 API-M4 §2.2）。
 * 没登录 → 填资料新建账号并加入；已登录 → 以当前身份加入（已经有账号的人走这条路）。
 */
export function InvitePage() {
  const { token = '' } = useParams();
  const navigate = useNavigate();
  const me = useAuthStore((s) => s.me);
  const ready = useAuthStore((s) => s.ready);
  const bootstrap = useAuthStore((s) => s.bootstrap);
  const setMe = useAuthStore((s) => s.setMe);
  const [info, setInfo] = useState<InviteInfo | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!ready) void bootstrap();
  }, [ready, bootstrap]);

  useEffect(() => {
    setInfo(null);
    setUnavailable(false);
    getInvite(token)
      .then((i) => {
        setInfo(i);
        setEmail(i.email ?? '');
      })
      .catch((err) => {
        if (err instanceof ApiError && err.status === 404) setUnavailable(true);
        else setError((err as Error).message);
      });
  }, [token]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      setMe(await acceptInvite(token, { name: name.trim(), email: email.trim(), password }));
      navigate('/', { replace: true });
    } catch (err) {
      setError(err instanceof ApiError && err.code === 'ACCOUNT_EXISTS' ? '这个邮箱已经有账号了。先登录，再打开一次这个链接就能加入。' : (err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const join = async () => {
    setBusy(true);
    setError(null);
    try {
      setMe(await acceptInvite(token));
      navigate('/', { replace: true });
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  if (unavailable) {
    return (
      <AuthShell title="这条邀请链接用不了" description="链接不存在、已经用过或者过期了。找管理员再要一条。" footer={<Link to="/login">去登录</Link>}>
        <Button type="primary" onClick={() => navigate('/login')}>
          去登录
        </Button>
      </AuthShell>
    );
  }
  if (!info) {
    return (
      <AuthShell title="加入空间">
        {error ? <Alert type="error" showIcon message={error} /> : <Loading />}
      </AuthShell>
    );
  }

  const signedIn = Boolean(me);
  return (
    <AuthShell
      title={`加入「${info.workspaceName}」`}
      description={
        <>
          你被邀请以「<span className="text-text">{ROLE_LABEL[info.role]}</span>」的身份加入
          {info.email && (
            <>
              ，这条链接只给 <span className="text-text">{inviteWho(info.email)}</span> 用
            </>
          )}
          。
        </>
      }
      footer={signedIn ? <LogoutButton /> : undefined}
    >
      {signedIn ? (
        <div className="flex flex-col gap-3" data-invite-join>
          {error && <Alert type="error" showIcon message={error} />}
          <p className="text-sm text-text-2">
            当前登录：<span className="text-text">{me?.user.name}</span>
            {me?.user.email && <span className="text-text-3">（{me.user.email}）</span>}
          </p>
          <Button type="primary" loading={busy} onClick={() => void join()} data-invite-join-button>
            以这个账号加入
          </Button>
          <p className="text-xs text-text-3">不是这个账号？先退出登录，再打开一次链接。</p>
        </div>
      ) : (
        <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3" data-invite-form>
          {error && <Alert type="error" showIcon message={error} action={error.includes('先登录') ? <Link to={`/login?redirect=${encodeURIComponent('/invite/' + token)}`}>去登录</Link> : undefined} data-invite-error />}
          <label className="flex flex-col gap-1 text-sm text-text-2">
            名字
            <Input value={name} onChange={(e) => setName(e.target.value)} disabled={busy} maxLength={50} autoComplete="nickname" autoFocus data-invite-name />
          </label>
          <label className="flex flex-col gap-1 text-sm text-text-2">
            邮箱（登录用）
            <Input type="email" value={email} onChange={(e) => setEmail(e.target.value)} disabled={busy || Boolean(info.email)} autoComplete="username" data-invite-email />
          </label>
          <label className="flex flex-col gap-1 text-sm text-text-2">
            密码
            <Input type="password" autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} data-invite-password />
          </label>
          <Button type="primary" htmlType="submit" loading={busy} className="mt-1">
            加入
          </Button>
        </form>
      )}
    </AuthShell>
  );
}
