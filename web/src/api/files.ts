import { ApiError, errorFromResponse } from './client';
import type { FileRef } from './types';

/** 文件内容的地址（`<img>` / `<a>` 直接用；同源带 Cookie） */
export function fileUrl(id: string): string {
  return `/api/v1/files/${id}`;
}

/** 上传一个文件到某张表（合同 API-M5 §3.2）：先登记、还没挂在记录上；写进单元格走平时的写记录接口 */
export async function uploadFile(
  tableId: string,
  file: File,
  signal?: AbortSignal,
): Promise<FileRef> {
  const form = new FormData();
  form.append('file', file, file.name);
  const path = `/tables/${tableId}/files`;
  let res: Response;
  try {
    res = await fetch('/api/v1' + path, { method: 'POST', body: form, credentials: 'same-origin', signal });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') throw err;
    throw new ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试');
  }
  if (!res.ok) throw await errorFromResponse(res, undefined, path);
  return (await res.json()) as FileRef;
}
