import { useCallback } from 'react';
import { Button, Drawer } from 'antd';
import { CloseOutlined } from '@ant-design/icons';
import type { Field, FilterGroup, FilterNode, RecordItem, SortItem, Table } from '@/api/types';
import type { Widget } from '@/api/types-m2-dash';
import { searchTableRecords } from '@/api/records';
import { useRecords } from '@/features/grid/useRecords';
import { andFilter } from '@/features/view/viewQuery';
import { filterUsesRelativeDates } from '@/shared/filterEval';
import { isFilterGroup } from '@/shared/filterOps';
import { CellDisplay } from '@/features/grid/CellDisplay';
import { LoadError } from '@/components/LoadState';
import { cellValueOf } from '@/shared/fieldMeta';

export interface DrillTarget {
  tableId: string;
  widgetId?: string;
  drill?: FilterGroup;
  refreshDaily: boolean;
  filter: FilterGroup | null;
  sort: SortItem[];
  title: string;
  subtitle?: string;
}

export function drillTarget(widget: Pick<Widget, 'id' | 'type' | 'source' | 'title'>, global: FilterGroup | null | undefined, extra: FilterNode | null, label: string): DrillTarget {
  const src = widget.source;
  const own = 'filter' in src ? src.filter : null;
  const widgetId = own?.children.length || (global?.children.length && extra) ? widget.id : undefined;
  const drill = widgetId && extra ? (isFilterGroup(extra) ? extra : { conj: 'and' as const, children: [extra] }) : undefined;
  const sort = widget.type === 'table' && 'sort' in src && Array.isArray(src.sort) ? src.sort : [];
  return {
    tableId: 'tableId' in src ? src.tableId : '', widgetId, drill, filter: andFilter(global, drill ? null : extra), sort,
    refreshDaily: filterUsesRelativeDates(own),
    title: widget.title, subtitle: label,
  };
}

export function DrilldownTable({ fields, records, timeZone }: { fields: Field[]; records: RecordItem[]; timeZone: string }) {
  return (
    <table className="w-full text-sm">
      <thead className="sticky top-0 bg-panel z-10">
        <tr>
          {fields.map((f) => (
            <th key={f.id} className="h-8 px-3 text-xs font-normal text-text-3 text-left whitespace-nowrap border-b border-border">{f.name}</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {records.map((r) => (
          <tr key={r.id} className="hover:bg-panel-2">
            {fields.map((f) => (
              <td key={f.id} className="h-9 px-3 text-text border-b border-line max-w-[240px]">
                <CellDisplay field={f} value={cellValueOf(r, f)} timeZone={timeZone} error={r.formulaErrors?.[f.id]} />
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** 下钻：右侧抽屉里列出这一组记录（合同 §2.3 的 POST /tables/:tableId/records/search） */
export function DrilldownDrawer({ target, table, timeZone, onClose }: { target: DrillTarget | null; table?: Table; timeZone: string; onClose: () => void }) {
  const widgetId = target?.widgetId;
  const drill = target?.drill;
  const search = useCallback<typeof searchTableRecords>((id, params) => searchTableRecords(id, { ...params, widgetId, drill }), [widgetId, drill]);
  const res = useRecords(target?.tableId ?? '', target?.filter ?? null, target?.sort ?? [], !!target, {
    search, timeZone, refreshDaily: target?.refreshDaily, reloadOnStaleCursor: true,
  });
  const fields = (table?.fields ?? []).filter((f) => f.type !== 'createdAt' && f.type !== 'updatedAt');
  return (
    <Drawer
      open={!!target}
      onClose={onClose}
      size={720}
      title={target?.title}
      extra={<Button type="text" size="small" icon={<CloseOutlined />} onClick={onClose} aria-label="关闭" />}
      styles={{ body: { padding: 0 } }}
    >
      {target?.subtitle ? <div className="px-4 pt-3 text-xs text-text-3">{target.subtitle}</div> : null}
      <div className="px-4 py-2 text-xs text-text-3">
        {res.loading ? '加载中…' : res.total !== null && `共 ${res.total} 条${res.hasMore ? '，已显示 ' + res.records.length + ' 条' : ''}`}
      </div>
      <div className="overflow-auto">
        <DrilldownTable fields={fields} records={res.records} timeZone={timeZone} />
        {!res.loading && !res.error && res.total === 0 ? <div className="py-10 text-center text-xs text-text-3">没有记录</div> : null}
      </div>
      {res.error ? <div className="px-4"><LoadError message={res.error} onRetry={res.hasMore ? res.loadMore : () => void res.reload()} /></div>
        : res.hasMore && <div className="py-3 text-center"><Button loading={res.loadingMore} onClick={res.loadMore}>加载更多</Button></div>}
    </Drawer>
  );
}
