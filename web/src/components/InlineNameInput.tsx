import { useRef, useState } from 'react';
import { Input, type InputRef } from 'antd';

/** 内联改名，回车或离开输入框保存，Esc 取消。 */
export function InlineNameInput({ initialValue, onSubmit, onCancel, label = '名称', commitUnchanged = false }: {
  initialValue: string;
  onSubmit: (name: string) => void | Promise<void>;
  onCancel: () => void;
  label?: string;
  commitUnchanged?: boolean;
}) {
  const [value, setValue] = useState(initialValue);
  const [saving, setSaving] = useState(false);
  const finishing = useRef(false);
  const input = useRef<InputRef>(null);
  const finish = async () => {
    if (finishing.current) return;
    const name = value.trim();
    if (!name || (!commitUnchanged && name === initialValue.trim())) {
      finishing.current = true;
      onCancel();
      return;
    }
    finishing.current = true;
    setSaving(true);
    try {
      await onSubmit(name);
    } finally {
      finishing.current = false;
      setSaving(false);
    }
  };
  return (
    <Input ref={input} className="flex-1 min-w-0" size="small" autoFocus maxLength={100} value={value} disabled={saving}
      aria-label={label} onFocus={(event) => event.target.select()}
      onChange={(event) => setValue(event.target.value)}
      onMouseDown={(event) => event.stopPropagation()} onClick={(event) => event.stopPropagation()}
      onBlur={() => void finish()}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing) return;
        if (event.key === 'Enter') { event.preventDefault(); void finish(); }
        if (event.key === 'Escape' && !finishing.current) {
          event.preventDefault();
          finishing.current = true;
          onCancel();
        }
      }} />
  );
}
