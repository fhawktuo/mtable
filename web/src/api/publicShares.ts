import { apiRequest, http } from './client.js';
import type {
  CreatePublicLinkInput, PublicLinkCreated, PublicLinkList, PublicLinkRotated, PublicRowsPage, PublicRowsParams,
  PublicShareMeta, PublicShareOpened, PublicShareOpenInput, PublicStats, PublicStatsParams,
} from './types-m11-shares';

/* ---------- 管理面（admin 以上，登录态；合同 API-M11 §2.1） ---------- */

/** 创建公开链接；token 原文只在这个响应里出现一次 */
export function createPublicLink(viewId: string, input: CreatePublicLinkInput) {
  return http.post<PublicLinkCreated>(`/views/${viewId}/public-links`, input);
}

export function listPublicLinks(viewId: string) {
  return http.get<PublicLinkList>(`/views/${viewId}/public-links`);
}

/** 轮换：旧 token 与旧授权立刻失效 */
export function rotatePublicLink(linkId: string) {
  return http.post<PublicLinkRotated>(`/public-links/${linkId}/rotate`);
}

/** 撤销：204，幂等 */
export function revokePublicLink(linkId: string) {
  return http.delete<void>(`/public-links/${linkId}`);
}

/* ---------- 访客面（匿名；合同 API-M11 §2.2–2.5） ---------- */

/** 拼公开页地址：token 放 URL 片段（不进请求日志、不随 Referer 外泄），页面打开后立刻从地址栏清掉 */
export function publicShareUrl(origin: string, token: string) {
  return `${origin}/public/shares#token=${encodeURIComponent(token)}`;
}

function auth(grant: string) {
  return { Authorization: `Bearer ${grant}` };
}

/** token（+ 密码）→ 短期授权。token 不存在 404；关闭 / 到期 VIEW_SHARE_CLOSED；密码错 VIEW_SHARE_RESTRICTED */
export function openPublicShare(input: PublicShareOpenInput) {
  return http.post<PublicShareOpened>('/public/shares/open', { token: input.token, password: input.password ?? null });
}

export function getPublicShareMeta(grant: string, signal?: AbortSignal) {
  return apiRequest<PublicShareMeta>('GET', '/public/shares/meta', { headers: auth(grant), signal });
}

export function getPublicShareRows(grant: string, params: PublicRowsParams, signal?: AbortSignal) {
  return apiRequest<PublicRowsPage>('POST', '/public/shares/rows', { body: params, headers: auth(grant), signal });
}

export function getPublicShareStats(grant: string, params: PublicStatsParams = {}, signal?: AbortSignal) {
  return apiRequest<PublicStats>('POST', '/public/shares/stats', { body: params, headers: auth(grant), signal });
}

/** 这类字段能公开（合同 API-M11 §2.1）；关联 / 汇总 / 附件 / 按钮 / 成员列第一期不公开 */
export const PUBLISHABLE_TYPES = new Set([
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'formula',
]);
