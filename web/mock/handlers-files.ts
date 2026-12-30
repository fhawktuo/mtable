import type { FileRef } from '../src/api/types.js';
import type { MockDb, TableMeta } from './db.js';
import type { Router } from './router.js';
import { cleanName, HttpError, nowIso, sendJson, uuid7, type MultipartPart } from './util.js';

/** 单个文件上限（mock 不存内容，只做形状；真后端默认 200 MB） */
export const MAX_UPLOAD_BYTES = 200 * 1024 * 1024;
export const MAX_FILES_PER_CELL = 20;
const BLOCKED = new Set(['exe', 'bat', 'cmd', 'com', 'msi', 'scr', 'pif', 'jar', 'sh', 'php', 'pl', 'cgi', 'dll', 'so', 'html', 'htm', 'xhtml']);

/** 附件登记行（合同 API-M5 §3 的 mt_meta.file）；内容不存 */
export interface MockFile {
  id: string;
  baseId: string;
  tableId: string;
  name: string;
  size: number;
  mimeType: string;
  width: number | null;
  height: number | null;
  attachedRecordId: string | null;
  /** X2：被哪张表单视图绑成品牌图；替换 / 撤销后为 null，公开端点随之 404 */
  formViewId: string | null;
  createdBy: string;
  createdAt: string;
  deletedAt: string | null;
}

/** 一张 1×1 的透明 PNG（mock 里所有「图片」都回它） */
export const TINY_PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==', 'base64');

export function fileRef(f: MockFile): FileRef {
  return { id: f.id, name: f.name, size: f.size, mimeType: f.mimeType, width: f.width, height: f.height, uploadedBy: f.createdBy, uploadedAt: f.createdAt };
}

/** 文件头认类型与尺寸（PNG 的 IHDR、JPEG 的 SOF） */
export function sniff(data: Buffer): { mime: string; width: number | null; height: number | null } | null {
  if (data.length > 24 && data.readUInt32BE(0) === 0x89504e47) {
    return { mime: 'image/png', width: data.readUInt32BE(16), height: data.readUInt32BE(20) };
  }
  if (data[0] === 0xff && data[1] === 0xd8) {
    let i = 2;
    while (i + 9 < data.length) {
      if (data[i] !== 0xff) break;
      const marker = data[i + 1]!;
      if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
        return { mime: 'image/jpeg', height: data.readUInt16BE(i + 5), width: data.readUInt16BE(i + 7) };
      }
      if (i + 4 > data.length) break;
      i += 2 + data.readUInt16BE(i + 2);
    }
    return { mime: 'image/jpeg', width: null, height: null };
  }
  if (data.subarray(0, 6).toString('latin1') === 'GIF87a' || data.subarray(0, 6).toString('latin1') === 'GIF89a') {
    return { mime: 'image/gif', width: data.readUInt16LE(6), height: data.readUInt16LE(8) };
  }
  if (data.subarray(0, 4).toString('latin1') === 'RIFF' && data.subarray(8, 12).toString('latin1') === 'WEBP') return { mime: 'image/webp', width: null, height: null };
  if (data.subarray(0, 5).toString('latin1') === '%PDF-') return { mime: 'application/pdf', width: null, height: null };
  return null;
}

function requireTable(db: MockDb, id: string): TableMeta {
  const meta = db.tables.get(id);
  if (!meta || db.deleted.has(id)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '表不存在或已删除');
  return meta;
}

export function registerFileRoutes(r: Router, db: MockDb): void {
  /* ---------- 上传：multipart 的 file 字段 ---------- */
  r.post('/tables/:tableId/files', async (_req, res, params, _q, body) => {
    const meta = requireTable(db, params.tableId!);
    const parts = body as MultipartPart[];
    if (!Array.isArray(parts)) throw new HttpError(415, 'UNSUPPORTED_MEDIA_TYPE', '要用 multipart/form-data 上传，文件放在 file 字段');
    const part = parts.find((p) => p.name === 'file');
    if (!part) throw new HttpError(415, 'UNSUPPORTED_MEDIA_TYPE', '要用 multipart/form-data 上传，文件放在 file 字段');
    const name = cleanName(part.fileName || '未命名', '文件名');
    const ext = name.split('.').pop()?.toLowerCase() ?? '';
    if (BLOCKED.has(ext)) throw new HttpError(415, 'FILE_TYPE_BLOCKED', `${name}：这种文件不能当附件（可执行文件 / 网页）`, { name });
    if (part.data.length > MAX_UPLOAD_BYTES) throw new HttpError(413, 'FILE_TOO_LARGE', `文件超过上限 ${MAX_UPLOAD_BYTES / 1024 / 1024} MB`, { limit: MAX_UPLOAD_BYTES });
    const head = sniff(part.data);
    const client = (part.contentType ?? '').split(';')[0]!.trim();
    const mimeType = head?.mime ?? (client && /^[\w.+-]+\/[\w.+-]+$/.test(client) ? client : 'application/octet-stream');
    const f: MockFile = {
      id: uuid7(db.clock()),
      baseId: meta.baseId,
      tableId: meta.id,
      name,
      size: part.data.length,
      mimeType,
      width: head?.width ?? null,
      height: head?.height ?? null,
      attachedRecordId: null,
      formViewId: null,
      createdBy: 'u-owner',
      createdAt: nowIso(db.clock()),
      deletedAt: null,
    };
    db.files.set(f.id, f);
    sendJson(res, 201, fileRef(f));
  });

  /* ---------- 下载：图片 / PDF inline，其它 attachment ---------- */
  r.get('/files/:fileId', async (_req, res, params) => {
    const f = db.files.get(params.fileId!);
    if (!f || f.deletedAt || db.deleted.has(f.tableId)) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '文件不存在或已删除');
    const inline = f.mimeType.startsWith('image/') || f.mimeType === 'application/pdf';
    const ascii = f.name.replace(/[^\x20-\x7e]/g, '_').replace(/"/g, '_') || 'file';
    res.setHeader('Content-Type', f.mimeType);
    res.setHeader('Content-Disposition', `${inline ? 'inline' : 'attachment'}; filename="${ascii}"; filename*=UTF-8''${encodeURIComponent(f.name)}`);
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Cache-Control', 'private, max-age=31536000, immutable');
    const content = f.mimeType === 'image/png' ? TINY_PNG : Buffer.from(`mock file: ${f.name}`);
    res.setHeader('Content-Length', String(content.length));
    res.end(content);
  });
}
