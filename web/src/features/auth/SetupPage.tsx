import { useEffect, useState, type FormEvent } from 'react';
import { Link, Navigate, useNavigate } from 'react-router';
import { Alert, Button, Input } from 'antd';
import { getAuthStatus, setupAccount } from '@/api/auth';
import { ApiError } from '@/api/client';
import { AuthShell } from './AuthShell';
import { useAuthStore } from '@/store/auth';

/** 首次打开安装：给默认账号设置邮箱、名字、密码。只能做一次，做过之后就是普通登录页 */
export function SetupPage() {
  const navigate = useNavigate();
  const me = useAuthStore((s) => s.me);
  const setMe = useAuthStore((s) => s.setMe);
  const [email, setEmail] = useState('');
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getAuthStatus()
      .then((s) => setClosed(!s.setupRequired))
      .catch(() => undefined);
  }, []);

  if (me) return <Navigate to="/" replace />;
  if (closed) {
    return (
      <AuthShell title="已经设置过了" description="这个 mtable 已经设置过账号，直接登录就行。" footer={<Link to="/login">去登录</Link>}>
        <Button type="primary" onClick={() => navigate('/login')}>
          去登录
        </Button>
      </AuthShell>
    );
  }

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setError(null);
    if (password !== confirm) {
      setError('两次输入的密码不一样');
      return;
    }
    setBusy(true);
    try {
      setMe(await setupAccount({ email: email.trim(), name: name.trim(), password }));
      navigate('/', { replace: true });
    } catch (err) {
      if (err instanceof ApiError && err.code === 'SETUP_CLOSED') setClosed(true);
      else setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <AuthShell title="欢迎使用 mtable" description="第一次打开，先给这个安装设一个管理员账号（之后可以在「账号设置」里改）。">
      <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3" data-setup-form>
        {error && <Alert type="error" showIcon message={error} data-setup-error />}
        <label className="flex flex-col gap-1 text-sm text-text-2">
          邮箱
          <Input type="email" autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} disabled={busy} autoFocus data-setup-email />
        </label>
        <label className="flex flex-col gap-1 text-sm text-text-2">
          名字
          <Input value={name} onChange={(e) => setName(e.target.value)} disabled={busy} maxLength={50} autoComplete="nickname" data-setup-name />
        </label>
        <label className="flex flex-col gap-1 text-sm text-text-2">
          密码
          <Input type="password" autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} data-setup-password />
        </label>
        <label className="flex flex-col gap-1 text-sm text-text-2">
          再输一次密码
          <Input type="password" autoComplete="new-password" value={confirm} onChange={(e) => setConfirm(e.target.value)} disabled={busy} data-setup-confirm />
        </label>
        <Button type="primary" htmlType="submit" loading={busy} className="mt-1">
          设置并进入
        </Button>
      </form>
    </AuthShell>
  );
}
