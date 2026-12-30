import { useEffect, useState } from 'react';
import { Checkbox, Input, Modal } from 'antd';
import type { DuplicateViewInput, View, ViewCopyPart } from '@/api';
import { VIEW_COPY_PART_LABELS, defaultCopyName, describeCopyPart, viewCopyPartsFor } from '@/shared/viewCopy';

/**
 * V3 复制视图（设计 07 #v3）：一次弹窗给可编辑的默认名「xxx 副本」和这类视图适用的维度（默认全选）。
 * 提交中禁重复点击；失败时父级保留弹窗与已勾选项。
 */
export function DuplicateViewModal({
  open, source, processing, onCancel, onSubmit,
}: {
  open: boolean;
  source: View | null;
  processing: boolean;
  onCancel: () => void;
  onSubmit: (input: DuplicateViewInput) => void;
}) {
  const applicable = source ? viewCopyPartsFor(source.type) : [];
  const [name, setName] = useState('');
  const [parts, setParts] = useState<ViewCopyPart[]>([]);
  useEffect(() => {
    if (open && source) {
      setName(defaultCopyName(source.name));
      setParts(viewCopyPartsFor(source.type));
    }
  }, [open, source]);

  const submit = () => {
    if (!source || processing) return;
    const trimmed = name.trim();
    if (!trimmed) return;
    onSubmit({ name: trimmed, parts });
  };

  return (
    <Modal
      open={open}
      title={source ? `复制视图「${source.name}」` : '复制视图'}
      okText="复制"
      cancelText="取消"
      okButtonProps={{ disabled: !name.trim() }}
      cancelButtonProps={{ disabled: processing }}
      confirmLoading={processing}
      onCancel={onCancel}
      onOk={submit}
      destroyOnHidden
    >
      <form onSubmit={(e) => { e.preventDefault(); submit(); }} data-duplicate-view>
        <div className="text-sm text-text-2 mb-1.5">副本名称</div>
        <Input autoFocus value={name} maxLength={100} onChange={(e) => setName(e.target.value)} data-duplicate-name />
        <div className="text-sm text-text-2 mt-4 mb-1.5">要带上的配置</div>
        <Checkbox.Group
          value={parts}
          onChange={(vals) => setParts(vals as ViewCopyPart[])}
          className="flex flex-col gap-1"
          data-duplicate-parts
        >
          {applicable.map((part) => {
            const hint = source ? describeCopyPart(part, source.type) : null;
            return (
              <Checkbox key={part} value={part} data-duplicate-part={part}>
                {VIEW_COPY_PART_LABELS[part]}
                {hint ? <span className="ml-1 text-xs text-text-3">{hint}</span> : null}
              </Checkbox>
            );
          })}
        </Checkbox.Group>
        <div className="text-xs text-text-3 mt-3">副本在同一张表里、排在最后；不带公开链接、跳转、回执与通知，记录不变。</div>
      </form>
    </Modal>
  );
}