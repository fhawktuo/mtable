import type {
  CreateWebhookInput, DeliveryStatus, UpdateWebhookInput, Webhook, WebhookDelivery, WebhookMethod, WebhookOp,
} from '@/api/webhooks';

export const OP_LABELS: Record<WebhookOp, string> = { insert: '新建记录', update: '更新记录', delete: '删除记录' };
export const OP_ORDER: WebhookOp[] = ['insert', 'update', 'delete'];
export const METHODS: WebhookMethod[] = ['POST', 'PUT', 'PATCH'];
export const MAX_RETRIES = 5;
export const MAX_HEADERS = 20;
export const MAX_NAME_LEN = 100;
export const MAX_URL_LEN = 2048;
export const MAX_SECRET_LEN = 256;
export const MAX_TEMPLATE_LEN = 64 * 1024;

export const STATUS_LABELS: Record<DeliveryStatus, string> = {
  pending: '待发送', sending: '发送中', success: '成功', failed: '失败', skipped: '已跳过',
};
export const STATUS_CLASS: Record<DeliveryStatus, string> = {
  pending: 'text-warning bg-warning-weak',
  sending: 'text-warning bg-warning-weak',
  success: 'text-success bg-success-weak',
  failed: 'text-danger bg-danger-weak',
  skipped: 'text-text-3 bg-panel-3',
};
export const STATUS_ORDER: DeliveryStatus[] = ['pending', 'sending', 'success', 'failed', 'skipped'];

/** 不对应字段、由后端直接给的占位符 */
export const BUILTIN_PLACEHOLDERS = ['recordId', 'record.version', 'event.op', 'event.occurredAt', 'event.tableId', 'event.tableName'] as const;

export const TEMPLATE_HELP =
  '留空 = 发送默认 JSON 载荷。写模板则按模板发文本，{{字段id}} 取该字段的显示文本（先找变更后的值，没有再取变更前的）。' +
  '内置：{{recordId}}、{{record.version}}、{{event.op}}、{{event.occurredAt}}、{{event.tableId}}、{{event.tableName}}。';

/* ---------- 模板 ---------- */

export interface TemplateScan {
  names: string[];
  error: string | null;
}

/** 和后端 render 同一套规则：{{ 必须配对、不能嵌套、不能空；名字两头的空白会被去掉 */
export function scanTemplate(template: string): TemplateScan {
  const names: string[] = [];
  let i = 0;
  while (i < template.length) {
    const open = template.indexOf('{{', i);
    if (open < 0) break;
    const close = template.indexOf('}}', open + 2);
    if (close < 0) return { names, error: '有 {{ 没有配对的 }}' };
    const raw = template.slice(open + 2, close);
    if (raw.includes('{{')) return { names, error: '占位符不能嵌套（{{ … {{ … }}）' };
    const name = raw.trim();
    if (!name) return { names, error: '{{}} 里是空的' };
    names.push(name);
    i = close + 2;
  }
  return { names, error: null };
}

/** 既不是内置、也不是这张表字段 id 的占位符（多半会渲染成空串） */
export function unknownPlaceholders(names: string[], fieldIds: string[]): string[] {
  const known = new Set<string>([...BUILTIN_PLACEHOLDERS, ...fieldIds]);
  return [...new Set(names.filter((n) => !known.has(n)))];
}

/* ---------- Header 文本 ↔ 对象 ---------- */

export type HeaderParse = { headers: Record<string, string>; error: null } | { headers: null; error: string };

// RFC 7230 token
const HEADER_KEY = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;

export function headersToText(headers: Record<string, string>): string {
  return Object.entries(headers)
    .map(([k, v]) => `${k}: ${v}`)
    .join('\n');
}

/** 一行一个「名称: 值」；空行忽略 */
export function parseHeaderText(text: string): HeaderParse {
  const headers: Record<string, string> = {};
  const lines = text.split('\n');
  for (let n = 0; n < lines.length; n += 1) {
    const line = lines[n]!.trim();
    if (!line) continue;
    const at = line.indexOf(':');
    if (at <= 0) return { headers: null, error: `第 ${n + 1} 行要写成「名称: 值」` };
    const key = line.slice(0, at).trim();
    const value = line.slice(at + 1).trim();
    if (!HEADER_KEY.test(key)) return { headers: null, error: `第 ${n + 1} 行的 Header 名称有非法字符` };
    if (key.toLowerCase().startsWith('x-mt-')) return { headers: null, error: `第 ${n + 1} 行：X-Mt-* 是 mtable 自动加的，不用自己设` };
    const lower = key.toLowerCase();
    if (Object.keys(headers).some((k) => k.toLowerCase() === lower)) return { headers: null, error: `第 ${n + 1} 行：Header「${key}」重复了` };
    if (value.length > 1000) return { headers: null, error: `第 ${n + 1} 行的值超过 1000 个字符` };
    headers[key] = value;
  }
  const count = Object.keys(headers).length;
  if (count > MAX_HEADERS) return { headers: null, error: `最多 ${MAX_HEADERS} 个 Header，现在 ${count} 个` };
  return { headers, error: null };
}

/* ---------- 表单草稿 ---------- */

export interface WebhookDraft {
  name: string;
  ops: WebhookOp[];
  fieldIds: string[];
  url: string;
  method: WebhookMethod;
  headersText: string;
  bodyTemplate: string;
  secret: string;
  clearSecret: boolean;
  retries: number | null;
  active: boolean;
}

export function emptyDraft(): WebhookDraft {
  return {
    name: '', ops: ['insert', 'update'], fieldIds: [], url: '', method: 'POST', headersText: '', bodyTemplate: '', secret: '', clearSecret: false, retries: 3, active: true,
  };
}

export function draftFromWebhook(w: Webhook): WebhookDraft {
  return {
    name: w.name,
    ops: [...w.ops],
    fieldIds: [...(w.fieldIds ?? [])],
    url: w.url,
    method: w.method as WebhookMethod,
    headersText: headersToText(w.headers),
    bodyTemplate: w.bodyTemplate ?? '',
    secret: '',
    clearSecret: false,
    retries: w.retries,
    active: w.active,
  };
}

export interface DraftIssue {
  field: keyof WebhookDraft;
  message: string;
}

/** 返回第一个问题；没有就返回 null */
export function validateDraft(d: WebhookDraft): DraftIssue | null {
  if (!d.name.trim()) return { field: 'name', message: '给这个 Webhook 起个名字' };
  if (d.name.trim().length > MAX_NAME_LEN) return { field: 'name', message: `名字最多 ${MAX_NAME_LEN} 个字符` };
  if (d.ops.length === 0) return { field: 'ops', message: '至少选一种触发时机' };
  const url = d.url.trim();
  if (!url) return { field: 'url', message: '填要推送到的地址' };
  if (url.length > MAX_URL_LEN) return { field: 'url', message: `地址最多 ${MAX_URL_LEN} 个字符` };
  if (!/^https?:\/\//i.test(url)) return { field: 'url', message: '地址要以 http:// 或 https:// 开头' };
  const headers = parseHeaderText(d.headersText);
  if (headers.error) return { field: 'headersText', message: headers.error };
  if (d.bodyTemplate.length > MAX_TEMPLATE_LEN) return { field: 'bodyTemplate', message: '模板太长了' };
  const scan = scanTemplate(d.bodyTemplate);
  if (scan.error) return { field: 'bodyTemplate', message: scan.error };
  if (d.secret.length > MAX_SECRET_LEN) return { field: 'secret', message: `密钥最多 ${MAX_SECRET_LEN} 个字符` };
  if (d.retries === null || d.retries < 0 || d.retries > MAX_RETRIES) return { field: 'retries', message: `重试次数在 0–${MAX_RETRIES} 之间` };
  return null;
}

export function createInput(d: WebhookDraft): CreateWebhookInput {
  const input: CreateWebhookInput = {
    name: d.name.trim(),
    ops: [...d.ops],
    url: d.url.trim(),
    method: d.method,
    retries: d.retries ?? 3,
    active: d.active,
  };
  if (d.fieldIds.length) input.fieldIds = [...d.fieldIds];
  const headers = parseHeaderText(d.headersText);
  if (headers.headers && Object.keys(headers.headers).length) input.headers = headers.headers;
  if (d.bodyTemplate) input.bodyTemplate = d.bodyTemplate;
  if (d.secret) input.secret = d.secret;
  return input;
}

const sameSet = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x) => b.includes(x));
const sameList = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i]);
const sameHeaders = (a: Record<string, string>, b: Record<string, string>) => {
  const ka = Object.keys(a).sort();
  const kb = Object.keys(b).sort();
  return sameList(ka, kb) && ka.every((k) => a[k] === b[k]);
};

/** 只发改动的键；字段白名单与模板清空时传 null */
export function patchInput(d: WebhookDraft, orig: Webhook): UpdateWebhookInput {
  const patch: UpdateWebhookInput = {};
  if (d.name.trim() !== orig.name) patch.name = d.name.trim();
  if (!sameSet(d.ops, orig.ops)) patch.ops = [...d.ops];
  if (!sameList(d.fieldIds, orig.fieldIds ?? [])) patch.fieldIds = d.fieldIds.length ? [...d.fieldIds] : null;
  if (d.url.trim() !== orig.url) patch.url = d.url.trim();
  if (d.method !== orig.method) patch.method = d.method;
  const headers = parseHeaderText(d.headersText).headers;
  if (headers && !sameHeaders(headers, orig.headers)) patch.headers = headers;
  if (d.bodyTemplate !== (orig.bodyTemplate ?? '')) patch.bodyTemplate = d.bodyTemplate || null;
  if (d.clearSecret) patch.secret = '';
  else if (d.secret) patch.secret = d.secret;
  if ((d.retries ?? 3) !== orig.retries) patch.retries = d.retries ?? 3;
  if (d.active !== orig.active) patch.active = d.active;
  return patch;
}

/* ---------- 投递日志 ---------- */

export function prettyJson(text: string | null | undefined): string | null {
  if (!text) return null;
  try {
    const parsed: unknown = JSON.parse(text);
    return JSON.stringify(parsed, null, 2);
  } catch {
    return null;
  }
}

/** 一行摘要：成功 = 「POST 200 · 128 ms」，失败 = 错误或状态码，待发 = 第几次 */
export function deliverySummary(d: WebhookDelivery, retries: number): string {
  const ms = d.ms !== null ? ` · ${d.ms} ms` : '';
  switch (d.status) {
    case 'success':
      return `${d.request?.method ?? ''} ${d.responseStatus ?? ''}${ms}`.trim();
    case 'failed':
      return d.error ? d.error : `HTTP ${d.responseStatus ?? ''}${ms}`.trim();
    case 'pending':
      return `第 ${d.attempts}/${retries + 1} 次，${d.attempts > 1 ? '等待重试' : '等待发送'}`;
    case 'sending':
      return '发送中';
    case 'skipped':
      return 'Webhook 已停用或删除，没有发送';
  }
}

export function isTerminal(status: DeliveryStatus): boolean {
  return status === 'success' || status === 'failed' || status === 'skipped';
}
