import { http } from './client.js';

/** 评论与关注（合同 API-M4 §5、§6.1）。评论挂在记录上，可以指向某个单元格；根评论是一条「讨论」，下面一层回复 */

/** 可以回应的 12 个表情 */
export const COMMENT_EMOJIS = ['👍', '👎', '😄', '❤️', '🎉', '😮', '😢', '🤔', '✅', '👀', '🙏', '➕'] as const;

export interface CommentAuthor {
  id: string | null;
  kind: string;
  /** 作者当前的名字 */
  name: string | null;
}

export interface Comment {
  id: string;
  tableId: string;
  recordId: string;
  /** 单元格评论才有 */
  fieldId: string | null;
  /** 根评论为 null */
  parentId: string | null;
  /** 软删除后是空串 */
  body: string;
  author: CommentAuthor;
  mentionUserIds: string[];
  /** 表情 → 给了的人 */
  reactions: Record<string, string[]>;
  createdAt: string;
  updatedAt: string;
  resolvedAt: string | null;
  resolvedBy: string | null;
  replyCount: number;
  deleted: boolean;
}

export interface Thread {
  root: Comment;
  /** 旧的在前 */
  replies: Comment[];
}

export interface CommentMark {
  recordId: string;
  fieldId: string | null;
  count: number;
}

export interface Watcher {
  userId: string;
  name: string;
}

export interface WatchStatus {
  watching: boolean;
  watchers: Watcher[];
}

export interface CommentInput {
  fieldId?: string | null;
  parentId?: string | null;
  body: string;
  mentionUserIds?: string[];
}

/** 这条记录的全部讨论，旧的在前 */
export function listRecordComments(recordId: string, signal?: AbortSignal) {
  return http.get<{ threads: Thread[] }>(`/records/${recordId}/comments`, undefined, signal);
}

export function createComment(recordId: string, input: CommentInput) {
  return http.post<Comment>(`/records/${recordId}/comments`, input);
}

export function patchComment(id: string, body: string) {
  return http.patch<Comment>(`/comments/${id}`, { body });
}

/** 软删除：作者本人，或 admin 以上 */
export function deleteComment(id: string) {
  return http.delete<void>(`/comments/${id}`);
}

export function resolveComment(id: string) {
  return http.put<Comment>(`/comments/${id}/resolve`, {});
}

export function reopenComment(id: string) {
  return http.delete<Comment>(`/comments/${id}/resolve`);
}

/** 给表情回应；再点一次取消 */
export function reactComment(id: string, emoji: string) {
  return http.put<Comment>(`/comments/${id}/reactions/${encodeURIComponent(emoji)}`, {});
}

/** 表上的讨论，新的在前；state=open（默认）只看还没解决的 */
export function listTableComments(
  tableId: string,
  params: { state?: 'open' | 'all'; limit?: number; cursor?: string } = {},
  signal?: AbortSignal,
) {
  return http.get<{ threads: Thread[]; nextCursor: string | null }>(`/tables/${tableId}/comments`, params, signal);
}

/** 网格角标：表上还没解决的讨论，按记录 / 单元格计数 */
export function getCommentMarks(tableId: string, signal?: AbortSignal) {
  return http.get<{ marks: CommentMark[] }>(`/tables/${tableId}/comment-marks`, undefined, signal);
}

export function getWatchStatus(recordId: string, signal?: AbortSignal) {
  return http.get<WatchStatus>(`/records/${recordId}/watch`, undefined, signal);
}

export function watchRecord(recordId: string) {
  return http.put<void>(`/records/${recordId}/watch`, {});
}

export function unwatchRecord(recordId: string) {
  return http.delete<void>(`/records/${recordId}/watch`);
}
