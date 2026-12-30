// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { FIELD_TYPE_LIST } from '@/shared/fieldMeta';
import { FIELD_TYPE_GROUPS, FieldTypeGrid } from './FieldTypeGrid';

afterEach(cleanup);

describe('字段类型选择', () => {
  it('每种字段类型恰好出现在一个分组中', () => {
    expect(FIELD_TYPE_GROUPS.flatMap((g) => g.types).sort()).toEqual([...FIELD_TYPE_LIST].sort());
  });

  it('创建时选择类型，编辑时显示只读类型', () => {
    const change = vi.fn();
    const { rerender } = render(<FieldTypeGrid value="singleLineText" onChange={change} />);
    expect(screen.getByRole('button', { name: '单行文本' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: '关联' }));
    expect(change).toHaveBeenCalledWith('link');
    rerender(<FieldTypeGrid value="link" onChange={change} disabled />);
    expect(screen.getByText('创建后不可修改')).toBeTruthy();
    expect(screen.queryByRole('button')).toBeNull();
  });
});
