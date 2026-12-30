import type { TableWidgetData, TableSource } from '@/api/types-m2-dash';
import type { Field, Table } from '@/api/types';
import { CellDisplay } from '@/features/grid/CellDisplay';
import { cn } from '@/shared/cn';
import { cellValueOf } from '@/shared/fieldMeta';

/** 紧凑表格：列 = 显示字段（没指定就是全部字段），最多 limit 行（服务端已截断） */
export function TableWidget({ data, source, table, timeZone }: {
  data: TableWidgetData;
  source: TableSource;
  table?: Table;
  timeZone: string;
}) {
  const fields = table?.fields ?? [];
  const columns: Field[] = source.fieldIds
    ? source.fieldIds.map((id) => fields.find((f) => f.id === id)).filter((f): f is Field => !!f)
    // 没指定时按字段顺序显示业务字段，创建 / 更新时间这类系统字段不挤在前面
    : fields.filter((f) => f.type !== 'createdAt' && f.type !== 'updatedAt');
  if (data.records.length === 0) {
    return <div className="h-full flex flex-col items-center justify-center gap-2 text-xs text-text-3"><span>没有符合条件的记录</span></div>;
  }
  return (
    <div className="h-full overflow-auto -mx-1" data-table-widget>
      <table className="w-full text-sm">
        <thead className="sticky top-0 bg-panel z-10">
          <tr>
            {columns.map((f) => (
              <th key={f.id} className={cn('h-8 px-2 text-xs font-normal text-text-3 text-left whitespace-nowrap border-b border-border', (f.type === 'number' || f.type === 'autoNumber') && 'text-right')}>
                {f.name}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {data.records.map((r) => (
            <tr key={r.id} className="hover:bg-panel-2">
              {columns.map((f) => (
                <td key={f.id} className="h-9 px-2 text-text border-b border-line max-w-[200px]">
                  <CellDisplay field={f} value={cellValueOf(r, f)} timeZone={timeZone} error={r.formulaErrors?.[f.id]} />
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
