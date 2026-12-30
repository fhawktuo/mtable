import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useParams } from 'react-router';
import { CheckCircleFilled, ClockCircleOutlined, FrownOutlined } from '@ant-design/icons';
import { Button } from 'antd';
import type { CellValue } from '@/api/types';
import type { FormPublic } from '@/api/types-m2-views';
import { ApiError, errorMessage } from '@/api/client';
import { getPublicForm, submitPublicForm } from '@/api/views';
import { FormShell } from '@/features/formView/FormShell';
import { cascadeChange } from '@/features/link/linkCascade';
import { REDIRECT_COUNTDOWN_S, formStatus, redirectHostOf, safeRedirectTarget, shellFieldsOfPublic, submitDataOf, validateRequired, type FormStatus } from '@/features/formView/formModel';

/**
 * 公开表单页（交互稿 p04 / p16）：路由 /f/:token，不进主框架（没有 Rail / Sidebar / 登录态）。
 * 加载 → 填写 → 成功；表单关闭 / 过期显示「已停收」，token 无效显示「表单不存在或链接已撤销」。
 * X2：配了跳转的成功页显示目标域并倒计时，填写人可以取消；提交失败 / 已停收绝不跳转。
 * 品牌图（logo / 横幅）经表单 token 的公开端点取，与搭建器预览共用 FormShell。
 */
export function PublicFormPage() {
  const { token = '' } = useParams();
  const [state, setState] = useState<{ pub: FormPublic; status: FormStatus } | null>(null);
  const [error, setError] = useState<{ notFound: boolean; message: string } | null>(null);
  const [values, setValues] = useState<Record<string, CellValue>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [done, setDone] = useState(false);
  // X2 成功页跳转：目标只信站内路径或 https，倒计时期间可取消
  const redirectTarget = state ? safeRedirectTarget(state.pub.redirectUrl) : null;
  const [redirecting, setRedirecting] = useState(false);
  const [count, setCount] = useState(0);
  const topRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!done || !redirecting || !redirectTarget) return;
    if (count <= 0) {
      window.location.assign(redirectTarget);
      return;
    }
    const timer = setTimeout(() => setCount((c) => c - 1), 1000);
    return () => clearTimeout(timer);
  }, [done, redirecting, count, redirectTarget]);

  useEffect(() => {
    if (!token) {
      setError({ notFound: true, message: '表单不存在或链接已撤销' });
      return;
    }
    const ctrl = new AbortController();
    setError(null);
    getPublicForm(token, ctrl.signal)
      .then((pub) => setState({ pub, status: formStatus(pub) }))
      .catch((err: unknown) => {
        if (ctrl.signal.aborted) return;
        if (ApiError.is(err) && err.status === 404) setError({ notFound: true, message: '表单不存在或链接已撤销' });
        else setError({ notFound: false, message: errorMessage(err) });
      });
    return () => ctrl.abort();
  }, [token]);

  const submit = async () => {
    if (!state) return;
    const items = shellFieldsOfPublic(state.pub, token);
    const errs = validateRequired(items, values);
    setFormError(null);
    if (Object.keys(errs).length > 0) {
      setErrors(errs);
      const first = items.find((i) => errs[i.field.id]);
      document.getElementById(`pub-${first?.field.id ?? ''}`)?.scrollIntoView({ block: 'center', behavior: 'smooth' });
      return;
    }
    setErrors({});
    setSubmitting(true);
    try {
      await submitPublicForm(token, submitDataOf(items, values));
      setDone(true);
      if (redirectTarget) {
        setCount(REDIRECT_COUNTDOWN_S);
        setRedirecting(true);
      }
      window.scrollTo({ top: 0 });
    } catch (err) {
      if (ApiError.is(err) && err.code === 'FORM_CLOSED') {
        setState({ ...state, status: 'closed' });
      } else if (ApiError.is(err) && typeof err.details === 'object' && err.details !== null && 'field' in err.details) {
        // 合同：400 / 422 的 details.field 形如 data.<fieldId>，落到对应字段下面
        const fieldPath = String((err.details as { field?: unknown }).field ?? '');
        const fieldId = fieldPath.startsWith('data.') ? fieldPath.slice(5) : '';
        if (fieldId) setErrors({ [fieldId]: err.message });
        else setFormError(err.message);
      } else {
        setFormError(errorMessage(err));
      }
    } finally {
      setSubmitting(false);
    }
  };

  const reset = () => {
    setValues({});
    setErrors({});
    setFormError(null);
    setDone(false);
    setRedirecting(false);
    setCount(0);
    topRef.current?.scrollIntoView({ block: 'start' });
  };

  return (
    <div className="min-h-screen bg-bg flex flex-col text-text" data-public-form>
      <main className="flex-1 flex justify-center px-4 py-6 sm:py-10">
        <div ref={topRef} className="w-full max-w-[640px]">
          {error ? (
            <NoticeCard
              kind="error"
              icon={<FrownOutlined />}
              title={error.notFound ? '表单不存在或链接已撤销' : '表单加载失败'}
              text={error.notFound ? '链接可能写错了，或者已经被主人撤销。' : error.message}
            />
          ) : !state ? (
            <NoticeCard icon={<span className="animate-pulse">…</span>} title="加载中…" />
          ) : state.status !== 'open' ? (
            <NoticeCard
              kind="closed"
              icon={<ClockCircleOutlined />}
              title="已停收"
              text={state.status === 'expired' ? '这张表单已经过了截止时间，不再接收新的提交。' : '这张表单已停止接收新的提交。'}
            />
          ) : done ? (
            <div className="bg-panel rounded-xl shadow-card p-6 sm:p-8 flex flex-col items-center text-center" data-form-success>
              <span className="size-14 rounded-full bg-success-weak flex items-center justify-center"><CheckCircleFilled className="text-3xl text-success" /></span>
              <h1 className="mt-3 text-xl font-semibold text-text">已收到！</h1>
              {state.pub.successMessage ? <p className="mt-2 text-sm text-text-2 whitespace-pre-wrap">{state.pub.successMessage}</p> : null}
              {state.pub.receipt ? <p className="mt-1 text-xs text-text-3" data-form-receipt-note>确认邮件会发送到您填写的邮箱</p> : null}
              {redirecting && redirectTarget ? (
                <div className="mt-5 w-full rounded-lg border border-border bg-panel-2 p-3 text-sm text-text-2 text-center" data-form-redirect data-form-redirect-host={redirectHostOf(redirectTarget)}>
                  <ClockCircleOutlined className="mr-1" />
                  即将跳转到 <span className="text-text font-medium">{redirectHostOf(redirectTarget)}</span>，
                  <span className="text-text font-medium" data-form-redirect-countdown={count}> {count} </span>秒后自动前往
                  <div className="mt-2">
                    <Button size="small" onClick={() => setRedirecting(false)} data-form-redirect-cancel>
                      取消跳转
                    </Button>
                  </div>
                </div>
              ) : null}
              <div className="mt-6 flex flex-wrap justify-center gap-3">
                {redirecting ? null : state.pub.submitAnother ? (
                  <Button type="primary" size="large" onClick={reset} data-form-again>
                    再填一份
                  </Button>
                ) : null}
                {redirecting ? null : (
                  <Button size="large" href="/" data-form-home>
                    返回首页
                  </Button>
                )}
              </div>
            </div>
          ) : (
            <div className="bg-panel rounded-xl shadow-card p-5 sm:p-8">
              <FormShell
                idPrefix="pub"
                title={state.pub.title}
                description={state.pub.description}
                logoUrl={state.pub.logoUrl}
                bannerUrl={state.pub.bannerUrl}
                fields={shellFieldsOfPublic(state.pub, token)}
                values={values}
                errors={errors}
                onChange={(fieldId, value) => {
                  setValues((prev) => cascadeChange(shellFieldsOfPublic(state.pub, token).map((item) => item.field), prev, fieldId, value));
                  setErrors((prev) => {
                    if (!(fieldId in prev)) return prev;
                    const next = { ...prev };
                    delete next[fieldId];
                    return next;
                  });
                }}
                onSubmit={() => void submit()}
                submitting={submitting}
                size="large"
              />
              {formError ? (
                <div className="mt-3 text-sm text-danger" role="alert">
                  提交失败：{formError}
                </div>
              ) : null}
            </div>
          )}
        </div>
      </main>
      <footer className="py-4 text-center text-xs text-text-3 select-none">由 mtable 提供支持</footer>
    </div>
  );
}

function NoticeCard({ icon, title, text, kind }: { icon: ReactNode; title: string; text?: string; kind?: 'error' | 'closed' }) {
  const state = kind ?? 'loading';
  return (
    <div className="bg-panel rounded-xl shadow-card p-8 flex flex-col items-center text-center" role="status" data-form-notice={state}>
      <span className={state === 'error' ? 'text-3xl text-danger' : state === 'closed' ? 'text-3xl text-warning' : 'text-3xl text-text-3'}>{icon}</span>
      <h1 className="mt-3 text-xl font-semibold text-text">{title}</h1>
      {text ? <p className="mt-2 text-sm text-text-2">{text}</p> : null}
      {state === 'loading' ? null : (
        <div className="mt-6">
          <Button href="/">返回首页</Button>
        </div>
      )}
    </div>
  );
}
