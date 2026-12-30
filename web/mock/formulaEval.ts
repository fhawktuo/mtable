/**
 * mock 公式求值器：词法 / 语法 / 求值，语义与 crates/mt-core/src/formula.rs（行级公式）同口径移植。
 * 聚合方言的 SUM / AVG / COUNT / DISTINCT 不在 mock 落地（聚合公式是后端专用）。
 * 函数集合与前端目录 web/src/features/field/formulaFunctions.ts（与 Rust FUNCTIONS 同一张表）对齐：
 * 名称与实参个数范围直接取自它，两边改动时这里自动跟随。
 * 与 Rust 版的差异只在载体：值用 JSON 兼容的 JS 值、字段引用是 uuid 字符串；null 传播、惰性求值
 * （IF / COALESCE 只算命中的分支）、类型规则与单元格错误文案都保持一致。
 */

import { FORMULA_FUNCTIONS } from '../src/features/field/formulaFunctions.js';

/* ---------- 对外类型 ---------- */

export type FormulaExpr =
  | { kind: 'literal'; value: unknown }
  | { kind: 'field'; id: string }
  | { kind: 'unary'; op: '+' | '-'; arg: FormulaExpr }
  | { kind: 'binary'; op: string; left: FormulaExpr; right: FormulaExpr }
  | { kind: 'call'; name: string; args: FormulaExpr[] };

/** 单步结果：Rust Result<Value, String> 同形；失败文案就是单元格错误（formulaErrors 的值）。 */
export type FormulaOutcome = { ok: true; value: unknown } | { ok: false; error: string };

/** 求值上下文：IANA 时区 + 「现在」的毫秒时刻。由读取入口传入，同一次查询共用。 */
export interface FormulaEvalContext {
  conditional?: (name: string, source: string | undefined) => unknown;
  timeZone: string;
  nowMs: number;
}

/** 按字段 uuid 取本行的值（lookup），失败进单元格错误。 */
export type FormulaLookup = (fieldId: string) => FormulaOutcome;

/* ---------- 常量（与 crates 同值） ---------- */

/** crates/mt-core/src/field.rs MAX_NUMBER_ABS */
const MAX_NUMBER_ABS = 1e15;
/** crates/mt-core/src/formula.rs MAX_TEXT_RESULT_CHARS = 32 × MAX_LONG_TEXT_CHARS(20_000) */
const MAX_TEXT_RESULT_CHARS = 32 * 20_000;
const MAX_EXPRESSION_BYTES = 4096;
const MAX_TOKENS = 256;
const MAX_DEPTH = 32;

/** 行级函数表：名称 → 实参个数范围（含两端）。formulaFunctions.ts 与 Rust FUNCTIONS 一一对应。 */
const ROW_FUNCTIONS = new Map<string, readonly [number, number]>(
  FORMULA_FUNCTIONS.map((f) => [f.name, [f.minArgs, f.maxArgs] as const]),
);

/* ---------- 解析（tokenize + 优先级下降，报错文案同 Rust） ---------- */

class FormulaSyntaxError extends Error {}
/** 函数声明（而非箭头常量）：TS 的控制流分析只认声明式的 never 返回。 */
function fail(message: string): never {
  throw new FormulaSyntaxError(message);
}

type Token =
  | { kind: 'value'; value: unknown }
  | { kind: 'field'; id: string }
  | { kind: 'name'; name: string }
  | { kind: 'op'; op: string }
  | { kind: 'lparen' }
  | { kind: 'rparen' }
  | { kind: 'comma' }
  | { kind: 'end' };

const END: Token = { kind: 'end' };

/** UTF-8 字节数（Rust source.len()；不许依赖 Buffer，jsdom 下同样成立）。 */
function utf8Length(s: string): number {
  let bytes = 0;
  for (let i = 0; i < s.length; i += 1) {
    const code = s.charCodeAt(i);
    const next = i + 1 < s.length ? s.charCodeAt(i + 1) : 0;
    if (code >= 0xd800 && code <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
      bytes += 4;
      i += 1;
    } else if (code >= 0x800) bytes += 3;
    else if (code >= 0x80) bytes += 2;
    else bytes += 1;
  }
  return bytes;
}

const UUID_HYPHENATED = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const UUID_SIMPLE = /^[0-9a-fA-F]{32}$/;

/** {uuid} 内层：连字 / 无连字两种合法写法都认，统一成小写连字形（与 Rust Uuid 归一一致）。 */
function normalizeFieldId(raw: string): string | null {
  const s = raw.toLowerCase();
  if (UUID_HYPHENATED.test(s)) return s;
  if (UUID_SIMPLE.test(s)) return `${s.slice(0, 8)}-${s.slice(8, 12)}-${s.slice(12, 16)}-${s.slice(16, 20)}-${s.slice(20)}`;
  return null;
}

const isNameStart = (c: string) => /[A-Za-z_]/.test(c);
const isNameChar = (c: string) => /[A-Za-z0-9_]/.test(c);
const isDigit = (c: string) => c >= '0' && c <= '9';
const isSpace = (c: string) => /\s/.test(c) || c === '\u0085';

function tokenize(source: string): Token[] {
  if (utf8Length(source) > MAX_EXPRESSION_BYTES) fail('公式不能超过 4096 字节');
  const tokens: Token[] = [];
  let i = 0;
  while (i < source.length) {
    const c = source[i]!;
    if (isSpace(c)) {
      i += 1;
      continue;
    }
    if (c === '{') {
      const end = source.indexOf('}', i + 1);
      if (end === -1) fail('字段引用缺少 }');
      const id = normalizeFieldId(source.slice(i + 1, end));
      if (!id) fail('字段引用必须使用 UUID');
      tokens.push({ kind: 'field', id });
      i = end + 1;
    } else if (c === '"') {
      let escaped = false;
      let end = -1;
      for (let j = i + 1; j < source.length; j += 1) {
        const ch = source[j]!;
        if (ch === '"' && !escaped) {
          end = j + 1;
          break;
        }
        escaped = ch === '\\' && !escaped;
      }
      if (end === -1) fail('文本缺少结束引号');
      let parsed: unknown;
      try {
        parsed = JSON.parse(source.slice(i, end));
      } catch {
        fail('文本转义不合法');
      }
      if (typeof parsed !== 'string') fail('文本转义不合法');
      tokens.push({ kind: 'value', value: parsed });
      i = end;
    } else if (c === '(') {
      tokens.push({ kind: 'lparen' });
      i += 1;
    } else if (c === ')') {
      tokens.push({ kind: 'rparen' });
      i += 1;
    } else if (c === ',') {
      tokens.push({ kind: 'comma' });
      i += 1;
    } else if ('+-*/=!<>'.includes(c)) {
      let op = c;
      if ('!<>'.includes(c) && source[i + 1] === '=') {
        op += '=';
        i += 1;
      }
      if (op === '!') fail('请使用 != 比较');
      tokens.push({ kind: 'op', op });
      i += 1;
    } else if (isDigit(c) || c === '.') {
      let j = i;
      while (j < source.length && (isDigit(source[j]!) || source[j] === '.')) j += 1;
      let parsed: unknown;
      try {
        parsed = JSON.parse(source.slice(i, j));
      } catch {
        fail('数字格式不正确');
      }
      if (typeof parsed !== 'number') fail('数字格式不正确');
      tokens.push({ kind: 'value', value: parsed });
      i = j;
    } else if (isNameStart(c)) {
      let j = i;
      while (j < source.length && isNameChar(source[j]!)) j += 1;
      tokens.push({ kind: 'name', name: source.slice(i, j).toUpperCase() });
      i = j;
    } else {
      fail(`不支持的字符 ${c}`);
    }
    if (tokens.length > MAX_TOKENS) fail('公式过于复杂');
  }
  tokens.push(END);
  return tokens;
}

class TokenStream {
  private pos = 0;
  constructor(private readonly tokens: Token[]) {}
  take(): Token {
    return this.tokens[this.pos++] ?? END;
  }
  peek(): Token {
    return this.tokens[this.pos] ?? END;
  }
}

const COMPARISON_PRECEDENCE = 1;

function precedenceOf(op: string): number {
  if (op === '=' || op === '!=' || op === '<' || op === '<=' || op === '>' || op === '>=') return COMPARISON_PRECEDENCE;
  if (op === '+' || op === '-') return 2;
  if (op === '*' || op === '/') return 3;
  return 0;
}

function parseExpr(s: TokenStream, min: number, depth: number): FormulaExpr {
  if (depth > MAX_DEPTH) fail('公式嵌套过深');
  let lhs: FormulaExpr;
  const t = s.take();
  if (t.kind === 'value') {
    lhs = { kind: 'literal', value: t.value };
  } else if (t.kind === 'field') {
    lhs = { kind: 'field', id: t.id };
  } else if (t.kind === 'op' && (t.op === '-' || t.op === '+')) {
    lhs = { kind: 'unary', op: t.op, arg: parseExpr(s, 4, depth + 1) };
  } else if (t.kind === 'lparen') {
    lhs = parseExpr(s, 0, depth + 1);
    if (s.take().kind !== 'rparen') fail('缺少右括号');
  } else if (t.kind === 'name') {
    if (t.name === 'TRUE' || t.name === 'FALSE' || t.name === 'NULL') {
      lhs = { kind: 'literal', value: t.name === 'TRUE' ? true : t.name === 'FALSE' ? false : null };
    } else {
      if (s.take().kind !== 'lparen') fail(`未知名称 ${t.name}`);
      const args: FormulaExpr[] = [];
      if (s.peek().kind !== 'rparen') {
        for (;;) {
          args.push(parseExpr(s, 0, depth + 1));
          if (s.peek().kind !== 'comma') break;
          s.take();
        }
      }
      if (s.take().kind !== 'rparen') fail('函数缺少右括号');
      const arity = ROW_FUNCTIONS.get(t.name);
      if (!arity) fail(`未知函数 ${t.name}`);
      if (args.length < arity[0] || args.length > arity[1]) fail(`${t.name} 的参数数量不正确`);
      lhs = { kind: 'call', name: t.name, args };
    }
  } else {
    fail('此处需要值或字段');
  }

  for (;;) {
    const p = s.peek();
    if (p.kind !== 'op') break;
    const precedence = precedenceOf(p.op);
    if (!precedence || precedence < min) break;
    s.take();
    lhs = { kind: 'binary', op: p.op, left: lhs, right: parseExpr(s, precedence + 1, depth + 1) };
  }
  return lhs;
}

export type FormulaParseResult = { ok: true; expr: FormulaExpr } | { ok: false; error: string };

/** 解析一条公式；失败文案与 crates/mt-core/src/formula.rs 一致（未知函数 / 参数数量 / 引号 / 字符等）。 */
export function parseFormula(source: string): FormulaParseResult {
  try {
    const stream = new TokenStream(tokenize(source));
    const expr = parseExpr(stream, 0, 0);
    if (stream.peek().kind !== 'end') fail('公式末尾有多余内容');
    return { ok: true, expr };
  } catch (e) {
    return { ok: false, error: e instanceof FormulaSyntaxError ? e.message : '公式解析失败' };
  }
}

/** 读路径逐行解析同一份表达式太浪费：按原文缓存解析结果（表达式在保存后不变）。 */
const PARSE_CACHE_MAX = 512;
const parseCache = new Map<string, FormulaParseResult>();

export function parseFormulaCached(source: string): FormulaParseResult {
  const hit = parseCache.get(source);
  if (hit) return hit;
  const parsed = parseFormula(source);
  if (parseCache.size >= PARSE_CACHE_MAX) parseCache.clear();
  parseCache.set(source, parsed);
  return parsed;
}

/* ---------- 求值（单元格错误 = 数据，不用异常穿透到响应，故内部用私有异常、边界统一接住） ---------- */

class FormulaCellError extends Error {}
/** 同 fail：声明式 never 返回，让 TS 知道调用点必不走后续。 */
function cellFail(message: string): never {
  throw new FormulaCellError(message);
}

const isNull = (v: unknown): boolean => v === null || v === undefined;

function numberOf(v: unknown): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) cellFail('需要数字');
  return v;
}

function numOut(n: number): number {
  if (!Number.isFinite(n) || Math.abs(n) >= MAX_NUMBER_ABS) cellFail('数字超出范围');
  return n;
}

/** 整数实参（月份偏移、截取长度）：非整数 → 错误。 */
function integerOf(v: unknown): number {
  const n = numberOf(v);
  if (!Number.isInteger(n) || Math.abs(n) >= MAX_NUMBER_ABS) cellFail('需要整数');
  return n;
}

/** 拼接 / 文本函数的入参口径：null → 空串，数组逐项逗号拼接，其余 JSON 形态字符串化。 */
function textOf(v: unknown): string {
  if (isNull(v)) return '';
  if (typeof v === 'string') return v;
  if (Array.isArray(v)) return v.map(textOf).join(', ');
  return String(v);
}

function truthOf(v: unknown): boolean {
  if (typeof v !== 'boolean') cellFail('需要布尔值');
  return v;
}

/** ISBLANK / COALESCE 的「空」：null 或空串。0 与 false 是有效值。 */
const isBlank = (v: unknown): boolean => isNull(v) || v === '';

/* ---------- 日历日（chrono NaiveDate 同形：年 / 月 / 日，与instant的换算走 IANA 时区） ---------- */

interface CalendarDate {
  year: number;
  month: number;
  day: number;
}

const STRICT_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const RFC3339_RE = /^\d{4}-\d{2}-\d{2}[Tt]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[Zz]|[+-]\d{2}:\d{2})$/;
/** chrono NaiveDate 的年份上限（±262143）；JS Date 更宽，这里收紧到同界。 */
const MAX_YEAR = 262_143;

function daysInMonth(year: number, month: number): number {
  return new Date(Date.UTC(year, month, 0)).getUTCDate();
}

function toUtcMs(d: CalendarDate): number {
  return Date.UTC(d.year, d.month - 1, d.day);
}

function isValidDate(d: CalendarDate): boolean {
  if (!Number.isInteger(d.year) || !Number.isInteger(d.month) || !Number.isInteger(d.day)) return false;
  if (d.month < 1 || d.month > 12 || d.day < 1) return false;
  return d.day <= daysInMonth(d.year, d.month);
}

/** 严格的 YYYY-MM-DD（crates/mt-core/src/time.rs parse_date：4-2-2 位、必须真实存在）。 */
function isStrictDate(s: string): boolean {
  if (!STRICT_DATE_RE.test(s)) return false;
  return isValidDate({ year: Number(s.slice(0, 4)), month: Number(s.slice(5, 7)), day: Number(s.slice(8, 10)) });
}

/** 公式结果类型的 date 判定（typed）：严格 YYYY-MM-DD 且真实存在。 */
export function isCalendarDateIso(v: unknown): boolean {
  return typeof v === 'string' && isStrictDate(v);
}

const zoneFormatters = new Map<string, Intl.DateTimeFormat>();

/** instant 在时区的本地日（chrono with_timezone(&tz).date_naive 同口径）。 */
function zonedDate(instant: Date, timeZone: string): CalendarDate {
  let fmt = zoneFormatters.get(timeZone);
  if (!fmt) {
    fmt = new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit', hourCycle: 'h23' });
    zoneFormatters.set(timeZone, fmt);
  }
  const read = (type: Intl.DateTimeFormatPartTypes) => Number(fmt!.formatToParts(instant).find((p) => p.type === type)?.value);
  return { year: read('year'), month: read('month'), day: read('day') };
}

/** 日期函数入参：YYYY-MM-DD 就是那一天；带时间的 RFC3339 按时区换算到本地日；其余类型不是日期。 */
function dateOf(v: unknown, timeZone: string): CalendarDate {
  if (typeof v !== 'string') cellFail('需要日期');
  if (isStrictDate(v)) return { year: Number(v.slice(0, 4)), month: Number(v.slice(5, 7)), day: Number(v.slice(8, 10)) };
  if (!RFC3339_RE.test(v)) cellFail('日期格式不正确');
  const instant = new Date(v);
  if (Number.isNaN(instant.getTime())) cellFail('日期格式不正确');
  return zonedDate(instant, timeZone);
}

function isoOfDay(d: CalendarDate): string {
  return `${d.year}-${String(d.month).padStart(2, '0')}-${String(d.day).padStart(2, '0')}`;
}

/** 按月偏移；目标日不存在时落在当月最后一天（chrono checked_add_months 的钳制口径）。 */
function addMonths(d: CalendarDate, n: number): CalendarDate {
  const total = d.year * 12 + (d.month - 1) + n;
  const year = Math.floor(total / 12);
  const month = (((total % 12) + 12) % 12) + 1;
  const out = { year, month, day: Math.min(d.day, daysInMonth(year, month)) };
  if (!Number.isSafeInteger(total) || !isValidDate(out) || Math.abs(year) > MAX_YEAR) cellFail('日期超出范围');
  return out;
}

function monthEndOf(d: CalendarDate): CalendarDate {
  return { year: d.year, month: d.month, day: daysInMonth(d.year, d.month) };
}

/** 周一 = 1 … 周日 = 7（weekday().number_from_monday()）。 */
function weekdayFromMonday(d: CalendarDate): number {
  return ((new Date(toUtcMs(d)).getUTCDay() + 6) % 7) + 1;
}

/** chrono Duration::try_days 的界（i64::MAX / 86_400_000 ≈ 1.07e11），超出同报「日期超出范围」。 */
const MAX_DURATION_DAYS = 1e11;

function shiftDays(d: CalendarDate, days: number): CalendarDate {
  if (!Number.isSafeInteger(days) || Math.abs(days) > MAX_DURATION_DAYS) cellFail('日期超出范围');
  const ms = toUtcMs(d) + days * 86_400_000;
  if (!Number.isSafeInteger(ms)) cellFail('日期超出范围');
  const out = { year: new Date(ms).getUTCFullYear(), month: new Date(ms).getUTCMonth() + 1, day: new Date(ms).getUTCDate() };
  if (!isValidDate(out) || Math.abs(out.year) > MAX_YEAR) cellFail('日期超出范围');
  return out;
}

function todayOf(ctx: FormulaEvalContext): CalendarDate {
  return zonedDate(new Date(ctx.nowMs), ctx.timeZone);
}

/* ---------- 分类函数（实参已去过空，crates 的 text_fn / math_fn / date_fn 同名移植） ---------- */

const charCount = (s: string): number => [...s].length;

const occurrencesOf = (s: string, needle: string): number => s.split(needle).length - 1;

/** 结果长度 = 原长 + 出现次数 ×（新串长 − 被换串长），精确等于 replace 结果长；超上限拒绝。 */
function substituteOf(s: string, oldText: string, newText: string): string {
  if (!oldText) cellFail('SUBSTITUTE 的查找内容不能为空');
  const estimate = charCount(s) + occurrencesOf(s, oldText) * (charCount(newText) - charCount(oldText));
  if (estimate > MAX_TEXT_RESULT_CHARS) cellFail(`替换结果超过 ${MAX_TEXT_RESULT_CHARS} 个字符`);
  return s.split(oldText).join(newText);
}

function textFn(name: string, vals: unknown[]): unknown {
  const arg = (i: number): string => {
    const value = vals[i];
    if (typeof value !== 'string') cellFail(`${name} 需要文本值`);
    return value;
  };
  const s = arg(0);
  switch (name) {
    case 'LEN':
      return charCount(s);
    case 'LEFT':
    case 'RIGHT': {
      const n = integerOf(vals[1]!);
      if (n < 0) cellFail('截取长度不能为负');
      const chars = [...s];
      return name === 'LEFT' ? chars.slice(0, n).join('') : chars.slice(Math.max(0, chars.length - n)).join('');
    }
    case 'CONTAINS':
      return s.includes(arg(1));
    case 'UPPER':
      return s.toUpperCase();
    case 'LOWER':
      return s.toLowerCase();
    case 'TRIM':
      return s.trim();
    case 'SUBSTITUTE':
      return substituteOf(s, arg(1), arg(2));
    default:
      cellFail('未知函数');
  }
}

function mathFn(name: string, vals: unknown[]): unknown {
  switch (name) {
    case 'ABS':
      return numOut(Math.abs(numberOf(vals[0]!)));
    case 'ROUND': {
      const digits = vals.length === 2 ? numberOf(vals[1]!) : 0;
      if (!Number.isInteger(digits) || digits < -8 || digits > 8) cellFail('小数位数需为 -8 到 8 的整数');
      const scale = 10 ** digits;
      return numOut(Math.round(numberOf(vals[0]!) * scale) / scale);
    }
    case 'MIN':
    case 'MAX': {
      let best = numberOf(vals[0]!);
      for (const v of vals.slice(1)) {
        const n = numberOf(v);
        best = name === 'MIN' ? Math.min(best, n) : Math.max(best, n);
      }
      return numOut(best);
    }
    case 'FLOOR':
      return numOut(Math.floor(numberOf(vals[0]!)));
    case 'CEILING':
      return numOut(Math.ceil(numberOf(vals[0]!)));
    case 'MOD': {
      const x = numberOf(vals[0]!);
      const y = numberOf(vals[1]!);
      if (y === 0) cellFail('除数不能为零');
      // 按向下取整的商求余，结果符号跟除数：MOD(-3, 2) = 1。
      let r = x % y;
      if (r !== 0 && r < 0 !== y < 0) r += y;
      return numOut(r);
    }
    case 'POWER': {
      const x = numberOf(vals[0]!);
      const y = numberOf(vals[1]!);
      // 负数开非整数次幂没有实数解；0 的负数次幂是无穷。都进单元格错误。
      if (x < 0 && !Number.isInteger(y)) cellFail('负数不能开非整数次幂');
      const p = x ** y;
      if (!Number.isFinite(p)) cellFail('数字超出范围');
      return numOut(p);
    }
    default:
      cellFail('未知函数');
  }
}

function dateFn(name: string, vals: unknown[], timeZone: string): unknown {
  switch (name) {
    case 'DAYS':
      return (toUtcMs(dateOf(vals[0]!, timeZone)) - toUtcMs(dateOf(vals[1]!, timeZone))) / 86_400_000;
    case 'YEAR':
      return dateOf(vals[0]!, timeZone).year;
    case 'MONTH':
      return dateOf(vals[0]!, timeZone).month;
    case 'DAY':
      return dateOf(vals[0]!, timeZone).day;
    case 'WEEKDAY':
      return weekdayFromMonday(dateOf(vals[0]!, timeZone));
    case 'EOMONTH':
      return isoOfDay(monthEndOf(addMonths(dateOf(vals[0]!, timeZone), integerOf(vals[1]!))));
    case 'DATEADD': {
      const d = dateOf(vals[0]!, timeZone);
      const n = integerOf(vals[1]!);
      const unit = vals[2];
      if (typeof unit !== 'string') cellFail('DATEADD 的单位需为 day / week / month / year');
      switch (unit.toLowerCase()) {
        case 'day':
          return isoOfDay(shiftDays(d, n));
        case 'week':
          return isoOfDay(shiftDays(d, n * 7));
        case 'month':
          return isoOfDay(addMonths(d, n));
        case 'year':
          return isoOfDay(addMonths(d, n * 12));
        default:
          cellFail('DATEADD 的单位只能是 day / week / month / year');
      }
    }
    default:
      cellFail('未知函数');
  }
}

/* ---------- 通用求值 ---------- */

function evalNode(e: FormulaExpr, lookup: FormulaLookup, ctx: FormulaEvalContext): unknown {
  switch (e.kind) {
    case 'literal':
      return e.value;
    case 'field': {
      const r = lookup(e.id);
      if (!r.ok) cellFail(r.error);
      return r.value;
    }
    case 'unary': {
      const v = evalNode(e.arg, lookup, ctx);
      if (isNull(v)) return null;
      return numOut(e.op === '-' ? -numberOf(v) : numberOf(v));
    }
    case 'binary': {
      const a = evalNode(e.left, lookup, ctx);
      const b = evalNode(e.right, lookup, ctx);
      if (isNull(a) || isNull(b)) return null;
      if (e.op === '+' || e.op === '-' || e.op === '*' || e.op === '/') {
        const x = numberOf(a);
        const y = numberOf(b);
        if (e.op === '+') return numOut(x + y);
        if (e.op === '-') return numOut(x - y);
        if (e.op === '*') return numOut(x * y);
        if (y === 0) cellFail('除数不能为零');
        return numOut(x / y);
      }
      const order =
        typeof a === 'number' && typeof b === 'number'
          ? a < b ? -1 : a > b ? 1 : 0
          : typeof a === 'string' && typeof b === 'string'
            ? a < b ? -1 : a > b ? 1 : 0
            : typeof a === 'boolean' && typeof b === 'boolean'
              ? a === b ? 0 : a ? 1 : -1
              : cellFail('比较的值类型不同');
      switch (e.op) {
        case '=':
          return order === 0;
        case '!=':
          return order !== 0;
        case '<':
          return order < 0;
        case '<=':
          return order <= 0;
        case '>':
          return order > 0;
        default:
          return order >= 0; // '>='
      }
    }
    case 'call':
      if (isConditionalCall(e.name)) return ctx.conditional ? ctx.conditional(e.name, conditionalSourceKey(e.args)) : cellFail('请选择条件聚合来源');
      return evalCall(e, lookup, ctx);
  }
}

export function isConditionalCall(name: string): boolean {
  return ['COUNTIF', 'SUMIF', 'AVERAGEIF'].includes(name);
}

export function conditionalSourceKey(args: FormulaExpr[]): string | undefined {
  const arg = args[0];
  if (!arg) return undefined;
  if (arg.kind === 'literal' && typeof arg.value === 'string' && arg.value) return arg.value;
  return cellFail('条件聚合参数须为双引号括起的来源名称');
}

function evalCall(
  e: { name: string; args: FormulaExpr[] },
  lookup: FormulaLookup,
  ctx: FormulaEvalContext,
): unknown {
  const { name, args } = e;
  // 惰性求值与空值函数要排在通用空值传播和「先把所有实参求值」之前（crates call() 同序）：
  // IF 只算命中的分支；COALESCE 遇到首个非空就返回；ISBLANK 对 null 给出真假而不是 null。
  if (name === 'IF') {
    const cond = evalNode(args[0]!, lookup, ctx);
    return evalNode(args[!isNull(cond) && truthOf(cond) ? 1 : 2]!, lookup, ctx);
  }
  if (name === 'COALESCE') {
    for (const arg of args) {
      const v = evalNode(arg, lookup, ctx);
      if (!isBlank(v)) return v;
    }
    return null;
  }
  if (name === 'ISBLANK') return isBlank(evalNode(args[0]!, lookup, ctx));
  if (name === 'TODAY') return isoOfDay(todayOf(ctx));
  const vals = args.map((a) => evalNode(a, lookup, ctx));
  if (name === 'CONCAT') return vals.map(textOf).join('');
  if (vals.some(isNull)) return null;
  switch (name) {
    case 'NOT':
      return !truthOf(vals[0]!);
    case 'AND':
    case 'OR': {
      const bs = vals.map(truthOf);
      return name === 'AND' ? bs.every(Boolean) : bs.some(Boolean);
    }
    case 'ABS':
    case 'ROUND':
    case 'MIN':
    case 'MAX':
    case 'FLOOR':
    case 'CEILING':
    case 'MOD':
    case 'POWER':
      return mathFn(name, vals);
    case 'LEN':
    case 'LEFT':
    case 'RIGHT':
    case 'CONTAINS':
    case 'UPPER':
    case 'LOWER':
    case 'TRIM':
    case 'SUBSTITUTE':
      return textFn(name, vals);
    case 'DAYS':
    case 'YEAR':
    case 'MONTH':
    case 'DAY':
    case 'WEEKDAY':
    case 'EOMONTH':
    case 'DATEADD':
      return dateFn(name, vals, ctx.timeZone);
    default:
      cellFail('未知函数');
  }
}

/** 求值入口。一个单元格失败返回 ok:false，由调用方记录空派生值和 formulaErrors。 */
export function evalFormula(expr: FormulaExpr, lookup: FormulaLookup, ctx: FormulaEvalContext): FormulaOutcome {
  try {
    return { ok: true, value: evalNode(expr, lookup, ctx) };
  } catch (err) {
    return { ok: false, error: err instanceof FormulaCellError ? err.message : '公式求值失败' };
  }
}
