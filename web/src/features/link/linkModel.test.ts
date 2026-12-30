import { describe, expect, it } from 'vitest';
import { emptyDraft, draftOptions, validateDraft } from '@/features/field/fieldDraft';
import { FIELD_TYPE_LIST, isImportableType, isSortableType, LINK_MAX_ITEMS, linkIdsOf, normalizeLinkIds } from '@/shared/fieldMeta';
import { OPERATORS_BY_TYPE } from '@/shared/filterOps';
import { summaryFnsForType } from '@/shared/groupStats';
import { initialValue, normalizeRule } from '@/features/filter/filterDraft';
import { isPredecessorField, selfLinkExcludeId } from '@/features/link/linkModel';
import type { Field, Table } from '@/api/types';

describe('linkModel 值归一（合同 API-M7 §1.2 / D13）', () => {
  it('去重保序：重复 id 折叠，保留首次出现的顺序', () => {
    expect(normalizeLinkIds(['b', 'a', 'a', 'b', 'c'])).toEqual(['b', 'a', 'c']);
    expect(normalizeLinkIds([])).toBeNull(); // 空数组 = 清空
    expect(normalizeLinkIds(null)).toBeNull();
    expect(normalizeLinkIds(undefined)).toBeNull();
    expect(normalizeLinkIds('r1')).toBeNull(); // 非数组不认
    expect(normalizeLinkIds([42])).toBeNull(); // 元素必须是字符串
  });

  it('展示用宽松取值：坏值直接丢弃，不抛错', () => {
    expect(linkIdsOf(['r1', 42, 'r2'] as never)).toEqual(['r1', 'r2']);
    expect(linkIdsOf(null)).toEqual([]);
    expect(linkIdsOf('oops' as never)).toEqual([]);
    expect(LINK_MAX_ITEMS).toBe(1000); // 与 crates/mt-core MAX_LINK_ITEMS 一致
  });
});

describe('link 类型注册口径（fieldMeta / filterOps / groupStats）', () => {
  it('link / rollup（M7-B 开放）、conditionalRollup（M7-C 开放）都在创建入口里', () => {
    expect(FIELD_TYPE_LIST).toContain('link');
    expect(FIELD_TYPE_LIST).toContain('rollup');
    expect(FIELD_TYPE_LIST).toContain('conditionalRollup');
  });

  it('link 支持按关联筛选，派生字段暂不支持筛选；关联不可排序和导入', () => {
    expect(OPERATORS_BY_TYPE.link).toEqual(['contains', 'not_contains', 'is_empty', 'is_not_empty']);
    expect(OPERATORS_BY_TYPE.rollup).toEqual([]);
    expect(summaryFnsForType('link')).toEqual([]);
    expect(summaryFnsForType('rollup')).toEqual([]);
    expect(isSortableType('link')).toBe(false);
    expect(isSortableType('singleLineText')).toBe(true);
    expect(isImportableType('link')).toBe(false); // 新建关联字段需先配置目标表
  });

  it('关联筛选草稿保留选中的记录 id 数组', () => {
    const field = { id: 'link', type: 'link' } as Field;
    expect(initialValue(field, 'contains')).toEqual([]);
    const rule = { fieldId: 'link', op: 'contains' as const, value: ['a'], value2: undefined };
    expect(normalizeRule(rule, [field])).toEqual(rule);
  });
});

describe('link 草稿（fieldDraft，合同 §1.1）', () => {
  it('options 保留目标和方向，清除筛选时发送 null，不带 reverseFieldId', () => {
    const d = { ...emptyDraft('link'), linkTargetTableId: 't-target', linkBidirectional: true };
    const options = draftOptions(d);
    expect(options).toEqual({ tableId: 't-target', bidirectional: true, filter: null });
    expect('reverseFieldId' in (options ?? {})).toBe(false); // 服务端回填，请求不带
    expect(draftOptions({ ...d, linkSourceFieldId: 'parent', linkTargetFieldId: 'target-parent' })?.filter)
      .toEqual({ sourceFieldId: 'parent', targetFieldId: 'target-parent' });
    expect(draftOptions({ ...emptyDraft('link') })).toBeNull(); // 没选目标表不发 options
  });

  it('双向开关默认开；没选目标表过不了校验', () => {
    expect(emptyDraft('link').linkBidirectional).toBe(true);
    const noTarget = { ...emptyDraft('link'), name: '关联' };
    expect(validateDraft(noTarget)).toMatchObject({ field: 'linkTarget', message: '请选择要关联的目标表' });
    const ok = { ...noTarget, linkTargetTableId: 't-target' };
    expect(validateDraft(ok)).toBeNull();
  });
});
describe('甘特前置字段禁选自己（review-v2 LOW-9，合同 API-M7 §1.7）', () => {
  const link = (id: string, tableId = 't1') => ({ id, tableId, type: 'link', options: { tableId: 't1', multiple: true, bidirectional: false } }) as unknown as Field;
  const table = (views: Table['views']) => ({ id: 't1', views }) as Pick<Table, 'id' | 'views'>;
  const gantt = (predecessorFieldId: string | null) => ({ id: 'v-gantt', type: 'gantt', config: { predecessorFieldId } }) as unknown as Table['views'][number];

  it('只有被某个甘特视图配成前置字段的同表 link 才禁选自己', () => {
    const pre = link('pre');
    const other = link('other');
    const t = table([gantt('pre')]);
    expect(isPredecessorField(t, pre)).toBe(true);
    expect(selfLinkExcludeId(t, pre, 'r1')).toBe('r1');
    // 普通同表 link：不禁（与网格一致，服务端也只对前置字段拒自环）
    expect(selfLinkExcludeId(t, other, 'r1')).toBeUndefined();
    // 没配前置、或前置是别的字段
    expect(selfLinkExcludeId(table([gantt(null)]), pre, 'r1')).toBeUndefined();
    expect(selfLinkExcludeId(table([]), pre, 'r1')).toBeUndefined();
  });

  it('外表 link、没有记录 id、非 gantt 视图都不禁', () => {
    const foreign = link('f', 't1');
    (foreign.options as { tableId: string }).tableId = 't2';
    expect(selfLinkExcludeId(table([gantt('f')]), foreign, 'r1')).toBeUndefined();
    expect(selfLinkExcludeId(table([gantt('pre')]), link('pre'), null)).toBeUndefined();
    expect(selfLinkExcludeId(table([gantt('pre')]), link('pre'), undefined)).toBeUndefined();
    const grid = { id: 'v-grid', type: 'grid', config: { predecessorFieldId: 'pre' } } as unknown as Table['views'][number];
    expect(selfLinkExcludeId(table([grid]), link('pre'), 'r1')).toBeUndefined();
  });
});
