import { useState } from 'react';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FileRef } from '@/api/types';
import { AttachmentField } from './AttachmentField';

const ref = (id: string): FileRef => ({
  id, name: id + '.txt', size: 1, mimeType: 'text/plain', width: null, height: null, uploadedBy: 'u', uploadedAt: '',
});

function editor(initial: FileRef[] = []) {
  const requests: PendingUpload[] = [];
  class PendingUpload {
    upload = {};
    status = 201;
    responseText = '';
    onload!: () => void;
    onerror!: () => void;
    open() {}
    send() { requests.push(this); }
    finish(id: string) {
      this.responseText = JSON.stringify(ref(id));
      this.onload();
    }
  }
  vi.stubGlobal('XMLHttpRequest', PendingUpload);
  const busy = vi.fn();
  const change = vi.fn();
  const error = vi.fn();
  function Field() {
    const [items, setItems] = useState<FileRef[] | null>(initial);
    return <AttachmentField tableId="t" value={items} onUploadingChange={(v) => busy(v)}
      onChange={(next) => { change(next); setItems(next); }} onError={error} />;
  }
  const { container, unmount } = render(<Field />);
  const add = (...names: string[]) => fireEvent.drop(container.querySelector('[data-attachment-drop]')!, {
    dataTransfer: { files: names.map((name) => new File(['x'], name + '.txt')) },
  });
  return { requests, add, busy, change, error, unmount };
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it.each([[0, 1], [1, 0]])('分批上传按 %i、%i 返回时合并最新清单，保留中途移除', async (first, second) => {
  const { requests, add, busy, change } = editor([ref('old')]);
  add('a');
  add('b');
  await act(async () => requests[first]!.finish(String(first)));
  expect(busy.mock.calls).toEqual([[true]]);
  fireEvent.click(screen.getByLabelText('移除 old.txt'));
  await act(async () => requests[second]!.finish(String(second)));
  expect(change).toHaveBeenLastCalledWith([ref(String(first)), ref(String(second))]);
  expect(busy.mock.calls).toEqual([[true], [false]]);
});

it('同轮完成的多批次按 ID 去重，部分失败不丢成功的文件', async () => {
  const { requests, add, busy, change, error } = editor();
  add('a', 'b');
  add('c', 'd');
  await act(async () => {
    requests[0]!.finish('a');
    requests[1]!.onerror();
    requests[2]!.finish('a');
    requests[3]!.finish('d');
  });
  expect(change).toHaveBeenLastCalledWith([ref('a'), ref('d')]);
  expect(error).toHaveBeenCalledOnce();
  expect(busy.mock.calls).toEqual([[true], [false]]);
});

it('卸载时解除上传状态并忽略后续返回', async () => {
  const { requests, add, busy, change, unmount } = editor();
  add('a');
  unmount();
  await act(async () => requests[0]!.finish('a'));
  expect(change).not.toHaveBeenCalled();
  expect(busy.mock.calls).toEqual([[true], [false]]);
});
