/* ---------- S1 视图公开链接（合同 API-M11） ---------- */

import type { FieldOptions, FieldType } from './types';
import type { SummaryFn } from './types-m2-views';

/** 一条公开链接（管理面）。token 原文只在创建 / 轮换的响应里出现一次。 */
export interface PublicLinkInfo {
  id: string;
  viewId: string;
  /** 每轮换一次 +1；授权与游标都绑它 */
  version: number;
  fieldIds: string[];
  hasPassword: boolean;
  /** RFC3339；null = 长期 */
  expiresAt: string | null;
  createdAt: string;
  updatedAt: string;
  createdBy: { id: string; name: string };
}

export interface PublicLinkList {
  items: PublicLinkInfo[];
}

export interface CreatePublicLinkInput {
  /** 公开的字段（非空） */
  fieldIds: string[];
  /** 4–64 字符 */
  password?: string | null;
  /** RFC3339；不晚于一年后 */
  expiresAt?: string | null;
}

export interface PublicLinkCreated extends PublicLinkInfo {
  token: string;
}

export interface PublicLinkRotated {
  id: string;
  version: number;
  token: string;
}

/** 访客：token（+ 密码）→ 短期授权（1 小时） */
export interface PublicShareOpenInput {
  token: string;
  password?: string | null;
}

export interface PublicShareOpened {
  grant: string;
  expiresAt: string;
  kind: 'view' | 'record' | 'dashboard';
  shareId: string;
  version: number;
}

/** 公开列：只带展示要用的选项（数字精度 / 格式、选项清单、公式结果类型），没有表达式与内部引用 */
export interface PublicColumn {
  id: string;
  name: string;
  type: FieldType;
  primary: boolean;
  options: FieldOptions | null;
}

export interface PublicShareMeta {
  share: { id: string; kind: 'view'; version: number; expiresAt: string | null };
  title: string;
  viewType?: 'grid' | 'kanban' | 'calendar';
  groupFieldId?: string | null;
  columns: PublicColumn[];
  /** 列底统计（视图配置 ∩ 公开列） */
  summaries: { fieldId: string; fn: SummaryFn }[];
}

/** 只收分页 + 公开列上的收窄；tableId / aggregates / groupBy 一律 400 */
export interface PublicRowsParams {
  limit?: number;
  cursor?: string | null;
  filter?: unknown;
  sort?: { fieldId: string; direction: 'asc' | 'desc' }[];
  timeZone?: string;
}

export interface PublicRecord {
  id: string;
  /** 键 = 公开列 id */
  cells: Record<string, unknown>;
}

export interface PublicRowsPage {
  records: PublicRecord[];
  page: { limit: number; nextCursor: string | null; total: number | null };
}

export interface PublicStatsParams {
  filter?: unknown;
  timeZone?: string;
}

export interface PublicStats {
  items: { fieldId: string; fn: SummaryFn; value: number | string | null }[];
  count: number;
}
