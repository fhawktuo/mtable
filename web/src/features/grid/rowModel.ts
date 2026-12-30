import type { Field, RecordItem } from '@/api/types';
import type { RowHeight, StatsAggregate, StatsGroup, SummaryFn } from '@/api/types-m2-views';
import type { GridColumn } from './columnModel';

/** 组标题行的高度：与最紧凑的记录行同高，读起来是一小节的开头 */
export const GROUP_ROW_HEIGHT = 36;

/** 组标题行要显示的内容；计数与汇总来自 /stats（没回来之前为 null / 空） */
export interface GroupHeader {
  /** 组键；空值组为 null */
  key: string | null;
  label: string | number | boolean | null;
  color: string | null;
  /** 组内记录数；stats 还没回来时为 null */
  count: number | null;
  /** stats 的 values（键是 aggregates 的下标） */
  values: Record<string, number | string | null>;
}

export type DisplayRow =
  | { kind: 'group'; rowKey: string; group: GroupHeader }
  | { kind: 'record'; rowKey: string; record: RecordItem; groupKey: string | null; ordinal: number };

/** 列底 / 组标题上要显示的一项汇总：字段、函数，以及它在 aggregates 里的下标（values 用这个下标取值） */
export interface SummaryEntry {
  field: Field;
  fn: SummaryFn;
  index: number;
}

const keyStr = (key: string | null) => (key === null ? '\u0000' : key);

/**
 * 把分页拿回的记录 + recordGroups + stats 拼成要渲染的行：
 * 组键一变就插一行组标题（合同 §2.3）。多选分组时同一条记录会在多个组各出现一次，
 * 所以 rowKey 带上组键保证唯一。
 */
export function buildRows(records: RecordItem[], groups: (string | null)[] | undefined, stats: StatsGroup[]): DisplayRow[] {
  const byKey = new Map(stats.map((g) => [keyStr(g.key), g] as const));
  const rows: DisplayRow[] = [];
  let prev: string | undefined;
  let ordinal = 0;
  records.forEach((record, i) => {
    const key = groups?.[i] ?? null;
    if (groups && (i === 0 || keyStr(key) !== prev)) {
      const stat = byKey.get(keyStr(key));
      rows.push({
        kind: 'group',
        rowKey: `group:${keyStr(key)}:${i}`,
        group: stat
          ? { key, label: stat.label, color: stat.color, count: stat.count, values: stat.values ?? {} }
          : { key, label: key, color: null, count: null, values: {} },
      });
    }
    prev = keyStr(key);
    ordinal += 1;
    rows.push({ kind: 'record', rowKey: groups ? `${record.id}|${keyStr(key)}` : record.id, record, groupKey: key, ordinal });
  });
  return rows;
}

/** 组标题的文字：空值组没有 label（服务端给 null），统一显示成「（空值）」 */
export function groupLabel(header: GroupHeader): string {
  if (header.label === null || header.label === undefined || header.label === '') return '（空值）';
  return String(header.label);
}

/**
 * 行高大于 36 时，主字段下方附带展示的次要字段：
 * 56 多一行、88 多两行；取视图里可见字段中除主字段外排在最前面的（规格：「可见的第 2、3 个字段」）。
 */
export function secondaryFields(columns: GridColumn[], rowHeight: RowHeight): GridColumn[] {
  const extra = rowHeight >= 88 ? 2 : rowHeight >= 56 ? 1 : 0;
  return columns.filter((c) => !c.field.isPrimary).slice(0, extra);
}

/** 视图 config.summaries → stats 请求的 aggregates（对象的键顺序即下标） */
export function aggregatesOf(summaries: Record<string, SummaryFn>): StatsAggregate[] {
  return Object.entries(summaries).map(([fieldId, fn]) => ({ fieldId, fn }));
}

/** aggregates 里每项对应的字段；引用了不存在字段的项跳过（下标保持不变） */
export function summaryEntries(aggregates: StatsAggregate[], fields: Field[]): SummaryEntry[] {
  const byId = new Map(fields.map((f) => [f.id, f] as const));
  return aggregates.flatMap((agg, index) => {
    const field = byId.get(agg.fieldId);
    return field ? [{ field, fn: agg.fn, index }] : [];
  });
}

/** 某个显示行的行高 */
export function sizeOfRow(row: DisplayRow | undefined, rowHeight: RowHeight): number {
  return row && row.kind === 'group' ? GROUP_ROW_HEIGHT : rowHeight;
}
