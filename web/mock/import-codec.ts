import type { Choice } from '../src/api/types.js';

/** 与 mt-core 的 CSV 检测保持一致，只统计表头中存在且在完整记录里列数稳定的分隔符。 */
export function detectDelimiter(text: string): string {
  const candidates = [',', '\t', ';'];
  const records: number[][] = [];
  let counts = [0, 0, 0];
  let quoted = false;
  let nonempty = false;
  for (let i = 0; i <= text.length; i++) {
    const ch = text[i] ?? '\n';
    if (ch === '\n' && !quoted) {
      if (nonempty) records.push(counts);
      if (records.length === 10) break;
      counts = [0, 0, 0];
      nonempty = false;
      continue;
    }
    nonempty ||= !!ch.trim();
    if (ch === '"') quoted = !quoted;
    else if (!quoted) {
      const j = candidates.indexOf(ch);
      if (j >= 0) counts[j] = counts[j]! + 1;
    }
  }
  const header = records[0];
  if (!header) return ',';
  const scores = candidates.map((delimiter, i) => ({
    delimiter, fields: header[i]!, matches: records.filter((r) => r[i] === header[i]).length,
  }));
  return scores.filter((c) => c.fields > 0).sort((a, b) => b.matches - a.matches || b.fields - a.fields)[0]?.delimiter ?? ',';
}

export function encodeChoices(choices: Choice[], values: unknown[]): string {
  const names = values.flatMap((id) => {
    const choice = choices.find((c) => c.id === id);
    return choice ? [choice.name] : [];
  });
  const display = names.join(', ');
  if (!names.some((n) => /[,，、|]/.test(n) || n.startsWith('[')) &&
      !(names.length > 1 && choices.some((c) => c.name === display))) return display;
  let encoded = JSON.stringify(names);
  while (choices.some((c) => c.name === encoded)) encoded = '[ ' + encoded.slice(1);
  return encoded;
}

export function decodeChoices(choices: Choice[], raw: string): string[] {
  if (choices.some((c) => c.name === raw)) return [raw];
  if (raw.startsWith('[')) {
    try {
      const names: unknown = JSON.parse(raw);
      if (Array.isArray(names) && names.every((n) => typeof n === 'string')) return names.map((n: string) => n.trim()).filter(Boolean);
    } catch {
      // 不是 JSON 标签列表，继续按普通文本读取。
    }
  }
  return raw.split(/[,，、|]/).map((s) => s.trim()).filter(Boolean);
}

const LINK_PREFIX = 'mtable:links:v1:';
const MAX_INPUT_NAMES = 10_000;
const INPUT_LIMIT = '单格最多解析 10000 个关联名称';
const MAX_LEGACY_PARTS = 32;
const MAX_LEGACY_BYTES = 128 * 1024;
const LEGACY_LIMIT = '旧版关联分段过多或过长，请核对后使用 mtable:links:v1: 名称数组';
const AMBIGUOUS = '关联名称存在多种匹配方式，请核对后使用 mtable:links:v1: 名称数组';

/** 旧版的逗号加空格也可能属于客户名。只计完整路径，至多检查 528 个片段。 */
function legacyMatch(parts: string[], exists: (name: string) => boolean): string[] | null {
  if (parts.length < 3) return null;
  if (parts.length > MAX_LEGACY_PARTS) throw Error(LEGACY_LIMIT);
  const encoder = new TextEncoder();
  const ways = Array<number>(parts.length + 1).fill(0);
  const previous = Array<number>(parts.length + 1).fill(0);
  ways[0] = 1;
  let bytes = 0;
  for (let start = 0; start < parts.length; start++) {
    for (let end = start + 1; end <= parts.length; end++) {
      const span = parts.slice(start, end).join(', ');
      bytes += encoder.encode(span).length;
      if (bytes > MAX_LEGACY_BYTES) throw Error(LEGACY_LIMIT);
      const name = span.trim();
      if (ways[start] && name && exists(name)) {
        ways[end] = Math.min(2, ways[end]! + ways[start]!);
        previous[end] = start;
      }
    }
  }
  if (!ways[parts.length]) return null;
  if (ways[parts.length] !== 1) throw Error(AMBIGUOUS);
  const names = [];
  for (let end = parts.length; end > 0; end = previous[end]!) {
    names.push(parts.slice(previous[end]!, end).join(', ').trim());
  }
  return names.reverse();
}

export function encodeLinkNames(names: string[]): string {
  if (!names.length) return '';
  const first = names[0]!;
  if (names.length === 1 && first && first.trim() === first && !first.startsWith(LINK_PREFIX) && !/[,，、|]/.test(first)) return first;
  return LINK_PREFIX + JSON.stringify(names);
}

export function decodeLinkNames(raw: string, multiple: boolean, exists: (name: string) => boolean): string[] {
  if (raw.startsWith(LINK_PREFIX)) {
    let names: unknown;
    try {
      names = JSON.parse(raw.slice(LINK_PREFIX.length));
    } catch {
      throw Error('关联名称列表格式无效');
    }
    if (!Array.isArray(names) || !names.every((n) => typeof n === 'string')) throw Error('关联名称列表格式无效');
    if (!names.length || names.some((name: string) => !name.trim())) throw Error('请填写关联记录名称');
    if (!multiple && names.length > 1) throw Error('该字段只能关联一条记录');
    if (names.length > MAX_INPUT_NAMES) throw Error(INPUT_LIMIT);
    return [...new Set(names as string[])];
  }
  if (!multiple || !/[,，、|]/.test(raw)) return [raw];
  const parts = raw.split(', ', MAX_LEGACY_PARTS + 1);
  const legacy = legacyMatch(parts, exists);
  const old = parts.map((s) => s.trim()).filter(Boolean);
  const split = raw.split(/[,，、|]/).map((s) => s.trim()).filter(Boolean);
  if (split.length > MAX_INPUT_NAMES) throw Error(INPUT_LIMIT);
  const forms = [[raw]];
  if (old.length > 1 && JSON.stringify(old) !== JSON.stringify(split)) forms.push(old);
  if (split.length && !(split.length === 1 && split[0] === raw)) forms.push(split);
  const matched = forms.filter((names) => names.every(exists));
  if (matched.length > 1 || (legacy && matched[0] && JSON.stringify(legacy) !== JSON.stringify(matched[0]))) throw Error(AMBIGUOUS);
  return [...new Set(legacy ?? matched[0] ?? forms.at(-1)!)];
}
