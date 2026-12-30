import type { ReactNode } from 'react';
import { Link } from 'react-router';

/** 登录 / 首次设置这类页面共用的壳：浅底、居中一列、顶部品牌 */
export function AuthShell({ title, description, children, footer }: { title: string; description?: ReactNode; children: ReactNode; footer?: ReactNode }) {
  return (
    <div className="min-h-full flex flex-col items-center bg-bg px-4 pt-[12vh] pb-10" data-auth-shell>
      <Link to="/" className="flex items-center gap-2.5 text-text mb-8" data-auth-brand>
        <span className="size-8 rounded-lg bg-primary text-on-color text-base font-bold flex items-center justify-center">m</span>
        <span className="font-semibold text-md">mtable</span>
      </Link>
      <div className="w-full max-w-[380px] rounded-xl bg-panel shadow-card border border-border p-6" data-auth-card>
        <h1 className="mt-page-title">{title}</h1>
        {description && <p className="text-sm text-text-3 mt-1 mb-4">{description}</p>}
        <div className={description ? '' : 'mt-4'}>{children}</div>
      </div>
      {footer && <div className="mt-4 text-sm text-text-3">{footer}</div>}
    </div>
  );
}
