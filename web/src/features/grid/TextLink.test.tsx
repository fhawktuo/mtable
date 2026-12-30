// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { Field } from '@/api/types';
import { TextLink } from '@/components/TextLink';
import { CellDisplay } from './CellDisplay';

vi.mock('@/features/members/MemberPicker', () => ({ useMemberNames: () => undefined }));
afterEach(cleanup);

const field = (id: string, type: Field['type'], options: Field['options'] = null, tableId = 't'): Field => ({
  id, tableId, name: id, type, options, isPrimary: false, isRequired: false, isUnique: false,
  defaultValue: null, description: null, position: 0, createdAt: '', updatedAt: '',
} as Field);

/** 合同 F3-3：共用渲染器——mailto / tel / 新窗口网址；单击不触发行编辑，无效历史值只显示文本 */
describe('F3 文本格式的链接渲染', () => {
  it('邮箱 mailto、电话 tel（去掉空格和括号，加号保留）、网址新窗口且 rel=noopener noreferrer', () => {
    const { container } = render(<>
      <TextLink format="email" value="a+b@example.test" />
      <TextLink format="phone" value="+86 (010) 1234-5678" />
      <TextLink format="url" value="https://example.test/?q=1#top" />
    </>);
    const [mail, tel, url] = [...container.querySelectorAll('a')];
    expect(mail?.getAttribute('href')).toBe('mailto:a+b@example.test');
    expect(mail?.getAttribute('target')).toBeNull();
    expect(mail?.getAttribute('rel')).toBeNull();
    expect(mail?.textContent).toBe('a+b@example.test');
    expect(tel?.getAttribute('href')).toBe('tel:+860101234-5678');
    expect(url?.getAttribute('href')).toBe('https://example.test/?q=1#top');
    expect(url?.getAttribute('target')).toBe('_blank');
    expect(url?.getAttribute('rel')).toBe('noopener noreferrer');
  });

  it('plain 与无效历史值只显示文本，不给链接', () => {
    const { container } = render(<>
      <TextLink format="plain" value="a@b.c" />
      <TextLink format="email" value="not an email" />
      <TextLink format="url" value="javascript:alert(1)" />
      <TextLink format="phone" value="abc" />
    </>);
    expect(container.querySelectorAll('a')).toHaveLength(0);
    expect(screen.getByText('a@b.c')).toBeTruthy();
    expect(screen.getByText('javascript:alert(1)')).toBeTruthy();
  });

  it('格子里的链接：单击不冒泡（不选中、不进入编辑）、不抢焦点；双击的第二下不再跳转', () => {
    const mousedown = vi.fn();
    const dblclick = vi.fn();
    const click = vi.fn();
    const { container } = render(
      <div onMouseDown={mousedown} onDoubleClick={dblclick} onClick={click}>
        <TextLink format="url" value="https://example.test/" />
      </div>,
    );
    const a = container.querySelector('a')!;
    const md = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    fireEvent(a, md);
    expect(mousedown).not.toHaveBeenCalled();
    expect(md.defaultPrevented).toBe(true);
    const dc = new MouseEvent('dblclick', { bubbles: true, cancelable: true });
    fireEvent(a, dc);
    expect(dblclick).not.toHaveBeenCalled();
    const c1 = new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 });
    fireEvent(a, c1);
    expect(click).toHaveBeenCalledTimes(1);
    expect(c1.defaultPrevented).toBe(false);
    const c2 = new MouseEvent('click', { bubbles: true, cancelable: true, detail: 2 });
    fireEvent(a, c2);
    expect(click).toHaveBeenCalledTimes(1);
    expect(c2.defaultPrevented).toBe(true);
  });

  it('CellDisplay：带格式的单行文本走链接渲染；plain 与空值原样', () => {
    render(<CellDisplay field={field('c', 'singleLineText', { format: 'email' })} value="a@b.c" timeZone="Asia/Shanghai" />);
    expect(document.querySelector('a[data-text-link="email"]')?.getAttribute('href')).toBe('mailto:a@b.c');
    cleanup();
    render(<CellDisplay field={field('c', 'singleLineText', { format: 'phone' })} value="00123" timeZone="Asia/Shanghai" />);
    expect(document.querySelector('a[data-text-link="phone"]')?.getAttribute('href')).toBe('tel:00123');
    expect(document.querySelector('a[data-text-link="phone"]')?.textContent).toBe('00123');
    cleanup();
    render(<CellDisplay field={field('c', 'singleLineText')} value="a@b.c" timeZone="Asia/Shanghai" />);
    expect(document.querySelector('a')).toBeNull();
    expect(screen.getByText('a@b.c')).toBeTruthy();
    cleanup();
    render(<CellDisplay field={field('c', 'singleLineText', { format: 'email' })} value={null} timeZone="Asia/Shanghai" />);
    expect(document.querySelector('a')).toBeNull();
  });
});
