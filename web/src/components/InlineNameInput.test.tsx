import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { InlineNameInput } from './InlineNameInput';

afterEach(cleanup);

describe('内联改名', () => {
  it('回车保存且不会因随后失焦重复提交', async () => {
    const submit = vi.fn();
    render(<InlineNameInput initialValue="旧名" onSubmit={submit} onCancel={vi.fn()} />);
    const input = screen.getByRole('textbox');
    fireEvent.change(input, { target: { value: ' 新名 ' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.blur(input);
    await waitFor(() => expect(submit).toHaveBeenCalledOnce());
    expect(submit).toHaveBeenCalledWith('新名');
  });

  it('Esc 取消，未改名时离开不提交', async () => {
    const submit = vi.fn();
    const cancel = vi.fn();
    const { unmount } = render(<InlineNameInput initialValue="旧名" onSubmit={submit} onCancel={cancel} />);
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '新名' } });
    fireEvent.keyDown(screen.getByRole('textbox'), { key: 'Escape' });
    fireEvent.blur(screen.getByRole('textbox'));
    expect(cancel).toHaveBeenCalledOnce();
    expect(submit).not.toHaveBeenCalled();
    unmount();
    render(<InlineNameInput initialValue="旧名" onSubmit={submit} onCancel={cancel} />);
    fireEvent.blur(screen.getByRole('textbox'));
    expect(cancel).toHaveBeenCalledTimes(2);
    expect(submit).not.toHaveBeenCalled();
  });

  it('失焦保存，也可接受建议名称', async () => {
    const submit = vi.fn();
    render(<InlineNameInput initialValue="备注（二月）" commitUnchanged onSubmit={submit} onCancel={vi.fn()} />);
    fireEvent.blur(screen.getByRole('textbox'));
    await waitFor(() => expect(submit).toHaveBeenCalledWith('备注（二月）'));
  });
});
