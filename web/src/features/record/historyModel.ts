import type { ActorKind, ActorRef, Revision, RevisionField, RevisionOp } from '@/api/history';
import type { CellValue, Field } from '@/api/types';
import { displayText, fileNames, formatDateTime } from '@/shared/format';

export const OP_LABELS: Record<RevisionOp, string> = { insert: '新建', update: '修改', delete: '删除' };

const KIND_LABELS: Record<ActorKind, string> = { user: '用户', public_form: '公开表单', automation: '自动化', system: '系统', mcp: '智能体' };

const EMPTY = '（空）';

/** 有名字用名字；没有就用身份类型（公开表单、自动化没有账号名） */
export function actorLabel(actor: ActorRef): string {
  return actor.name || KIND_LABELS[actor.kind] || '未知';
}

/** 一条历史的摘要（不含字段明细） */
export function describeRevision(rev: Pick<Revision, 'op' | 'fields' | 'isCascade'>): string {
  const names = rev.fields.map((f) => f.name);
  let text: string;
  if (rev.op === 'insert') text = '新建了这条记录';
  else if (rev.op === 'delete') text = '删除了这条记录';
  else if (names.length === 0) text = '保存了一次';
  else text = `改了 ${names.slice(0, 3).join('、')}${names.length > 3 ? ` 等 ${names.length} 个字段` : ''}`;
  return rev.isCascade ? text + '（表结构变更的连带修改）' : text;
}

/**
 * 历史里的值转成给人看的文本。字段还在表里就按它现在的配置显示（选项 id → 选项名）；
 * 字段已被删除时只能按当时的类型降级显示。
 */
export function formatChangeValue(field: Field | undefined, snapshot: Pick<RevisionField, 'type'>, value: unknown, timeZone: string): string {
  if (value === null || value === undefined || value === '') return EMPTY;
  if (snapshot.type === 'link') return Array.isArray(value) && value.length === 0 ? EMPTY : '关联记录不可用';
  if ((snapshot.type === 'rollup' || snapshot.type === 'conditionalRollup') && Array.isArray(value)) {
    return value.length ? '查找引用不可用' : EMPTY;
  }
  if (field?.type === snapshot.type) {
    const text = displayText(field, value as CellValue, timeZone);
    return text === '' ? EMPTY : text;
  }
  switch (snapshot.type) {
    case 'checkbox':
      return value ? '是' : '否';
    case 'date':
      return String(value).slice(0, 10);
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt': {
      const text = formatDateTime(value, timeZone);
      return text === '' ? String(value) : text;
    }
    case 'multiSelect':
    case 'singleSelect':
      return Array.isArray(value) && !value.length ? EMPTY : '选项不可用';
    case 'attachment':
      return fileNames(value).join(', ') || EMPTY;
    default:
      return Array.isArray(value) ? value.join(', ') : String(value);
  }
}
