import { useState } from 'react';
import { App, Button } from 'antd';
import type { Field, RecordItem } from '@/api';
import { clickButton } from '@/api';
import { errorMessage } from '@/api/client';

/** 按钮点了、运行大概率跑完之后广播：网格据此重取（M4 有实时推送后由事件流代替） */
export const RECORDS_CHANGED_EVENT = 'mt:records-changed';

const REFRESH_DELAY_MS = 1500;

/**
 * 网格里的按钮单元格（合同 API-M3 §5）：没有值，点一下触发绑定的自动化。
 * 按钮不可选中编辑，所以单元格只负责展示；点击走这里。
 */
export function ButtonCell({ record, field }: { record: RecordItem; field: Field }) {
  const { message, modal } = App.useApp();
  const [busy, setBusy] = useState(false);
  const label = field.options?.label || field.name;
  const color = field.options?.color ?? 'blue';

  const fire = async () => {
    setBusy(true);
    try {
      const res = await clickButton(record.id, field.id);
      message.success(res.merged ? `「${label}」已在运行，这次点击合并了` : `已触发「${label}」`);
      window.setTimeout(() => window.dispatchEvent(new CustomEvent(RECORDS_CHANGED_EVENT, { detail: { tableId: record.tableId } })), REFRESH_DELAY_MS);
    } catch (err) {
      message.error(`「${label}」没有运行：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleClick = () => {
    if (busy) return;
    const confirm = field.options?.confirm;
    if (confirm) {
      modal.confirm({ title: label, content: confirm, okText: label, cancelText: '取消', onOk: fire });
      return;
    }
    void fire();
  };

  return (
    <span className="[&_.ant-btn]:h-6 [&_.ant-btn]:px-2 [&_.ant-btn]:text-xs" data-button-cell={field.id}>
      <Button size="small" color={color === 'gray' ? 'default' : color} variant="filled" loading={busy} onClick={(e) => { e.stopPropagation(); handleClick(); }}>
        {label}
      </Button>
    </span>
  );
}
