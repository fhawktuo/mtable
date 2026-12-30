import { useEffect, useEffectEvent, useRef, useState, type KeyboardEvent } from 'react';
import { App, Button, DatePicker, Input, Popover, Select, Tooltip } from 'antd';
import dayjs, { type Dayjs } from 'dayjs';
import type { CellValue, Field } from '@/api/types';
import { solidVar } from '@/theme/palette';
import { choiceById } from '@/shared/fieldMeta';
import { editHintOf, numberDisplayOf } from '@/shared/numberFormat';
import { MAX_SHORT_TEXT_CHARS, TEXT_FORMAT_PLACEHOLDERS, inputPropsFor, textFormatOfField } from '@/shared/textFormat';
import { FieldInput } from '@/features/record/FieldInput';
import type { Advance } from './gridKeys';

export interface EditorProps {
  field: Field;
  value: CellValue;
  /** 直接输入进入编辑时的预填字符 */
  seed?: string;
  onCommit: (value: CellValue, advance: Advance) => void;
  onCancel: () => void;
}

interface KeyHandlers {
  onKeyDown: (e: KeyboardEvent<HTMLElement>) => void;
  onBlur: () => void;
}

/** 编辑器通用按键：Enter 提交下移（Shift+Enter 上移），Tab 提交右移（Shift+Tab 左移），失焦提交，Esc 取消 */
function useEditorKeys(getValue: () => CellValue, onCommit: EditorProps['onCommit'], onCancel: EditorProps['onCancel'], onInvalidBlur?: () => void): KeyHandlers {
  const done = useRef(false);
  const finish = (advance: Advance) => {
    if (done.current) return;
    if (onInvalidBlur && advance !== 'stay') return;
    done.current = true;
    if (onInvalidBlur) return onInvalidBlur();
    onCommit(getValue(), advance);
  };
  return {
    onKeyDown: (e) => {
      if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
      if (e.key === 'Escape') {
        // 取消：先记下「已结束」。编辑器随即卸载、输入框失焦，那次失焦不能再把改了一半的值提交上去
        e.preventDefault();
        e.stopPropagation();
        done.current = true;
        onCancel();
      } else if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        e.stopPropagation();
        finish('down');
      } else if (e.key === 'Enter' && e.shiftKey) {
        e.preventDefault();
        e.stopPropagation();
        finish('up');
      } else if (e.key === 'Tab') {
        e.preventDefault();
        e.stopPropagation();
        finish(e.shiftKey ? 'left' : 'right');
      }
    },
    onBlur: () => finish('stay'),
  };
}

function focusEnd(e: { target: HTMLInputElement | HTMLTextAreaElement }) {
  const el = e.target;
  if (el.selectionStart !== null) requestAnimationFrame(() => el.setSelectionRange(el.value.length, el.value.length));
}

function toText(v: CellValue): string {
  return typeof v === 'string' ? v : v === null || v === undefined ? '' : String(v);
}

export function TextEditor({ field, value, seed, onCommit, onCancel }: EditorProps) {
  // 状态与显示用同一个初始值：直接输入的首个字符作为起点，紧接着按 Enter 也要提交新内容
  const initial = seed ?? toText(value);
  const [text, setText] = useState(initial);
  const keys = useEditorKeys(() => (text.trim() === '' ? null : text), onCommit, onCancel);
  // 邮箱 / 网址 / 电话（合同 F3）：按格式给移动端选键盘；输入仍是文本，加号和前导零原样保留
  const format = field.type === 'singleLineText' ? textFormatOfField(field) : 'plain';
  return (
    <Input
      autoFocus
      size="small"
      variant="borderless"
      value={text}
      maxLength={MAX_SHORT_TEXT_CHARS}
      onChange={(e) => setText(e.target.value)}
      onFocus={focusEnd}
      {...keys}
      {...inputPropsFor(format)}
      className="w-full"
      placeholder={TEXT_FORMAT_PLACEHOLDERS[format]}
    />
  );
}

export function NumberEditor({ field, value, seed, onCommit, onCancel }: EditorProps) {
  const { message } = App.useApp();
  // 编辑的始终是原值（0.125 进出编辑、保存都不缩放，合同 F1）；货币用前缀符号，其余格式把单位提示浮在格子旁
  const display = numberDisplayOf(field);
  const hint = display ? editHintOf(display) : null;
  // “-”、“.”、“-.” 是合法的输入中间态。只在提交时解析，不能把不完整的数字当成清空。
  const [text, setText] = useState(seed ?? toText(value));
  const raw = text.trim();
  const invalid = raw !== '' && (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(raw) || !Number.isFinite(Number(raw)));
  const keys = useEditorKeys(() => raw === '' ? null : Number(raw), onCommit, onCancel, invalid ? () => {
    void message.warning('输入的数字不完整，已保留原值');
    onCancel();
  } : undefined);
  const input = (
    <Input
      autoFocus
      inputMode="decimal"
      size="small"
      variant="borderless"
      value={text}
      onChange={(e) => setText(e.target.value)}
      aria-invalid={invalid}
      {...keys}
      className="w-full text-right"
      placeholder="0"
      prefix={display?.format === 'currency' ? display.symbol : undefined}
    />
  );
  return <Tooltip open={invalid || !!hint} title={invalid ? '请输入完整数字，Esc 取消' : hint}>{input}</Tooltip>;
}

function choiceOptions(field: Field) {
  return (field.options?.choices ?? []).map((c) => ({ value: c.id, label: c.name, color: c.color }));
}

function ChoiceLabel({ color, label }: { color: string | null; label: string }) {
  return (
    <span className="flex items-center gap-1.5 min-w-0">
      <span className="size-2 rounded-full shrink-0" style={{ background: solidVar(color) }} />
      <span className="mt-ellipsis">{label}</span>
    </span>
  );
}

export function SelectEditor({ field, value, onCommit, onCancel }: EditorProps) {
  const multiple = field.type === 'multiSelect';
  const options = choiceOptions(field);
  // 同次多选只在收起时写一次。编辑期间实时刷新不应覆盖草稿或推进提交版本。
  const [draft, setDraft] = useState<CellValue>(value);
  const keys = useEditorKeys(() => multiple ? draft : value, onCommit, onCancel);
  // 下拉在挂载后稍延迟再打开：双击进入编辑时，紧随其后的 click 事件会把刚打开的下拉关掉
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setOpen(true), 80);
    return () => window.clearTimeout(timer);
  }, []);
  const renderOption = (opt: { data: { color: string | null; label: string } }) => <ChoiceLabel color={opt.data.color} label={opt.data.label} />;
  return (
    <div className="w-full" onKeyDownCapture={(event) => { if (multiple && event.key === 'Escape') keys.onKeyDown(event); }}>
      <Select
        autoFocus
        open={open}
        onOpenChange={(next) => {
          setOpen(next);
          if (multiple && !next) keys.onBlur();
        }}
        size="small"
        variant="borderless"
        mode={multiple ? 'multiple' : undefined}
        value={multiple ? (Array.isArray(draft) ? draft : []) : typeof value === 'string' && choiceById(field, value) ? value : undefined}
        options={options}
        optionRender={renderOption}
        labelRender={(pr) => {
          const opt = options.find((o) => o.value === pr.value);
          return opt ? <ChoiceLabel color={opt.color} label={opt.label} /> : <span>{pr.label}</span>;
        }}
        onChange={(v) => multiple ? setDraft(v as CellValue) : onCommit(v as CellValue, 'stay')}
        popupMatchSelectWidth={false}
        maxTagCount="responsive"
        className="w-full"
        placeholder="选择"
        onKeyDown={(event) => {
          if (multiple && open && event.key === 'Enter') return;
          keys.onKeyDown(event);
        }}
        onBlur={keys.onBlur}
      />
    </div>
  );
}

export function DateEditor({ field, value, onCommit, onCancel }: EditorProps) {
  const withTime = field.type === 'dateTime';
  const parsed = typeof value === 'string' && value ? dayjs(value) : null;
  const keys = useEditorKeys(() => value, onCommit, onCancel);
  return (
    <DatePicker
      autoFocus
      defaultOpen
      size="small"
      variant="borderless"
      showTime={withTime ? { format: 'HH:mm' } : false}
      format={withTime ? 'YYYY-MM-DD HH:mm' : 'YYYY-MM-DD'}
      value={parsed}
      onChange={(d: Dayjs | null) => onCommit(d ? (withTime ? d.toISOString() : d.format('YYYY-MM-DD')) : null, 'stay')}
      className="w-full"
      placeholder="选择日期"
      {...keys}
    />
  );
}

/** 多行文本：在浮层里编辑，Ctrl/⌘+Enter 或「保存」提交，点外部保存，Esc 取消 */
export function LongTextEditor({ field, value, seed, onCommit, onCancel }: EditorProps) {
  const [text, setText] = useState(seed ?? toText(value));
  const done = useRef(false);
  const panel = useRef<HTMLDivElement>(null);
  const save = (advance: Advance = 'stay') => {
    if (done.current) return;
    done.current = true;
    onCommit(text.trim() === '' ? null : text, advance);
  };
  // 网格在 mousedown 里切换选择，必须在捕获阶段先保存，否则浮层直接被卸载。
  const saveOutside = useEffectEvent((event: MouseEvent) => {
    if (!panel.current?.contains(event.target as Node)) save();
  });
  useEffect(() => {
    document.addEventListener('mousedown', saveOutside, true);
    return () => document.removeEventListener('mousedown', saveOutside, true);
  }, []);
  return (
    <Popover
      open
      trigger={[]}
      placement="bottomLeft"
      styles={{ root: { maxWidth: 380 } }}
      content={
        <div ref={panel} className="p-1 w-[360px] max-h-[65vh] overflow-y-auto"
          onKeyDown={(e) => {
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              e.stopPropagation();
              save();
            } else if (e.key === 'Escape') {
              // 取消：浮层随编辑器卸载而关闭时不会再走「点外部保存」
              e.preventDefault();
              e.stopPropagation();
              done.current = true;
              onCancel();
            }
          }}
        >
          <FieldInput
            field={field}
            autoFocus
            value={text}
            onChange={(value) => setText(toText(value))}
            placeholder="输入多行文本，Ctrl/⌘+Enter 保存"
          />
          <div className="flex justify-end gap-2 mt-2">
            <Button size="small" onClick={() => { done.current = true; onCancel(); }}>取消</Button>
            <Button size="small" type="primary" onClick={() => save()}>保存</Button>
          </div>
        </div>
      }
    >
      <div className="w-full h-full" />
    </Popover>
  );
}
