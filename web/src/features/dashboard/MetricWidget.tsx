import type { MetricData, MetricSource } from '@/api/types-m2-dash';
import type { Table } from '@/api/types';
import { formatAggregate, formatFormulaValue } from '@/shared/dashStats';
import { isAggregateFormula } from '@/shared/aggFormula';
import { showFormula } from '@/features/field/formulaModel';
import { useLookupTables } from '@/shared/lookup';

/** 指标卡：一个大数字（按字段精度 / 千分位）+ 一行说明汇总口径 */
export function MetricWidget({ data, source, table, timeZone }: { data: MetricData; source: MetricSource; table?: Table; timeZone: string }) {
  const fields = table?.fields ?? [];
  const tables = useLookupTables();
  const aggregate = source.aggregate;
  let text: string;
  let note: string;
  if (isAggregateFormula(aggregate)) {
    text = formatFormulaValue(data.value);
    note = showFormula(aggregate.expr, fields);
  } else {
    const field = fields.find((f) => f.id === aggregate.fieldId);
    text = formatAggregate(data.value, field, aggregate.fn, timeZone, tables);
    note = (FN_LABEL[aggregate.fn] ?? aggregate.fn) + (field && aggregate.fn !== 'count' ? ' · ' + field.name : '');
  }
  return (
    <div className="h-full flex flex-col justify-center gap-1 min-h-0 [container-type:inline-size]">
      <div data-metric-value className="leading-[1.1] font-semibold text-text tabular-nums tracking-tight whitespace-nowrap overflow-x-auto overflow-y-hidden [scrollbar-width:none]" style={{ fontSize: `clamp(14px, ${100 / (Math.max(text.length, 1) * 0.64)}cqw, 28px)` }} title={text}>
        {text}
      </div>
      <div className="text-xs text-text-3 mt-ellipsis">
        {note}
      </div>
    </div>
  );
}

const FN_LABEL: Record<string, string> = {
  count: '记录数', sum: '求和', avg: '平均值', min: '最小值', max: '最大值',
  empty: '为空数', distinct: '去重计数', checked: '已勾选数', unchecked: '未勾选数',
  earliest: '最早', latest: '最晚',
};
