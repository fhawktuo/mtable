
import { describe, expect, it } from 'vitest';
import { createDb, liveFields, liveTables } from '../../mock/db.js';
import type { RecordItem } from '@/api/types';
import { computeAggFormula, evaluateAggFormula, isAggregateFormula, parseAggFormula, validateAggFormula, type ParsedAggFormula } from './aggFormula';

const db = createDb();
const base = [...db.bases.values()][0]!;
const ledger = liveTables(db, base.id).find((t) => t.name === '收支流水')!;
const fields = liveFields(db, ledger.id);
const byName = (n: string) => fields.find((f) => f.name === n)!;
const A = byName('金额').id;
const T = byName('摘要').id;

/** 解析必须成功，否则把错误抛出来方便定位 */
function parse(source: string): ParsedAggFormula {
  const r = parseAggFormula(source);
  if (!r.ok) throw new Error(r.error);
  return r.formula;
}

const errorOf = (source: string) => {
  const r = parseAggFormula(source);
  return r.ok ? null : r.error;
};

describe('聚合公式：语法与形状（与服务端 agg_formula.rs 同样的限制与文案）', () => {
  it('解析出按首次出现去重的汇总项，COUNT() 记为记录数', () => {
    const f = parse(`ROUND(SUM({${A}}) / COUNT() * 100, 2) + SUM({${A}}) - AVG({${A}})`);
    expect(f.aggregates).toEqual([{ fn: 'sum', fieldId: A }, { fn: 'avg', fieldId: A }]);
    expect(f.countsRows).toBe(true);
    expect(parse(`COUNT()`).aggregates).toEqual([]);
    expect(parse(`DISTINCT({${T}})`).aggregates).toEqual([{ fn: 'distinct', fieldId: T }]);
  });
  it('字段只能出现在汇总函数里，结果必须是数字', () => {
    expect(errorOf('')).toBe('公式不能为空');
    expect(errorOf(`{${A}} + 1`)).toBe('字段只能写在汇总函数里，如 SUM([字段])');
    expect(errorOf(`SUM(1)`)).toBe('SUM 里只能放一个字段，写成 SUM([字段])');
    expect(errorOf(`COUNT(1)`)).toBe('COUNT 里只能放一个字段，写成 COUNT([字段])');
    expect(errorOf(`AVG()`)).toBe('AVG 里只能放一个字段，写成 AVG([字段])');
    expect(errorOf(`SUM({${A}}, {${A}})`)).toBe('SUM 的参数数量不正确');
    expect(errorOf(`SUM({${A}}) > 0`)).toBe('公式的结果必须是数字，比较只能写在 IF 的条件里');
    expect(errorOf(`NOT(TRUE) + 1`)).toBe('公式的结果必须是数字，AND / OR / NOT 只能写在 IF 的条件里');
    expect(errorOf(`"x" + SUM({${A}})`)).toBe('公式里只能用数字常量');
    expect(errorOf(`IF(SUM({${A}}), 1, 2)`)).toBe('IF 的条件需要比较或逻辑运算，如 SUM([字段]) > 0');
    // AND / OR / NOT 是函数，不是中缀运算符
    expect(errorOf(`IF(AND(SUM({${A}}) > 0, NOT(SUM({${A}}) = 0)), MAX({${A}}) - MIN({${A}}), 0)`)).toBeNull();
    expect(errorOf(`IF(SUM({${A}}) > 0 AND TRUE, 1, 2)`)).toBe('函数缺少右括号');
    // 比较的两边可以是算术表达式，但条件本身必须是比较 / 逻辑运算
    expect(errorOf(`IF(SUM({${A}}) + 1 > 0, 1, 2)`)).toBeNull();
    expect(errorOf(`IF(SUM({${A}}) - 1, 1, 2)`)).toBe('IF 的条件需要比较或逻辑运算，如 SUM([字段]) > 0');
  });
  it('词法与函数白名单', () => {
    expect(errorOf(`CONCAT(SUM({${A}}), "x")`)).toBe('未知函数 CONCAT：聚合公式支持 SUM / AVG / MIN / MAX / COUNT / DISTINCT 与 ROUND / ABS / IF / AND / OR / NOT');
    expect(errorOf(`FOO({${A}})`)).toMatch(/^未知函数 FOO/);
    expect(errorOf(`SUM(foo)`)).toBe('未知名称 FOO');
    // 字段引用必须带花括号：参数之间没有逗号就当缺少右括号
    expect(errorOf(`SUM({${A}} 1)`)).toBe('函数缺少右括号');
    expect(errorOf(`SUM({${A}} +`)).toBe('此处需要值或字段');
    expect(errorOf(`SUM({${A}}) 1`)).toBe('公式末尾有多余内容');
    expect(errorOf(`SUM({not-a-uuid})`)).toBe('字段引用必须使用 UUID');
    expect(errorOf(`SUM({${A}})! = 1`)).toBe('请使用 != 比较');
    expect(errorOf(`SUM({${A}}) ^ 1`)).toBe('不支持的字符 ^');
    expect(errorOf(`1.2.3 * SUM({${A}})`)).toBe('数字格式不正确');
    expect(errorOf(`ROUND(SUM({${A}}), 1, 2)`)).toBe('ROUND 的参数数量不正确');
  });
  it('至少一个汇总项、最多 10 个不同的汇总项', () => {
    expect(errorOf('1 + 2')).toBe('公式里至少要有一个汇总项，如 SUM([字段])');
    const uid = (i: number) => `00000000-0000-4000-8000-${String(i).padStart(12, '0')}`;
    const ten = Array.from({ length: 10 }, (_, i) => `SUM({${uid(i)}})`).join(' + ');
    expect(errorOf(ten)).toBeNull();
    expect(errorOf(`${ten} + COUNT({${uid(99)}})`)).toBe('公式里最多引用 10 个不同的汇总项');
  });
});

describe('聚合公式：按表校验与求值', () => {
  it('引用的字段要在表里，函数要适用于字段类型', () => {
    expect(validateAggFormula(parse(`SUM({${A}}) / COUNT()`), fields)).toBeNull();
    expect(validateAggFormula(parse('SUM({00000000-0000-4000-8000-000000000000})'), fields)).toBe('SUM([00000000-0000-4000-8000-000000000000]) 引用的字段不属于这张表');
    expect(validateAggFormula(parse(`SUM({${T}})`), fields)).toBe(`SUM([${T}]) 不能用于单行文本类型的字段 摘要`);
  });
  it('空值传播、除零、非数字结果都是 null', () => {
    const f = parse(`SUM({${A}}) / COUNT()`);
    expect(evaluateAggFormula(f, [175], 3)).toBeCloseTo(175 / 3);
    expect(evaluateAggFormula(f, [null], 3)).toBeNull();
    const zero = parse(`SUM({${A}}) / (COUNT() - 3)`);
    expect(evaluateAggFormula(zero, [175], 3)).toBeNull();
    expect(evaluateAggFormula(zero, [175], 4)).toBe(175);
    // 汇总值是文本（如日期的 MIN）也算不出来
    expect(evaluateAggFormula(parse(`MIN({${A}}) * 2`), ['2026-01-01'], 1)).toBeNull();
    expect(evaluateAggFormula(parse(`IF(SUM({${A}}) > 100, MAX({${A}}) - MIN({${A}}), 0)`), [175, 100, 25], 3)).toBe(75);
    expect(evaluateAggFormula(parse(`IF(SUM({${A}}) > 200, 1, 0)`), [175], 3)).toBe(0);
    // 条件里有空值走 else
    expect(evaluateAggFormula(parse(`IF(AVG({${A}}) > 0, 1, 0)`), [null], 0)).toBe(0);
  });
  it('ROUND 远离零取整，与服务端一致', () => {
    expect(evaluateAggFormula(parse(`ROUND(SUM({${A}}) / COUNT(), 2)`), [175], 3)).toBe(58.33);
    expect(evaluateAggFormula(parse(`ROUND(SUM({${A}}) / 2)`), [5], 1)).toBe(3);
    expect(evaluateAggFormula(parse(`ROUND(SUM({${A}}) / -2)`), [5], 1)).toBe(-3);
    expect(evaluateAggFormula(parse(`ROUND(SUM({${A}}), 9)`), [1], 1)).toBeNull();
  });
  it('按记录算：预览 / mock 用的入口', () => {
    const row = (amount: number | null): RecordItem => ({ id: 'r' + amount, tableId: ledger.id, version: 1, data: { [A]: amount }, createdAt: '', updatedAt: '', createdBy: 'me', updatedBy: 'me' });
    const rows = [row(100), row(50), row(25), row(null)];
    expect(computeAggFormula({ expr: `SUM({${A}}) / COUNT()` }, rows, fields)).toBeCloseTo(175 / 4);
    expect(computeAggFormula({ expr: `AVG({${A}})` }, rows, fields)).toBeCloseTo(175 / 3);
    expect(computeAggFormula({ expr: `{${A}} + 1` }, rows, fields)).toBeNull();
    expect(computeAggFormula({ expr: `SUM({${T}})` }, rows, fields)).toBeNull();
  });
  it('isAggregateFormula 看 expr 键', () => {
    expect(isAggregateFormula({ expr: 'COUNT()' })).toBe(true);
    expect(isAggregateFormula({ fieldId: A, fn: 'sum' })).toBe(false);
    expect(isAggregateFormula(null)).toBe(false);
  });
});
