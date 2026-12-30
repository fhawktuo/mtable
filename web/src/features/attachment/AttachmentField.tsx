import { useLayoutEffect, useRef, useState, type DragEvent } from 'react';
import { App, Button, Progress, Tooltip } from 'antd';
import { CloseOutlined, InboxOutlined, UploadOutlined } from '@ant-design/icons';
import type { FileRef } from '@/api/types';
import { uploadFile } from '@/api/files';
import { cn } from '@/shared/cn';
import { ApiError } from '@/api/client';
import { AttachmentChips } from './AttachmentChips';
import { describeUploadError, isFileTypeBlocked, MAX_FILES_PER_CELL } from './attachmentModel';

interface Uploading {
  key: string;
  name: string;
  fraction: number;
}

/**
 * 附件字段的编辑器（记录抽屉）：已有的文件一排，可移除；「上传文件」或拖进来。
 * 每个文件先 POST /tables/{id}/files 登记，拿到清单项追加进值；真正写进记录走抽屉的「保存」。
 * 上传中 / 有失败时用 XHR 才能拿到进度；关掉抽屉时还在传的请求不强行中断（登记了没人用，24 小时后清）。
 */
export function AttachmentField({
  tableId,
  value,
  onChange,
  onUploadingChange,
  onError,
}: {
  tableId: string;
  value: FileRef[] | null;
  onChange: (v: FileRef[] | null) => void;
  onUploadingChange?: (uploading: boolean) => void;
  onError?: (message: string) => void;
}) {
  const { message } = App.useApp();
  const input = useRef<HTMLInputElement>(null);
  const [uploading, setUploading] = useState<Uploading[]>([]);
  const [over, setOver] = useState(false);
  const items = value ?? [];
  // 同一轮渲染前可能有多个请求完成或用户移除附件。每次变更先更新本地清单，再通知抽屉。
  const latest = useRef(items);
  const pending = useRef(0);
  const mounted = useRef(true);
  const callbacks = useRef({ onChange, onUploadingChange });
  useLayoutEffect(() => { latest.current = value ?? []; }, [value]);
  useLayoutEffect(() => { callbacks.current = { onChange, onUploadingChange }; });
  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (pending.current) callbacks.current.onUploadingChange?.(false);
    };
  }, []);

  const update = (next: FileRef[]) => {
    latest.current = next;
    callbacks.current.onChange(next);
  };

  const fail = (file: File, err: unknown) => {
    const text = describeUploadError(err, file);
    if (onError) onError(text);
    else message.error(text);
  };

  const addFiles = (list: FileList | File[]) => {
    const files = Array.from(list).filter((f) => f.size > 0 || f.name);
    if (files.length === 0) return;
    for (const f of files) {
      if (isFileTypeBlocked(f.name)) {
        fail(f, new ApiError(415, 'FILE_TYPE_BLOCKED', 'blocked'));
        continue;
      }
    }
    const ok = files.filter((f) => !isFileTypeBlocked(f.name));
    if (ok.length === 0) return;
    if (latest.current.length + pending.current + ok.length > MAX_FILES_PER_CELL) {
      const text = `一格最多放 ${MAX_FILES_PER_CELL} 个文件`;
      if (onError) onError(text);
      else message.warning(text);
      return;
    }
    const start = pending.current === 0;
    pending.current += ok.length;
    if (start) callbacks.current.onUploadingChange?.(true);
    const keys = ok.map((f) => `${f.name}:${f.size}:${Math.random().toString(36).slice(2, 8)}`);
    setUploading((u) => [...u, ...ok.map((f, i) => ({ key: keys[i]!, name: f.name, fraction: 0 }))]);
    ok.forEach((file, i) => {
      const key = keys[i]!;
      void uploadWithProgress(tableId, file, (fraction) => {
        if (mounted.current) setUploading((u) => u.map((x) => x.key === key ? { ...x, fraction } : x));
      }).then((ref) => {
        if (mounted.current && !latest.current.some((item) => item.id === ref.id)) update([...latest.current, ref]);
      }, (err) => {
        if (mounted.current) fail(file, err);
      }).finally(() => {
        pending.current--;
        if (!mounted.current) return;
        setUploading((u) => u.filter((x) => x.key !== key));
        if (!pending.current) callbacks.current.onUploadingChange?.(false);
      });
    });
  };

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setOver(false);
    if (e.dataTransfer.files.length) void addFiles(e.dataTransfer.files);
  };

  return (
    <div className="flex flex-col gap-2" data-attachment-field>
      {items.length > 0 && (
        <ul className="flex flex-col gap-1">
          {items.map((item) => (
            <li key={item.id} className="flex items-center gap-1 text-sm" data-file-item={item.id}>
              <span className="flex-1 min-w-0">
                <AttachmentChips items={[item]} size="md" />
              </span>
              <Tooltip title="移除（保存后生效）">
                <button type="button" aria-label={`移除 ${item.name}`} className="size-6 rounded flex items-center justify-center text-text-4 hover:text-danger hover:bg-panel-3 cursor-pointer shrink-0" onClick={() => update(latest.current.filter((x) => x.id !== item.id))} data-file-remove={item.id}>
                  <CloseOutlined />
                </button>
              </Tooltip>
            </li>
          ))}
        </ul>
      )}
      {uploading.length > 0 && (
        <ul className="flex flex-col gap-1" data-file-uploading={uploading.length}>
          {uploading.map((u) => (
            <li key={u.key} className="flex items-center gap-2 text-xs text-text-3">
              <span className="mt-ellipsis w-40">{u.name}</span>
              <Progress percent={Math.round(u.fraction * 100)} size="small" className="flex-1 !m-0" status="active" />
            </li>
          ))}
        </ul>
      )}
      <div
        className={cn(
          'rounded-lg border border-dashed border-border-2 px-3 py-3 flex items-center gap-3 text-text-3 transition-colors',
          over && 'border-primary bg-primary-weak/40 text-primary',
        )}
        onDragOver={(e) => {
          e.preventDefault();
          setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={onDrop}
        data-attachment-drop
      >
        <InboxOutlined className="text-xl" />
        <div className="flex-1 text-xs leading-5">
          <button type="button" className="text-primary hover:underline cursor-pointer" onClick={() => input.current?.click()} data-attachment-upload>
            上传文件
          </button>
          {' '}或把文件拖到这里
          <div className="text-text-4">单个最大 200 MB · 一格最多 {MAX_FILES_PER_CELL} 个 · 可执行文件和网页不能传</div>
        </div>
        <input
          ref={input}
          type="file"
          multiple
          hidden
          data-attachment-input
          onChange={(e) => {
            if (e.target.files) void addFiles(e.target.files);
            e.target.value = '';
          }}
        />
      </div>
    </div>
  );
}

/** 上传按钮（给没有拖拽区的地方用） */
export function UploadButton({ tableId, onUploaded, onError, disabled }: { tableId: string; onUploaded: (ref: FileRef) => void; onError?: (m: string) => void; disabled?: boolean }) {
  const { message } = App.useApp();
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <Button size="small" icon={<UploadOutlined />} disabled={disabled} onClick={() => input.current?.click()} data-attachment-upload>
        上传文件
      </Button>
      <input
        ref={input}
        type="file"
        hidden
        data-attachment-input
        onChange={async (e) => {
          const f = e.target.files?.[0];
          e.target.value = '';
          if (!f) return;
          if (isFileTypeBlocked(f.name)) {
            const text = describeUploadError(new ApiError(415, 'FILE_TYPE_BLOCKED', 'blocked'), f);
            if (onError) onError(text);
            else message.error(text);
            return;
          }
          try {
            onUploaded(await uploadFile(tableId, f));
          } catch (err) {
            const text = describeUploadError(err, f);
            if (onError) onError(text);
            else message.error(text);
          }
        }}
      />
    </>
  );
}

/** fetch 拿不到上传进度，用 XHR；错误体与 fetch 路径一致（{error:{code,message,details}}） */
function uploadWithProgress(tableId: string, file: File, onProgress: (fraction: number) => void): Promise<FileRef> {
  return new Promise((resolve, reject) => {
    const form = new FormData();
    form.append('file', file, file.name);
    const xhr = new XMLHttpRequest();
    xhr.open('POST', `/api/v1/tables/${tableId}/files`);
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) onProgress(Math.min(0.98, e.loaded / e.total));
    };
    xhr.onerror = () => reject(new ApiError(0, 'NETWORK_ERROR', '网络错误，请检查连接后重试'));
    xhr.onload = async () => {
      if (xhr.status >= 200 && xhr.status < 300) {
        try {
          resolve(JSON.parse(xhr.responseText) as FileRef);
        } catch {
          reject(new ApiError(0, 'BAD_RESPONSE', '返回的不是 JSON'));
        }
        return;
      }
      let code = `HTTP_${xhr.status}`;
      let msg = xhr.statusText || '上传失败';
      let details: unknown;
      try {
        const body = JSON.parse(xhr.responseText) as { error?: { code?: string; message?: string; details?: unknown } };
        if (body.error?.code) code = body.error.code;
        if (body.error?.message) msg = body.error.message;
        details = body.error?.details;
      } catch {
        /* 不是 JSON 就用状态行 */
      }
      reject(new ApiError(xhr.status, code, msg, details));
    };
    xhr.send(form);
  });
}
