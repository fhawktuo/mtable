import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import { matchesFilter, validateFilter } from '@/shared/filterEval';
import { countRules } from '@/shared/filterOps';
import { resultDate, searchFilters, searchValue } from './searchModel';

describe('记录搜索', () => {
  it('生成文本、选项、数字和公式结果的查询', () => {
    const fields = [
      { id: 't', type: 'singleLineText' },
      { id: 'n', type: 'number' },
      { id: 's', type: 'singleSelect', options: { choices: [{ id: 'a', name: '12 月' }] } },
      { id: 'f', type: 'formula', options: { resultType: 'text' } },
    ] as Field[];
    expect(searchFilters(fields, '12')[0]?.children).toEqual([
      { fieldId: 't', op: 'contains', value: '12' }, { fieldId: 'n', op: 'eq', value: 12 },
      { fieldId: 's', op: 'in', value: ['a'] }, { fieldId: 'f', op: 'contains', value: '12' },
    ]);
  });
  it('按服务端规则上限拆分', () => {
    const fields = Array.from({ length: 51 }, (_, i) => ({ id: String(i), type: 'singleLineText' }) as Field);
    expect(searchFilters(fields, 'a').map((f) => f.children.length)).toEqual([50, 1]);
    expect(searchFilters(fields, ' ')).toEqual([]);
  });
  it('搜索结果优先显示业务日期，缺少时按时区显示更新时间', () => {
    const fields = [{ id: 'd', name: '日期', type: 'date' }] as Field[];
    const record: RecordItem = {
      id: 'r', tableId: 't', version: 1, data: { d: '2026-12-20' },
      createdAt: '', updatedAt: '2026-12-21T01:30:00Z', createdBy: '', updatedBy: '',
    };
    expect(resultDate(record, fields, 'Asia/Shanghai')).toBe('日期 · 2026-12-20');
    expect(resultDate({ ...record, data: {} }, fields, 'Asia/Shanghai')).toBe('更新于 2026-12-21 09:30');
  });
});

describe('按本地日期搜索', () => {
  it.each([
    ['Asia/Shanghai', '2026-12-28', '2026-12-27T16:00:00.000Z', '2026-12-28T16:00:00.000Z'],
    ['America/New_York', '2026-03-08', '2026-03-08T05:00:00.000Z', '2026-03-09T04:00:00.000Z'],
    ['America/New_York', '2026-11-01', '2026-11-01T04:00:00.000Z', '2026-11-02T05:00:00.000Z'],
  ])('%s 在 %s 的日界与预览筛选一致', (timeZone, day, start, end) => {
    const fields = [{ id: 'd', name: '到达时间', type: 'dateTime' }] as Field[];
    const filter = searchFilters(fields, day, timeZone)[0]!;
    expect(filter.children).toEqual([{ conj: 'and', children: [
      { fieldId: 'd', op: 'gte', value: start }, { fieldId: 'd', op: 'lt', value: end },
    ] }]);
    expect(validateFilter(filter, fields)).toBeNull();
    const ctx = { fields, timeZone, nowMs: 0 };
    for (const [offset, expected] of [
      [Date.parse(start) - 1, false], [Date.parse(start), true], [Date.parse(end) - 1, true], [Date.parse(end), false],
    ] as const) {
      const row = { id: 'r', tableId: 't', version: 1, createdBy: 'u', updatedBy: 'u',
        createdAt: '', updatedAt: '', data: { d: new Date(offset).toISOString() } };
      expect(matchesFilter(row, filter, ctx)).toBe(expected);
      expect(searchValue(row, fields[0]!, timeZone).startsWith(day)).toBe(expected);
    }
  });

  it('创建和更新时间按两条规则计费，日期和公式日期保留等于规则，不拆开日界', () => {
    const fields = [
      ...Array.from({ length: 49 }, (_, i) => ({ id: String(i), type: 'singleLineText' } as Field)),
      { id: 'created', type: 'createdAt' }, { id: 'updated', type: 'updatedAt' },
      { id: 'date', type: 'date' }, { id: 'formula', type: 'formula', options: { resultType: 'date' } },
      { id: 'link', type: 'link' }, { id: 'roll', type: 'rollup' }, { id: 'conditional', type: 'conditionalRollup' },
    ] as Field[];
    const groups = searchFilters(fields, '2026-12-28', 'UTC');
    expect(groups.map(countRules)).toEqual([49, 6]);
    for (const group of groups) expect(validateFilter(group, fields)).toBeNull();
    expect(groups[1]!.children.slice(-2)).toEqual([
      { fieldId: 'date', op: 'eq', value: '2026-12-28' }, { fieldId: 'formula', op: 'eq', value: '2026-12-28' },
    ]);
    expect(searchFilters(fields, '2026-02-31').map(countRules)).toEqual([49]);
  });
});
