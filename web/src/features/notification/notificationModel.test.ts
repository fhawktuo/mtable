import { describe, expect, it } from 'vitest';
import { notificationLink, notificationSource, relativeTime } from './notificationModel';

// 2026-12-11 10:00:00（本地时间）
const NOW = new Date(2026, 11, 11, 10, 0, 0).getTime();
// 本地时间的某一天某一刻
const iso = (y: number, mo: number, d: number, h = 0, mi = 0) => new Date(y, mo - 1, d, h, mi).toISOString();

describe('relativeTime', () => {
  it('按距离现在的远近选粒度', () => {
    expect(relativeTime(new Date(NOW - 20_000).toISOString(), NOW)).toBe('刚刚');
    expect(relativeTime(new Date(NOW - 5 * 60_000).toISOString(), NOW)).toBe('5 分钟前');
    // 今天内的小时
    expect(relativeTime(new Date(NOW - 3 * 3_600_000).toISOString(), NOW)).toBe('3 小时前');
    // 昨天带时刻
    expect(relativeTime(iso(2026, 12, 10, 21, 5), NOW)).toBe('昨天 21:05');
    // 今年更早的
    expect(relativeTime(iso(2026, 2, 3, 9, 8), NOW)).toBe('02-03 09:08');
    // 往年的只带年份
    expect(relativeTime(iso(2025, 12, 8, 9, 8), NOW)).toBe('2025-12-08');
  });

  it('解析不了就原样返回', () => {
    expect(relativeTime('前天', NOW)).toBe('前天');
  });
});

describe('notificationLink', () => {
  it('有表和记录就深链接到记录，否则到 Base', () => {
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r' })).toBe('/bases/b/t?record=r');
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r', kind: 'mention' })).toBe('/bases/b/t?record=r&comments=1');
    // 带着评论 id：落到记录的评论页签并定位到那一串；别的来源不带
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r', kind: 'mention', commentId: 'c9' })).toBe('/bases/b/t?record=r&comments=1&comment=c9');
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r', kind: 'record_updated', commentId: 'c9' })).toBe('/bases/b/t?record=r');
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r', kind: 'record_updated' })).toBe('/bases/b/t?record=r');
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: null })).toBe('/bases/b');
    expect(notificationLink({ baseId: 'b', tableId: null, recordId: null })).toBe('/bases/b');
    // 导入 / 导出做完：到 数据空间设置的「导入导出」页签（就算带着表也去任务页）
    expect(notificationLink({ baseId: 'b', tableId: null, recordId: null, kind: 'export_ready' })).toBe('/bases/b/settings/import-export');
    expect(notificationLink({ baseId: 'b', tableId: 't', recordId: 'r', kind: 'import_finished' })).toBe('/bases/b/settings/import-export');
  });
});

describe('notificationSource', () => {
  const auto = { kind: 'automation', actor: null } as const;
  it('Base 名 · 自动化名；Base 删了要说清楚', () => {
    expect(notificationSource({ baseName: '家庭账本', automationName: '超支提醒', ...auto })).toBe('家庭账本 · 超支提醒');
    expect(notificationSource({ baseName: '家庭账本', automationName: null, ...auto })).toBe('家庭账本');
    expect(notificationSource({ baseName: null, automationName: null, ...auto })).toBe('已删除的数据空间');
  });

  it('不是自动化发的：Base 名 · 来源', () => {
    expect(notificationSource({ baseName: '家庭账本', automationName: null, kind: 'mention', actor: null })).toBe('家庭账本 · 评论');
    expect(notificationSource({ baseName: '家庭账本', automationName: null, kind: 'record_updated', actor: null })).toBe('家庭账本 · 关注的记录');
  });
});
