import type { FileRef } from '@/api/types';

export type FileKind = 'image' | 'pdf' | 'office' | 'archive' | 'file';

/** 单元格值 → 文件清单（不是数组 / 项不像文件 → 当空） */
export function asFileRefs(value: unknown): FileRef[] | null {
  if (!Array.isArray(value)) return null;
  const out = value.filter((v): v is FileRef => typeof v === 'object' && v !== null && typeof (v as FileRef).id === 'string' && typeof (v as FileRef).name === 'string');
  return out.length ? out : null;
}

/** 按类型 / 后缀粗分一下，决定图标和点了之后怎么看 */
export function fileKind(f: Pick<FileRef, 'mimeType' | 'name'>): FileKind {
  if (f.mimeType.startsWith('image/')) return 'image';
  if (f.mimeType === 'application/pdf') return 'pdf';
  const ext = f.name.split('.').pop()?.toLowerCase() ?? '';
  if (['doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'csv'].includes(ext)) return 'office';
  if (['zip', 'rar', '7z', 'gz', 'tar'].includes(ext) || f.mimeType.includes('zip')) return 'archive';
  if (['pdf'].includes(ext)) return 'pdf';
  return 'file';
}

/** 图片 / PDF 在浏览器里直接看；其它下载 */
export function opensInline(f: Pick<FileRef, 'mimeType' | 'name'>): boolean {
  return fileKind(f) === 'image' || fileKind(f) === 'pdf';
}

export function isFileTypeBlocked(name: string): boolean {
  const ext = name.split('.').pop()?.toLowerCase() ?? '';
  return ['exe', 'bat', 'cmd', 'com', 'msi', 'scr', 'pif', 'jar', 'sh', 'php', 'pl', 'cgi', 'dll', 'so', 'html', 'htm', 'xhtml'].includes(ext);
}

export const MAX_FILES_PER_CELL = 20;

export function describeUploadError(err: unknown, file: File): string {
  const code = typeof err === 'object' && err !== null && 'code' in err ? String((err as { code: unknown }).code) : '';
  if (code === 'FILE_TOO_LARGE') return `${file.name}：超过单个文件的上限`;
  if (code === 'FILE_TYPE_BLOCKED') return `${file.name}：这种文件不能当附件（可执行文件 / 网页）`;
  if (code === 'ATTACHMENT_LIMIT_EXCEEDED') return `一格最多放 ${MAX_FILES_PER_CELL} 个文件`;
  if (code === 'NETWORK_ERROR') return `${file.name}：网络错误，没传上去`;
  return err instanceof Error ? `${file.name}：${err.message}` : String(err);
}
