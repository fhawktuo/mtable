import { describe, expect, it } from 'vitest';
import { evalFormula, parseFormula, type FormulaEvalContext } from '../../../mock/formulaEval.js';
import { createDb, deriveRecord, insertRecordRow, liveTables, type MockDb } from '../../../mock/db.js';
import { applyOptions, createFieldEntity } from '../../../mock/handlers-schema.js';
import { runQuery } from '../../../mock/handlers-records.js';
import { HttpError } from '../../../mock/util.js';
import type { Field } from '../../../src/api/types.js';

/**
 * mock 公式（crates/mt-core/src/formula.rs 的第二份实现）：求值向量从 crates 的 formula.rs 单测与
 * crates/mt-api/tests/formula_functions.rs 联验移植；mock 侧再验建列、deriveRecord 派生值与依赖序。
 * 固定时钟：2026-12-17 02:00 UTC（上海 2026-12-17 10:00），与 Rust fixed_now 一致。
 */
const FIXED_NOW_MS = Date.UTC(2026, 11, 17, 2, 0, 0);
const SHANGHAI: FormulaEvalContext = { timeZone: 'Asia/Shanghai', nowMs: FIXED_NOW_MS };
const UTC: FormulaEvalContext = { timeZone: 'UTC', nowMs: FIXED_NOW_MS };

const ID_1 = '00000000-0000-0000-0000-000000000001';
const ID_2 = '00000000-0000-0000-0000-000000000002';
const R1 = `{${ID_1}}`;
const R2 = `{${ID_2}}`;

/** 没有字段引用的表达式（Rust run 同形）。 */
function run(source: string, ctx: FormulaEvalContext = UTC): { ok: true; value: unknown } | { ok: false; error: string } {
  const parsed = parseFormula(source);
  if (!parsed.ok) return parsed;
  return evalFormula(parsed.expr, () => ({ ok: false, error: '未知字段' }), ctx);
}

/** {1} {2} 取 values 里的值（Rust run_fields 同形）。 */
function runFields(source: string, values: unknown[], ctx: FormulaEvalContext = UTC) {
  const parsed = parseFormula(source);
  if (!parsed.ok) return parsed;
  return evalFormula(parsed.expr, (id) => {
    const i = id === ID_1 ? 0 : id === ID_2 ? 1 : -1;
    if (i === -1) return { ok: false, error: `未知字段 ${id}` };
    return { ok: true, value: values[i] ?? null };
  }, ctx);
}

const valueOf = (result: ReturnType<typeof run>): unknown => {
  expect(result.ok).toBe(true);
  return result.ok ? result.value : undefined;
};
const errorOf = (result: ReturnType<typeof run>): string => {
  expect(result.ok).toBe(false);
  return result.ok ? '' : result.error;
};

describe('公式求值：日期函数（P1 移植向量）', () => {
  it('EOMONTH / DATEADD 的闰日与钳制口径', () => {
    expect(valueOf(run('EOMONTH("2024-03-01", -1)'))).toBe('2024-02-29');
    expect(valueOf(run('EOMONTH("2024-01-15", 1)'))).toBe('2024-02-29');
    expect(valueOf(run('EOMONTH("2024-01-31", 0)'))).toBe('2024-01-31');
    expect(valueOf(run('EOMONTH("2024-02-29", -12)'))).toBe('2023-02-28');
    expect(valueOf(run('DATEADD("2024-01-31", 1, "month")'))).toBe('2024-02-29');
    expect(valueOf(run('DATEADD("2024-03-31", -1, "month")'))).toBe('2024-02-29');
    expect(valueOf(run('DATEADD("2024-02-29", 1, "year")'))).toBe('2025-02-28');
    expect(valueOf(run('DATEADD("2023-02-28", 1, "year")'))).toBe('2024-02-28');
    expect(valueOf(run('DATEADD("2024-12-31", 1, "day")'))).toBe('2025-01-01');
    expect(valueOf(run('DATEADD("2024-02-28", -1, "week")'))).toBe('2024-02-21');
    expect(valueOf(run('DATEADD("2024-01-31", 1, "MONTH")'))).toBe('2024-02-29');
    // 年月日与星期一=1…星期日=7
    expect(valueOf(run('YEAR("2024-02-29")'))).toBe(2024);
    expect(valueOf(run('MONTH("2024-02-29")'))).toBe(2);
    expect(valueOf(run('DAY("2024-02-29")'))).toBe(29);
    expect(valueOf(run('WEEKDAY("2024-02-29")'))).toBe(4);
    expect(valueOf(run('WEEKDAY("2026-02-16")'))).toBe(1);
    expect(valueOf(run('WEEKDAY("2026-02-22")'))).toBe(7);
  });

  it('EOMONTH(TODAY(), 0) 取注入时钟所在月的月末', () => {
    expect(valueOf(run('TODAY()', SHANGHAI))).toBe('2026-12-17');
    expect(valueOf(run('EOMONTH(TODAY(), 0)', SHANGHAI))).toBe('2026-12-31');
    expect(valueOf(run('DAYS(TODAY(), "2026-12-15")', SHANGHAI))).toBe(2);
  });

  it('YEAR 对日期时间按请求时区换算到本地日（同一瞬间上海 2027 / UTC 2026）', () => {
    const instant = '2026-12-31T16:30:00.000Z';
    expect(valueOf(runFields(`YEAR(${R1})`, [instant], SHANGHAI))).toBe(2027);
    expect(valueOf(runFields(`YEAR(${R1})`, [instant], UTC))).toBe(2026);
    // 带偏移的写法是同一瞬间：上海 2027-01-01 → UTC 看是 2026-12-31
    expect(valueOf(runFields(`YEAR(${R1})`, ['2027-01-01T00:30:00+08:00'], UTC))).toBe(2026);
    // 纯日期是日历日，不随时区变
    expect(valueOf(runFields(`DAY(${R1})`, ['2026-12-31'], SHANGHAI))).toBe(31);
    expect(valueOf(runFields(`DAY(${R1})`, ['2026-12-31'], UTC))).toBe(31);
    expect(valueOf(runFields(`DAYS(${R1}, "2027-01-03")`, [instant], SHANGHAI))).toBe(-2);
    expect(valueOf(runFields(`DAYS(${R1}, "2027-01-03")`, [instant], UTC))).toBe(-3);
  });

  it('非法单位 / 非整数偏移 / 坏参数进单元格错误；空值传播成 null', () => {
    expect(errorOf(run('DATEADD("2024-01-31", 1, "fortnight")'))).toContain('day / week / month / year');
    expect(run('DATEADD("2024-01-31", 1.5, "month")').ok).toBe(false);
    expect(run('EOMONTH("2024-01-31", 0.5)').ok).toBe(false);
    expect(run('DATEADD("2024-01-31", 99999999999, "year")').ok).toBe(false);
    expect(run('YEAR(20240229)').ok).toBe(false);
    expect(run('YEAR(TRUE)').ok).toBe(false);
    expect(run('YEAR("2024-2-9")').ok).toBe(false);
    expect(run('YEAR("去年")').ok).toBe(false);
    expect(run('YEAR("")').ok).toBe(false);
    expect(run('DATEADD("2024-01-31", 1, 3)').ok).toBe(false);
    for (const source of ['YEAR(NULL)', 'EOMONTH("2024-01-31", NULL)', 'DATEADD(NULL, 1, "month")', 'DATEADD("2024-01-31", 1, NULL)']) {
      expect(valueOf(run(source))).toBeNull();
    }
    expect(valueOf(runFields(`WEEKDAY(${R1})`, [null]))).toBeNull();
    expect(valueOf(runFields(`DAYS(${R1}, TODAY())`, [null]))).toBeNull();
  });
});

describe('公式求值：文本函数（P2 移植向量）', () => {
  it('LEN 严格只接文本；LEFT / RIGHT 按 Unicode 字符数', () => {
    expect(valueOf(run('LEN("甲🙂")'))).toBe(2);
    expect(valueOf(run('LEN("")'))).toBe(0);
    expect(valueOf(run('LEFT("甲🙂", 1)'))).toBe('甲');
    expect(valueOf(run('RIGHT("甲🙂", 1)'))).toBe('🙂');
    for (const source of ['LEN(123)', 'LEN(1.5)', 'LEN(true)']) {
      expect(errorOf(run(source))).toBe('LEN 需要文本值');
    }
    const arr = [1, 2];
    expect(errorOf(runFields(`LEN(${R1})`, [arr]))).toBe('LEN 需要文本值');
    expect(valueOf(run('LEN(NULL)'))).toBeNull();
    expect(valueOf(runFields(`UPPER(${R1})`, [null]))).toBeNull();
  });

  it('CONTAINS 区分大小写；TRIM / UPPER / LOWER / LEFT 边界', () => {
    expect(valueOf(run('CONTAINS("Ab", "ab")'))).toBe(false);
    expect(valueOf(run('CONTAINS("Ab", "Ab")'))).toBe(true);
    expect(valueOf(run('UPPER("Ab")'))).toBe('AB');
    expect(valueOf(run('LOWER("Ab")'))).toBe('ab');
    expect(valueOf(run('TRIM("\\t甲 乙\\t")'))).toBe('甲 乙');
    expect(valueOf(run('LEFT("abc", 0)'))).toBe('');
    expect(valueOf(run('LEFT("ab", 10)'))).toBe('ab');
    expect(valueOf(run('RIGHT("ab", 10)'))).toBe('ab');
    expect(run('LEFT("abc", -1)').ok).toBe(false);
    expect(run('RIGHT("abc", -1)').ok).toBe(false);
    expect(run('LEFT("abc", 1.5)').ok).toBe(false);
  });

  it('SUBSTITUTE：等量替换 34 万 a 不误报超上限；扩大替换照常拒', () => {
    expect(valueOf(run('SUBSTITUTE("aba", "a", "x")'))).toBe('xbx');
    expect(valueOf(run('SUBSTITUTE("aba", "a", "")'))).toBe('b');
    expect(valueOf(run('SUBSTITUTE("aaaa", "aa", "b")'))).toBe('bb');
    expect(run('SUBSTITUTE("abc", "", "x")').ok).toBe(false);
    const many = 'a'.repeat(340_000);
    // 等量替换：长度没涨，不误报
    expect(valueOf(runFields(`SUBSTITUTE(${R1}, "a", "a")`, [many]))).toBe(many);
    // 缩小替换照常
    expect(valueOf(runFields(`SUBSTITUTE(${R1}, "a", "")`, [many]))).toBe('');
    // 真实扩大替换超限仍拒：34 万 a 各换成 100 字符
    const long = 'b'.repeat(100);
    expect(runFields(`SUBSTITUTE(${R1}, "a", ${R2})`, [many, long]).ok).toBe(false);
    // 精确上限：结果长 = 原长 + 出现次数 ×（新长 − 被换长）；正好到上限不拒，多一个字符就拒
    const base = 'a'.repeat(1000);
    expect(valueOf(runFields(`SUBSTITUTE(${R1}, "a", ${R2})`, [base, 'b'.repeat(600)]))).toBe('b'.repeat(600_000));
    const edgeLen = (32 * 20_000 - 1000) / 1000 + 1;
    expect(runFields(`SUBSTITUTE(${R1}, "a", ${R2})`, [base, 'b'.repeat(edgeLen)]).ok).toBe(true);
    expect(runFields(`SUBSTITUTE(${R1}, "a", ${R2})`, [base, 'b'.repeat(edgeLen + 1)]).ok).toBe(false);
    // 1000 个 a 各换成 20000 个 b：2000 万字符，超上限
    expect(runFields(`SUBSTITUTE(${R1}, "a", ${R2})`, [base, 'b'.repeat(20_000)]).ok).toBe(false);
  });

  it('CONCAT 空值当空串', () => {
    expect(valueOf(run('CONCAT("a", NULL)'))).toBe('a');
    expect(valueOf(run('CONCAT("a", "b")'))).toBe('ab');
  });
});

describe('公式求值：数学与空值函数（P2 移植向量）', () => {
  it('MIN / MAX / FLOOR / CEILING / MOD / POWER', () => {
    expect(valueOf(run('MIN(-2, 3)'))).toBe(-2);
    expect(valueOf(run('MAX(-2, 3)'))).toBe(3);
    expect(valueOf(run('MIN(5)'))).toBe(5);
    expect(valueOf(run('MAX(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)'))).toBe(10);
    expect(valueOf(run('FLOOR(-1.2)'))).toBe(-2);
    expect(valueOf(run('CEILING(-1.2)'))).toBe(-1);
    expect(valueOf(run('FLOOR(2)'))).toBe(2);
    expect(valueOf(run('MOD(-3, 2)'))).toBe(1);
    expect(valueOf(run('MOD(3, 2)'))).toBe(1);
    expect(valueOf(run('MOD(-3, -2)'))).toBe(-1);
    expect(valueOf(run('MOD(5.5, 2)'))).toBe(1.5);
    expect(valueOf(run('POWER(2, 3)'))).toBe(8);
    expect(valueOf(run('POWER(-2, 3)'))).toBe(-8);
    expect(valueOf(run('POWER(4, 0.5)'))).toBe(2);
  });

  it('负数开偶次根、除零、超范围、类型不对 → 单元格错误；空值传播成 null', () => {
    for (const source of ['POWER(-1, 0.5)', 'POWER(0, -1)', 'POWER(10, 1000)', 'MOD(3, 0)', 'POWER(2, "3")', '1 / 0']) {
      const result = run(source);
      if (result.ok) throw new Error(`${source} should have thrown an error`);
    }
    expect(valueOf(run('MOD(3, NULL)'))).toBeNull();
    expect(valueOf(run('FLOOR(NULL)'))).toBeNull();
    expect(valueOf(run('MIN(NULL, 1)'))).toBeNull();
  });

  it('ISBLANK 只认 null / 空串；COALESCE 惰性取首个非空', () => {
    expect(valueOf(run('ISBLANK(NULL)'))).toBe(true);
    expect(valueOf(run('ISBLANK("")'))).toBe(true);
    expect(valueOf(run('ISBLANK(0)'))).toBe(false);
    expect(valueOf(run('ISBLANK(FALSE)'))).toBe(false);
    expect(valueOf(run('ISBLANK(" ")'))).toBe(false);
    expect(valueOf(run('COALESCE(NULL, "", 0, 1 / 0)'))).toBe(0);
    expect(valueOf(run('COALESCE(NULL, "", FALSE)'))).toBe(false);
    expect(valueOf(run('COALESCE(NULL, "")'))).toBeNull();
    expect(valueOf(runFields(`COALESCE(${R1}, "无")`, [null], SHANGHAI))).toBe('无');
    expect(valueOf(runFields(`COALESCE(${R1}, ${R2})`, [null, 7]))).toBe(7);
    expect(run('COALESCE(1 / 0, 0)').ok).toBe(false);
  });
});

describe('公式求值：逻辑、比较、null 传播与解析错误', () => {
  it('IF 惰性只算命中的分支；AND / OR 空值传播', () => {
    expect(valueOf(run('IF(1 > 2, 1 / 0, 7)'))).toBe(7);
    expect(valueOf(runFields(`IF(${R1} > 10, ROUND(${R1} * 2.5, 1), 1 / 0)`, [12]))).toBe(30);
    expect(valueOf(run('IF(NULL, 1, 2)'))).toBe(2);
    expect(valueOf(run('AND(TRUE, NULL)'))).toBeNull();
    expect(valueOf(run('OR(FALSE, NULL)'))).toBeNull();
    expect(run('AND(TRUE, 1)').ok).toBe(false);
    expect(valueOf(run('NOT(FALSE)'))).toBe(true);
  });

  it('比较按类型；跨类型报错；算术空值传播', () => {
    expect(valueOf(run('1 < 2'))).toBe(true);
    expect(valueOf(run('"a" != "b"'))).toBe(true);
    expect(valueOf(run('TRUE > FALSE'))).toBe(true);
    expect(errorOf(run('1 = "a"'))).toBe('比较的值类型不同');
    expect(valueOf(run('1 + NULL'))).toBeNull();
    expect(valueOf(run('-(-3)'))).toBe(3);
  });

  it('解析错误与 crates 文案一致', () => {
    expect(errorOf(run('FOO(1)'))).toBe('未知函数 FOO');
    expect(errorOf(run('SUM(1)'))).toBe('未知函数 SUM');
    expect(errorOf(run('LEFT("a")'))).toBe('LEFT 的参数数量不正确');
    expect(errorOf(run('TODAY(1)'))).toBe('TODAY 的参数数量不正确');
    expect(errorOf(run('MIN()'))).toBe('MIN 的参数数量不正确');
    expect(errorOf(run('COALESCE()'))).toBe('COALESCE 的参数数量不正确');
    expect(errorOf(run('SUBSTITUTE("a", "b")'))).toBe('SUBSTITUTE 的参数数量不正确');
    expect(run('1 +').ok).toBe(false);
    expect(errorOf(run('1 2'))).toBe('公式末尾有多余内容');
    expect(errorOf(run('x'))).toBe('未知名称 X');
    expect(errorOf(run('('.repeat(80) + ')'.repeat(80)))).toBe('公式嵌套过深');
    expect(errorOf(run(`{不是uuid} + 1`))).toBe('字段引用必须使用 UUID');
    expect(errorOf(run('{00000000-0000-0000-0000'))).toBe('字段引用缺少 }');
    expect(errorOf(run('"未闭合'))).toBe('文本缺少结束引号');
    expect(errorOf(run('!'))).toBe('请使用 != 比较');
    expect(errorOf(run('$'))).toBe('不支持的字符 $');
    expect(errorOf(run('a'.repeat(4100)))).toBe('公式不能超过 4096 字节');
    expect(errorOf(run(`1${'+'.repeat(300)}1`))).toBe('公式过于复杂');
    expect(run(`MIN(${Array.from({ length: 32 }, (_, i) => i + 1).join(',')})`).ok).toBe(true);
    expect(run(`MIN(${Array.from({ length: 33 }, (_, i) => i + 1).join(',')})`).ok).toBe(false);
  });
});

/* ---------- mock 集成：建公式列、deriveRecord 派生值、依赖序与环保护 ---------- */

/** 与 crates/mt-api/tests/formula_functions.rs 的 sample 同口径：四个原值字段 + 六个公式列。 */
function setupFormulas(db: MockDb) {
  const base = [...db.bases.values()][0]!;
  const table = liveTables(db, base.id)[0]!;
  const date = createFieldEntity(db, table, { name: '签约日', type: 'date', options: {} }) as Field;
  const time = createFieldEntity(db, table, { name: '时点', type: 'dateTime', options: {} }) as Field;
  const note = createFieldEntity(db, table, { name: '摘要源', type: 'singleLineText', options: {} }) as Field;
  const qty = createFieldEntity(db, table, { name: '个数', type: 'number', options: {} }) as Field;
  const add = (name: string, expression: string, resultType: string) =>
    createFieldEntity(db, table, { name, type: 'formula', options: { expression, resultType } }) as Field;
  const year = add('公式年', `YEAR({${date.id}})`, 'number');
  const monthEnd = add('公式月末', `EOMONTH({${date.id}}, 1)`, 'date');
  const summary = add('公式摘要', `IF(ISBLANK({${note.id}}), "无", UPPER(LEFT({${note.id}}, 3)))`, 'text');
  const noteLen = add('公式摘要长', `COALESCE(LEN({${note.id}}), 0)`, 'number');
  const square = add('公式平方', `POWER({${qty.id}}, 2)`, 'number');
  const timeYear = add('公式时点年', `YEAR({${time.id}})`, 'number');
  return { db, table, date, time, note, qty, year, monthEnd, summary, noteLen, square, timeYear, add };
}

describe('mock 公式列：建列与读时派生值', () => {
  it('建公式列不再报「不支持的字段类型」，options 归一为 {expression, resultType}', () => {
    const { db, table } = setupFormulas(createDb());
    const created = createFieldEntity(db, table, { name: '公式今天', type: 'formula', options: { expression: 'EOMONTH(TODAY(), 0)', resultType: 'date' } }) as Field;
    expect(created.type).toBe('formula');
    expect(created.options).toEqual({ expression: 'EOMONTH(TODAY(), 0)', resultType: 'date' });
  });

  it('保存校验：解析失败 → 422；缺 resultType → 400，details.field 定位 options.*', () => {
    const { db, table } = setupFormulas(createDb());
    const bad = (options: unknown, status = 400) => {
      try {
        createFieldEntity(db, table, { name: '坏', type: 'formula', options });
        return '';
      } catch (e) {
        const err = e as HttpError;
        expect(err).toBeInstanceOf(HttpError);
        expect(err.status).toBe(status);
        return String((err.details as { field?: string }).field);
      }
    };
    expect(bad({ expression: 'FOO(1)', resultType: 'number' }, 422)).toBe('options.expression');
    expect(bad({ expression: 'LEFT("a")', resultType: 'number' }, 422)).toBe('options.expression');
    expect(bad({ expression: '', resultType: 'number' })).toBe('options.expression');
    expect(bad({ expression: '1 + 1' })).toBe('options.resultType');
    expect(bad({ expression: '1 + 1', resultType: 'money' })).toBe('options.resultType');
  });

  it('deriveRecord 返回公式派生值（formula_functions.rs 三行样本），响应 data 不混公式值', () => {
    const s = setupFormulas(createDb());
    const rowA = insertRecordRow(s.db, s.table.id, { [s.date.id]: '2024-02-29', [s.time.id]: '2026-12-31T16:30:00.000Z', [s.qty.id]: 3 }, s.db.clock());
    const rowB = insertRecordRow(s.db, s.table.id, { [s.date.id]: '2024-01-31', [s.time.id]: '2026-12-31T08:30:00.000Z', [s.note.id]: 'hello world', [s.qty.id]: -2 }, s.db.clock());
    const rowC = insertRecordRow(s.db, s.table.id, { [s.date.id]: '2025-12-03', [s.time.id]: '2027-01-01T00:30:00+08:00', [s.note.id]: '甲乙', [s.qty.id]: 5 }, s.db.clock());
    const expected = [
      { [s.year.id]: 2024, [s.monthEnd.id]: '2024-03-31', [s.summary.id]: '无', [s.noteLen.id]: 0, [s.square.id]: 9, [s.timeYear.id]: 2027 },
      { [s.year.id]: 2024, [s.monthEnd.id]: '2024-02-29', [s.summary.id]: 'HEL', [s.noteLen.id]: 11, [s.square.id]: 4, [s.timeYear.id]: 2026 },
      { [s.year.id]: 2025, [s.monthEnd.id]: '2026-01-31', [s.summary.id]: '甲乙', [s.noteLen.id]: 2, [s.square.id]: 25, [s.timeYear.id]: 2027 },
    ];
    for (const [row, want] of [[rowA, expected[0]], [rowB, expected[1]], [rowC, expected[2]]] as const) {
      expect(deriveRecord(s.db, s.table.id, row)).toEqual(want);
    }
    // 响应层：derived 带键、data 不带（runQuery 与 handlers 读路径共用 toRecordDerived 的形状）
    const res = runQuery(s.db, { tableId: s.table.id, saved: { filter: null, sort: [] } }, {});
    const row = res.records.find((r) => r.id === rowA.id)!;
    expect(row.derived![s.square.id]).toBe(9);
    expect(row.data[s.square.id]).toBeUndefined();
  });

  it('按请求时区计算公式后再筛选、排序和分组，并返回单元格错误', () => {
    const s = setupFormulas(createDb());
    const error = s.add('公式错误', 'UPPER(123)', 'text');
    const late = insertRecordRow(s.db, s.table.id, { [s.time.id]: '2027-01-01T02:00:00Z', [s.qty.id]: 3 }, s.db.clock());
    const newer = insertRecordRow(s.db, s.table.id, { [s.time.id]: '2026-12-31T16:30:00Z', [s.qty.id]: 3 }, s.db.clock());
    const older = insertRecordRow(s.db, s.table.id, { [s.time.id]: '2026-11-01T00:00:00Z', [s.qty.id]: 2 }, s.db.clock());
    const source = { tableId: s.table.id, saved: { filter: null, sort: [] } };
    const query: Parameters<typeof runQuery>[2] = {
      filter: { conj: 'and', children: [{ fieldId: s.timeYear.id, op: 'eq', value: 2026 }] },
      sort: [{ fieldId: s.square.id, direction: 'asc' }],
      groupBy: { fieldId: s.timeYear.id, direction: 'asc' },
    };
    const page = runQuery(s.db, source, { ...query, timeZone: 'UTC' });
    expect(page.records.map((r) => r.id)).toEqual([older.id, newer.id]);
    expect(page.recordGroups).toEqual(['2026', '2026']);
    expect(page.records[0]?.formulaErrors?.[error.id]).toBe('UPPER 需要文本值');
    expect(runQuery(s.db, source, { ...query, timeZone: 'Asia/Shanghai' }).records.map((r) => r.id)).toEqual([older.id]);
    expect(runQuery(s.db, source, { timeZone: 'UTC' }).records.find((r) => r.id === late.id)?.derived?.[s.timeYear.id]).toBe(2027);
  });

  it('公式引用本行字段与另一个公式字段：按依赖序求值；单选引用换成选项名', () => {
    const s = setupFormulas(createDb());
    const double = s.add('公式双倍', `{${s.square.id}} + 1`, 'number');
    const status = createFieldEntity(s.db, s.table, { name: '状态', type: 'singleSelect', options: { choices: [{ name: '进行中', color: null }, { name: '完成', color: null }] } }) as Field;
    const done = status.options!.choices!.find((c) => c.name === '完成')!;
    const labeled = s.add('公式状态文本', `CONCAT({${status.id}}, "!")`, 'text');
    const row = insertRecordRow(s.db, s.table.id, { [s.qty.id]: 3, [status.id]: done.id }, s.db.clock());
    const derived = deriveRecord(s.db, s.table.id, row)!;
    expect(derived[s.square.id]).toBe(9);
    expect(derived[double.id]).toBe(10);
    expect(derived[labeled.id]).toBe('完成!');
  });

  it('错误单元格：坏公式列 derived 为 null，同一行其它公式列照常有值', () => {
    const s = setupFormulas(createDb());
    const badUnit = s.add('公式坏单位', `DATEADD({${s.date.id}}, 1, "fortnight")`, 'date');
    const row = insertRecordRow(s.db, s.table.id, { [s.date.id]: '2024-02-29', [s.qty.id]: 3 }, s.db.clock());
    const derived = deriveRecord(s.db, s.table.id, row)!;
    expect(derived[badUnit.id]).toBeNull();
    expect(derived[s.year.id]).toBe(2024);
    expect(derived[s.square.id]).toBe(9);
  });

  it('公式引用不存在字段与循环引用：环保护下 derived 为 null，不死循环', () => {
    const { db, table, add } = setupFormulas(createDb());
    const missing = '{00000000-0000-0000-0000-000000000009} + 1';
    expect(() => add('公式幽灵', missing, 'number')).toThrow(expect.objectContaining({ status: 422, code: 'FORMULA_REF_UNKNOWN' }));
    const ghost = add('公式幽灵', '1', 'number');
    ghost.options = { expression: missing, resultType: 'number' };
    const a = add('公式环A', '1', 'number');
    const b = add('公式环B', `{${a.id}} + 1`, 'number');
    expect(() => applyOptions(db, a, { expression: `{${b.id}} + 1`, resultType: 'number' })).toThrow(expect.objectContaining({ status: 422, code: 'FORMULA_CYCLE' }));
    // 把环A 的引用改写成指向 环B（直接改库里 options，绕过 createFieldEntity 的创建序限制）
    a.options = { expression: `{${b.id}} + 1`, resultType: 'number' };
    const row = insertRecordRow(db, table.id, {}, db.clock());
    const derived = deriveRecord(db, table.id, row)!;
    expect(derived[ghost.id]).toBeNull();
    expect(derived[a.id]).toBeNull();
    expect(derived[b.id]).toBeNull();
  });

  it('公式引用汇总字段：优先取派生值（derived 先于 data）', () => {
    const db = createDb();
    const base = [...db.bases.values()][0]!;
    const tables = liveTables(db, base.id);
    const source = tables[0]!;
    const target = tables[1]!;
    const holder = createFieldEntity(db, source, { name: '户名', type: 'singleLineText', options: {} }) as Field;
    const acct = createFieldEntity(db, target, { name: '账户名', type: 'singleLineText', options: {} }) as Field;
    const amount = createFieldEntity(db, target, { name: '金额', type: 'number', options: {} }) as Field;
    const link = createFieldEntity(db, source, { name: '关联流水', type: 'link', options: { tableId: target.id } }) as Field;
    const rollup = createFieldEntity(db, source, { name: '金额合计', type: 'rollup', options: { linkFieldId: link.id, targetFieldId: amount.id, agg: 'sum' } }) as Field;
    const doubled = createFieldEntity(db, source, { name: '双倍合计', type: 'formula', options: { expression: `{${rollup.id}} * 2`, resultType: 'number' } }) as Field;
    const targetRow = insertRecordRow(db, target.id, { [acct.id]: '工资卡', [amount.id]: 100 }, db.clock());
    const row = insertRecordRow(db, source.id, { [holder.id]: '工资卡', [link.id]: [targetRow.id] }, db.clock());
    const derived = deriveRecord(db, source.id, row)!;
    expect(derived[rollup.id]).toBe(100);
    expect(derived[doubled.id]).toBe(200);
  });
});
