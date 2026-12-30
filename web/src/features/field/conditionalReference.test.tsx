// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field } from '@/api/types';
import { ConditionalFilterEditor } from './ConditionalFilterEditor';
import { condFilterFromDraft, condFilterToDraft } from './fieldDraft';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}
if (!window.matchMedia) {
  window.matchMedia = (media) => ({ matches: false, media, onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => false });
}
afterEach(cleanup);

const primary = { id: 'primary', tableId: 'accounts', name: '名称', type: 'singleLineText', isPrimary: true } as Field;
const link = { id: 'link', tableId: 'flows', name: '账户', type: 'link', options: { tableId: 'accounts' } } as Field;

describe('反向条件汇总', () => {
  it('本行记录引用可保存并重新打开', () => {
    const filter = { conj: 'and' as const, children: [{ fieldId: link.id, op: 'contains' as const, value: '{{record.id}}' }] };
    const draft = condFilterToDraft(filter);
    expect(draft.rules[0]?.refFieldId).toBe('record.id');
    expect(condFilterFromDraft(draft, [link])).toEqual(filter);
  });

  it('关联指向本表时可直接选择本行记录', () => {
    const change = vi.fn();
    render(<ConditionalFilterEditor targetFields={[link]} ownFields={[primary]} ownTableId="accounts"
      draft={{ conj: 'and', rules: [{ fieldId: link.id, op: 'contains', value: [], value2: undefined, refFieldId: null }] }}
      onChange={change} />);
    fireEvent.mouseDown(screen.getByText('引用本行字段').closest('.ant-select')!);
    fireEvent.click(screen.getByText('本行记录'));
    expect(change).toHaveBeenCalledWith(expect.objectContaining({
      rules: [expect.objectContaining({ refFieldId: 'record.id' })],
    }));
  });
});
