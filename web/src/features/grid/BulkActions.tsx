import { useState } from 'react';
import { App, Button, Modal, Select } from 'antd';
import type { BulkInput, CellValue, Field, RecordItem } from '@/api/types';
import { FieldInput } from '@/features/record/FieldInput';
import { isEditableField } from './Cell';

export function BulkActions({ records, fields, onClear, onBulk }: {
  records: RecordItem[];
  fields: Field[];
  onClear: () => void;
  onBulk: (input: BulkInput) => Promise<boolean>;
}) {
  const { modal } = App.useApp();
  const [open, setOpen] = useState(false);
  const [fieldId, setFieldId] = useState<string | null>(null);
  const [value, setValue] = useState<CellValue>(null);
  const [saving, setSaving] = useState(false);
  const field = fields.find((f) => f.id === fieldId);
  const edit = async () => {
    if (!field || saving) return;
    setSaving(true);
    const ok = await onBulk({ updates: records.map((r) => ({ id: r.id, expectedVersion: r.version, data: { [field.id]: value } })) });
    setSaving(false);
    if (ok) { setOpen(false); onClear(); }
  };
  const remove = () => modal.confirm({
    title: `删除选中的 ${records.length} 条记录？`,
    content: '记录将移入回收站。',
    okText: '删除', cancelText: '取消', okButtonProps: { danger: true },
    async onOk() {
      if (await onBulk({ deletes: records.map((r) => ({ id: r.id, expectedVersion: r.version })) })) onClear();
    },
  });
  return (
    <>
      <div className="flex flex-wrap items-center gap-2 px-3 py-1.5 border-b border-border bg-primary-weak shrink-0">
        <span className="text-sm">已选 {records.length} 条</span>
        <Button size="small" onClick={() => { setFieldId(null); setValue(null); setOpen(true); }}>批量修改</Button>
        <Button size="small" danger onClick={remove}>批量删除</Button>
        <Button size="small" type="text" onClick={onClear}>取消选择</Button>
      </div>
      <Modal title={`修改 ${records.length} 条记录`} open={open} onCancel={() => setOpen(false)} onOk={() => void edit()}
        okText="保存修改" cancelText="取消" okButtonProps={{ disabled: !field }} confirmLoading={saving} destroyOnHidden>
        <div className="flex flex-col gap-3">
          <Select placeholder="选择字段" showSearch optionFilterProp="label" value={fieldId ?? undefined}
            options={fields.filter(isEditableField).map((f) => ({ value: f.id, label: f.name }))}
            onChange={(id) => { setFieldId(id); setValue(null); }} />
          {field && <FieldInput key={field.id} field={field} value={value} onChange={setValue} />}
          {field && <span className="text-xs text-text-3">空值会清空所选记录的该字段。</span>}
        </div>
      </Modal>
    </>
  );
}
