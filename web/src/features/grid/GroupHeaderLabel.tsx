import { useMemberNames } from '@/features/members/MemberPicker';
import { isMemberType } from '@/shared/fieldMeta';
import { memberName } from '@/shared/memberNames';
import type { Field } from '@/api/types';
import { useLinkLabels } from '@/features/link/linkLabels';
import { linkLabelOf } from '@/features/link/linkModel';
import { linkTargetTableId } from '@/shared/fieldMeta';
import { useLookupTables } from '@/shared/lookup';
import { groupValueText } from '@/shared/numberFormat';
import { groupLabel, type GroupHeader } from './rowModel';

/** 关联分组标题和单元格使用相同的名称解析。 */
export function GroupHeaderLabel({ header, field }: { header: GroupHeader; field?: Field | null }) {
  const member = !!field && isMemberType(field.type);
  useMemberNames(member);
  const target = field ? linkTargetTableId(field) : null;
  const labels = useLinkLabels(target, target && header.key ? [header.key] : []);
  const schema = useLookupTables();
  if (member && header.key) return <>{memberName(header.key)}</>;
  // 配了货币 / 百分比 / 进度 / 评分的数值列，组名按显示格式写（合同 F1）；普通数字仍是原样文本
  const text = header.label === null || header.label === undefined || header.label === '' ? groupLabel(header) : groupValueText(field, header.label, schema);
  return <>{target && header.key ? linkLabelOf(labels, header.key) : text}</>;
}
