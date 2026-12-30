import { useState, type ReactNode } from 'react';
import { Button, Popover, Tooltip } from 'antd';
import { MoreOutlined, PlusOutlined, SaveOutlined } from '@ant-design/icons';
import type { Field, FilterGroup, GridView, SortItem, ViewConfig } from '@/api/types';
import { FieldsDropdown } from '@/features/filter/FieldsDropdown';
import { FilterDropdown } from '@/features/filter/FilterDropdown';
import { SortDropdown } from '@/features/filter/SortDropdown';
import { filterEquals, sortEquals } from '@/features/filter/filterDraft';
import { useElementWidth } from '@/shared/useElementWidth';

export interface AdhocQuery {
  filter: FilterGroup | null;
  sort: SortItem[];
}

/** 工具栏 36px：字段 / 筛选 / 排序下拉 + 显示设置（分组 / 行高 / 汇总），右侧新建字段 */
export function Toolbar({
  fields, view, adhoc, onAdhoc, onFieldsChange, onSaveDefaults, savingView, onNewField, displaySettings, right, locked,
}: {
  fields: Field[];
  view: GridView;
  adhoc: AdhocQuery;
  onAdhoc: (q: AdhocQuery) => void;
  onFieldsChange: (patch: Pick<ViewConfig, 'fieldOrder' | 'hiddenFieldIds'>) => void;
  onSaveDefaults: () => void;
  savingView: boolean;
  onNewField: () => void;
  /** 排序后面的显示设置（分组 / 行高 / 汇总），由 GridArea 传入 */
  displaySettings?: ReactNode;
  /** 「新建字段」左边的一小块（在场头像、连接状态），由 GridArea 传入 */
  right?: ReactNode;
  /** V4 视图已锁定：筛选 / 排序只是页面状态，不给「保存为视图默认」入口 */
  locked?: boolean;
}) {
  const [open, setOpen] = useState<'fields' | 'filter' | 'sort' | null>(null);
  const { ref, width } = useElementWidth<HTMLDivElement>();
  const compact = width < 850;
  const dirty = !filterEquals(adhoc.filter, view.config.filter) || !sortEquals(adhoc.sort, view.config.sort);
  const toggle = (key: 'fields' | 'filter' | 'sort') => (next: boolean) => setOpen(next ? key : null);

  return (
    <div ref={ref} data-grid-toolbar={compact ? 'compact' : 'wide'} data-grid-tools-icons={width > 0 && width < 480 ? 'true' : undefined}
      className="h-[var(--mt-toolbar-h)] shrink-0 flex items-center gap-1.5 px-3 border-b border-border bg-panel whitespace-nowrap">
      <div className="mt-grid-toolbar-tools flex items-center gap-1 min-w-0 overflow-x-auto [scrollbar-width:none] [&>*]:shrink-0">
        <FieldsDropdown fields={fields} config={view.config} onChange={onFieldsChange} processing={savingView} open={open === 'fields'} onOpenChange={toggle('fields')} />
        <FilterDropdown
          fields={fields}
          value={adhoc.filter}
          saved={view.config.filter}
          onChange={(filter) => onAdhoc({ ...adhoc, filter })}
          onSave={onSaveDefaults}
          locked={locked}
          processing={savingView}
          open={open === 'filter'}
          onOpenChange={toggle('filter')}
        />
        <SortDropdown
          fields={fields}
          value={adhoc.sort}
          saved={view.config.sort}
          onChange={(sort) => onAdhoc({ ...adhoc, sort })}
          onSave={onSaveDefaults}
          locked={locked}
          processing={savingView}
          open={open === 'sort'}
          onOpenChange={toggle('sort')}
        />
        {!compact && displaySettings}
      </div>
      {compact && (
        <Popover trigger="click" placement="bottomRight" content={
          <div className="flex flex-col items-start gap-1 max-w-[min(320px,85vw)]">
            {displaySettings}
            <div className="flex flex-wrap items-center gap-2">{right}</div>
          </div>
        }>
          <Button size="small" type="text" icon={<MoreOutlined />} aria-label="更多表格设置" className="shrink-0">更多</Button>
        </Popover>
      )}
      {dirty && !locked && (
        <Tooltip title="当前的筛选 / 排序与视图保存的不一致">
          <Button size="small" type="link" icon={<SaveOutlined />} loading={savingView} onClick={onSaveDefaults} className="text-warning px-1.5 shrink-0" aria-label="保存视图设置">
            {compact ? '保存' : '未保存的视图设置'}
          </Button>
        </Tooltip>
      )}
      <div className="flex-1" />
      {!compact && right && <div className="flex items-center gap-1 pl-2 border-l border-border shrink-0">{right}</div>}
      <Button size="small" type="default" icon={<PlusOutlined />} onClick={onNewField} className="shrink-0" aria-label="新建字段">
        {width >= 440 ? '新建字段' : null}
      </Button>
    </div>
  );
}
