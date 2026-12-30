import { describe, expect, it } from 'vitest';
import type { Field, RecordItem } from '@/api/types';
import { copyCells, parseTsv, pasteRows, pastedValue } from './clipboard';

const field = (id: string, type: Field['type'], options: Field['options'] = null) =>
  ({ id, name: id, type, options } as Field);

describe('表格剪贴板', () => {
  it('保留 Excel 的引号、换行和末尾空单元格', () => {
    expect(parseTsv('"a\tb"\t"c""d"\r\n"多\n行"\t\r\n')).toEqual([['a\tb', 'c"d'], ['多\n行', '']]);
    expect(() => parseTsv('"未结束')).toThrow();
  });
  it('按字段类型转换，拒绝只读字段和未知选项', () => {
    const choice = field('状态', 'singleSelect', { choices: [{ id: 'a', name: '完成', color: null }] });
    expect(pasteRows([['12', '完成', '是']], [field('金额', 'number'), choice, field('勾选', 'checkbox')], 0))
      .toEqual([{ 金额: 12, 状态: 'a', 勾选: true }]);
    expect(() => pastedValue('不存在', choice)).toThrow();
    expect(() => pastedValue('5', field('公式', 'formula'))).toThrow();
    expect(() => pasteRows([['a', 'b']], [field('a', 'singleLineText')], 0)).toThrow();
  });
  it('复制关联和附件时使用名称，缺失名称不输出内部 ID', () => {
    const fields = [field('link', 'link', { tableId: 'target' }), field('files', 'attachment'),
      field('s', 'singleSelect', { choices: [] })];
    const record = { data: { link: ['record-id', 'missing-id'], files: [{ id: 'file-id', name: '合同.pdf' }], s: 'old-id' } } as unknown as RecordItem;
    expect(copyCells([record], fields, (_, id) => id === 'record-id' ? '甲公司' : null))
      .toBe('甲公司, 记录不可用\t合同.pdf\t选项不可用');
  });
  it('复制时输出选项名称和派生值', () => {
    const fields = [field('s', 'singleSelect', { choices: [{ id: 'a', name: '完成', color: null }] }), field('f', 'formula')];
    const record = { data: { s: 'a' }, derived: { f: 42 } } as unknown as RecordItem;
    expect(copyCells([record], fields)).toBe('完成\t42');
  });
});

describe('粘贴数据完整性', () => {
  it('选项名含分隔符、引号、换行或与多个选项拼接结果同名时可无损往返', () => {
    const choices = ['研发，市场', '研发', '市场', '研发, 市场', '财务;"一组"\n甲', '["研发"]'].map((name, i) => ({ id: String(i), name, color: null }));
    const tags = field('tags', 'multiSelect', { choices });
    for (const ids of [['0'], ['1', '2'], ['0', '4', '2'], ['3'], ['5']]) {
      const record = { data: { tags: ids } } as unknown as RecordItem;
      expect(pasteRows(parseTsv(copyCells([record], [tags])), [tags], 0)).toEqual([{ tags: ids }]);
    }
    expect(pastedValue('研发，市场', tags)).toEqual(['0']);
    expect(pastedValue('研发；市场; 研发', tags)).toEqual(['1', '2']);
  });
  it('拒绝日历溢出和非法时间，允许闰日、带时区的时间及 Excel 日期', () => {
    const when = field('日期', 'dateTime');
    for (const text of ['2026-02-31 13:00', '2026-02-29', '2026-04-31T23:50Z', '2026-12-01 24:00', '2026-13-31']) {
      expect(() => pastedValue(text, when)).toThrow('日期格式');
      expect(() => pastedValue(text, field('日期', 'date'))).toThrow('日期格式');
    }
    expect(pastedValue('2024/2/29', field('日期', 'date'))).toBe('2024-02-29');
    expect(pastedValue('2024-02-29 13:00', when)).toBe(new Date(2024, 1, 29, 13).toISOString());
    expect(pastedValue('2024-02-29T23:00:01.000-03:00', when)).toBe('2024-03-01T02:00:01.000Z');
  });
});
