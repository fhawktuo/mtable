import { Image } from 'antd';
import { FileExcelOutlined, FileOutlined, FilePdfOutlined, FileWordOutlined, FileZipOutlined } from '@ant-design/icons';
import type { ReactNode } from 'react';
import type { FileRef } from '@/api/types';
import { fileUrl } from '@/api/files';
import { cn } from '@/shared/cn';
import { humanSize } from '@/features/export/jobsModel';
import { fileKind, opensInline } from './attachmentModel';

export function FileIcon({ item, className }: { item: FileRef; className?: string }) {
  const kind = fileKind(item);
  const icon =
    kind === 'pdf' ? <FilePdfOutlined />
    : kind === 'office' ? /\.xlsx?$/i.test(item.name) ? <FileExcelOutlined /> : <FileWordOutlined />
    : kind === 'archive' ? <FileZipOutlined />
    : kind === 'file' && /\.docx?$/i.test(item.name) ? <FileWordOutlined />
    : <FileOutlined />;
  return <span className={cn('inline-flex text-text-3 [&_svg]:text-[14px]', className)}>{icon}</span>;
}

/** 非图片的方块：图标 + 可点的链接（PDF / 图片新标签直接看，其它下载） */
function tileLink(item: FileRef, box: string, children?: ReactNode) {
  const cls = 'inline-flex items-center gap-2 min-w-0 shrink-0';
  const stop = (e: React.MouseEvent) => e.stopPropagation();
  return opensInline(item) ? (
    <a key={item.id} href={fileUrl(item.id)} target="_blank" rel="noreferrer" className={cls} onClick={stop} data-file-open={item.id}>
      <span className={cn(box, 'rounded border border-line bg-panel-2 inline-flex items-center justify-center')}><FileIcon item={item} /></span>
      {children}
    </a>
  ) : (
    <a key={item.id} href={fileUrl(item.id)} download={item.name} className={cls} onClick={stop} data-file-open={item.id}>
      <span className={cn(box, 'rounded border border-line bg-panel-2 inline-flex items-center justify-center')}><FileIcon item={item} /></span>
      {children}
    </a>
  );
}

/**
 * 附件的只读展示（格子、看板、抽屉）。
 * size = sm：一排小方块（图片缩略图 / 图标），多出来的显示 +N；md：每行一个「图标 + 名字 + 大小」。
 * 图片点开看大图（antd Image 的预览），PDF 新标签直接看，其它下载。
 */
export function AttachmentChips({
  items,
  size = 'sm',
  max,
  className,
}: {
  items: FileRef[] | null | undefined;
  size?: 'sm' | 'md';
  max?: number;
  className?: string;
}) {
  const list = items ?? [];
  if (list.length === 0) return null;
  const shown = max && list.length > max ? list.slice(0, max) : list;
  const rest = list.length - shown.length;
  const sm = size === 'sm';
  const box = sm ? 'size-7' : 'size-9';

  const images = shown.filter((i) => fileKind(i) === 'image');
  const thumb = (item: FileRef, px: number) => (
    <Image key={item.id} src={fileUrl(item.id)} alt={item.name} width={px} height={px} className="shrink-0" style={{ width: px, height: px, objectFit: 'cover' }} />
  );

  if (sm) {
    return (
      <span className={cn('inline-flex items-center gap-1 max-w-full overflow-hidden', className)} data-attachments={list.length}>
        <Image.PreviewGroup items={images.map((i) => ({ src: fileUrl(i.id) }))}>
          {shown.map((item) => (fileKind(item) === 'image' ? thumb(item, 28) : tileLink(item, box)))}
        </Image.PreviewGroup>
        {rest > 0 && <span className="text-xs text-text-3 shrink-0">+{rest}</span>}
      </span>
    );
  }
  return (
    <ul className={cn('flex flex-col gap-1.5', className)} data-attachments={list.length}>
      {shown.map((item) => (
        <li key={item.id} className="flex items-center gap-2 text-sm min-w-0">
          {fileKind(item) === 'image' ? (
            <span className="flex items-center gap-2 min-w-0">
              {thumb(item, 36)}
              <a href={fileUrl(item.id)} target="_blank" rel="noreferrer" className="mt-ellipsis hover:text-primary" onClick={(e) => e.stopPropagation()} data-file-open={item.id}>{item.name}</a>
            </span>
          ) : (
            tileLink(item, box, <span className="mt-ellipsis hover:text-primary">{item.name}</span>)
          )}
          <span className="text-xs text-text-4 shrink-0">{humanSize(item.size)}</span>
          {fileKind(item) === 'image' && item.width && item.height && <span className="text-xs text-text-4 shrink-0 tabular-nums">{item.width} × {item.height}</span>}
        </li>
      ))}
      {rest > 0 && <li className="text-xs text-text-3">还有 {rest} 个</li>}
    </ul>
  );
}
