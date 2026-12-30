import { useRef, useState } from 'react';
import { Button, Input, Popover, type InputRef } from 'antd';
import type { TextAreaRef } from 'antd/es/input/TextArea';
import { PlusOutlined, SearchOutlined } from '@ant-design/icons';

export interface Insertable {
  path: string;
  label: string;
}

function groupLabel(path: string): string {
  if (path.startsWith('trigger.body.')) return '入站数据';
  if (path.startsWith('vars.')) return '运行变量';
  if (path.startsWith('steps.')) return '上游节点';
  return '触发数据';
}

/** 在光标处插入变量，选择器按来源分组并支持搜索。 */
export function TemplateInput({ value, onChange, insertable, placeholder, ariaLabel, multiline = false, rows = 3, disabled = false, status, size = 'middle' }: {
  value: string;
  onChange: (next: string) => void;
  insertable: Insertable[];
  placeholder?: string;
  ariaLabel?: string;
  multiline?: boolean;
  rows?: number;
  disabled?: boolean;
  status?: 'error' | 'warning';
  size?: 'small' | 'middle';
}) {
  const sel = useRef<{ s: number; e: number } | null>(null);
  const input = useRef<InputRef>(null);
  const area = useRef<TextAreaRef>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const remember = (e: { currentTarget: HTMLInputElement | HTMLTextAreaElement }) => {
    const t = e.currentTarget;
    sel.current = { s: t.selectionStart ?? value.length, e: t.selectionEnd ?? value.length };
  };
  const insert = (path: string) => {
    const token = '{{' + path + '}}';
    const start = sel.current?.s ?? value.length;
    const end = sel.current?.e ?? value.length;
    const prefix = !sel.current && value && !/\s$/.test(value) ? ' ' : '';
    onChange(value.slice(0, start) + prefix + token + value.slice(end));
    const caret = start + prefix.length + token.length;
    sel.current = { s: caret, e: caret };
    setOpen(false); setQuery('');
    requestAnimationFrame(() => {
      const el = multiline ? area.current?.resizableTextArea?.textArea : input.current?.input;
      el?.focus(); el?.setSelectionRange(caret, caret);
    });
  };
  const matches = insertable.filter((p) => (p.label + ' ' + p.path).toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()));
  const picker = <div className="flow-variable-picker">
    <Input size="small" prefix={<SearchOutlined />} placeholder="搜索变量" value={query} onChange={(e) => setQuery(e.target.value)} allowClear />
    <div className="flow-variable-list">
      {(['触发数据', '入站数据', '运行变量', '上游节点'] as const).map((group) => {
        const items = matches.filter((p) => groupLabel(p.path) === group);
        return items.length > 0 && <div key={group}>
          <div className="flow-variable-group">{group}</div>
          {items.map((p) => <button key={p.path} type="button" title={'{{' + p.path + '}}'} onClick={() => insert(p.path)}>{p.label}</button>)}
        </div>;
      })}
      {!matches.length && <div className="flow-variable-empty">没有匹配的变量</div>}
    </div>
  </div>;
  const common = {
    value, onChange: (e: { target: { value: string } }) => onChange(e.target.value),
    onFocus: remember, onClick: remember, onSelect: remember, placeholder, disabled, status, size, 'aria-label': ariaLabel,
  };
  return <div className="flow-template-input">
    {multiline ? <Input.TextArea ref={area} rows={rows} {...common} /> : <Input ref={input} {...common} />}
    {insertable.length > 0 && <div className="flow-variable-shortcuts">
      <span>插入</span>
      {insertable.slice(0, 2).map((p) => <button type="button" key={p.path} disabled={disabled} title={'{{' + p.path + '}}'}
        onMouseDown={(e) => e.preventDefault()} onClick={() => insert(p.path)}>{p.label}</button>)}
      {insertable.length > 2 && <Popover trigger="click" placement="bottomLeft" open={open} content={picker}
        onOpenChange={(next) => { setOpen(next); if (!next) setQuery(''); }}>
        <Button type="text" size="small" icon={<PlusOutlined />} aria-label="更多变量" disabled={disabled} className="flow-variable-button">更多变量</Button>
      </Popover>}
    </div>}
  </div>;
}
