import type { CSSProperties } from 'react';
import type { Field } from '@/api/types';
import { SUMMARY_FN_LABELS, formatStatValue } from '@/features/view/statFormat';
import { isNumericType } from '@/shared/fieldMeta';
import { useLookupTables } from '@/shared/lookup';
import { cn } from '@/shared/cn';
import { chipVars } from '@/theme/palette';
import { type GroupHeader, type SummaryEntry } from './rowModel';
import { GroupHeaderLabel } from './GroupHeaderLabel';
import type { GridColumn } from './columnModel';

/** 组标题行：色点 + 组名 + 记录数 + 该组的汇总值 */
export function GroupHeaderRow({ header, field, summaries, timeZone, style }: { header: GroupHeader; field?: Field | null; summaries: SummaryEntry[]; timeZone: string; style: CSSProperties }) {
  const vars = chipVars(header.color);
  // 汇总列继承来源格式要靠当前可见的表
  const schema = useLookupTables();
  return (
    <div data-group-row style={style} className="absolute left-0 flex items-center gap-2 px-3 bg-panel-2 border-b border-border text-sm select-none">
      <span
        className={cn('size-2 rounded-full shrink-0', !header.color && 'border border-border')}
        style={header.color ? { background: vars.color } : undefined}
      />
      <span className="font-medium text-text"><GroupHeaderLabel header={header} field={field} /></span>
      {header.count !== null && <span className="text-xs text-text-3 tabular-nums">{header.count} 条</span>}
      {summaries.length > 0 && (
        <span className="flex items-center gap-3 text-xs text-text-3 tabular-nums ml-2 min-w-0 overflow-hidden">
          {summaries.map((s) => (
            <span key={`${s.field.id}:${s.fn}`} data-group-summary={s.field.id} className="shrink-0">
              <span className="text-text-4">{s.field.name}</span> {formatStatValue(header.values[String(s.index)] ?? null, s.fn, s.field, timeZone, schema)}
            </span>
          ))}
        </span>
      )}
    </div>
  );
}

/** 列底汇总行：贴在滚动区底部，每个配了汇总的列显示一个值 */
export function SummaryFooter({ columns, summaries, values, loading, timeZone }: {
  columns: GridColumn[];
  summaries: SummaryEntry[];
  values: Record<string, number | string | null>;
  loading: boolean;
  timeZone: string;
}) {
  const byField = new Map(summaries.map((s) => [s.field.id, s] as const));
  const schema = useLookupTables();
  return (
    <div data-grid-footer className="sticky bottom-0 z-30 mt-auto flex h-9 shrink-0 bg-panel-2 border-t border-border-2 text-sm select-none">
      {columns.map(({ field, width }) => {
        const s: SummaryEntry | undefined = byField.get(field.id);
        const numeric = isNumericType(field.type);
        return (
          <div
            key={field.id}
            style={{ width }}
            className={cn('shrink-0 flex items-center px-2.5 border-r border-line', numeric ? 'justify-end tabular-nums' : 'text-text-2')}
          >
            {s ? (
              <span
                data-footer-summary={field.id}
                title={footerTitle(field, s)}
                className={cn(loading && 'text-text-4')}
              >
                {loading ? '…' : formatStatValue(values[String(s.index)] ?? null, s.fn, s.field, timeZone, schema)}
              </span>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

function footerTitle(field: Field, s: SummaryEntry): string {
  return `${field.name} · ${SUMMARY_FN_LABELS[s.fn]}`;
}
