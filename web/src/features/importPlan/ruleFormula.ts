import type { Condition, Conditions, ProcessingStep } from '@/api/importPlans';
import { MAX_CONDITION_DEPTH } from './planModel';

type RulesStep = Extract<ProcessingStep, { type: 'rules' }>;
type Expr =
  | { kind: 'literal'; value: string | null; pos: number }
  | { kind: 'field'; value: string; pos: number }
  | { kind: 'call'; name: string; args: Expr[]; pos: number }
  | { kind: 'compare'; op: string; left: Expr; right: Expr; pos: number };
type Token = { kind: 'string' | 'number' | 'field' | 'word' | 'symbol' | 'end'; value: string; pos: number };

const functionOps = {
  CONTAINS: 'contains', NOT_CONTAINS: 'not_contains', STARTS_WITH: 'starts_with',
  REGEX: 'regex', EMPTY: 'empty', NOT_EMPTY: 'not_empty',
} as const;
const compareOps = { '=': 'equals', '==': 'equals', '!=': 'not_equals', '>': 'greater', '<': 'less' } as const;
const noValue = (op: Condition['op']) => op === 'empty' || op === 'not_empty';

export function fieldFormula(field: string): string {
  return field && !/[\[\]]/.test(field) ? `[${field}]` : `FIELD(${JSON.stringify(field)})`;
}

function conditionText(rule: Condition): string {
  const field = fieldFormula(rule.field);
  const value = JSON.stringify(rule.value);
  const compare = { equals: '=', not_equals: '!=', greater: '>', less: '<' } as const;
  if (rule.op in compare) return `${field} ${compare[rule.op as keyof typeof compare]} ${value}`;
  const name = Object.entries(functionOps).find(([, op]) => op === rule.op)?.[0];
  if (!name) return '';
  return `${name}(${field}${noValue(rule.op) && !rule.value ? '' : ', ' + value})`;
}

function groupText(group: Conditions, depth: number): string {
  const parts = [...group.rules.map(conditionText), ...(group.groups ?? []).map((g) => groupText(g, depth + 1))];
  const name = group.any ? 'OR' : 'AND';
  if (parts.length < 2) return `${name}(${parts.join('')})`;
  const pad = '  '.repeat(depth + 1);
  return `${name}(\n${pad}${parts.join(',\n' + pad)}\n${'  '.repeat(depth)})`;
}

/** 把分类规则写成可编辑的 IF 链，使用与可视化编辑器相同的条件结构。 */
export function formatRuleFormula(step: RulesStep): string {
  let result = step.fallback == null ? 'NULL' : JSON.stringify(step.fallback);
  for (let i = step.rules.length - 1; i >= 0; i--) {
    const rule = step.rules[i]!;
    const depth = Math.min(i, 3);
    const pad = '  '.repeat(depth);
    const inner = pad + '  ';
    result = `IF(\n${inner}${groupText(rule.conditions, depth + 1)},\n${inner}${JSON.stringify(rule.value)},\n${inner}${result}\n${pad})`;
  }
  return result;
}

class FormulaError extends Error {
  constructor(message: string, readonly pos: number) { super(message); }
}

function tokenize(source: string): Token[] {
  if (source.length > 100_000) throw new FormulaError('公式过长', 0);
  const tokens: Token[] = [];
  let i = 0;
  while (i < source.length) {
    const start = i;
    const ch = source[i]!;
    if (/\s/.test(ch)) { i++; continue; }
    if (ch === '"') {
      i++;
      let escaped = false;
      while (i < source.length) {
        const c = source[i++]!;
        if (c === '"' && !escaped) break;
        escaped = c === '\\' && !escaped;
      }
      const raw = source.slice(start, i);
      try {
        const value: unknown = JSON.parse(raw);
        if (typeof value !== 'string') throw new Error();
        tokens.push({ kind: 'string', value, pos: start });
      } catch { throw new FormulaError('文本需要使用完整的双引号', start); }
    } else if (ch === '[') {
      const end = source.indexOf(']', i + 1);
      if (end < 0) throw new FormulaError('字段引用缺少 ]', start);
      tokens.push({ kind: 'field', value: source.slice(i + 1, end), pos: start });
      i = end + 1;
    } else if (/[A-Za-z_]/.test(ch)) {
      while (i < source.length && /[A-Za-z0-9_]/.test(source[i]!)) i++;
      tokens.push({ kind: 'word', value: source.slice(start, i).toUpperCase(), pos: start });
    } else if (/[0-9.-]/.test(ch)) {
      const match = source.slice(i).match(/^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?/);
      if (!match) throw new FormulaError('数字格式不正确', start);
      tokens.push({ kind: 'number', value: match[0], pos: start });
      i += match[0].length;
    } else if ('(),=<>!'.includes(ch)) {
      i++;
      if ((ch === '=' || ch === '!') && source[i] === '=') i++;
      tokens.push({ kind: 'symbol', value: source.slice(start, i), pos: start });
    } else throw new FormulaError(`不支持的字符 ${ch}`, start);
    if (tokens.length > 20_000) throw new FormulaError('公式过于复杂', start);
  }
  tokens.push({ kind: 'end', value: '', pos: source.length });
  return tokens;
}

function parseExpression(tokens: Token[]): Expr {
  let index = 0;
  const peek = () => tokens[index]!;
  const take = () => tokens[index++]!;
  const isSymbol = (symbol: string) => peek().kind === 'symbol' && peek().value === symbol;
  const expect = (symbol: string) => {
    if (!isSymbol(symbol)) throw new FormulaError(`需要 ${symbol}`, peek().pos);
    take();
  };
  const expression = (depth: number): Expr => {
    if (depth > 120) throw new FormulaError('公式嵌套过深', peek().pos);
    const t = take();
    let left: Expr;
    if (t.kind === 'string' || t.kind === 'number') left = { kind: 'literal', value: t.value, pos: t.pos };
    else if (t.kind === 'field') left = { kind: 'field', value: t.value, pos: t.pos };
    else if (t.kind === 'word' && t.value === 'NULL') left = { kind: 'literal', value: null, pos: t.pos };
    else if (t.kind === 'word') {
      expect('(');
      const args: Expr[] = [];
      if (!isSymbol(')')) {
        args.push(expression(depth + 1));
        while (isSymbol(',')) { take(); args.push(expression(depth + 1)); }
      }
      expect(')');
      left = { kind: 'call', name: t.value, args, pos: t.pos };
    } else throw new FormulaError('需要条件、字段或文本', t.pos);
    if (peek().kind === 'symbol' && ['=', '==', '!=', '>', '<'].includes(peek().value)) {
      const op = take();
      left = { kind: 'compare', op: op.value, left, right: expression(depth + 1), pos: op.pos };
    }
    return left;
  };
  const result = expression(0);
  if (peek().kind !== 'end') throw new FormulaError('公式末尾有多余内容', peek().pos);
  return result;
}

function stringValue(expr: Expr): string {
  if (expr.kind !== 'literal' || expr.value === null) throw new FormulaError('需要文本或数字值', expr.pos);
  return expr.value;
}

function fieldValue(expr: Expr): string {
  const name = expr.kind === 'field' ? expr.value
    : expr.kind === 'call' && expr.name === 'FIELD' && expr.args.length === 1 ? stringValue(expr.args[0]!) : null;
  if (name === null || !name.trim() || new TextEncoder().encode(name).length > 200)
    throw new FormulaError('需要有效的 [字段名] 或 FIELD("字段名")', expr.pos);
  return name;
}

function toCondition(expr: Expr): Condition {
  if (expr.kind === 'compare' && expr.op in compareOps) {
    return { field: fieldValue(expr.left), op: compareOps[expr.op as keyof typeof compareOps], value: stringValue(expr.right) };
  }
  if (expr.kind === 'call' && expr.name in functionOps) {
    const op = functionOps[expr.name as keyof typeof functionOps];
    const valid = noValue(op) ? expr.args.length === 1 || expr.args.length === 2 : expr.args.length === 2;
    if (!valid) throw new FormulaError(`${expr.name} 参数数量不正确`, expr.pos);
    return { field: fieldValue(expr.args[0]!), op, value: expr.args[1] ? stringValue(expr.args[1]) : '' };
  }
  throw new FormulaError('需要比较条件或 AND、OR、包含等函数', expr.pos);
}

function toGroup(expr: Expr, depth = 1, total = { count: 0 }): Conditions {
  if (depth > MAX_CONDITION_DEPTH) throw new FormulaError(`条件最多嵌套 ${MAX_CONDITION_DEPTH} 层`, expr.pos);
  const logical = expr.kind === 'call' && (expr.name === 'AND' || expr.name === 'OR') ? expr : null;
  const parts = logical?.args ?? [expr];
  if (!parts.length) throw new FormulaError('条件组至少需要一个条件', expr.pos);
  const rules: Condition[] = [];
  const groups: Conditions[] = [];
  for (const part of parts) {
    if (part.kind === 'call' && (part.name === 'AND' || part.name === 'OR')) groups.push(toGroup(part, depth + 1, total));
    else {
      const rule = toCondition(part);
      if (new TextEncoder().encode(rule.value).length > 2000) throw new FormulaError('比较值不能超过 2000 字节', part.pos);
      rules.push(rule);
      total.count++;
    }
  }
  if (rules.length > 50 || groups.length > 10 || total.count > 200)
    throw new FormulaError('条件数量超过上限', expr.pos);
  return { any: logical?.name === 'OR', rules, ...(groups.length ? { groups } : {}) };
}

/** 只解析白名单语法，不执行输入的代码。 */
export function parseRuleFormula(source: string): { rules?: RulesStep['rules']; fallback?: string | null; error?: string } {
  try {
    let expr = parseExpression(tokenize(source));
    const rules: RulesStep['rules'] = [];
    while (expr.kind === 'call' && expr.name === 'IF') {
      if (expr.args.length !== 3) throw new FormulaError('IF 需要条件、分类和后备值三个参数', expr.pos);
      const value = stringValue(expr.args[1]!);
      if (!value.trim()) throw new FormulaError('分类不能为空', expr.args[1]!.pos);
      rules.push({ conditions: toGroup(expr.args[0]!), value });
      if (rules.length > 100) throw new FormulaError('分类最多 100 条规则', expr.pos);
      expr = expr.args[2]!;
    }
    if (!rules.length) throw new FormulaError('公式需要以 IF 开始', expr.pos);
    const fallback = expr.kind === 'literal' ? expr.value : undefined;
    if (fallback === undefined) throw new FormulaError('后备值需要是文本、NULL 或另一个 IF', expr.pos);
    return { rules, fallback };
  } catch (error) {
    if (!(error instanceof FormulaError)) throw error;
    const before = source.slice(0, error.pos).split('\n');
    return { error: `第 ${before.length} 行，第 ${(before.at(-1)?.length ?? 0) + 1} 列 · ${error.message}` };
  }
}
