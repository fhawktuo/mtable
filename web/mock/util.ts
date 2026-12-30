import type { IncomingMessage, ServerResponse } from 'node:http';

/** 合同 §0 的错误：{error:{code,message,details}} */
export class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly details: unknown = undefined,
  ) {
    super(message);
  }
}

export const badRequest = (message: string, details: unknown = undefined) =>
  new HttpError(400, 'VALIDATION_FAILED', message, details);
export const notFound = (what = '资源') => new HttpError(404, 'RESOURCE_NOT_FOUND', `${what}不存在或已删除`);
export const forbidden = (message: string) => new HttpError(403, 'FORBIDDEN', message);
export const duplicate = (message: string) => new HttpError(409, 'DUPLICATE_VALUE', message);

export function sendJson(res: ServerResponse, status: number, body: unknown): void {
  const text = JSON.stringify(body);
  res.statusCode = status;
  res.setHeader('Content-Type', 'application/json; charset=utf-8');
  res.setHeader('Cache-Control', 'no-store');
  res.end(text);
}

export function sendNoContent(res: ServerResponse): void {
  res.statusCode = 204;
  res.end();
}

export function sendError(res: ServerResponse, err: unknown): void {
  if (err instanceof HttpError) {
    sendJson(res, err.status, { error: { code: err.code, message: err.message, details: err.details } });
    return;
  }
  const message = err instanceof Error ? err.message : String(err);
  sendJson(res, 500, { error: { code: 'INTERNAL_ERROR', message } });
}

const MAX_BODY = 2 * 1024 * 1024;

/** 读 JSON 请求体：Content-Type 不是 application/json → 415；超过 2 MB → 413；解不开 → 400。 */
export async function readJsonBody(req: IncomingMessage): Promise<unknown> {
  const type = String(req.headers['content-type'] ?? '');
  if (!type.toLowerCase().includes('application/json')) {
    throw new HttpError(415, 'UNSUPPORTED_MEDIA_TYPE', 'Content-Type 必须是 application/json');
  }
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_BODY) throw new HttpError(413, 'PAYLOAD_TOO_LARGE', '请求体超过 2 MB');
    chunks.push(buf);
  }
  const text = Buffer.concat(chunks).toString('utf8');
  if (!text.trim()) return {};
  try {
    return JSON.parse(text);
  } catch {
    throw badRequest('请求体不是合法的 JSON');
  }
}

export interface MultipartPart {
  name: string;
  fileName: string | null;
  contentType: string | null;
  data: Buffer;
}

const MAX_MULTIPART = 51 * 1024 * 1024;

/** 读 multipart/form-data（导入上传用）：只要 file / baseId 这种简单字段，不支持多层嵌套。 */
export async function readMultipart(req: IncomingMessage): Promise<MultipartPart[]> {
  const type = String(req.headers['content-type'] ?? '');
  const m = /boundary=("?)([^";]+)\1/i.exec(type);
  if (!m) throw new HttpError(415, 'UNSUPPORTED_MEDIA_TYPE', 'multipart 请求缺少 boundary');
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_MULTIPART) throw new HttpError(413, 'PAYLOAD_TOO_LARGE', '请求体太大');
    chunks.push(buf);
  }
  const body = Buffer.concat(chunks);
  const boundary = Buffer.from('--' + m[2]);
  const parts: MultipartPart[] = [];
  let idx = body.indexOf(boundary);
  while (idx !== -1) {
    let p = idx + boundary.length;
    // 结束标记 --boundary--
    if (body[p] === 0x2d && body[p + 1] === 0x2d) break;
    if (body[p] === 0x0d && body[p + 1] === 0x0a) p += 2;
    const next = body.indexOf(boundary, p);
    if (next === -1) break;
    let end = next;
    if (body[end - 2] === 0x0d && body[end - 1] === 0x0a) end -= 2;
    const raw = body.subarray(p, end);
    const headerEnd = raw.indexOf('\r\n\r\n');
    if (headerEnd !== -1) {
      const headerText = raw.subarray(0, headerEnd).toString('utf8');
      parts.push({
        name: /name="([^"]*)"/i.exec(headerText)?.[1] ?? '',
        fileName: /filename="([^"]*)"/i.exec(headerText)?.[1] ?? null,
        contentType: /content-type:\s*([^\r\n]+)/i.exec(headerText)?.[1] ?? null,
        data: Buffer.from(raw.subarray(headerEnd + 4)),
      });
    }
    idx = next;
  }
  return parts;
}

const hex = (n: number) => Array.from({ length: n }, () => Math.floor(Math.random() * 16).toString(16)).join('');

/** UUIDv7 形状的 id（按时间递增） */
export function uuid7(ms: number = Date.now()): string {
  const ts = Math.floor(ms).toString(16).padStart(12, '0');
  return `${ts.slice(0, 8)}-${ts.slice(8, 12)}-7${hex(3)}-8${hex(3)}-${hex(12)}`;
}

/** 选项 id：字段内唯一的 8 位短码 */
export function shortId(): string {
  return hex(8);
}

export const nowIso = (ms: number = Date.now()) => new Date(ms).toISOString();

export function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

export function cleanName(v: unknown, label = '名称'): string {
  if (typeof v !== 'string') throw badRequest(`${label}必须是字符串`);
  const name = v.trim();
  if (!name || name.length > 255) throw badRequest(`${label}长度须在 1–255 字之间`);
  return name;
}
