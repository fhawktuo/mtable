import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field, RecordData } from '@/api/types';
import { emptyDraftValue, GridDraft, initialDraft, missingDraftFields } from './GridDraft';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = (media) => ({ matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false });
}
afterEach(cleanup);

const field = (id: string, patch: Partial<Field> = {}): Field => ({
  id, tableId: 't1', name: id, type: 'singleLineText', options: null, isPrimary: false,
  isRequired: false, isUnique: false, defaultValue: null, description: null, position: 0,
  createdAt: '', updatedAt: '', ...patch,
});

describe('整行新增草稿', () => {
  it('同时编辑多个字段，只在回车时提交整行', () => {
    const fields = [field('名称', { isRequired: true }), field('负责人', { isRequired: true }), field('编号', { type: 'autoNumber' })];
    const submit = vi.fn();
    function Example() {
      const [values, setValues] = useState<RecordData>(() => initialDraft(fields));
      return <GridDraft columns={fields.map((f) => ({ field: f, width: 180 }))} fields={fields} tableId="t1"
        values={values} missing={new Set()} saving={false} onChange={(id, value) => setValues((old) => ({ ...old, [id]: value }))}
        onSubmit={() => submit(values)} onCancel={vi.fn()} />;
    }
    render(<Example />);
    const name = screen.getByPlaceholderText('名称');
    const owner = screen.getByPlaceholderText('负责人');
    expect(screen.queryByPlaceholderText('编号')).toBeNull();
    fireEvent.change(name, { target: { value: '任务' } });
    fireEvent.change(owner, { target: { value: '小王' } });
    expect(submit).not.toHaveBeenCalled();
    fireEvent.keyDown(owner, { key: 'Enter' });
    expect(submit).toHaveBeenCalledOnce();
    expect(submit).toHaveBeenCalledWith({ 名称: '任务', 负责人: '小王' });
  });

  it('保留可写字段默认值并识别空值', () => {
    expect(initialDraft([field('a', { defaultValue: '默认' }), field('b', { type: 'autoNumber', defaultValue: 1 })])).toEqual({ a: '默认' });
    expect(emptyDraftValue([])).toBe(true);
    expect(emptyDraftValue(false)).toBe(false);
    expect(emptyDraftValue(0)).toBe(false);
    const fields = [field('a', { isRequired: true }), field('b', { isRequired: true }), field('c', { isRequired: true, type: 'autoNumber' })];
    expect(missingDraftFields(fields, {}).map((f) => f.id)).toEqual(['a', 'b']);
    expect(missingDraftFields(fields, { a: '已填写', b: '已填写' })).toEqual([]);
  });
});
