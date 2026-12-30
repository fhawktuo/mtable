import { useEffect, useState, type FormEvent } from 'react';
import { Link, Navigate, useLocation, useNavigate, useSearchParams } from 'react-router';
import { Alert, Button, Input } from 'antd';
import { getAuthStatus, login, type LdapStatus } from '@/api/auth';
import { ApiError } from '@/api/client';
import { redirectAfterLogin, safeRedirect } from './authFlow';
import { AuthShell } from './AuthShell';
import { useAuthStore } from '@/store/auth';

export function LoginPage() {
  const navigate = useNavigate();
  const location = useLocation();
  // ?redirect= 是给公开页面用的（例如邀请链接：已有账号的人先登录再回去加入）
  const [searchParams] = useSearchParams();
  const me = useAuthStore((s) => s.me);
  const setMe = useAuthStore((s) => s.setMe);
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ldap, setLdap] = useState<LdapStatus | null>(null);
  const from = (location.state as { from?: string } | null)?.from ?? safeRedirect(searchParams.get('redirect'));

  // 这个安装还没设置过账号（第一次打开）：直接去首次设置。
  // 顺带看看有没有接目录登录：接了就把「邮箱」改成「账号或邮箱」并显示提示语（合同 API-M6 §2.3）
  useEffect(() => {
    getAuthStatus()
      .then((s) => {
        if (s.setupRequired) navigate('/setup', { replace: true, state: location.state });
        setLdap(s.ldap?.enabled ? s.ldap : null);
      })
      .catch(() => undefined);
  }, [navigate, location.state]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const next = await login(email.trim(), password);
      setMe(next);
      navigate(redirectAfterLogin(next, from), { replace: true });
    } catch (err) {
      setError(
        err instanceof ApiError && err.code === 'INVALID_CREDENTIALS'
          ? ldap
            ? '账号或密码不对'
            : '邮箱或密码不对'
          : (err as Error).message,
      );
    } finally {
      setBusy(false);
    }
  };

  if (me) return <Navigate to={redirectAfterLogin(me, from)} replace />;

  return (
    <AuthShell
      title="登录"
      description={ldap ? '用目录账号或邮箱登录 mtable' : '用你的邮箱登录 mtable'}
      footer={
        <span>
          第一次用、还没设置过账号？<Link to="/setup">去设置</Link>
        </span>
      }
    >
      <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3" data-login-form data-login-ldap={ldap ? '1' : '0'}>
        {error && <Alert type="error" showIcon message={error} data-login-error />}
        {ldap && (
          <p className="text-sm text-text-3" data-login-hint>
            {ldap.hint || '用目录账号登录'}
          </p>
        )}
        <label className="flex flex-col gap-1 text-sm text-text-2">
          {ldap ? '账号或邮箱' : '邮箱'}
          <Input type={ldap ? 'text' : 'email'} autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} disabled={busy} autoFocus data-login-email />
        </label>
        <label className="flex flex-col gap-1 text-sm text-text-2">
          密码
          <Input type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} data-login-password />
        </label>
        <Button type="primary" htmlType="submit" loading={busy} className="mt-1">
          登录
        </Button>
      </form>
    </AuthShell>
  );
}
