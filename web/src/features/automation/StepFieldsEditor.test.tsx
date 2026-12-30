import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field, Table } from '@/api';
import { StepFieldsEditor } from './StepFieldsEditor';

vi.mock('@/features/link/LinkPicker', () => ({
  LinkFieldInput: ({ onChange }: { onChange: (value: string[]) => void }) => (
    <button type="button" onClick={() => onChange(['record-1'])}>选择关联</button>
  ),
}));
afterEach(cleanup);

describe('自动化字段赋值', () => {
  it('关联字段使用记录下拉框并写回记录 id 数组', () => {
    const field: Field = {
      id: 'link', tableId: 'table', name: '账户', type: 'link', options: { tableId: 'target', multiple: false },
      isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null,
      position: 0, createdAt: '', updatedAt: '',
    };
    const change = vi.fn();
    render(<StepFieldsEditor table={{ fields: [field] } as Table} value={{ link: [] }} onChange={change} insertable={[]} issue={null} />);
    fireEvent.click(screen.getByText('选择关联'));
    expect(change).toHaveBeenCalledWith({ link: ['record-1'] });
  });
});
