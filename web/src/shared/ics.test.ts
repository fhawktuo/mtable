import { describe, expect, it } from 'vitest';
import type { ViewEvent } from '@/api/types-m2-views';
import { buildIcs, icsEscape, icsFold, icsVevent, ICS_MAX_LINE_OCTETS } from './ics';

/** 测试侧的最小 RFC 5545 读取器：拆 CRLF、展开折行、反转义——不依赖任何 iCal 库 */
function parseIcs(text: string): { lines: string[]; events: Record<string, string>[] } {
  expect(text.endsWith('\r\n')).toBe(true);
  const physical = text.slice(0, -2).split('\r\n');
  expect(physical.every((l) => !l.includes('\n'))).toBe(true);
  const encoder = new TextEncoder();
  const unfolded: string[] = [];
  for (const line of physical) {
    expect(encoder.encode(line).length).toBeLessThanOrEqual(ICS_MAX_LINE_OCTETS);
    if (line.startsWith(' ') || line.startsWith('\t')) unfolded[unfolded.length - 1] += line.slice(1);
    else unfolded.push(line);
  }
  const unescape = (v: string): string => v.replace(/\\(.)/g, (_m, c: string) => (c === 'n' || c === 'N' ? '\n' : c));
  const events: Record<string, string>[] = [];
  let current: Record<string, string> | null = null;
  for (const line of unfolded) {
    const i = line.indexOf(':');
    const name = line.slice(0, i).split(';')[0]!;
    const value = unescape(line.slice(i + 1));
    if (name === 'BEGIN' && value === 'VEVENT') current = {};
    else if (name === 'END' && value === 'VEVENT') {
      events.push(current!);
      current = null;
    } else if (current) current[name] = value;
  }
  return { lines: unfolded, events };
}

const ev = (patch: Partial<ViewEvent> & Pick<ViewEvent, 'recordId' | 'start'>): ViewEvent => ({
  version: 1, end: null, allDay: true, title: '事件', titleParts: [], ...patch,
});
const NOW = Date.parse('2026-12-25T05:00:00Z');

describe('ics 编码（X1-1）', () => {
  it('单日全天事件：DTSTART / DTEND 都是 VALUE=DATE，结束是次日排他边界', () => {
    const { events } = parseIcs(buildIcs([ev({ recordId: 'r1', start: '2026-12-31', title: '全天事件' })], '按天', 'Asia/Shanghai', NOW));
    expect(events).toHaveLength(1);
    expect(events[0]).toMatchObject({
      UID: 'r1@mtable', DTSTAMP: '20261225T050000Z', DTSTART: '20261231', DTEND: '20270101', SUMMARY: '全天事件',
    });
  });

  it('上海上午 9 点的带时间事件写成 UTC：DTSTART 01:00Z，没有结束就没有 DTEND', () => {
    const [lines] = [icsVevent(ev({ recordId: 'r3', start: '2026-12-31T01:00:00.000Z', allDay: false, title: '上午九点' }), 'Asia/Shanghai', NOW)];
    expect(lines).toEqual(['UID:r3@mtable', 'DTSTAMP:20261225T050000Z', 'DTSTART:20261231T010000Z', 'SUMMARY:上午九点']);
  });

  it('中文、逗号、换行、分号转义后能读回原文；长标题折行再展开也一致', () => {
    const title = '跨年事件, 含逗号; 分号\n换行 \\反斜杠';
    const long = '季度复盘'.repeat(60);
    const text = buildIcs([
      ev({ recordId: 'r2', start: '2026-06-01', end: '2026-09-15', title }),
      ev({ recordId: 'r5', start: '2026-12-20', title: long }),
    ], '按天', 'Asia/Shanghai', NOW);
    const { events, lines } = parseIcs(text);
    expect(events.map((e) => e.SUMMARY)).toEqual([title, long]);
    // 长标题确实被折成了多行（物理行数多于逻辑行数）
    expect(text.split('\r\n').length).toBeGreaterThan(lines.length + 1);
    expect(icsFold(long)).toContain('\r\n ');
  });

  it('整份文件：CRLF、75 octets、VCALENDAR 骨架、UID 稳定', () => {
    const events = [ev({ recordId: 'r1', start: '2026-12-31' }), ev({ recordId: 'r4', start: '2027-01-05' })];
    const first = buildIcs(events, '按天', 'Asia/Shanghai', NOW);
    const second = buildIcs(events, '按天', 'Asia/Shanghai', NOW);
    expect(first).toBe(second);
    expect(first.startsWith('BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//mtable//Calendar Export//CN\r\nCALSCALE:GREGORIAN\r\nX-WR-CALNAME:按天\r\n')).toBe(true);
    expect(first.endsWith('END:VCALENDAR\r\n')).toBe(true);
    expect(first).not.toContain('METHOD');
    const { events: parsed } = parseIcs(first);
    expect(parsed.map((e) => e.UID)).toEqual(['r1@mtable', 'r4@mtable']);
    expect(parsed[1]).toMatchObject({ DTSTART: '20270105', DTEND: '20270106' });
  });

  it('混合结束类型：日期结束按含当天算、带时间结束转 UTC、结束不晚于开始就不写 DTEND', () => {
    const day = (e: ViewEvent): string[] => icsVevent(e, 'Asia/Shanghai', NOW).filter((l) => l.startsWith('DTSTART') || l.startsWith('DTEND'));
    // 全天开始 + 日期结束早于开始 → 一天
    expect(day(ev({ recordId: 'a', start: '2026-12-10', end: '2026-12-08' }))).toEqual(['DTSTART;VALUE=DATE:20261210', 'DTEND;VALUE=DATE:20261211']);
    // 全天开始 + 带时间结束 → 结束所在的上海日期（12-13 00:30）（+1）
    expect(day(ev({ recordId: 'b', start: '2026-12-10', end: '2026-12-12T16:30:00.000Z' }))).toEqual(['DTSTART;VALUE=DATE:20261210', 'DTEND;VALUE=DATE:20261214']);
    // 带时间开始 + 日期结束 → 结束日（含）的末尾 = 次日上海 0 点的 UTC
    expect(day(ev({ recordId: 'c', start: '2026-12-10T01:00:00.000Z', end: '2027-01-02', allDay: false }))).toEqual(['DTSTART:20261210T010000Z', 'DTEND:20270102T160000Z']);
    // 带时间 + 带时间，结束不晚于开始 → 没有 DTEND
    expect(day(ev({ recordId: 'd', start: '2026-12-10T01:00:00.000Z', end: '2026-12-10T01:00:00.000Z', allDay: false }))).toEqual(['DTSTART:20261210T010000Z']);
    expect(day(ev({ recordId: 'e', start: '2026-12-10T01:00:00.000Z', end: '2026-12-10T03:00:00.000Z', allDay: false }))).toEqual(['DTSTART:20261210T010000Z', 'DTEND:20261210T030000Z']);
  });

  it('转义：控制字符丢掉、制表符留着；折行不切开多字节字符', () => {
    expect(icsEscape('a\u0000b\u0007c\td\r\ne')).toBe('abc\td\\ne');
    // DEL 与 C1（0x7F–0x9F）也丢掉，和后端 ics.rs 的 is_control 一致；U+00A0 起不是控制字符，留着
    expect(icsEscape('a\u007fb\u0085c\u009fd\u00a0e\u001ff')).toBe('abcd\u00a0ef');
    const folded = icsFold('标题'.repeat(40));
    const parts = folded.split('\r\n ');
    expect(parts.every((p) => new TextEncoder().encode(p).length <= ICS_MAX_LINE_OCTETS)).toBe(true);
    expect(parts.join('')).toBe('标题'.repeat(40));
  });
});
