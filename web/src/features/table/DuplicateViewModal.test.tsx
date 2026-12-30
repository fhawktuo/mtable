import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { App as AntApp } from 'antd';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { View } from '@/api';
import { DuplicateViewModal } from './DuplicateViewModal';
import { defaultCopyName, viewCopyPartsFor } from '@/shared/viewCopy';

if (!('ResizeObserver' in globalThis)) {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
}

const view = (type: View['type'], name: string) =>
  ({ id: 'v1', tableId: 't1', type, name, position: 1, createdAt: '', updatedAt: '' }) as unknown as View;

afterEach(cleanup);

describe('复制视图弹窗（V3）', () => {
  it('默认名「xxx 副本」可改；网格列出 8 个维度默认全选，取消勾选后只提交剩下的', () => {
    const onSubmit = vi.fn();
    render(<AntApp><DuplicateViewModal open source={view('grid', '本月')} processing={false} onCancel={() => {}} onSubmit={onSubmit} /></AntApp>);
    const name = screen.getByDisplayValue('本月 副本') as HTMLInputElement;
    fireEvent.change(name, { target: { value: '上月' } });
    const boxes = [...document.querySelectorAll('[data-duplicate-part]')].map((el) => el.getAttribute('data-duplicate-part'));
    expect(boxes).toEqual(viewCopyPartsFor('grid'));
    expect(boxes).toHaveLength(8);
    expect(boxes).not.toContain('typeSpecific');
    fireEvent.click(screen.getByText('筛选'));
    fireEvent.click(screen.getByRole('button', { name: /^复\s*制$/ }));
    expect(onSubmit).toHaveBeenCalledWith({ name: '上月', parts: viewCopyPartsFor('grid').filter((p) => p !== 'filter') });
  });

  it('看板只有 4 个维度，「类型专属设置」带说明；表单说明写明不含跳转、回执与通知', () => {
    const onSubmit = vi.fn();
    const { rerender } = render(<AntApp><DuplicateViewModal open source={view('kanban', '进度')} processing={false} onCancel={() => {}} onSubmit={onSubmit} /></AntApp>);
    expect([...document.querySelectorAll('[data-duplicate-part]')].map((el) => el.getAttribute('data-duplicate-part'))).toEqual(['filter', 'grouping', 'sort', 'typeSpecific']);
    expect(screen.getByText('卡片字段')).toBeTruthy();
    rerender(<AntApp><DuplicateViewModal open source={view('form', '报名')} processing={false} onCancel={() => {}} onSubmit={onSubmit} /></AntApp>);
    expect(screen.getByText(/不含跳转、回执与通知/)).toBeTruthy();
    expect(screen.getByDisplayValue(defaultCopyName('报名'))).toBeTruthy();
  });

  it('提交中禁重复点击；名字清空后不能提交', () => {
    const onSubmit = vi.fn();
    const { rerender } = render(<AntApp><DuplicateViewModal open source={view('calendar', '日程')} processing={false} onCancel={() => {}} onSubmit={onSubmit} /></AntApp>);
    fireEvent.change(screen.getByDisplayValue('日程 副本'), { target: { value: '   ' } });
    expect((screen.getByRole('button', { name: /^复\s*制$/ }) as HTMLButtonElement).disabled).toBe(true);
    rerender(<AntApp><DuplicateViewModal open source={view('calendar', '日程')} processing onCancel={() => {}} onSubmit={onSubmit} /></AntApp>);
    fireEvent.submit(document.querySelector('[data-duplicate-view]')!);
    expect(onSubmit).not.toHaveBeenCalled();
  });
});