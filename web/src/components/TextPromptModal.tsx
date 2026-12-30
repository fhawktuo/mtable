import { useEffect, useState } from 'react';
import { Input, Modal } from 'antd';

/** 单个文本输入的弹窗（重命名等） */
export function TextPromptModal({
  open, title, label, initialValue, confirmText = '确定', processing, onCancel, onSubmit,
}: {
  open: boolean;
  title: string;
  label: string;
  initialValue: string;
  confirmText?: string;
  processing?: boolean;
  onCancel: () => void;
  onSubmit: (value: string) => void;
}) {
  const [value, setValue] = useState(initialValue);
  useEffect(() => {
    if (open) setValue(initialValue);
  }, [open, initialValue]);
  const submit = () => {
    const v = value.trim();
    if (v) onSubmit(v);
  };
  return (
    <Modal
      open={open}
      title={title}
      okText={confirmText}
      cancelText="取消"
      okButtonProps={{ disabled: !value.trim() }}
      confirmLoading={processing}
      onCancel={onCancel}
      onOk={submit}
      destroyOnHidden
    >
      <form onSubmit={(e) => { e.preventDefault(); submit(); }}>
        <div className="text-sm text-text-2 mb-1.5">{label}</div>
        <Input autoFocus value={value} maxLength={100} onChange={(e) => setValue(e.target.value)} />
      </form>
    </Modal>
  );
}
