import { describe, expect, it } from 'vitest';
import type { Table } from '@/api/types';
import type { ImportColumn, ImportSheet } from '@/api/imports';
import { IMPORTABLE_TYPES, clashText, draftFromJob, findNameClashes, importLine, mergeClash, renameClash, retargetDraft, specFromField, toTarget, totalRows, validateDraft, type SheetTargetDraft } from './importModel';

const col = (index: number, name: string, suggestedType: ImportColumn['suggestedType'], extra: Partial<ImportColumn> = {}): ImportColumn => ({
  index,
  name,
  suggestedType,
  sample: [],
  distinct: 2,
  suggestedChoices: [],
  ...extra,
});

const sheets: ImportSheet[] = [
  {
    index: 0,
    name: '流水',
    rows: 22,
    columns: [
      col(0, '标题', 'singleLineText'),
      col(1, '状态', 'singleSelect', { suggestedChoices: ['待办', '完成'], distinct: 2 }),
      col(2, '金额', 'number', { suggestedPrecision: 2 }),
      col(3, '编号', 'autoNumber'),
    ],
  },
];

const table: Table = {
  id: 't1',
  baseId: 'b1',
  name: '流水',
  description: null,
  primaryFieldId: 'f-title',
  position: 1024,
  fields: [
    { id: 'f-title', tableId: 't1', name: '标题', type: 'singleLineText', options: null, isPrimary: true, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 1, createdAt: '', updatedAt: '' },
    { id: 'f-status', tableId: 't1', name: '状态', type: 'singleSelect', options: { choices: [] }, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 2, createdAt: '', updatedAt: '' },
    { id: 'f-auto', tableId: 't1', name: '编号', type: 'autoNumber', options: null, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 3, createdAt: '', updatedAt: '' },
  ],
  views: [],
  createdAt: '',
  updatedAt: '',
} as unknown as Table;

describe('importModel', () => {
  it('已有级联字段可映射，且必须同时映射上级', () => {
    const parent = { ...table.fields[0]!, id: 'parent', name: '客户', type: 'link' as const, options: { tableId: 'customers' }, isPrimary: false };
    const child = { ...parent, id: 'child', name: '项目', options: { tableId: 'projects', filter: { sourceFieldId: 'parent', targetFieldId: 'owner' } } };
    const linkedTable = { ...table, fields: [...table.fields, parent, child] };
    const linkedSheets = [{ ...sheets[0]!, columns: [col(0, '客户', 'singleLineText'), col(1, '项目', 'singleLineText')] }];
    const draft = draftFromJob({ sheets: linkedSheets }, [linkedTable], linkedTable.id)[0]!;
    expect(draft.rows).toEqual([{ kind: 'field', fieldId: 'parent' }, { kind: 'field', fieldId: 'child' }]);
    expect(validateDraft([draft], linkedSheets, [linkedTable])).toEqual([]);
    expect(validateDraft([{ ...draft, rows: [{ kind: 'skip' }, draft.rows[1]!] }], linkedSheets, [linkedTable]))
      .toEqual(['流水：导入「项目」时也要映射上级关联字段']);
    expect(specFromField(child).type).toBe('singleLineText');
  });
  it('只读类型不在可导入里', () => {
    expect(IMPORTABLE_TYPES).not.toContain('autoNumber');
    expect(IMPORTABLE_TYPES).not.toContain('button');
    expect(IMPORTABLE_TYPES).toContain('singleLineText');
  });

  it('新表草稿：第一个文本列是主字段，建议的类型 / 小数位 / 选项都带上，表名撞车加 (2)', () => {
    const d = draftFromJob({ sheets }, [table])[0]!;
    expect(d.mode).toBe('new');
    expect(d.newTableName).toBe('流水 (2)');
    expect(d.rows[0]).toEqual({ kind: 'new', spec: { name: '标题', type: 'singleLineText', isPrimary: true } });
    expect(d.rows[1]).toEqual({ kind: 'new', spec: { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待办', color: null }, { name: '完成', color: null }] } } });
    expect(d.rows[2]).toEqual({ kind: 'new', spec: { name: '金额', type: 'number', options: { precision: 2 } } });
    expect(toTarget(d)).toMatchObject({ sheet: 0, tableId: null, newTable: { name: '流水 (2)' } });
    expect(toTarget(d).mapping[1]).toEqual({ column: 1, to: { newField: { name: '状态', type: 'singleSelect', options: { choices: [{ name: '待办', color: null }, { name: '完成', color: null }] } } } });
  });

  it('导入到已有表：同名字段自动对上，只读字段不对，别的建新字段', () => {
    const d = draftFromJob({ sheets }, [table], 't1')[0]!;
    expect(d.mode).toBe('existing');
    expect(d.tableId).toBe('t1');
    expect(d.rows[0]).toEqual({ kind: 'field', fieldId: 'f-title' });
    expect(d.rows[1]).toEqual({ kind: 'field', fieldId: 'f-status' });
    expect(d.rows[3]).toEqual({ kind: 'new', spec: { name: '编号', type: 'autoNumber' } });
    expect(toTarget(d)).toMatchObject({ tableId: 't1', newTable: null });
  });

  it('校验：新表要有主字段、只能一个；表名不能撞；已有表里新字段名不能撞', () => {
    const d = draftFromJob({ sheets }, [])[0]!;
    expect(validateDraft([d], sheets, [])).toEqual([]);
    expect(validateDraft([{ ...d, newTableName: '流水' }], sheets, [table])).toEqual(['流水：已经有叫「流水」的表了，换个名字或改成导入到它']);
    const noPrimary = { ...d, rows: d.rows.map((r) => (r.kind === 'new' ? { kind: 'new' as const, spec: { ...r.spec, isPrimary: false } } : r)) };
    expect(validateDraft([noPrimary], sheets, [])).toEqual(['流水：新表要有一列设成主字段（单行文本）']);
    const two = { ...d, rows: d.rows.map((r, i) => (r.kind === 'new' && i === 2 ? { kind: 'new' as const, spec: { ...r.spec, isPrimary: true } } : r)) };
    expect(validateDraft([two], sheets, [])).toEqual(['流水：只能有一列是主字段']);
    const e = draftFromJob({ sheets }, [table], 't1')[0]!;
    const clash = { ...e, rows: e.rows.map((r, i) => (i === 3 ? { kind: 'new' as const, spec: { name: '标题', type: 'number' as const } } : r)) };
    expect(validateDraft([clash], sheets, [table])).toEqual(['流水：表里已经有字段「标题」了']);
  });

  it('遇错中止时只回滚本表，保留已完成表的提交量', () => {
    const table = { tableId: 'a', name: '甲', inserted: 0, skipped: 0, createdFields: 0, createdChoices: 0 };
    const failed = [{ ...table, rolledBack: 2 }, { ...table, rolledBack: 3 }];
    const job = { status: 'done' as const, rows: 0, progress: null, error: null };
    const result = { aborted: true, errors: [], errorsTruncated: false, tables: failed };
    expect(importLine({ ...job, result })).toBe('导入 0 行，回滚 5 行，遇错中止');
    const completed = { ...table, tableId: 'b', name: '乙', inserted: 1 };
    expect(importLine({ ...job, rows: 1, result: { ...result, tables: [completed, ...failed] } })).toBe('导入 1 行，回滚 5 行，遇错中止');
  });

  it('合计行数与状态那句话', () => {
    const d = draftFromJob({ sheets }, [])[0]!;
    expect(totalRows(sheets, [d])).toBe(22);
    expect(importLine({ status: 'done', rows: 20, progress: null, error: null, result: { tables: [{ tableId: 't', name: 'x', inserted: 20, skipped: 2, createdFields: 0, createdChoices: 0 }], errors: [], errorsTruncated: false } })).toBe('导入 20 行，跳过 2 行');
    expect(importLine({ status: 'done', rows: 0, progress: null, error: null, result: { tables: [{ tableId: 't', name: 'x', inserted: 0, skipped: 0, createdFields: 0, createdChoices: 0 }], errors: [], errorsTruncated: false, aborted: true } })).toBe('导入 0 行，遇错中止');
    expect(importLine({ status: 'running', rows: null, progress: { processed: 3000, total: 12340 }, error: null, result: null })).toBe('已处理 3,000 / 12,340 行');
  });
});

describe('retargetDraft：换去向', () => {
  const table: Table = {
    id: 't1', baseId: 'b', name: '流水', description: null, primaryFieldId: 'f1', position: 1024, createdAt: '', updatedAt: '',
    fields: [
      { id: 'f1', tableId: 't1', name: '标题', type: 'singleLineText', options: null, isPrimary: true, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 1024, createdAt: '', updatedAt: '' },
      { id: 'f2', tableId: 't1', name: '金额', type: 'number', options: { precision: 2 }, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 2048, createdAt: '', updatedAt: '' },
      { id: 'f3', tableId: 't1', name: '状态', type: 'singleSelect', options: { choices: [{ id: 'ab12cd34', name: '待办', color: null }] }, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 3072, createdAt: '', updatedAt: '' },
    ],
    views: [],
  };
  const base: SheetTargetDraft = { sheet: 0, mode: 'existing', newTableName: '流水', tableId: 't1', rows: [{ kind: 'field', fieldId: 'f1' }, { kind: 'field', fieldId: 'f2' }, { kind: 'new', spec: { name: '备注', type: 'singleLineText' } }, { kind: 'skip' }] };

  it('已有表 → 新表：字段变成同规格的新建字段，主字段自动落到第一个单行文本', () => {
    const d = retargetDraft(base, table, null);
    expect(d.rows[0]).toEqual({ kind: 'new', spec: { name: '标题', type: 'singleLineText', isPrimary: true } });
    expect(d.rows[1]).toEqual({ kind: 'new', spec: { name: '金额', type: 'number', options: { precision: 2 } } });
    expect(d.rows[2]).toEqual({ kind: 'new', spec: { name: '备注', type: 'singleLineText' } });
    expect(d.rows[3]).toEqual({ kind: 'skip' });
    expect(specFromField(table.fields[2]!)).toEqual({ name: '状态', type: 'singleSelect', options: { choices: [{ name: '待办', color: null }] } });
  });

  it('新表 → 已有表：同名的对上，主字段的勾去掉；已有表之间换表时对不上的退回同名或新建', () => {
    const asNew = retargetDraft(base, table, null);
    const back = retargetDraft(asNew, null, table);
    expect(back.rows[0]).toEqual({ kind: 'field', fieldId: 'f1' });
    expect(back.rows[1]).toEqual({ kind: 'field', fieldId: 'f2' });
    expect(back.rows[2]).toEqual({ kind: 'new', spec: { name: '备注', type: 'singleLineText' } });
    const other: Table = { ...table, id: 't2', fields: [table.fields[0]!, { ...table.fields[2]!, name: '金额', type: 'singleSelect' }] };
    const moved = retargetDraft(base, table, other);
    expect(moved.rows[0]).toEqual({ kind: 'field', fieldId: 'f1' });
    // 金额在另一张表里是单选：同名就按那边的字段对（类型以那边为准）
    expect(moved.rows[1]).toEqual({ kind: 'field', fieldId: 'f3' });
  });
});

describe('多个 sheet 导进同一张表', () => {
  const twoSheets: ImportSheet[] = [
    { index: 0, name: '一月', rows: 2, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'longText'), col(2, '数量', 'number')] },
    { index: 1, name: '二月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'longText'), col(2, '数量', 'number')] },
  ];

  it('同名同类型的新建字段沿用同一个名字，不撞「字段不能重名」', () => {
    const ds = draftFromJob({ sheets: twoSheets }, [table], 't1');
    expect(ds).toHaveLength(2);
    // 两个 sheet 的「标题」都对到已有字段
    expect(ds[0]!.rows[0]).toEqual({ kind: 'field', fieldId: 'f-title' });
    expect(ds[1]!.rows[0]).toEqual({ kind: 'field', fieldId: 'f-title' });
    // 备注 / 数量在两个 sheet 里名字一样：提交时后端按名字合并成一个字段
    expect(ds[0]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注', type: 'longText' } });
    expect(ds[1]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注', type: 'longText' } });
    expect(ds[1]!.rows[2]).toMatchObject({ kind: 'new', spec: { name: '数量', type: 'number' } });
    // 校验不该报错
    expect(validateDraft(ds, twoSheets, [table])).toEqual([]);
  });

  it('同名但类型不一样：先问人，不替人决定；合成一个字段后按第一个的类型', () => {
    const mixed: ImportSheet[] = [
      { index: 0, name: '一月', rows: 2, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'longText')] },
      { index: 1, name: '二月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'number')] },
    ];
    const ds = draftFromJob({ sheets: mixed }, [table], 't1');
    // 默认不动手：各自保持建议的类型，名字都不改
    expect(ds[0]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注', type: 'longText' } });
    expect(ds[1]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注', type: 'number' } });
    // 但提交前要拦住，让人自己定
    const cs = findNameClashes(ds);
    expect(cs).toHaveLength(1);
    expect(cs[0]).toMatchObject({ tableId: 't1', name: '备注', first: { sheet: 0, column: 1, type: 'longText' } });
    expect(cs[0]!.others).toEqual([{ sheet: 1, column: 1, type: 'number' }]);
    expect(validateDraft(ds, mixed, [table])).toEqual(['「一月」多行文本、「二月」数字 都叫「备注」，类型不一样，先定一下合不合并']);
    expect(clashText(cs[0]!, mixed)).toBe('「一月」多行文本、「二月」数字 都叫「备注」，类型不一样');
    // 选「合成一个字段」：第二个 sheet 跟着第一个的类型，冲突消失
    const merged = mergeClash(ds, cs[0]!);
    expect(merged[1]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注', type: 'longText' } });
    expect(validateDraft(merged, mixed, [table])).toEqual([]);
    // 选「另建一列」：名字由人填，两列并存
    const renamed = renameClash(ds, cs[0]!, 1, '备注（二月）');
    expect(renamed[1]!.rows[1]).toMatchObject({ kind: 'new', spec: { name: '备注（二月）', type: 'number' } });
    expect(findNameClashes(renamed)).toEqual([]);
    expect(validateDraft(renamed, mixed, [table])).toEqual([]);
  });

  it('三个 sheet 同名：一次问清楚，后两个都能各自改名', () => {
    const three: ImportSheet[] = [
      { index: 0, name: '一月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'longText')] },
      { index: 1, name: '二月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'number')] },
      { index: 2, name: '三月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'number')] },
    ];
    const ds = draftFromJob({ sheets: three }, [table], 't1');
    const cs = findNameClashes(ds);
    expect(cs).toHaveLength(1);
    expect(cs[0]!.others.map((o) => o.sheet)).toEqual([1, 2]);
    // 两个都改名后，同一个 sheet 内不再撞车
    const r1 = renameClash(ds, cs[0]!, 1, '备注二');
    const r2 = renameClash(r1, cs[0]!, 2, '备注三');
    expect(r2.map((d) => (d.rows[1] as { spec: { name: string } }).spec.name)).toEqual(['备注', '备注二', '备注三']);
    expect(findNameClashes(r2)).toEqual([]);
    expect(validateDraft(r2, three, [table])).toEqual([]);
  });
  it('同一个 sheet 里两列同名还是错（那是表头重名，不该合并）', () => {
    const dup: ImportSheet[] = [
      { index: 0, name: '一月', rows: 1, columns: [col(0, '标题', 'singleLineText'), col(1, '备注', 'longText'), col(2, '备注', 'longText')] },
    ];
    const ds = draftFromJob({ sheets: dup }, [table], 't1');
    // 上传分析时表头重名已经改成「备注 (2)」，所以这种草稿只可能人手改出来：校验兜住
    expect(validateDraft(ds, dup, [table])).toEqual(['一月：字段「备注」重复了']);
  });
});
