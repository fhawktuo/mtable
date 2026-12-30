import { http } from './client';
import type { FieldType } from './types';

/** 操作者（合同 API-M3 §0）：M4 之前登录用户都是默认身份 */
export type ActorKind = 'user' | 'public_form' | 'automation' | 'system' | 'mcp';

export interface ActorRef {
  id: string | null;
  kind: ActorKind;
  name: string | null;
}

export type RevisionOp = 'insert' | 'update' | 'delete';

/** 一个字段在这次变更里的前后值；name / type 是变更当时的快照 */
export interface RevisionField {
  fieldId: string;
  name: string;
  type: FieldType | string;
  before: unknown;
  after: unknown;
}

export interface Revision {
  id: string;
  recordId: string;
  op: RevisionOp;
  /** 这次变更之后的记录版本 */
  version: number;
  actor: ActorRef;
  isCascade: boolean;
  bulkId: string | null;
  occurredAt: string;
  fields: RevisionField[];
}

export interface RevisionPage {
  revisions: Revision[];
  nextCursor: string | null;
}

export interface HistoryParams {
  limit?: number;
  cursor?: string | null;
  op?: RevisionOp;
  fieldId?: string;
}

/** 一条记录的变更历史，最新的在前（合同 API-M3 §1.1）。记录不存在也是空列表。 */
export function getRecordHistory(recordId: string, params: HistoryParams = {}, signal?: AbortSignal) {
  return http.get<RevisionPage>(
    `/records/${recordId}/history`,
    { limit: params.limit, cursor: params.cursor, op: params.op, fieldId: params.fieldId },
    signal,
  );
}
