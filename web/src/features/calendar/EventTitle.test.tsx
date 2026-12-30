import { cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Field, ViewEvent } from '@/api';
import { clearLinkLabels } from '@/features/link/linkLabels';
import { EventTitle } from './EventTitle';

const api = vi.hoisted(() => ({ labels: vi.fn() }));
vi.mock('@/api/records', () => ({ recordLabels: api.labels }));

afterEach(() => { cleanup(); clearLinkLabels(); vi.resetAllMocks(); });

describe('EventTitle', () => {
  it('按顺序展示字段并异步解析关联名称', async () => {
    api.labels.mockResolvedValue({ items: [{ id: 'a', primary: '甲客户' }] });
    const fields = [
      { id: 'name', type: 'singleLineText' },
      { id: 'customer', type: 'link', options: { tableId: 'customers' } },
      { id: 'total', type: 'conditionalRollup' },
    ] as Field[];
    const event: ViewEvent = {
      recordId: 'r', version: 1, start: '2026-12-10', end: null, allDay: true, title: '',
      titleParts: [{ fieldId: 'name', value: '订单' }, { fieldId: 'customer', value: ['a'] }, { fieldId: 'total', value: 50 }],
    };
    const { container } = render(<EventTitle event={event} fields={fields} separator=" / " timeZone="Asia/Shanghai" />);
    await waitFor(() => expect(container.textContent).toBe('订单 / 甲客户 / 50'));
  });
});
