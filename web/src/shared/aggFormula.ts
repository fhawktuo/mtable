import type { Field, RecordItem } from '../api/types.js';
import type { AggregateFormula } from '../api/types-m2-dash.js';
import type { SummaryFn } from '../api/types-m2-views.js';
import { FIELD_TYPE_LABELS, fieldValueType } from './fieldMeta.js';
import { aggregateValues, summaryFnsForField } from './groupStats.js';

/**
 * 指标卡聚合公式（合同 §2.7 `aggregate: {expr}`）的纯逻辑：解析、按表校验、求值。
 * 语义与服务端 crates/mt-core/src/agg_formula.rs 对齐（同样的错误文案、同样的空值传播），
 * 用于配置抽屉里边输入边校验、以及预览 / mock 的取数；服务端仍是权威。
 *
 * 语法与公式字段相同（{字段 ID} 引用字段），但字段只能写在 SUM / AVG / MIN / MAX / COUNT / DISTINCT
 * 的括号里（COUNT() 不带字段 = 记录数），外层是 + - * /、括号、数字常量与 ROUND / ABS / IF / AND / OR / NOT，
 * 结果必须是数字。任一汇总值为空整个结果为空，除零等算不出来的情况也是空。
 */

export const MAX_FORMULA_AGGREGATES = 10;

/** 聚合公式里允许出现的汇总函数 */
export const FORMULA_AGGREGATE_FNS: readonly SummaryFn[] = ['sum', 'avg', 'min', 'max', 'count', 'distinct'];
const SCALAR_FNS: readonly string[] = ['ROUND', 'ABS', 'IF', 'AND', 'OR', 'NOT'];
const COMPARISONS = new Set(['=', '!=', '<', '<=', '>', '>=']);

const MAX_BYTES = 4096;
const MAX_TOKENS = 256;
const MAX_DEPTH = 32;
const MAX_NUMBER_ABS = 1e15;
/** 优先级：比较 1、加减 2、乘除 3（与公式字段相同；一元负号按乘除级处理） */
const PRECEDENCE: Record<string, number> = { '=': 1, '!=': 1, '<': 1, '<=': 1, '>': 1, '>=': 1, '+': 2, '-': 2, '*': 3, '/': 3 };

type Literal = number | string | boolean | null;

type Token =
  | { kind: 'value'; value: Literal }
  | { kind: 'field'; id: string }
  | { kind: 'name'; name: string }
  | { kind: 'op'; op: string }
  | { kind: 'lparen' }
  | { kind: 'rparen' }
  | { kind: 'comma' }
  | { kind: 'end' };

const END: Token = { kind: 'end' };

export type MetricExpr =
  | { kind: 'literal'; value: Literal }
  | { kind: 'field'; fieldId: string }
  | { kind: 'unary'; op: '+' | '-'; arg: MetricExpr }
  | { kind: 'binary'; op: string; left: MetricExpr; right: MetricExpr }
  | { kind: 'call'; name: string; args: MetricExpr[] };

/** 公式里的一个汇总项；fieldId 为 null 表示 COUNT()（记录数） */
export interface FormulaAggregate {
  fn: SummaryFn;
  fieldId: string | null;
}

export interface ParsedAggFormula {
  expr: MetricExpr;
  /** 按首次出现的顺序去重后的汇总项；求值时 values 按这个顺序对位 */
  aggregates: FormulaAggregate[];
  /** 公式里用到了 COUNT() */
  countsRows: boolean;
}

export type AggFormulaParse = { ok: true; formula: ParsedAggFormula } | { ok: false; error: string };

class FormulaError extends Error {}

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const NUMBER_RE = /^\d+(\.\d+)?$/;

/* ---------- 词法与语法（与 features/field/formulaModel 展示的写法一致） ---------- */

function tokenize(source: string): Token[] {
  if (new TextEncoder().encode(source).length > MAX_BYTES) throw new FormulaError('公式不能超过 4096 字节');
  const tokens: Token[] = [];
  let i = 0;
  while (i < source.length) {
    const c = source[i]!;
    if (/\s/.test(c)) {
      i += 1;
      continue;
    }
    let token: Token;
    let next = i + 1;
    if (c === '{') {
      const end = source.indexOf('}', next);
      if (end < 0) throw new FormulaError('字段引用缺少 }');
      const id = source.slice(next, end);
      if (!UUID_RE.test(id)) throw new FormulaError('字段引用必须使用 UUID');
      token = { kind: 'field', id: id.toLowerCase() };
      next = end + 1;
    } else if (c === '"') {
      let escaped = false;
      let end = -1;
      for (let j = next; j < source.length; j += 1) {
        const ch = source[j]!;
        if (ch === '"' && !escaped) {
          end = j + 1;
          break;
        }
        escaped = ch === '\\' && !escaped;
      }
      if (end < 0) throw new FormulaError('文本缺少结束引号');
      let text: unknown;
      try {
        text = JSON.parse(source.slice(i, end));
      } catch {
        throw new FormulaError('文本转义不合法');
      }
      token = { kind: 'value', value: String(text) };
      next = end;
    } else if (c === '(') {
      token = { kind: 'lparen' };
    } else if (c === ')') {
      token = { kind: 'rparen' };
    } else if (c === ',') {
      token = { kind: 'comma' };
    } else if ('+-*/=!<>'.includes(c)) {
      let op = c;
      if ('!<>'.includes(c) && source[next] === '=') {
        op = `${c}=`;
        next += 1;
      }
      if (op === '!') throw new FormulaError('请使用 != 比较');
      token = { kind: 'op', op };
    } else if (/[\d.]/.test(c)) {
      let j = i;
      while (j < source.length && /[\d.]/.test(source[j]!)) j += 1;
      const text = source.slice(i, j);
      if (!NUMBER_RE.test(text)) throw new FormulaError('数字格式不正确');
      token = { kind: 'value', value: Number(text) };
      next = j;
    } else if (/[A-Za-z_]/.test(c)) {
      let j = i;
      while (j < source.length && /[A-Za-z0-9_]/.test(source[j]!)) j += 1;
      token = { kind: 'name', name: source.slice(i, j).toUpperCase() };
      next = j;
    } else {
      throw new FormulaError(`不支持的字符 ${c}`);
    }
    tokens.push(token);
    if (tokens.length > MAX_TOKENS) throw new FormulaError('公式过于复杂');
    i = next;
  }
  tokens.push(END);
  return tokens;
}

class Parser {
  private pos = 0;

  constructor(private readonly tokens: Token[]) {}

  private peek(): Token {
    return this.tokens[this.pos] ?? END;
  }

  private take(): Token {
    return this.tokens[this.pos++] ?? END;
  }

  atEnd(): boolean {
    return this.peek().kind === 'end';
  }

  expr(min: number, depth: number): MetricExpr {
    if (depth > MAX_DEPTH) throw new FormulaError('公式嵌套过深');
    let lhs: MetricExpr;
    const first = this.take();
    switch (first.kind) {
      case 'value':
        lhs = { kind: 'literal', value: first.value };
        break;
      case 'field':
        lhs = { kind: 'field', fieldId: first.id };
        break;
      case 'op': {
        if (first.op !== '-' && first.op !== '+') throw new FormulaError('此处需要值或字段');
        lhs = { kind: 'unary', op: first.op, arg: this.expr(PRECEDENCE['*']!, depth + 1) };
        break;
      }
      case 'lparen': {
        const inner = this.expr(0, depth + 1);
        if (this.take().kind !== 'rparen') throw new FormulaError('缺少右括号');
        lhs = inner;
        break;
      }
      case 'name': {
        if (first.name === 'TRUE' || first.name === 'FALSE' || first.name === 'NULL') {
          lhs = { kind: 'literal', value: first.name === 'TRUE' ? true : first.name === 'FALSE' ? false : null };
          break;
        }
        if (this.take().kind !== 'lparen') throw new FormulaError(`未知名称 ${first.name}`);
        const args: MetricExpr[] = [];
        if (this.peek().kind !== 'rparen') {
          for (;;) {
            args.push(this.expr(0, depth + 1));
            if (this.peek().kind !== 'comma') break;
            this.take();
          }
        }
        if (this.take().kind !== 'rparen') throw new FormulaError('函数缺少右括号');
        if (!isKnownFunction(first.name)) {
          throw new FormulaError(`未知函数 ${first.name}：聚合公式支持 SUM / AVG / MIN / MAX / COUNT / DISTINCT 与 ROUND / ABS / IF / AND / OR / NOT`);
        }
        if (!arityOk(first.name, args.length)) throw new FormulaError(`${first.name} 的参数数量不正确`);
        lhs = { kind: 'call', name: first.name, args };
        break;
      }
      default:
        throw new FormulaError('此处需要值或字段');
    }
    for (;;) {
      const next = this.peek();
      if (next.kind !== 'op') break;
      const precedence = PRECEDENCE[next.op]!;
      if (precedence < min) break;
      this.take();
      lhs = { kind: 'binary', op: next.op, left: lhs, right: this.expr(precedence + 1, depth + 1) };
    }
    return lhs;
  }
}

function isKnownFunction(name: string): boolean {
  return (FORMULA_AGGREGATE_FNS as readonly string[]).includes(name.toLowerCase()) || SCALAR_FNS.includes(name);
}

function arityOk(name: string, count: number): boolean {
  switch (name) {
    case 'IF': return count === 3;
    case 'ROUND': return count >= 1 && count <= 2;
    case 'ABS':
    case 'NOT': return count === 1;
    case 'AND':
    case 'OR': return count >= 1 && count <= 32;
    default: return count <= 1;
  }
}

/** 汇总函数名 → 合同 §2.2 的汇总函数；不是汇总函数返回 null */
function aggregateFn(name: string): SummaryFn | null {
  const fn = name.toLowerCase();
  return (FORMULA_AGGREGATE_FNS as readonly string[]).includes(fn) ? (fn as SummaryFn) : null;
}

/* ---------- 形状检查：字段只能出现在汇总函数里，结果必须是数字 ---------- */

interface Shape {
  aggregates: FormulaAggregate[];
  countsRows: boolean;
}

const CONDITION_HINT = 'IF 的条件需要比较或逻辑运算，如 SUM([字段]) > 0';

function checkNumber(e: MetricExpr, shape: Shape): void {
  switch (e.kind) {
    case 'literal':
      if (typeof e.value === 'number' || e.value === null) return;
      throw new FormulaError('公式里只能用数字常量');
    case 'field':
      throw new FormulaError('字段只能写在汇总函数里，如 SUM([字段])');
    case 'unary':
      checkNumber(e.arg, shape);
      return;
    case 'binary':
      if (COMPARISONS.has(e.op)) throw new FormulaError('公式的结果必须是数字，比较只能写在 IF 的条件里');
      checkNumber(e.left, shape);
      checkNumber(e.right, shape);
      return;
    case 'call': {
      const fn = aggregateFn(e.name);
      if (fn) return collectAggregate(e.name, fn, e.args, shape);
      switch (e.name) {
        case 'IF':
          checkCondition(e.args[0]!, shape);
          checkNumber(e.args[1]!, shape);
          checkNumber(e.args[2]!, shape);
          return;
        case 'ROUND':
          checkNumber(e.args[0]!, shape);
          if (e.args.length === 2) checkNumber(e.args[1]!, shape);
          return;
        case 'ABS':
          checkNumber(e.args[0]!, shape);
          return;
        default:
          throw new FormulaError('公式的结果必须是数字，AND / OR / NOT 只能写在 IF 的条件里');
      }
    }
  }
}

function checkCondition(e: MetricExpr, shape: Shape): void {
  switch (e.kind) {
    case 'literal':
      if (typeof e.value === 'boolean') return;
      throw new FormulaError(CONDITION_HINT);
    case 'binary':
      if (!COMPARISONS.has(e.op)) throw new FormulaError(CONDITION_HINT);
      checkNumber(e.left, shape);
      checkNumber(e.right, shape);
      return;
    case 'call': {
      if (e.name === 'AND' || e.name === 'OR') {
        e.args.forEach((arg) => checkCondition(arg, shape));
        return;
      }
      if (e.name === 'NOT') return checkCondition(e.args[0]!, shape);
      throw new FormulaError(CONDITION_HINT);
    }
    default:
      throw new FormulaError(CONDITION_HINT);
  }
}

function collectAggregate(name: string, fn: SummaryFn, args: MetricExpr[], shape: Shape): void {
  const first = args[0];
  if (args.length === 1 && first?.kind === 'field') {
    const fieldId = first.fieldId;
    if (!shape.aggregates.some((a) => a.fn === fn && a.fieldId === fieldId)) {
      if (shape.aggregates.length >= MAX_FORMULA_AGGREGATES) throw new FormulaError(`公式里最多引用 ${MAX_FORMULA_AGGREGATES} 个不同的汇总项`);
      shape.aggregates.push({ fn, fieldId });
    }
    return;
  }
  if (args.length === 0 && name === 'COUNT') {
    shape.countsRows = true;
    return;
  }
  throw new FormulaError(`${name} 里只能放一个字段，写成 ${name}([字段])`);
}

/** 解析一条聚合公式：语法与形状都合法才 ok；错误文案与公式字段、服务端一致 */
export function parseAggFormula(source: string): AggFormulaParse {
  try {
    const text = source.trim();
    if (!text) throw new FormulaError('公式不能为空');
    const parser = new Parser(tokenize(text));
    const expr = parser.expr(0, 0);
    if (!parser.atEnd()) throw new FormulaError('公式末尾有多余内容');
    const shape: Shape = { aggregates: [], countsRows: false };
    checkNumber(expr, shape);
    if (!shape.aggregates.length && !shape.countsRows) throw new FormulaError('公式里至少要有一个汇总项，如 SUM([字段])');
    return { ok: true, formula: { expr, aggregates: shape.aggregates, countsRows: shape.countsRows } };
  } catch (e) {
    return { ok: false, error: e instanceof FormulaError ? e.message : String(e) };
  }
}

/* ---------- 按表校验 ---------- */

/** 公式引用的字段是否都在这张表里、汇总函数是否适用于字段类型；通过返回 null，否则返回原因（与服务端取数时的 error.message 一致） */
export function validateAggFormula(formula: ParsedAggFormula, fields: Field[]): string | null {
  for (const a of formula.aggregates) {
    const term = `${a.fn.toUpperCase()}([${a.fieldId}])`;
    const field = fields.find((f) => f.id === a.fieldId);
    if (!field) return `${term} 引用的字段不属于这张表`;
    if (!summaryFnsForField(field).includes(a.fn)) {
      return `${term} 不能用于${FIELD_TYPE_LABELS[fieldValueType(field)]}类型的字段 ${field.name}`;
    }
  }
  return null;
}

/** 数据源里的 aggregate 是不是聚合公式（有 expr 键） */
export function isAggregateFormula(v: unknown): v is AggregateFormula {
  return typeof v === 'object' && v !== null && !Array.isArray(v) && typeof (v as { expr?: unknown }).expr === 'string';
}

/* ---------- 求值 ---------- */

type Value = number | string | boolean | null;

interface EvalContext {
  /** 按公式 aggregates 的顺序给出每个汇总项的值 */
  values: (number | string | null)[];
  positions: Map<string, number>;
  /** 筛选后的记录数，给 COUNT() 用 */
  rowCount: number;
}

const isNumber = (v: Value): v is number => typeof v === 'number' && Number.isFinite(v);

function truth(v: Value): boolean {
  if (typeof v !== 'boolean') throw new FormulaError('需要是 / 否');
  return v;
}

function number(v: Value): number {
  if (!isNumber(v)) throw new FormulaError('需要数字');
  return v;
}

function compare(a: Value, b: Value): number {
  if (isNumber(a) && isNumber(b)) return a - b;
  if (typeof a === 'string' && typeof b === 'string') return a < b ? -1 : a > b ? 1 : 0;
  if (typeof a === 'boolean' && typeof b === 'boolean') return Number(a) - Number(b);
  throw new FormulaError('比较的值类型不同');
}

/** 四舍五入（远离零），与服务端 f64::round 一致 */
function roundHalfAway(x: number): number {
  return x < 0 ? -Math.round(-x) : Math.round(x);
}

function evalExpr(e: MetricExpr, ctx: EvalContext): Value {
  switch (e.kind) {
    case 'literal':
      return e.value;
    case 'field':
      throw new FormulaError('字段只能写在汇总函数里，如 SUM([字段])');
    case 'unary': {
      const v = evalExpr(e.arg, ctx);
      if (v === null) return null;
      return e.op === '-' ? -number(v) : number(v);
    }
    case 'binary': {
      const a = evalExpr(e.left, ctx);
      const b = evalExpr(e.right, ctx);
      if (a === null || b === null) return null;
      if (!COMPARISONS.has(e.op)) {
        const [x, y] = [number(a), number(b)];
        switch (e.op) {
          case '+': return x + y;
          case '-': return x - y;
          case '*': return x * y;
          default:
            if (y === 0) throw new FormulaError('除数不能为零');
            return x / y;
        }
      }
      const c = compare(a, b);
      switch (e.op) {
        case '=': return c === 0;
        case '!=': return c !== 0;
        case '<': return c < 0;
        case '<=': return c <= 0;
        case '>': return c > 0;
        default: return c >= 0;
      }
    }
    case 'call': {
      const fn = aggregateFn(e.name);
      if (fn) {
        if (e.args.length === 0) return ctx.rowCount;
        const position = ctx.positions.get(`${fn}:${(e.args[0] as { fieldId: string }).fieldId}`);
        if (position === undefined) throw new FormulaError('缺少汇总值');
        return ctx.values[position] ?? null;
      }
      if (e.name === 'IF') {
        const cond = evalExpr(e.args[0]!, ctx);
        return evalExpr(e.args[cond !== null && truth(cond) ? 1 : 2]!, ctx);
      }
      const vals = e.args.map((arg) => evalExpr(arg, ctx));
      if (vals.some((v) => v === null)) return null;
      switch (e.name) {
        case 'ABS':
          return Math.abs(number(vals[0]!));
        case 'ROUND': {
          const x = number(vals[0]!);
          const digits = vals.length === 2 ? number(vals[1]!) : 0;
          if (!Number.isInteger(digits) || digits < -8 || digits > 8) throw new FormulaError('小数位数需为 -8 到 8 的整数');
          const scale = 10 ** digits;
          return roundHalfAway(x * scale) / scale;
        }
        case 'NOT':
          return !truth(vals[0]!);
        case 'AND':
          return vals.every((v) => truth(v));
        default:
          return vals.some((v) => truth(v));
      }
    }
  }
}

/**
 * 求值：values 按公式 aggregates 的顺序给出每个汇总项的值，rowCount 是筛选后的记录数（给 COUNT() 用）。
 * 任何算不出来的情况（空值传播、除零、汇总值不是数字）都返回 null，与服务端一致。
 */
export function evaluateAggFormula(formula: ParsedAggFormula, values: (number | string | null)[], rowCount: number): number | null {
  try {
    const positions = new Map(formula.aggregates.map((a, i) => [`${a.fn}:${a.fieldId ?? ''}`, i] as const));
    const result = evalExpr(formula.expr, { values, positions, rowCount });
    return isNumber(result) && Math.abs(result) < MAX_NUMBER_ABS ? result : null;
  } catch {
    return null;
  }
}

/** 预览 / mock 用：按记录算出公式的值；公式不合法或字段不适用时为 null */
export function computeAggFormula(aggregate: AggregateFormula, rows: RecordItem[], fields: Field[]): number | null {
  const parsed = parseAggFormula(aggregate.expr);
  if (!parsed.ok || validateAggFormula(parsed.formula, fields)) return null;
  const values = parsed.formula.aggregates.map((a) => {
    const field = fields.find((f) => f.id === a.fieldId);
    return field ? aggregateValues(rows, field, a.fn) : null;
  });
  return evaluateAggFormula(parsed.formula, values, rows.length);
}

/** 测试用：词法分析结果 */
export const __tokenize = tokenize;
