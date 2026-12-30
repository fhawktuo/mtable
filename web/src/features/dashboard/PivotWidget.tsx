import type { AggregateValue, PivotData, PivotSource } from '@/api/types-m2-dash';
import type { FilterNode, Table } from '@/api/types';
import { bucketFilter, bucketLabel, formatAggregate, isAdditiveFn, pivotTotals } from '@/shared/dashStats';
import { solidVar } from '@/theme/palette';
import { cn } from '@/shared/cn';
import { useGroupLabel } from './useGroupLabel';
import { isRollupType } from '@/shared/fieldMeta';
import { useLookupTables } from '@/shared/lookup';

/**
 * 交叉表：行头 = rows[].label，列头 = columns[].label，格 = rows[i].values[colKey]。
 * 下钻优先用服务端给的 columns[].filter；老数据没有时按键现拼：日期桶用 bucketFilter（周桶是周一日期键，必须换成整周区间），其它用等值条件。
 * 合计行 / 合计列优先用服务端按明细重算的 totals（中位数等不可加的函数也有）；老数据没有时只对可加函数自己求和。
 */
export function PivotWidget({ data, source, table, timeZone, onDrill }: {
  data: PivotData;
  source: PivotSource;
  table?: Table;
  timeZone: string;
  onDrill: (filter: FilterNode | null, label: string) => void;
}) {
  const fields = table?.fields ?? [];
  const rowField = fields.find((f) => f.id === source.rowFieldId);
  const colField = fields.find((f) => f.id === source.colFieldId);
  const rowLabel = useGroupLabel(rowField, data.rows.map((row) => row.key));
  const columnLabel = useGroupLabel(colField, data.columns.map((column) => column.key));
  const aggField = fields.find((f) => f.id === source.aggregate.fieldId);
  const totals = data.totals ?? (isAdditiveFn(source.aggregate.fn) ? pivotTotals(data) : null);
  const tables = useLookupTables();
  const fmt = (v: AggregateValue | undefined) => (v === undefined ? '-' : formatAggregate(v, aggField, source.aggregate.fn, timeZone, tables));
  // 列头用 columns[].label；日期桶的 label 就是桶键，格式化成「2026年11月」
  const colLabel = (c: PivotData['columns'][number]) => (source.colGranularity && c.key ? bucketLabel(c.key, source.colGranularity, true) : columnLabel(c.key, c.label));
  const cellFilter = (row: PivotData['rows'][number], colKey: string | null): FilterNode | null => {
    if (!row.filter || (colField && isRollupType(colField.type))) return null;
    const colRule: FilterNode = data.columns.find((c) => c.key === colKey)?.filter ?? (colKey === null
      ? { fieldId: source.colFieldId, op: 'is_empty' } : source.colGranularity
      ? bucketFilter(source.colFieldId, colKey, source.colGranularity)
      : { fieldId: source.colFieldId, op: 'eq', value: colKey });
    return row.filter ? { conj: 'and', children: [row.filter, colRule] } : colRule;
  };
  const th = 'px-2 h-8 text-xs font-normal text-text-3 text-left whitespace-nowrap';
  const td = 'px-2 h-9 text-sm text-text border-t border-line whitespace-nowrap';
  if (data.columns.length === 0 && data.rows.length === 0) {
    return <div className="h-full flex items-center justify-center text-xs text-text-3">没有数据</div>;
  }
  return (
    <div className="h-full overflow-auto">
      <table className="text-sm border-separate border-spacing-0">
        <thead>
          <tr>
            <th className={cn(th, 'sticky left-0 bg-panel z-10 min-w-[88px]')}>
              {rowField?.name ?? '行'} ＼ {colField?.name ?? '列'}
            </th>
            {data.columns.map((c) => (
              <th key={c.key ?? ''} className={th}>{colLabel(c)}</th>
            ))}
            {totals ? <th className={cn(th, 'text-right')}>合计</th> : null}
          </tr>
        </thead>
        <tbody>
          {data.rows.map((row) => (
            <tr key={row.key ?? 'empty'} className="group">
              <td className={cn(td, 'sticky left-0 bg-panel z-10 font-medium text-text')}>
                <span className="inline-flex items-center gap-1.5 min-w-0">
                  {row.color ? <span className="size-2 rounded-full shrink-0" style={{ background: solidVar(row.color) }} /> : null}
                  <span className="truncate">{rowLabel(row.key, row.label)}</span>
                </span>
              </td>
              {data.columns.map((c) => {
                const v = row.values[c.key ?? ''];
                return (
                  <td
                    key={c.key ?? ''}
                    className={cn(td, 'text-right tabular-nums', cellFilter(row, c.key) && 'cursor-pointer hover:bg-panel-2', v == null && 'text-text-4')}
                    title={cellFilter(row, c.key) ? '点击查看记录' : undefined}
                    onClick={() => { const filter = cellFilter(row, c.key); if (filter) onDrill(filter, rowLabel(row.key, row.label) + ' · ' + colLabel(c)); }}
                  >
                    {fmt(v)}
                  </td>
                );
              })}
              {totals ? <td className={cn(td, 'text-right tabular-nums font-medium')}>{fmt(totals.row[data.rows.indexOf(row)])}</td> : null}
            </tr>
          ))}
          {totals ? (
            <tr>
              <td className={cn(td, 'sticky left-0 bg-panel z-10 font-medium')}>合计</td>
              {data.columns.map((c, i) => (
                <td key={c.key ?? ''} className={cn(td, 'text-right tabular-nums font-medium')}>{fmt(totals.col[i])}</td>
              ))}
              <td className={cn(td, 'text-right tabular-nums font-medium')}>{fmt(totals.grand)}</td>
            </tr>
          ) : null}
        </tbody>
      </table>
    </div>
  );
}
