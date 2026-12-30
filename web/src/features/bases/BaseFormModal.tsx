import { useEffect, useState } from 'react';
import { App, Input, Modal } from 'antd';
import type { Base, CreateBaseInput } from '@/api';
import { isPaletteColorKey, type PaletteColorKey } from '@/theme/palette';
import { PaletteSwatches } from '@/components/PaletteSwatches';
import { solidVar, onSolidTextVar } from '@/theme/palette';
import { cn } from '@/shared/cn';

const EMOJIS = ['🏠', '💼', '📊', '💰', '📈', '🛒', '📚', '🎯', '🧾', '🏥', '🚗', '✈️', '🎉', '👨‍👩‍👧', '🌱', '🎵', '📷', '🧠', '🔑', '📦', '🗓️', '🐾', '🏈', '☕'];

export function BaseFormModal({
  open, base, processing, onCancel, onSubmit,
}: {
  open: boolean;
  /** 传入则为编辑态 */
  base: Base | null;
  processing: boolean;
  onCancel: () => void;
  onSubmit: (input: CreateBaseInput) => void;
}) {
  const { message } = App.useApp();
  const [name, setName] = useState('');
  const [icon, setIcon] = useState('');
  const [color, setColor] = useState<PaletteColorKey>('blue');

  useEffect(() => {
    if (open) {
      setName(base?.name ?? '');
      setIcon(base?.icon ?? '');
      setColor(base && isPaletteColorKey(base.color) ? base.color : 'blue');
    }
  }, [open, base]);

  const submit = () => {
    const n = name.trim();
    if (!n) {
      message.warning('请输入数据空间名称');
      return;
    }
    onSubmit({ name: n, icon: icon.trim(), color });
  };

  return (
    <Modal
      open={open}
      title={base ? '编辑数据空间' : '新建数据空间'}
      okText={base ? '保存' : '创建'}
      cancelText="取消"
      confirmLoading={processing}
      onCancel={onCancel}
      onOk={submit}
      destroyOnHidden
    >
      <form onSubmit={(e) => { e.preventDefault(); submit(); }} className="pt-2 flex flex-col gap-4">
        <div>
          <div className="text-sm text-text-2 mb-1.5">预览</div>
          <div className="flex items-center gap-2.5">
            <span
              className="size-11 rounded-xl flex items-center justify-center text-2xl"
              style={{ background: solidVar(color), color: onSolidTextVar(color) }}
            >
              {icon || '📄'}
            </span>
            <span className="text-md text-text">{name.trim() || '数据空间名称'}</span>
          </div>
        </div>
        <div>
          <div className="text-sm text-text-2 mb-1.5">名称</div>
          <Input autoFocus value={name} maxLength={100} placeholder="例如：家庭经营" onChange={(e) => setName(e.target.value)} />
        </div>
        <div>
          <div className="text-sm text-text-2 mb-1.5">图标</div>
          <div className="flex flex-wrap gap-1 mb-2">
            {EMOJIS.map((e) => (
              <button
                key={e}
                type="button"
                onClick={() => setIcon(e)}
                className={cn('size-8 rounded-md text-lg flex items-center justify-center hover:bg-panel-3 cursor-pointer', icon === e && 'bg-primary-weak ring-1 ring-primary')}
              >
                {e}
              </button>
            ))}
          </div>
          <Input value={icon} maxLength={4} placeholder="或输入任意 emoji" onChange={(e) => setIcon(e.target.value)} />
        </div>
        <div>
          <div className="text-sm text-text-2 mb-1.5">颜色</div>
          <PaletteSwatches value={color} onChange={setColor} />
        </div>
      </form>
    </Modal>
  );
}
