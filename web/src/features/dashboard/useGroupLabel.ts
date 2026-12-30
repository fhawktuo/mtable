import { useMemberNames } from '@/features/members/MemberPicker';
import { isMemberType } from '@/shared/fieldMeta';
import { memberName, useSnapshotMemberNames } from '@/shared/memberNames';
import type { Field } from '@/api/types';
import { linkLabelOf } from '@/features/link/linkModel';
import { useLinkLabels } from '@/features/link/linkLabels';
import { linkTargetTableId } from '@/shared/fieldMeta';
import { useLookupTables } from '@/shared/lookup';
import { groupValueText } from '@/shared/numberFormat';

/** 关联分组使用目标记录的主字段。 */
export function useGroupLabel(field: Field | undefined, keys: (string | null)[]) {
  const member = !!field && isMemberType(field.type);
  const snapshot = useSnapshotMemberNames();
  useMemberNames(member && !snapshot);
  const target = field ? linkTargetTableId(field) : null;
  const labels = useLinkLabels(target, target ? keys.filter((key): key is string => key !== null) : []);
  const schema = useLookupTables();
  return (key: string | null, fallback: string | number | boolean | null): string => {
    if (key === null) return '未填写';
    if (member) return memberName(key, snapshot ?? undefined);
    if (target) return linkLabelOf(labels, key);
    // 配了货币 / 百分比 / 进度 / 评分的数值列，组名按显示格式写（合同 F1）；普通数字仍是原样文本
    return fallback === null ? key : groupValueText(field, fallback, schema);
  };
}
