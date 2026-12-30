import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Table } from '@/api/types';
import { clearLinkLabels } from '@/features/link/linkLabels';
import { RecordHistory } from './RecordHistory';
import { LookupTablesProvider } from '@/shared/lookup';

const api = vi.hoisted(() => ({ history: vi.fn(), labels: vi.fn() }));
vi.mock('@/api/history', () => ({ getRecordHistory: api.history }));
vi.mock('@/api/records', () => ({ recordLabels: api.labels }));

afterEach(() => { cleanup(); clearLinkLabels(); vi.resetAllMocks(); });

describe('记录历史的关联值', () => {
  it('前后值显示目标主字段，已删除的字段不会暴露记录 ID', async () => {
    api.history.mockResolvedValue({ nextCursor: null, revisions: [{
      id: 'revision', version: 2, op: 'update', actor: { kind: 'user', name: '张三' },
      occurredAt: '2026-12-10T13:53:35Z', fields: [
        { fieldId: 'link', name: '客户', type: 'link', before: ['old-id'], after: ['new-id'] },
        { fieldId: 'deleted', name: '已删关联', type: 'link', before: null, after: ['deleted-id'] },
      ],
    }] });
    api.labels.mockImplementation(async (_table: string, ids: string[]) => ({
      items: ids.map((id) => ({ id, primary: id === 'old-id' ? '甲公司' : '乙公司' })),
    }));
    const table = { fields: [{ id: 'link', type: 'link', options: { tableId: 'customers' } }] } as Table;
    const { container } = render(<RecordHistory recordId="record" table={table} refreshKey={0} />);
    await screen.findByText('甲公司');
    await screen.findByText('乙公司');
    expect(screen.getByText('关联记录不可用')).toBeTruthy();
    expect(container.textContent).not.toMatch(/old-id|new-id|deleted-id/);
  });

  it('查找引用使用目标字段的选项名', async () => {
    api.history.mockResolvedValue({ nextCursor: null, revisions: [{
      id: 'revision', version: 2, op: 'update', actor: { kind: 'user', name: '张三' },
      occurredAt: '2026-12-10T13:53:35Z', fields: [
        { fieldId: 'lookup', name: '状态引用', type: 'rollup', before: ['a'], after: ['b'] },
      ],
    }] });
    const source = { id: 'source', fields: [
      { id: 'link', type: 'link', options: { tableId: 'target' } },
      { id: 'lookup', tableId: 'source', type: 'rollup', options: { linkFieldId: 'link', targetFieldId: 'status', agg: 'values' } },
    ] } as Table;
    const target = { id: 'target', fields: [{ id: 'status', type: 'singleSelect', options: {
      choices: [{ id: 'a', name: '待办' }, { id: 'b', name: '完成' }],
    } }] } as Table;
    const { container } = render(<LookupTablesProvider tables={[source, target]}>
      <RecordHistory recordId="record" table={source} refreshKey={0} />
    </LookupTablesProvider>);
    await screen.findByText('待办');
    await screen.findByText('完成');
    expect(container.textContent).not.toContain('查找引用不可用');
  });
});
