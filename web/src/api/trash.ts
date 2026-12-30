import { http } from './client';

/** 回收站里的五种东西（合同 API-M5 §4）；路径与参数都用小写 */
export type TrashKind = 'base' | 'table' | 'field' | 'view' | 'record';

export interface TrashChildren {
  tables?: number;
  records: number;
  fields: number;
  views: number;
}

export interface TrashItem {
  kind: TrashKind;
  id: string;
  /** 记录 = 主字段的值；字段 / 视图 / 表 / Base = 原名 */
  name: string;
  baseId: string;
  tableId?: string | null;
  deletedAt: string;
  deletedBy: { id: string; kind: string; name?: string | null } | null;
  expiresAt: string;
  children?: TrashChildren | null;
}

export interface TrashList {
  items: TrashItem[];
  page: { limit: number; nextCursor: string | null };
}

export interface Restored {
  kind: TrashKind;
  id: string;
  /** 撞了重名就是新名字（「xxx (恢复)」） */
  name: string;
  restored: { kind: TrashKind; id: string }[];
}

export interface TrashQuery {
  baseId?: string;
  kind?: TrashKind;
  limit?: number;
  cursor?: string;
}

/** 不带 baseId = 工作台的回收站（只有被删的 Base） */
export function listTrash(query: TrashQuery = {}, signal?: AbortSignal) {
  return http.get<TrashList>('/trash', { baseId: query.baseId, kind: query.kind, limit: query.limit, cursor: query.cursor }, signal);
}

export function restoreTrash(kind: TrashKind, id: string) {
  return http.post<Restored>(`/trash/${kind}/${id}/restore`);
}

/** 彻底删除：只有管理员（且只认会话）能做；204 */
export function purgeTrash(kind: TrashKind, id: string) {
  return http.delete<void>(`/trash/${kind}/${id}`);
}
