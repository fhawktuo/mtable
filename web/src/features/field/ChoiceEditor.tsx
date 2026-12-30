import { Button, Input, Popover } from 'antd';
import { ArrowDownOutlined, ArrowUpOutlined, CloseOutlined, PlusOutlined } from '@ant-design/icons';
import { PaletteSwatches } from '@/components/PaletteSwatches';
import { solidVar } from '@/theme/palette';
import { cn } from '@/shared/cn';
import { newChoice, type ChoiceDraft } from './fieldDraft';

/** 单选 / 多选的选项编辑：名称 + 调色板取色，可增删、调序 */
export function ChoiceEditor({ choices, onChange, existingIds }: { choices: ChoiceDraft[]; onChange: (next: ChoiceDraft[]) => void; existingIds: Set<string> }) {
  const update = (key: string, patch: Partial<ChoiceDraft>) => onChange(choices.map((c) => (c.key === key ? { ...c, ...patch } : c)));
  const remove = (key: string) => onChange(choices.filter((c) => c.key !== key));
  const move = (index: number, dir: -1 | 1) => {
    const to = index + dir;
    if (to < 0 || to >= choices.length) return;
    const next = [...choices];
    const a = next[index];
    const b = next[to];
    if (a && b) {
      next[index] = b;
      next[to] = a;
      onChange(next);
    }
  };

  return (
    <div className="flex flex-col gap-1.5">
      {choices.map((c, i) => (
        <div key={c.key} className="flex items-center gap-1.5">
          <Popover
            trigger="click"
            placement="bottomLeft"
            content={
              <div className="w-56">
                <PaletteSwatches value={c.color} onChange={(color) => update(c.key, { color })} />
                <button type="button" className="mt-2 text-xs text-text-3 hover:text-text cursor-pointer" onClick={() => update(c.key, { color: null })}>
                  不使用颜色
                </button>
              </div>
            }
          >
            <button type="button" className="size-5 rounded-full shrink-0 border border-border-2 cursor-pointer hover:scale-110 transition-transform" style={{ background: solidVar(c.color) }} aria-label="选项颜色" />
          </Popover>
          <Input
            size="small"
            value={c.name}
            maxLength={100}
            placeholder={`选项 ${i + 1}`}
            onChange={(e) => update(c.key, { name: e.target.value })}
            style={{ flex: 1 }}
          />
          <button type="button" className="size-6 rounded flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text cursor-pointer disabled:opacity-30" disabled={i === 0} onClick={() => move(i, -1)} aria-label="上移">
            <ArrowUpOutlined />
          </button>
          <button type="button" className="size-6 rounded flex items-center justify-center text-text-3 hover:bg-panel-3 hover:text-text cursor-pointer disabled:opacity-30" disabled={i === choices.length - 1} onClick={() => move(i, 1)} aria-label="下移">
            <ArrowDownOutlined />
          </button>
          <button type="button" className="size-6 rounded flex items-center justify-center text-text-3 hover:text-danger hover:bg-danger-weak cursor-pointer" onClick={() => remove(c.key)} aria-label="删除选项">
            <CloseOutlined />
          </button>
        </div>
      ))}
      <div className="flex items-center gap-2 mt-1">
        <Button size="small" type="dashed" icon={<PlusOutlined />} onClick={() => onChange([...choices, newChoice(choices.length)])}>
          添加选项
        </Button>
        {existingIds.size > 0 && <span className="text-[11px] text-text-3">删除已有选项会把它从所有记录中移除</span>}
      </div>
    </div>
  );
}

export function choiceClass(active: boolean): string {
  return cn('rounded', active && 'bg-primary-weak');
}