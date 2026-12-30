import { useState, type ReactNode } from 'react';
import { CheckOutlined } from '@ant-design/icons';
import { Tooltip } from 'antd';
import { ToolDropdown } from '@/features/filter/ToolDropdown';
import { cn } from '@/shared/cn';

/** 非网格视图的动作工具栏（36px），与网格工具栏同一高度与底色 */
export function ViewToolbar({ children, right }: { children: ReactNode; right?: ReactNode }) {
  return (
    <div className="h-[var(--mt-toolbar-h)] shrink-0 flex items-center gap-1 px-3 border-b border-border bg-panel overflow-x-auto whitespace-nowrap [scrollbar-width:none] [&>*]:shrink-0" data-view-toolbar>
      {children}
      <div className="flex-1" />
      {right}
    </div>
  );
}

export interface ToolbarOption<T> {
  value: T;
  label: ReactNode;
  hint?: ReactNode;
  disabled?: boolean;
  title?: string;
  /** 单选面板里当前选中的项（显示对勾） */
  selected?: boolean;
}

/** 工具栏单选下拉：按钮显示「标签: 当前项」，面板是一列选项 */
export function ToolbarSelect<T extends string | number | null>({
  icon, label, text, options, onPick, width = 260, emptyText = '没有可选项', active, open: controlled, onOpenChange, testId,
}: {
  icon: ReactNode;
  label: string;
  text: ReactNode;
  options: ToolbarOption<T>[];
  onPick: (value: T) => void;
  width?: number;
  emptyText?: string;
  active?: boolean;
  /** 受控的展开状态（需要与其它下拉互斥时用）；不传则自己管 */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  testId?: string;
}) {
  const [inner, setInner] = useState(false);
  const isOpen = controlled ?? inner;
  const setOpen = (next: boolean) => {
    setInner(next);
    onOpenChange?.(next);
  };
  return (
    <ToolDropdown
      open={isOpen}
      onOpenChange={setOpen}
      icon={icon}
      label={<>{label}{text !== '' ? <>：<span className="text-text">{text}</span></> : null}</>}
      active={active}
      width={width}
      testId={testId}
      panel={
        <div className="max-h-80 overflow-auto flex flex-col" data-toolbar-options>
          {options.length === 0 && <div className="px-3 py-2 text-sm text-text-3">{emptyText}</div>}
          {options.map((opt) => (
            <button
              key={String(opt.value)}
              type="button"
              aria-pressed={!!opt.selected}
              disabled={opt.disabled}
              title={opt.title}
              className={cn(
                'h-8 px-3 rounded-md flex items-center gap-2 text-sm text-left cursor-pointer shrink-0',
                opt.disabled ? 'text-text-4 cursor-not-allowed' : 'text-text-2 hover:bg-panel-3 hover:text-text',
              )}
              onClick={() => {
                setOpen(false);
                onPick(opt.value);
              }}
            >
              <span className="w-4 shrink-0 flex items-center justify-center text-primary">
                {opt.selected ? <CheckOutlined /> : null}
              </span>
              <span className="flex-1 min-w-0 mt-ellipsis">{opt.label}</span>
              {opt.hint ? <span className="text-xs text-text-4 shrink-0">{opt.hint}</span> : null}
            </button>
          ))}
        </div>
      }
    />
  );
}

/** 工具栏多选下拉（勾选列表），`max` 用来限制数量（如卡片字段最多 10 个） */
export function ToolbarChecks<T extends string>({
  icon, label, text, options, selected, onChange, width = 280, max, emptyText = '没有可选项', open: controlled, onOpenChange,
}: {
  icon: ReactNode;
  label: string;
  text?: ReactNode;
  options: ToolbarOption<T>[];
  selected: T[];
  onChange: (next: T[]) => void;
  width?: number;
  max?: number;
  emptyText?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const [inner, setInner] = useState(false);
  const isOpen = controlled ?? inner;
  const setOpen = (next: boolean) => {
    setInner(next);
    onOpenChange?.(next);
  };
  const toggle = (value: T) => {
    const has = selected.includes(value);
    if (has) onChange(selected.filter((v) => v !== value));
    else if (!max || selected.length < max) onChange([...selected, value]);
  };
  return (
    <ToolDropdown
      open={isOpen}
      onOpenChange={setOpen}
      icon={icon}
      label={<>{label}{text ? <>：<span className="text-text">{text}</span></> : null}{selected.length ? <span className="ml-1 min-w-4 h-4 px-1 rounded-full text-[11px] leading-4 text-center bg-primary text-on-color">{selected.length}</span> : null}</>}
      width={width}
      panel={
        <div className="max-h-80 overflow-auto flex flex-col" data-toolbar-options>
          {options.length === 0 && <div className="px-3 py-2 text-sm text-text-3">{emptyText}</div>}
          {options.map((opt) => {
            const checked = selected.includes(opt.value);
            const full = !!max && selected.length >= max;
            return (
              <button
                key={opt.value}
                type="button"
                aria-pressed={checked}
                disabled={opt.disabled || (!checked && full)}
                className={cn(
                  'h-8 px-3 rounded-md flex items-center gap-2 text-sm text-left cursor-pointer shrink-0',
                  opt.disabled || (!checked && full) ? 'text-text-4 cursor-not-allowed' : 'text-text-2 hover:bg-panel-3 hover:text-text',
                )}
                onClick={() => toggle(opt.value)}
              >
                <span className={cn('size-3.5 rounded border shrink-0 flex items-center justify-center', checked ? 'bg-primary border-primary text-on-color' : 'border-border')} />
                <span className="flex-1 min-w-0 mt-ellipsis">{opt.label}</span>
                {opt.hint ? <span className="text-xs text-text-4 shrink-0">{opt.hint}</span> : null}
              </button>
            );
          })}
          {max ? <div className="px-3 pt-1.5 text-xs text-text-4">最多选 {max} 个</div> : null}
        </div>
      }
    />
  );
}

/** 工具栏自定义面板下拉：面板内容由调用方给 */
export function ToolbarPopup({ icon, label, panel, width = 300, active, title, open: controlled, onOpenChange }: {
  icon: ReactNode; label: ReactNode; panel: ReactNode; width?: number; active?: boolean; title?: string; open?: boolean; onOpenChange?: (open: boolean) => void;
}) {
  const [inner, setInner] = useState(false);
  const isOpen = controlled ?? inner;
  const setOpen = (next: boolean) => {
    setInner(next);
    onOpenChange?.(next);
  };
  return (
    <span title={title}>
      <ToolDropdown open={isOpen} onOpenChange={setOpen} icon={icon} label={label} active={active} width={width} panel={panel} />
    </span>
  );
}

/** 工具栏开关按钮（例如「隐藏空分组」「包含周末」）：开 = 高亮 */
export function ToolbarSwitch({ icon, label, checked, onChange, disabled }: { icon: ReactNode; label: string; checked: boolean; onChange: (next: boolean) => void; disabled?: boolean }) {
  return (
    <Tooltip title={label} mouseEnterDelay={0.8}>
      <button
        type="button"
        aria-pressed={checked}
        aria-label={label}
        disabled={disabled}
        className={cn(
          'h-7 px-2 rounded-md flex items-center gap-1.5 text-sm cursor-pointer transition-colors shrink-0',
          checked ? 'bg-primary-weak text-primary' : 'text-text-2 hover:bg-panel-3 hover:text-text',
          disabled && 'opacity-50 cursor-not-allowed',
        )}
        onClick={() => onChange(!checked)}
      >
        {checked ? <CheckOutlined aria-hidden /> : icon}
        <span>{label}</span>
      </button>
    </Tooltip>
  );
}
