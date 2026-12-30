import { Checkbox, Tooltip } from 'antd';
import { EyeInvisibleOutlined, EyeOutlined } from '@ant-design/icons';
import type { Field, ViewConfig } from '@/api';
import { visibleColumns, setAllFieldsVisible, toggleFieldVisible } from '@/features/grid/columnModel';
import { TypeIcon } from '@/components/TypeIcon';
import { PanelFooter, ToolDropdown } from './ToolDropdown';
import { cn } from '@/shared/cn';

/** 「字段」下拉：显隐控制（主字段固定显示），顺序跟随 fieldOrder */
export function FieldsDropdown({
  fields, config, onChange, processing, open, onOpenChange,
}: {
  fields: Field[];
  config: Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds'>;
  onChange: (patch: Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds'>) => void;
  processing: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const visibleIds = new Set(visibleColumns(fields, config).map((c) => c.field.id));
  const ordered = [
    ...visibleColumns(fields, config).map((c) => c.field),
    ...[...fields].sort((a, b) => a.position - b.position).filter((f) => !visibleIds.has(f.id)),
  ];
  const hiddenCount = fields.filter((f) => !visibleIds.has(f.id)).length;

  const panel = (
    <div>
      <div className="flex items-center justify-between px-3 pb-2 text-sm">
        <span className="font-medium text-text">字段</span>
        <div className="flex items-center gap-2 text-xs">
          <button type="button" className="text-primary hover:underline cursor-pointer disabled:text-text-4" disabled={processing || hiddenCount === fields.length - 1} onClick={() => onChange(setAllFieldsVisible(fields, false))}>
            隐藏全部
          </button>
          <span className="text-border-2">·</span>
          <button type="button" className="text-primary hover:underline cursor-pointer disabled:text-text-4" disabled={processing || hiddenCount === 0} onClick={() => onChange(setAllFieldsVisible(fields, true))}>
            显示全部
          </button>
        </div>
      </div>
      <div className="max-h-80 overflow-auto px-1.5">
        {ordered.map((field) => {
          const visible = visibleIds.has(field.id);
          return (
            <label
              key={field.id}
              className={cn('h-8 px-2 rounded-md flex items-center gap-2 text-sm hover:bg-panel-2 cursor-pointer', !visible && 'text-text-3')}
            >
              <Checkbox
                checked={visible}
                disabled={field.isPrimary || processing}
                onChange={(e) => onChange(toggleFieldVisible(fields, config, field.id, e.target.checked))}
              />
              <TypeIcon type={field.type} />
              <span className="flex-1 truncate">{field.name}</span>
              {field.isPrimary && <span className="text-[11px] text-text-3 bg-panel-3 rounded px-1">主字段</span>}
              <span className="text-text-4 w-4 flex justify-center">{visible ? <EyeOutlined /> : <EyeInvisibleOutlined />}</span>
            </label>
          );
        })}
      </div>
      <PanelFooter left={<span><Tooltip title="在网格里拖动表头可调整列顺序">拖动表头调整顺序</Tooltip></span>} />
    </div>
  );

  return (
    <ToolDropdown
      open={open}
      onOpenChange={onOpenChange}
      icon={<EyeOutlined />}
      label="字段"
      count={fields.length - hiddenCount}
      panel={panel}
      width={320}
    />
  );
}
