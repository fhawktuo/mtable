import { createContext, useContext, type ReactNode } from 'react';
import type { CellValue, Field, Table } from '@/api/types';
import { displayText } from './format';
import { useSnapshotMemberNames } from './memberNames';

const TablesContext = createContext<Table[]>([]);

export function LookupTablesProvider({ tables, children }: { tables: Table[]; children: ReactNode }) {
  return <TablesContext.Provider value={tables}>{children}</TablesContext.Provider>;
}

/** 查找引用的目标字段决定每个值的显示格式。 */
export function lookupField(field: Field, tables: Table[]): Field | undefined {
  if ((field.type !== 'rollup' && field.type !== 'conditionalRollup') || field.options?.agg !== 'values') return undefined;
  const source = tables.find((table) => table.id === field.tableId);
  const link = source?.fields.find((f) => f.id === field.options?.linkFieldId && f.type === 'link');
  const targetId = field.type === 'rollup' ? link?.options?.tableId : field.options?.tableId;
  return tables.find((table) => table.id === targetId)?.fields.find((f) => f.id === field.options?.targetFieldId);
}

/** 清单里每个值按目标字段的格式写；复制时换成不带单位的机器口径（machineText）。 */
export function lookupText(target: Field | undefined, value: CellValue, timeZone: string, textOf: typeof displayText = displayText): string {
  if (!Array.isArray(value) || !value.length) return '';
  if (!target) return '查找引用不可用';
  return value.map((item) => textOf(target, item as CellValue, timeZone)).filter(Boolean).join(', ');
}

export function useLookupTables(): Table[] {
  return useContext(TablesContext);
}

export function LookupText({ field, value, timeZone }: { field: Field; value: CellValue; timeZone: string }) {
  const tables = useLookupTables();
  const members = useSnapshotMemberNames();
  const text = lookupText(lookupField(field, tables), value, timeZone,
    (target, item, zone) => displayText(target, item, zone, undefined, members ?? undefined));
  return <span title={text}>{text}</span>;
}
