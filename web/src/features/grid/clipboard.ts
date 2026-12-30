import type { CellValue, Field, RecordData, RecordItem, Table } from '@/api/types';
import { cellValueOf, choiceById, isRollupType, linkIdsOf } from '@/shared/fieldMeta';
import { displayText, machineText } from '@/shared/format';
import { lookupField, lookupText } from '@/shared/lookup';
import { isEditableField } from './Cell';

/** 解析 Excel 的制表符文本，保留带引号的换行、制表符和双引号。 */
export function parseTsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [], cell = '', quoted = false, atStart = true;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') { cell += '"'; i++; }
      else if (c === '"') quoted = false;
      else cell += c;
    } else if (c === '"' && atStart) { quoted = true; atStart = false; }
    else if (c === '\t') { row.push(cell); cell = ''; atStart = true; }
    else if (c === '\n' || c === '\r') {
      if (c === '\r' && text[i + 1] === '\n') i++;
      row.push(cell); rows.push(row); row = []; cell = ''; atStart = true;
    } else { cell += c; atStart = false; }
  }
  if (quoted) throw new Error('粘贴内容的引号未闭合');
  if (row.length || cell || !atStart || !rows.length) { row.push(cell); rows.push(row); }
  return rows;
}

// 普通选项仍可从 Excel 以逗号、分号分隔粘贴。含分隔符的选项按 JSON 数组往返，
// 外层的 TSV 转义仍由 copyCells / parseTsv 处理，避免单个选项被无声拆分。
const separator = /[,，;；]/;
function multiNames(text: string, field: Field): string[] {
  if (text.startsWith('[')) {
    try {
      const names: unknown = JSON.parse(text);
      if (Array.isArray(names) && names.every((name) => typeof name === 'string')) return names;
    } catch { /* 以 [ 开头的普通选项 */ }
  }
  if (field.options?.choices?.some((c) => c.name === text)) return [text];
  return text.split(separator).map((name) => name.trim()).filter(Boolean);
}

function parseCalendarValue(value: string, field: Field) {
  const fail = () => new Error(`「${field.name}」日期格式不正确`);
  const parts = /^(\d{4})[-/](\d{1,2})[-/](\d{1,2})(?:[T ]([01]?\d|2[0-3]):([0-5]\d)(?::([0-5]\d)(\.\d+)?)?(Z|[+-]\d{2}:?\d{2})?)?$/i.exec(value);
  if (!parts) throw fail();
  const [, year, month, day, hour = '0', minute = '00', second = '00', fraction = '', zone = ''] = parts;
  const date = `${year}-${month!.padStart(2, '0')}-${day!.padStart(2, '0')}`;
  const calendar = new Date(date + 'T00:00:00Z');
  if (!Number.isFinite(calendar.getTime()) || calendar.toISOString().slice(0, 10) !== date) throw fail();
  const parsed = new Date(`${date}T${hour.padStart(2, '0')}:${minute}:${second}${fraction}${zone}`);
  if (!Number.isFinite(parsed.getTime()) || (!zone && (parsed.getHours() !== Number(hour) || parsed.getDate() !== Number(day)))) throw fail();
  return field.type === 'date' ? date : parsed.toISOString();
}

export function pastedValue(text: string, field: Field): CellValue {
  if (!isEditableField(field) || field.type === 'collaborator' || field.type === 'link') throw new Error(`字段「${field.name}」不能通过粘贴修改`);
  const value = text.trim();
  if (!value) return field.type === 'checkbox' ? false : null;
  if (field.type === 'number') {
    const n = Number(value);
    if (!Number.isFinite(n)) throw new Error(`「${field.name}」需要数字`);
    return n;
  }
  if (field.type === 'checkbox') {
    if (['true', '1', '是', '已勾选', '✓'].includes(value.toLowerCase())) return true;
    if (['false', '0', '否', '未勾选'].includes(value.toLowerCase())) return false;
    throw new Error(`「${field.name}」需要是或否`);
  }
  if (field.type === 'singleSelect' || field.type === 'multiSelect') {
    const names = field.type === 'multiSelect' ? multiNames(value, field) : [value];
    const ids = names.map((name) => {
      const choice = field.options?.choices?.find((c) => c.name === name) ?? choiceById(field, name);
      if (!choice) throw new Error(`「${field.name}」没有选项「${name}」`);
      return choice.id;
    });
    return field.type === 'multiSelect' ? [...new Set(ids)] : ids[0] ?? null;
  }
  if (field.type === 'date' || field.type === 'dateTime') {
    return parseCalendarValue(value, field);
  }
  return text;
}

export function pasteRows(cells: string[][], fields: Field[], startColumn: number): RecordData[] {
  return cells.map((row) => {
    const data: RecordData = {};
    row.forEach((value, offset) => {
      const field = fields[startColumn + offset];
      if (!field) throw new Error('粘贴范围超出表格列数');
      data[field.id] = pastedValue(value, field);
    });
    return data;
  });
}

export function copyCells(records: RecordItem[], fields: Field[], linkLabel?: (field: Field, id: string) => string | null,
  lookup?: { tables: Table[]; timeZone: string }): string {
  const quote = (s: string) => /["\t\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  return records.map((record) => fields.map((field) => {
    const v = cellValueOf(record, field);
    let text = v == null ? '' : String(v);
    if (field.type === 'link') {
      text = linkIdsOf(v).map((id) => linkLabel?.(field, id) ?? '记录不可用').join(', ');
    } else if (field.type === 'multiSelect' && Array.isArray(v)) {
      const names = v.map((id) => choiceById(field, id)?.name ?? '选项不可用');
      const joined = names.join(', ');
      const ambiguous = names.some((name) => separator.test(name) || name.startsWith('[') || name !== name.trim())
        || (names.length > 1 && field.options?.choices?.some((choice) => choice.name === joined));
      text = ambiguous ? JSON.stringify(names) : joined;
    } else if (field.type === 'singleSelect' || field.type === 'attachment') {
      text = displayText(field, v, 'UTC');
    } else if (isRollupType(field.type) && Array.isArray(v)) {
      // 复制保持原值口径（合同 F1）：查找引用里的数字不带货币 / 百分比等单位
      text = lookupText(lookupField(field, lookup?.tables ?? []), v, lookup?.timeZone ?? 'UTC', machineText);
    } else if (Array.isArray(v)) {
      text = v.map(String).join(', ');
    }
    return quote(text);
  }).join('\t')).join('\n');
}
