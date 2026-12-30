import type { MouseEvent } from 'react';
import type { TextFormat } from '@/api/types';
import { cn } from '@/shared/cn';
import { textHref } from '@/shared/textFormat';

/**
 * 单行文本格式的链接渲染（合同 F3）：邮箱 → mailto、电话 → tel、网址 → 新窗口（rel=noopener noreferrer，隔离原页面）。
 * 所有只读位置（网格格子、看板卡片…）共用这一个渲染器；无效的历史值只显示文本，不给链接。
 * 格子里的链接：单击就跳转，不把这一下当成「再点一次进入编辑」或选中格子（鼠标按下不冒泡、不抢焦点，格子仍可用键盘编辑）；
 * 双击的第二次点击不重复打开新窗口。
 */
export function TextLink({ format, value, className }: { format: TextFormat; value: string; className?: string }) {
  const href = textHref(format, value);
  if (!href) return <span className={cn('mt-ellipsis', className)}>{value}</span>;
  const external = format === 'url';
  return (
    <a
      data-text-link={format}
      href={href}
      title={value}
      className={cn('mt-ellipsis text-primary underline underline-offset-2', className)}
      target={external ? '_blank' : undefined}
      rel={external ? 'noopener noreferrer' : undefined}
      onMouseDown={(e: MouseEvent<HTMLAnchorElement>) => {
        // 不让格子把这次按下当成进入编辑 / 选中；preventDefault 只是焦点留在网格，点击仍会触发链接
        e.preventDefault();
        e.stopPropagation();
      }}
      onDoubleClick={(e) => e.stopPropagation()}
      onClick={(e) => {
        if (e.detail > 1) {
          // 双击的第二下：不再打开一次，也不让格子进入编辑
          e.preventDefault();
          e.stopPropagation();
        }
      }}
    >
      {value}
    </a>
  );
}
