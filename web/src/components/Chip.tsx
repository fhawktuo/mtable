import { chipVars } from '@/theme/palette';
import { cn } from '@/shared/cn';

/** 单选 / 多选的彩色标签 */
export function Chip({ name, color, className }: { name: string; color: string | null; className?: string }) {
  const vars = chipVars(color);
  return (
    <span
      className={cn('inline-flex items-center gap-1 h-5 px-2 rounded-md text-xs leading-none max-w-full shrink-0', className)}
      style={{ color: vars.color, background: vars.background }}
    >
      <span className="size-1.5 rounded-full shrink-0" style={{ background: vars.color }} />
      <span className="mt-ellipsis">{name}</span>
    </span>
  );
}
