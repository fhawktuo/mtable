import type { ViewEvent } from '../api/types-m2-views.js';
import { addDays } from './events.js';
import { parseDateValue, ymdInZone, zonedYmdToMs } from './time.js';

/**
 * iCalendar（RFC 5545）编码：日历导出 .ics 用（合同 API-M5 §2.3）。
 * 和后端 mt-core ics.rs 同一套规则——稳定 UID、UTC DTSTAMP、全天事件 VALUE=DATE 且结束为次日排他边界、
 * 带时间转 UTC、CRLF、文本转义、75 octets 折行。纯逻辑，mock 与测试共用。
 */

/** 一行最多 75 octets（RFC 5545 §3.1） */
export const ICS_MAX_LINE_OCTETS = 75;
/** 单个 92 天窗口最多导出多少事件；超出报错不截断 */
export const ICS_MAX_WINDOW_EVENTS = 5000;

/** 文本转义：反斜杠、分号、逗号加反斜杠，换行 → \n；回车、C0 / C1 控制字符（含 DEL）丢掉（制表符留着），与后端 ics.rs 一致 */
export function icsEscape(text: string): string {
  let out = '';
  for (const ch of text) {
    if (ch === '\\') out += '\\\\';
    else if (ch === ';') out += '\\;';
    else if (ch === ',') out += '\\,';
    else if (ch === '\n') out += '\\n';
    else if (ch === '\r') continue;
    else if (ch !== '\t' && (ch.charCodeAt(0) < 0x20 || (ch.charCodeAt(0) >= 0x7f && ch.charCodeAt(0) <= 0x9f))) continue;
    else out += ch;
  }
  return out;
}

/** 超过 75 octets 就折行：CRLF + 一个空格接着写；不在 UTF-8 多字节序列中间断开 */
export function icsFold(line: string): string {
  const bytes = new TextEncoder().encode(line);
  if (bytes.length <= ICS_MAX_LINE_OCTETS) return line;
  const decoder = new TextDecoder();
  let out = '';
  let pos = 0;
  let budget = ICS_MAX_LINE_OCTETS;
  while (pos < bytes.length) {
    // 往前找到这个 budget 内最后一个字符边界
    let end = Math.min(bytes.length, pos + budget);
    while (end > pos && ((bytes[end] ?? 0) & 0xc0) === 0x80) end--;
    out += (pos === 0 ? '' : '\r\n ') + decoder.decode(bytes.subarray(pos, end));
    pos = end;
    budget = ICS_MAX_LINE_OCTETS - 1; // 后续行开头有一个空格
  }
  return out;
}

const DAY = /^\d{4}-\d{2}-\d{2}$/;
const pad = (n: number): string => String(n).padStart(2, '0');
const fmtDate = (ymd: string): string => ymd.slice(0, 10).replaceAll('-', '');
const fmtUtc = (ms: number): string => {
  const d = new Date(ms);
  return `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}T${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}${pad(d.getUTCSeconds())}Z`;
};

export interface IcsEvent extends Pick<ViewEvent, 'recordId' | 'start' | 'end' | 'allDay'> {
  title: string;
}

/** 单条事件 → VEVENT 的属性行（不含 CRLF）；rules 见文件头 */
export function icsVevent(ev: IcsEvent, timeZone: string, nowMs: number): string[] {
  const lines = [`UID:${ev.recordId}@mtable`, `DTSTAMP:${fmtUtc(nowMs)}`];
  const startMs = ev.allDay ? null : parseDateValue(ev.start);
  if (ev.allDay || startMs === null) {
    // 全天：结束为次日排他边界；没有结束 = 一天；结束早于开始 = 按开始那天算一天
    const start = ev.start.slice(0, 10);
    const end = ev.end ? (DAY.test(ev.end) ? ev.end : ymdInZone(parseDateValue(ev.end) ?? startMs ?? 0, timeZone)) : start;
    lines.push(`DTSTART;VALUE=DATE:${fmtDate(start)}`, `DTEND;VALUE=DATE:${fmtDate(addDays(end < start ? start : end, 1))}`);
  } else {
    lines.push(`DTSTART:${fmtUtc(startMs)}`);
    const endMs = ev.end ? parseDateValue(ev.end) : null;
    if (ev.end && DAY.test(ev.end)) {
      // 带时间开始、日期结束：结束日（含）整天的末尾 = 次日当地 0 点
      const next = zonedYmdToMs(addDays(ev.end, 1), timeZone);
      if (next !== null && next > startMs) lines.push(`DTEND:${fmtUtc(next)}`);
    } else if (endMs !== null && endMs > startMs) {
      lines.push(`DTEND:${fmtUtc(endMs)}`);
    }
  }
  lines.push(`SUMMARY:${icsEscape(ev.title)}`);
  return lines;
}

/** 整份 .ics：VCALENDAR 包着所有 VEVENT，每行折行后以 CRLF 结尾 */
export function buildIcs(events: IcsEvent[], calName: string, timeZone: string, nowMs: number): string {
  const lines = [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'PRODID:-//mtable//Calendar Export//CN',
    'CALSCALE:GREGORIAN',
    `X-WR-CALNAME:${icsEscape(calName)}`,
  ];
  for (const ev of events) lines.push('BEGIN:VEVENT', ...icsVevent(ev, timeZone, nowMs), 'END:VEVENT');
  lines.push('END:VCALENDAR');
  return lines.map((l) => icsFold(l) + '\r\n').join('');
}
