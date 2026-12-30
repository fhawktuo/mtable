import type { Field, FilterGroup, FilterNode, RecordItem } from '@/api/types';
import { cellValueOf, fieldValueType, isDateType } from '@/shared/fieldMeta';
import { browserTimeZone, formatDateTime } from '@/shared/format';
import { ymdInZone, zonedDayShift, zonedYmdToMs } from '@/shared/time';

/** 服务端每个请求最多 50 条叶子规则。一个日期时间范围需要两条，必须放在同一组。 */
export function searchFilters(fields: Field[], term: string, timeZone = browserTimeZone()): FilterGroup[] {
  const q = term.trim();
  if (!q) return [];
  const groups: FilterGroup[] = [];
  let count = 0;
  const add = (node: FilterNode, cost = 1) => {
    if (!groups.length || count + cost > 50) {
      groups.push({ conj: 'or', children: [] });
      count = 0;
    }
    groups[groups.length - 1]!.children.push(node);
    count += cost;
  };
  const calendarDay = /^\d{4}-\d{2}-\d{2}$/.test(q) && Number.isFinite(Date.parse(q))
    && new Date(q).toISOString().slice(0, 10) === q;
  const start = calendarDay ? zonedYmdToMs(q, timeZone) : null;
  const bounds = start !== null && ymdInZone(start, timeZone) === q ? {
    start: new Date(start).toISOString(), end: new Date(zonedDayShift(start, 1, timeZone)).toISOString(),
  } : null;
  for (const f of fields) {
    const type = fieldValueType(f);
    if (type === 'singleLineText' || type === 'longText') add({ fieldId: f.id, op: 'contains', value: q });
    else if ((type === 'number' || type === 'autoNumber') && Number.isFinite(Number(q))) {
      add({ fieldId: f.id, op: 'eq', value: Number(q) });
    } else if (type === 'date' && calendarDay) add({ fieldId: f.id, op: 'eq', value: q });
    else if (type !== 'date' && isDateType(type) && bounds) {
      add({ conj: 'and', children: [
        { fieldId: f.id, op: 'gte', value: bounds.start },
        { fieldId: f.id, op: 'lt', value: bounds.end },
      ] }, 2);
    } else if (type === 'singleSelect' || type === 'multiSelect') {
      const ids = (f.options?.choices ?? []).filter((c) => c.name.toLocaleLowerCase().includes(q.toLocaleLowerCase())).map((c) => c.id);
      if (ids.length) add(type === 'singleSelect' ? { fieldId: f.id, op: 'in', value: ids } : { fieldId: f.id, op: 'contains', value: ids });
    }
  }
  return groups;
}

export function searchValue(record: RecordItem, field: Field, timeZone = browserTimeZone()): string {
  const v = cellValueOf(record, field) ?? (field.type === 'createdAt' || field.type === 'updatedAt' ? record[field.type] : null);
  if (v == null) return '';
  if (field.type === 'dateTime' || field.type === 'createdAt' || field.type === 'updatedAt') return formatDateTime(v, timeZone);
  if (field.type === 'singleSelect' || field.type === 'multiSelect') {
    return (Array.isArray(v) ? v : [v]).map((id) => field.options?.choices?.find((c) => c.id === id)?.name ?? '').filter(Boolean).join(', ');
  }
  return typeof v === 'object' ? '' : String(v);
}

/** 同名记录优先显示业务日期，缺少日期时显示最后更新时间。 */
export function resultDate(record: RecordItem, fields: Field[], timeZone: string): string {
  const date = fields.find((field) => ['date', 'dateTime'].includes(fieldValueType(field)) && searchValue(record, field, timeZone));
  if (date) return date.name + ' · ' + searchValue(record, date, timeZone);
  const updated = formatDateTime(record.updatedAt, timeZone);
  return updated ? '更新于 ' + updated : '';
}
