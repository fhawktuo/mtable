import type { ReactNode } from 'react';

export function StatusBar({ left, right }: { left: ReactNode; right?: ReactNode }) {
  return (
    <div className="h-[var(--mt-status-h)] shrink-0 flex items-center justify-between gap-3 px-3 border-t border-border bg-panel text-xs text-text-3 select-none overflow-hidden">
      <div className="flex items-center gap-3 min-w-0 whitespace-nowrap overflow-x-auto">{left}</div>
      <div className="hidden xl:flex items-center gap-2 whitespace-nowrap">{right}</div>
    </div>
  );
}
