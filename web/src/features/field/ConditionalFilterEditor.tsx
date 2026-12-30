import { operatorsForField } from '@/shared/fieldOperators';
import { DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import { Button, Select } from 'antd';
import type { Field, FieldType } from '@/api';
import { operatorLabel } from '@/shared/filterOps';
import { FIELD_TYPE_LABELS } from '@/shared/fieldMeta';
import { FilterValueEditor } from '@/features/filter/FilterValueEditor';
import { initialValue } from '@/features/filter/filterDraft';
import { condFilterIssue, type CondFilterDraft, type CondRuleDraft } from './fieldDraft';

/**
 * 条件汇总的筛选编辑器（合同 API-M7 §3，M7-C）：目标表字段 + 算子 + 值（常量或本行字段引用）。
 * 值引用 = {{本表字段Id}} 整值代入，读时按本行求值；引用优先于常量。
 */
export function ConditionalFilterEditor({ targetFields, ownFields, ownTableId, draft, disabled = false, onChange }: {
  targetFields: Field[];
  ownFields: Field[];
  ownTableId: string;
  draft: CondFilterDraft;
  disabled?: boolean;
  onChange: (next: CondFilterDraft) => void;
}) {
  const fieldOptions = targetFields
    .filter((f) => operatorsForField(f).length > 0)
    .map((f) => ({ value: f.id, label: fieldLabel(f) }));
  const referencesFor = (field: Field | undefined) => {
    if (field?.type === 'link') {
      const target = field.options?.tableId;
      return [
        ...(target === ownTableId ? [{ value: 'record.id', label: '本行记录' }] : []),
        ...ownFields.filter((f) => f.type === 'link' && f.options?.tableId === target)
          .map((f) => ({ value: f.id, label: `本行·${f.name}` })),
      ];
    }
    return ownFields.filter((f) => REF_SOURCE_TYPES.includes(f.type))
      .map((f) => ({ value: f.id, label: `本行·${f.name}` }));
  };

  const patchRule = (key: number, patch: Partial<CondRuleDraft>) => {
    onChange({ ...draft, rules: draft.rules.map((r, i) => (i === key ? { ...r, ...patch } : r)) });
  };

  const setRuleField = (key: number, fieldId: string | null) => {
    const next = targetFields.find((f) => f.id === fieldId);
    if (!next) { patchRule(key, { fieldId: '', value: '', value2: undefined, refFieldId: null }); return; }
    const op = defaultOpFor(next);
    patchRule(key, { fieldId: next.id, op, value: initialValue(next, op), value2: undefined, refFieldId: null });
  };

  const setRuleOp = (key: number, field: Field | undefined, op: string) => {
    if (!field) return;
    patchRule(key, { op: op as CondRuleDraft['op'], value: initialValue(field, op as never), value2: undefined, refFieldId: null });
  };

  const issue = condFilterIssue(draft, targetFields);

  return (
    // 整体锁住时（锁定态）连常量输入框也一并不可点（FilterValueEditor 没有 disabled prop，用外层拦截）
    <div data-cond-filter style={disabled ? { pointerEvents: 'none' } : undefined}>
      <div className="flex items-center gap-1.5 mb-1.5">
        <span className="text-xs text-text-3">满足</span>
        <Select
          size="small"
          value={draft.conj}
          disabled={disabled || draft.rules.length < 2}
          onChange={(v) => onChange({ ...draft, conj: v })}
          options={[{ value: 'and', label: '全部条件' }, { value: 'or', label: '任一条件' }]}
          data-cond-conj
        />
        {draft.rules.length > 0 && issue && <span className="text-xs text-warning truncate">{issue}</span>}
      </div>
      <div className="flex flex-col gap-2">
        {draft.rules.map((rule, i) => {
          const field = targetFields.find((f) => f.id === rule.fieldId);
          const ops = field ? operatorsForField(field) : [];
          const refOptions = referencesFor(field);
          const refable = field !== undefined && REF_OPS.has(rule.op) && refOptions.length > 0;
          const legacyPrimary = field?.type === 'link' && field.options?.tableId === ownTableId
            && ownFields.some((f) => f.id === rule.refFieldId && f.isPrimary);
          return (
            <div key={i} className="rounded-md border border-border px-2 py-2 flex flex-col gap-1.5" data-cond-rule>
              <div className="flex items-center gap-1.5">
                <Select
                  size="small"
                  showSearch
                  optionFilterProp="label"
                  value={rule.fieldId || undefined}
                  options={fieldOptions}
                  placeholder="选择目标表字段"
                  className="flex-1 min-w-0"
                  disabled={disabled}
                  data-cond-field
                  onChange={(v) => setRuleField(i, (v as string | null) ?? null)}
                />
                <Select
                  size="small"
                  value={ops.includes(rule.op) ? rule.op : undefined}
                  options={ops.map((op) => ({ value: op, label: operatorLabel(field?.type, op) }))}
                  placeholder="算子"
                  className="w-28 shrink-0"
                  disabled={disabled || !field}
                  data-cond-op
                  onChange={(v) => setRuleOp(i, field, String(v))}
                />
                <Button
                  size="small"
                  type="text"
                  icon={<DeleteOutlined />}
                  disabled={disabled}
                  data-cond-remove
                  onClick={() => onChange({ ...draft, rules: draft.rules.filter((_, k) => k !== i) })}
                />
              </div>
              {field && !NO_VALUE_OP(rule.op) && (
                <div className="flex items-center gap-1.5">
                  <div
                    className={rule.refFieldId ? "flex-1 min-w-0 opacity-50" : "flex-1 min-w-0"}
                    style={rule.refFieldId ? { pointerEvents: 'none' } : undefined}
                  >
                    <FilterValueEditor
                      field={field}
                      op={rule.op}
                      value={rule.value}
                      value2={rule.value2}
                      onChange={(v) => patchRule(i, { value: v })}
                      onChange2={(v) => patchRule(i, { value2: v })}
                    />
                  </div>
                  {refable && (
                    <Select
                      size="small"
                      allowClear
                      showSearch
                      optionFilterProp="label"
                      value={legacyPrimary ? 'record.id' : rule.refFieldId ?? undefined}
                      options={refOptions}
                      placeholder="引用本行字段"
                      className="w-32 shrink-0"
                      disabled={disabled}
                      data-cond-ref
                      onChange={(v) => patchRule(i, { refFieldId: (v as string | null) ?? null,
                        ...(!v && field ? { value: initialValue(field, rule.op) } : {}) })}
                    />
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
      <Button
        size="small"
        type="dashed"
        block
        icon={<PlusOutlined />}
        disabled={disabled || fieldOptions.length === 0}
        className="mt-2"
        data-cond-add
        onClick={() => onChange({ ...draft, rules: [...draft.rules, emptyCondRule(targetFields)] })}
      >
        添加条件
      </Button>
      <div className="text-xs text-text-4 mt-1 leading-5">
        值可以填常量，也可以引用本行字段（{'{{字段}}'} 在每次读取时按当前行代入，比如「账户名 = 本行·户名」）。不添加条件就是对目标表全表聚合。
      </div>
    </div>
  );
}

/** 引用候选：本表原值标量字段（数组 / 布尔引用代入后和算子形状对不上，不给选） */
const REF_SOURCE_TYPES: readonly FieldType[] = ['singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'date', 'dateTime', 'createdAt', 'updatedAt'];

/** 支持引用本行字段的算子：单值比较类；数组值、介于、相对日期档位不支持 */
const REF_OPS: ReadonlySet<string> = new Set(['eq', 'neq', 'ieq', 'nieq', 'contains', 'not_contains', 'starts_with', 'ends_with', 'gt', 'gte', 'lt', 'lte']);

function NO_VALUE_OP(op: string): boolean {
  return op === 'is_empty' || op === 'is_not_empty' || op === 'is_checked' || op === 'is_not_checked';
}

function fieldLabel(f: Field): string {
  return `${f.name}（${FIELD_TYPE_LABELS[f.type]}）`;
}

function defaultOpFor(field: Field) {
  const ops = operatorsForField(field);
  if (field.type === 'singleLineText' || field.type === 'longText') return 'contains';
  return ops[0] ?? 'eq';
}

function emptyCondRule(targetFields: Field[]): CondRuleDraft {
  const field = targetFields.find((f) => operatorsForField(f).length > 0);
  if (!field) return { fieldId: '', op: 'eq', value: '', value2: undefined, refFieldId: null };
  const op = defaultOpFor(field);
  return { fieldId: field.id, op, value: initialValue(field, op), value2: undefined, refFieldId: null };
}
