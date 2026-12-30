import { useState } from 'react';
import { App, Button, Input, Modal, Select } from 'antd';
import { CloseOutlined, PlusOutlined } from '@ant-design/icons';
import { createTable, type CreateTableFieldType, type CreateTableInput, type PrimaryFieldType, type Table } from '@/api';
import { FIELD_TYPE_LABELS, isSelectType, TABLE_PRESET_FIELD_TYPES } from '@/shared/fieldMeta';
import { PALETTE_BASE_KEYS } from '@/theme/palette';

interface PresetField {
  key: number;
  name: string;
  type: CreateTableFieldType;
  choices: string[];
  precision: number;
}

const PRIMARY_TYPE_OPTIONS: { value: PrimaryFieldType; label: string }[] = [
  { value: 'singleLineText', label: FIELD_TYPE_LABELS.singleLineText },
  { value: 'autoNumber', label: FIELD_TYPE_LABELS.autoNumber },
];

/** 新建表：表名 + 主字段名（默认「标题」）+ 可选预置字段 */
export function NewTableModal({ open, baseId, onCancel, onCreated }: { open: boolean; baseId: string; onCancel: () => void; onCreated: (table: Table) => void }) {
  const { message } = App.useApp();
  const [name, setName] = useState('');
  const [primaryFieldName, setPrimaryFieldName] = useState('标题');
  const [primaryFieldType, setPrimaryFieldType] = useState<PrimaryFieldType>('singleLineText');
  const [fields, setFields] = useState<PresetField[]>([]);

  const reset = () => {
    setName('');
    setPrimaryFieldName('标题');
    setPrimaryFieldType('singleLineText');
    setFields([]);
  };

  const submit = async () => {
    const n = name.trim();
    if (!n) {
      message.warning('请输入表名');
      return;
    }
    const autoNumberCount = Number(primaryFieldType === 'autoNumber') + fields.filter((f) => f.name.trim() && f.type === 'autoNumber').length;
    if (autoNumberCount > 1) {
      message.warning('每张表最多一个自动编号字段（含主字段）');
      return;
    }
    const input: CreateTableInput = {
      name: n,
      primaryFieldName: primaryFieldName.trim() || '标题',
      primaryFieldType,
      description: null,
      fields: fields
        .filter((f) => f.name.trim())
        .map((f) => ({
          name: f.name.trim(),
          type: f.type,
          isRequired: false,
          options: isSelectType(f.type)
            ? { choices: f.choices.filter(Boolean).map((c, i) => ({ name: c, color: PALETTE_BASE_KEYS[(i + 1) % PALETTE_BASE_KEYS.length] ?? 'gray' })) }
            : f.type === 'number'
              ? { precision: f.precision }
              : null,
        })),
    };
    try {
      const table = await createTable(baseId, input);
      reset();
      onCancel();
      onCreated(table);
    } catch (err) {
      message.error(`建表失败：${(err as Error).message}`);
    }
  };

  const update = (key: number, patch: Partial<PresetField>) => setFields((list) => list.map((f) => (f.key === key ? { ...f, ...patch } : f)));

  return (
    <Modal open={open} title="新建表" okText="创建" cancelText="取消" onCancel={() => { reset(); onCancel(); }} onOk={() => void submit()} destroyOnHidden width={560}>
      {/* 不用 <form onSubmit>：选项输入框里按 Enter 只用于添加选项，不能触发布建表 */}
      <div className="flex flex-col gap-4 pt-2">
        <div>
          <div className="text-sm text-text-2 mb-1.5">表名</div>
          <Input autoFocus value={name} maxLength={100} placeholder="例如：收支流水" onChange={(e) => setName(e.target.value)} onPressEnter={() => void submit()} />
        </div>
        <div>
          <div className="text-sm text-text-2 mb-1.5">主字段名称</div>
          <Input value={primaryFieldName} maxLength={100} onChange={(e) => setPrimaryFieldName(e.target.value)} onPressEnter={() => void submit()} />
          <div className="text-xs text-text-3 mt-1.5">主字段用于标识记录；单行文本可手动填写，自动编号由系统生成。</div>
          <div className="text-xs text-text-3 mt-2 mb-1">主字段类型</div>
          <Select
            className="w-full"
            value={primaryFieldType}
            options={PRIMARY_TYPE_OPTIONS}
            onChange={setPrimaryFieldType}
            aria-label="主字段类型"
          />
        </div>
        <div>
          <div className="text-sm text-text-2 mb-1.5">预置字段 <span className="text-text-3 text-xs">（可选，之后也能加）</span></div>
          <div className="text-xs text-text-3 mb-2">关联、按钮和汇总字段需要建表后配置。</div>
          <div className="flex flex-col gap-1.5">
            {fields.map((f) => (
              <div key={f.key} className="flex items-center gap-1.5">
                <Input size="small" value={f.name} maxLength={100} placeholder="字段名" style={{ width: 150 }} onChange={(e) => update(f.key, { name: e.target.value })} />
                <Select
                  size="small"
                  value={f.type}
                  options={TABLE_PRESET_FIELD_TYPES.map((type) => ({
                    value: type,
                    label: FIELD_TYPE_LABELS[type],
                    disabled: type === 'autoNumber' && f.type !== 'autoNumber' && (
                      primaryFieldType === 'autoNumber' || fields.some((other) => other.key !== f.key && other.type === 'autoNumber')
                    ),
                  }))}
                  style={{ width: 120 }}
                  onChange={(type) => update(f.key, { type })}
                  popupMatchSelectWidth={false}
                />
                <div className="flex-1 min-w-0">
                  {isSelectType(f.type) && (
                    <Select
                      size="small"
                      mode="tags"
                      value={f.choices}
                      placeholder="选项，回车添加"
                      onChange={(choices) => update(f.key, { choices })}
                      style={{ width: '100%' }}
                      open={false}
                      tokenSeparators={[',', '，']}
                    />
                  )}
                  {f.type === 'number' && (
                    <span className="text-xs text-text-2 flex items-center gap-1.5">
                  小数位 <Select size="small" value={f.precision} options={[0, 1, 2, 3, 4, 5, 6, 7, 8].map((n) => ({ value: n, label: String(n) }))} style={{ width: 60 }} onChange={(precision) => update(f.key, { precision })} />
                    </span>
                  )}
                </div>
                <button type="button" className="size-6 rounded flex items-center justify-center text-text-3 hover:text-danger hover:bg-danger-weak cursor-pointer" onClick={() => setFields((list) => list.filter((x) => x.key !== f.key))} aria-label="移除字段">
                  <CloseOutlined />
                </button>
              </div>
            ))}
          </div>
          <Button size="small" type="dashed" icon={<PlusOutlined />} className="mt-2" onClick={() => setFields((list) => [...list, { key: Date.now(), name: '', type: 'singleLineText', choices: [], precision: 2 }])}>
            添加字段
          </Button>
        </div>
      </div>
    </Modal>
  );
}
