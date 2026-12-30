import { COMMENT_EMOJIS, type Comment, type CommentMark } from '@/api/comments';

/** 评论相关的纯逻辑：角标键、作者名、提及的插入位置 */

/** 角标 / 单元格的键：记录 + 单元格（整条记录的评论 fieldId 为空） */
export function cellKey(recordId: string, fieldId: string | null | undefined): string {
  return `${recordId}|${fieldId ?? ''}`;
}

/** 角标列表 → 键到条数 */
export function marksByKey(marks: CommentMark[]): Map<string, number> {
  const map = new Map<string, number>();
  for (const m of marks) map.set(cellKey(m.recordId, m.fieldId), m.count);
  return map;
}

/** 作者显示名（没名字就「某人」） */
export function authorName(c: Pick<Comment, 'author'>): string {
  return c.author.name ?? '某人';
}

/** 正文的前 N 个字（通知里的摘要） */
export function snippet(body: string, max = 140): string {
  const chars = [...body];
  return chars.length > max ? chars.slice(0, max).join('') + '…' : body;
}

/** 在光标处插入「@名字 」，返回新正文与新光标位置 */
export function insertMention(text: string, caret: number, name: string): { text: string; caret: number } {
  const at = Math.max(0, Math.min(caret, text.length));
  const piece = `@${name} `;
  const head = text.slice(0, at);
  const tail = text.slice(at);
  // 前一个字符不是空格 / 换行时补一个空格，免得粘在前面的字上
  const glue = head && !/\s$/.test(head) ? ' ' : '';
  return { text: head + glue + piece + tail, caret: at + glue.length + piece.length };
}

/** 把正文里「@名字」出现过的成员挑出来（选了成员后再改文字也能对上） */
export function mentionedIds(body: string, members: { userId: string; name: string }[], picked: string[]): string[] {
  const ids = new Set(picked);
  for (const m of members) if (body.includes(`@${m.name}`)) ids.add(m.userId);
  return [...ids];
}

/** 正文按「@名字」切开：命中的成员名字高亮，其它原样 */
export function splitMentions(body: string, names: string[]): { text: string; mention: boolean }[] {
  const sorted = [...names].sort((a, b) => b.length - a.length);
  const re = new RegExp('@(?:' + sorted.map(escapeRe).join('|') + ')', 'gu');
  const out: { text: string; mention: boolean }[] = [];
  let last = 0;
  for (const m of body.matchAll(re)) {
    const at = m.index;
    if (at > last) out.push({ text: body.slice(last, at), mention: false });
    out.push({ text: m[0], mention: true });
    last = at + m[0].length;
  }
  if (last < body.length) out.push({ text: body.slice(last), mention: false });
  return out;
}

const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 能不能改 / 删这条评论 *//** 能不能改 / 删这条评论 */
export function canManage(c: Pick<Comment, 'author' | 'deleted'>, userId: string | undefined): boolean {
  return !c.deleted && !!userId && c.author.id === userId;
}

export { COMMENT_EMOJIS };
