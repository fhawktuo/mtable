import { Fragment } from 'react';
import type { CellValue, Field, ViewEvent } from '@/api';
import { linkLabelOf } from '@/features/link/linkModel';
import { useLinkLabels } from '@/features/link/linkLabels';
import { isRollupType, linkIdsOf, linkTargetTableId } from '@/shared/fieldMeta';
import { displayText } from '@/shared/format';
import { LookupText, useLookupTables } from '@/shared/lookup';

function LinkTitle({ field, value }: { field: Field; value: CellValue }) {
  const ids = linkIdsOf(value);
  const target = field.invalidated ? null : linkTargetTableId(field);
  const labels = useLinkLabels(target, target ? ids : []);
  const text = ids.map((id) => target ? linkLabelOf(labels, id) : '关联不可用').join(', ');
  return <span title={text}>{text}</span>;
}

/** 关联和查找引用的名称由展示组件解析，事件的备用标题不包含这些名称。 */
export function hasDynamicTitle(event: ViewEvent, fields: Field[]): boolean {
  return event.titleParts?.some(({ fieldId, value }) => {
    const field = fields.find((f) => f.id === fieldId);
    return !!field && Array.isArray(value) && value.length > 0 && (field.type === 'link' || isRollupType(field.type));
  }) ?? false;
}

/** 日历和甘特使用相同的字段格式与关联名称。 */
export function EventTitle({ event, fields, separator, timeZone }: {
  event: ViewEvent; fields: Field[]; separator?: string | null; timeZone: string;
}) {
  const schema = useLookupTables();
  if (!event.titleParts) return <>{event.title || '（无标题）'}</>;
  const parts = event.titleParts.flatMap<{ field: Field; cell: CellValue; text: string | null }>(({ fieldId, value }) => {
    const field = fields.find((f) => f.id === fieldId);
    if (!field) return [];
    const cell = value as CellValue;
    if (field.type === 'link') return linkIdsOf(cell).length ? [{ field, cell, text: null }] : [];
    if (isRollupType(field.type) && Array.isArray(cell)) return cell.length ? [{ field, cell, text: null }] : [];
    // 数值按显示格式写（合同 F1）；汇总列继承来源格式要靠当前可见的表
    const text = displayText(field, cell, timeZone, schema);
    return text ? [{ field, cell, text }] : [];
  });
  if (!parts.length) return <>（无标题）</>;
  return <>{parts.map(({ field, cell, text }, index) => (
    <Fragment key={field.id}>
      {index > 0 ? separator ?? ' · ' : null}
      {text === null ? field.type === 'link' ? <LinkTitle field={field} value={cell} /> :
        <LookupText field={field} value={cell} timeZone={timeZone} /> : text}
    </Fragment>
  ))}</>;
}
