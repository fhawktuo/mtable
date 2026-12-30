import type { ReactNode } from 'react';
import { Dropdown } from 'antd';
import { cn } from '@/shared/cn';

/** 工具栏下拉的通用外壳：按钮 + 受控面板 */
export function ToolDropdown({
  open, onOpenChange, icon, label, count, active, panel, width = 360, testId,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  icon: ReactNode;
  label: ReactNode;
  count?: number;
  /** 有未保存改动时高亮 */
  active?: boolean;
  panel: ReactNode;
  width?: number;
  /** 给 e2e 认按钮的 data-toolbar（可选） */
  testId?: string;
}) {
  return (
    <Dropdown
      open={open}
      onOpenChange={onOpenChange}
      trigger={['click']}
      placement="bottomLeft"
      align={{ overflow: { shiftX: true, shiftY: true, adjustY: true } }}
      popupRender={() => (
        <div
          className="bg-panel rounded-lg border border-border shadow-pop py-2 mt-1 overflow-auto whitespace-normal"
          data-tool-panel
          style={{ width, maxWidth: 'calc(100vw - 16px)', maxHeight: 'calc(100dvh - 24px)' }}
          onMouseDown={(e) => e.stopPropagation()}
        >
          {panel}
        </div>
      )}
    >
      <button
        type="button"
        aria-expanded={open}
        data-toolbar={testId}
        aria-label={typeof label === 'string' ? label + (count ? `，${count} 项` : '') : undefined}
        title={typeof label === 'string' ? label : undefined}
        className={cn(
          'h-8 px-2.5 rounded-md flex items-center gap-1.5 text-sm cursor-pointer transition-colors',
          open || active ? 'bg-primary-weak text-primary' : 'text-text-2 hover:bg-panel-3 hover:text-text',
        )}
      >
        <span className="text-text-3">{icon}</span>
        <span data-tool-label>{label}</span>
        {count ? (
          <span className={cn('min-w-4 h-4 px-1 rounded-full text-[11px] leading-4 text-center', active ? 'bg-primary text-on-color' : 'bg-panel-3 text-text-2')}>{count}</span>
        ) : null}
      </button>
    </Dropdown>
  );
}

export function PanelFooter({ left, right }: { left?: ReactNode; right?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-1 px-3 pt-2 mt-2 border-t border-border">
      <div className="text-xs text-text-3">{left}</div>
      <div className="flex items-center gap-1 ml-auto">{right}</div>
    </div>
  );
}
