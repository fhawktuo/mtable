import { describe, expect, it } from 'vitest';
import type { Field } from '@/api/types';
import { saveFormula, showFormula } from './formulaModel';
import { FORMULA_FUNCTION_CATEGORIES, FORMULA_FUNCTIONS, FORMULA_THIS_MONTH_SAMPLE, formulaFunctionsIn, formulaInsertion } from './formulaFunctions';

const LEGACY = ['IF', 'ROUND', 'ABS', 'NOT', 'AND', 'OR', 'DAYS', 'TODAY', 'CONCAT'];
const DATES = ['YEAR', 'MONTH', 'DAY', 'WEEKDAY', 'EOMONTH', 'DATEADD'];
const ADDED = ['COUNTIF','SUMIF','AVERAGEIF',
  'LEN', 'LEFT', 'RIGHT', 'CONTAINS', 'UPPER', 'LOWER', 'TRIM', 'SUBSTITUTE',
  'MIN', 'MAX', 'FLOOR', 'CEILING', 'MOD', 'POWER', 'ISBLANK', 'COALESCE',
];

const names = () => FORMULA_FUNCTIONS.map((f) => f.name);
const byName = (name: string) => FORMULA_FUNCTIONS.find((f) => f.name === name)!;

/** 示例里用到的字段名都造一个出来，这样示例能经 formulaModel 转成落库形态。 */
function fieldsFor(...sources: string[]): Field[] {
  const used = new Set<string>();
  for (const source of sources) for (const m of source.matchAll(/\[([^\[\]]+)\]/g)) used.add(m[1]!);
  return [...used].map((name, i) => ({ id: `00000000-0000-0000-0000-${String(i + 1).padStart(12, '0')}`, name, type: 'singleLineText' }) as Field);
}

describe('公式函数注册表', () => {
  it('原有 9 个、6 个日期、16 个新增函数都在，名称唯一', () => {
    const all = names();
    expect(new Set(all).size).toBe(all.length);
    expect(all).toHaveLength(LEGACY.length + DATES.length + ADDED.length);
    for (const name of [...LEGACY, ...DATES, ...ADDED]) expect(all).toContain(name);
    for (const name of all) expect(name).toBe(name.toUpperCase());
  });

  it('每个函数恰好在一个分类里，分类顺序与标签固定', () => {
    expect(FORMULA_FUNCTION_CATEGORIES.map((c) => c.value)).toEqual(['logical', 'text', 'math', 'date', 'null']);
    expect(FORMULA_FUNCTION_CATEGORIES.map((c) => c.label)).toEqual(['逻辑', '字符串', '数学', '日期', '空值']);
    const grouped = FORMULA_FUNCTION_CATEGORIES.flatMap((c) => formulaFunctionsIn(c.value).map((f) => f.name));
    expect(grouped.sort()).toEqual([...names()].sort());
    for (const name of ['IF', 'NOT', 'AND', 'OR']) expect(byName(name).category, name).toBe('logical');
    for (const name of ['CONCAT', 'LEN', 'LEFT', 'RIGHT', 'CONTAINS', 'UPPER', 'LOWER', 'TRIM', 'SUBSTITUTE']) expect(byName(name).category, name).toBe('text');
    for (const name of ['ROUND', 'ABS', 'MIN', 'MAX', 'FLOOR', 'CEILING', 'MOD', 'POWER']) expect(byName(name).category, name).toBe('math');
    for (const name of ['TODAY', 'DAYS', ...DATES]) expect(byName(name).category, name).toBe('date');
    for (const name of ['ISBLANK', 'COALESCE']) expect(byName(name).category, name).toBe('null');
    expect(FORMULA_FUNCTION_CATEGORIES.map((c) => formulaFunctionsIn(c.value).length)).toEqual([4, 9, 11, 8, 2]);
  });

  it('实参范围与后端一致：签名以「名称(」开头，示例能经 formulaModel 转换并原样回显', () => {
    for (const fn of FORMULA_FUNCTIONS) {
      expect(fn.signature.startsWith(`${fn.name}(`), fn.name).toBe(true);
      expect(fn.minArgs, fn.name).toBeGreaterThanOrEqual(0);
      expect(fn.minArgs, fn.name).toBeLessThanOrEqual(fn.maxArgs);
      expect(fn.maxArgs, fn.name).toBeLessThanOrEqual(32);
      expect(fn.description.length, fn.name).toBeGreaterThan(0);
      // 示例里的实参个数落在允许范围内（字符串里的逗号不算）
      const args = fn.example.slice(fn.name.length + 1, -1);
      const count = args.length ? args.split(/,(?=(?:[^"]*"[^"]*")*[^"]*$)/).length : 0;
      expect(count, `${fn.name}: ${fn.example}`).toBeGreaterThanOrEqual(fn.minArgs);
      expect(count, `${fn.name}: ${fn.example}`).toBeLessThanOrEqual(fn.maxArgs);
    }
    expect([byName('TODAY').minArgs, byName('TODAY').maxArgs]).toEqual([0, 0]);
    expect([byName('IF').minArgs, byName('IF').maxArgs]).toEqual([3, 3]);
    for (const name of ['AND', 'OR', 'MIN', 'MAX', 'COALESCE', 'CONCAT']) expect([byName(name).minArgs, byName(name).maxArgs], name).toEqual([1, 32]);
    expect([byName('ROUND').minArgs, byName('ROUND').maxArgs]).toEqual([1, 2]);

    const fields = fieldsFor(FORMULA_THIS_MONTH_SAMPLE, ...FORMULA_FUNCTIONS.map((f) => f.example));
    for (const fn of FORMULA_FUNCTIONS) {
      const saved = saveFormula(fn.example, fields);
      expect(saved.error, `${fn.name}: ${fn.example}`).toBeUndefined();
      expect(saved.expression).toMatch(/\{[0-9a-f-]{36}\}|^[^[]*$/);
      expect(showFormula(saved.expression, fields), fn.name).toBe(fn.example);
    }
    const sample = saveFormula(FORMULA_THIS_MONTH_SAMPLE, fields);
    expect(sample.error).toBeUndefined();
    expect(showFormula(sample.expression, fields)).toBe(FORMULA_THIS_MONTH_SAMPLE);
  });

  it('插入内容：有参数的函数把光标放进括号，没有参数的直接补全', () => {
    expect(formulaInsertion(byName('YEAR'))).toEqual({ text: 'YEAR()', caret: 5 });
    expect(formulaInsertion(byName('TODAY'))).toEqual({ text: 'TODAY()', caret: 7 });
  });
});
