import { Fragment, useState } from 'react';
import { Select } from 'antd';
import { CalculatorOutlined, ColumnHeightOutlined, GroupOutlined } from '@ant-design/icons';
import type { Field, ViewConfig } from '@/api/types';
import type { RowHeight, SummaryFn } from '@/api/types-m2-views';
import { TypeIcon } from '@/components/TypeIcon';
import { SUMMARY_FN_LABELS, SUMMARY_FN_ORDER, summaryFnHint } from '@/features/view/statFormat';
import { ToolbarPopup, ToolbarSelect } from '@/features/view/ViewToolbar';
import { summaryFnsForField } from '@/shared/groupStats';
import type { GridColumn } from './columnModel';

const ROW_HEIGHT_OPTIONS: { value: RowHeight; label: string; hint: string }[] = [
  { value: 36, label: '紧凑', hint: '36px' },
  { value: 56, label: '标准（主字段 + 一行次要字段）', hint: '56px' },
  { value: 88, label: '宽松（主字段 + 两行次要字段）', hint: '88px' },
];

type DisplayPatch = Partial<Pick<ViewConfig, 'rowHeight' | 'groupFieldId' | 'groupOrder' | 'summaries'>>;

/** 网格工具栏的显示设置：行分组 / 行高 / 列底汇总（都直接存进视图 config） */
export function GridDisplayControls({ fields, columns, config, onChange }: {
  fields: Field[];
  /** 当前可见列（汇总只给可见列配） */
  columns: GridColumn[];
  config: Pick<ViewConfig, 'rowHeight' | 'groupFieldId' | 'groupOrder' | 'summaries'>;
  onChange: (patch: DisplayPatch) => void;
}) {
  // 三个下拉互斥展开
  const [open, setOpen] = useState<'group' | 'height' | 'summary' | null>(null);
  const toggle = (key: 'group' | 'height' | 'summary') => (next: boolean) => setOpen(next ? key : null);

  const groupField = fields.find((f) => f.id === config.groupFieldId) ?? null;
  const summaries = config.summaries ?? {};
  const summaryCount = Object.keys(summaries).length;

  const setSummary = (fieldId: string, fn: SummaryFn | null) => {
    const next = { ...summaries };
    if (fn) next[fieldId] = fn;
    else delete next[fieldId];
    onChange({ summaries: next });
  };

  const badge = summaryCount ? <span className="ml-1 min-w-4 h-4 px-1 rounded-full text-[11px] leading-4 text-center bg-primary text-on-color">{summaryCount}</span> : null;

  return (
    <>
      <ToolbarSelect<string | null>
        icon={<GroupOutlined />}
        label="分组"
        text={groupField ? groupField.name : ''}
        active={groupField !== null}
        width={260}
        open={open === 'group'}
        onOpenChange={toggle('group')}
        emptyText="这张表还没有字段"
        options={[
          { value: null, label: '不分组', selected: groupField === null },
          ...fields.map((f) => ({ value: f.id, label: <><TypeIcon type={f.type} /> <span className="mt-ellipsis">{f.name}</span></>, selected: f.id === config.groupFieldId })),
        ]}
        onPick={(fieldId) => onChange({ groupFieldId: fieldId, groupOrder: fieldId ? config.groupOrder : undefined })}
      />
      {groupField && <Select size="small" aria-label="组顺序" value={config.groupOrder ?? 'default'} popupMatchSelectWidth={false}
        options={[{value:'default',label:'默认组序'},{value:'count_desc',label:'数量从多到少'},{value:'count_asc',label:'数量从少到多'}]}
        onChange={groupOrder=>onChange({groupOrder})} />}
      <ToolbarSelect<RowHeight>
        icon={<ColumnHeightOutlined />}
        label="行高"
        text={ROW_HEIGHT_OPTIONS.find((o) => o.value === config.rowHeight)?.label.split('（')[0] ?? ''}
        width={260}
        open={open === 'height'}
        onOpenChange={toggle('height')}
        options={ROW_HEIGHT_OPTIONS.map((o) => ({ ...o, selected: o.value === config.rowHeight }))}
        onPick={(rowHeight) => onChange({ rowHeight })}
      />
      <ToolbarPopup
        icon={<CalculatorOutlined />}
        label={<>汇总{badge}</>}
        active={summaryCount > 0}
        width={360}
        title="列底汇总"
        open={open === 'summary'}
        onOpenChange={toggle('summary')}
        panel={
          <div className="flex flex-col" data-toolbar-options data-summary-panel>
            <div className="px-3 pb-1.5 text-xs text-text-4">给列选一个汇总函数，显示在表格底部{groupField ? '和每个分组的标题上' : ''}</div>
            {columns.length === 0 && <div className="px-3 py-2 text-sm text-text-3">没有可见的列</div>}
            {columns.map(({ field }) => {
              const allowed = summaryFnsForField(field);
              return (
                <Fragment key={field.id}>
                  <div className="h-9 px-3 flex items-center gap-2 text-sm" data-summary-row={field.id}>
                    <TypeIcon type={field.type} />
                    <span className="flex-1 min-w-0 truncate text-text-2">{field.name}</span>
                    <Select<SummaryFn>
                      size="small"
                      allowClear
                      aria-label={`${field.name} 的汇总函数`}
                      placeholder="无"
                      style={{ width: 128 }}
                      popupMatchSelectWidth={false}
                      value={summaries[field.id]}
                      options={SUMMARY_FN_ORDER.filter((fn) => allowed.includes(fn)).map((fn) => ({ value: fn, label: SUMMARY_FN_LABELS[fn] }))}
                      onChange={(fn) => setSummary(field.id, fn ?? null)}
                    />
                  </div>
                  {summaryFnHint(summaries[field.id]) && (
                    <div className="px-3 pb-1.5 -mt-1 text-xs text-text-4" data-summary-hint={field.id}>{summaryFnHint(summaries[field.id])}</div>
                  )}
                </Fragment>
              );
            })}
          </div>
        }
      />
    </>
  );
}
