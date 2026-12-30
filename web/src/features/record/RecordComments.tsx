import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { App, Button, Popconfirm, Popover, Select, Tooltip } from 'antd';
import { CheckCircleFilled, CheckCircleOutlined, DeleteOutlined, EditOutlined, MessageOutlined, SmileOutlined, UndoOutlined } from '@ant-design/icons';
import { ApiError, errorMessage } from '@/api/client';
import {
  COMMENT_EMOJIS,
  createComment,
  deleteComment,
  listRecordComments,
  patchComment,
  reactComment,
  reopenComment,
  resolveComment,
  type Comment,
  type Thread,
} from '@/api/comments';
import { listMembers, type Member, type Table } from '@/api';
import { useAuthStore } from '@/store/auth';
import { LoadError, Loading } from '@/components/LoadState';
import { Avatar } from '@/features/auth/AccountMenu';
import { bumpCommentMarks } from '@/features/grid/commentMarks';
import { useLiveEvent } from '@/features/live/useLive';
import { relativeTime } from '@/features/notification/notificationModel';
import { cn } from '@/shared/cn';
import { authorName, canManage, insertMention, mentionedIds, splitMentions } from './commentsModel';
import type { CommentsAnchor } from './RecordDrawerProvider';

const MAX_BODY = 10_000;

/** 把接口错误翻成人话 */
function describe(err: unknown): string {
  if (ApiError.is(err) && err.code === 'VALIDATION_FAILED') {
    const field = (err.details as { field?: string } | undefined)?.field;
    if (field === 'parentId') return '这条讨论已经作废，不能再回复';
  }
  return errorMessage(err);
}

/** 一条评论的作者头像 + 名字 + 时间 */
function Byline({ c, now }: { c: Comment; now: number }) {
  return (
    <span className="flex items-center gap-2 min-w-0">
      <Avatar name={authorName(c)} email={null} size={20} />
      <span className="text-sm font-medium text-text truncate">{authorName(c)}</span>
      <span className="text-xs text-text-4">{relativeTime(c.createdAt, now)}</span>
      {c.updatedAt !== c.createdAt && !c.deleted && <span className="text-xs text-text-4">（已编辑）</span>}
    </span>
  );
}

/** 表情回应：已有的显示成带数的小胶囊（自己给过的高亮），点了 = 取消；「+」里挑一个 */
function Reactions({ c, userId, onReact }: { c: Comment; userId: string | undefined; onReact: (emoji: string) => void }) {
  const given = Object.entries(c.reactions).filter(([, users]) => users.length > 0);
  return (
    <span className="flex flex-wrap items-center gap-1" data-reactions>
      {given.map(([emoji, users]) => {
        const mine = !!userId && users.includes(userId);
        return (
          <button
            key={emoji}
            type="button"
            data-reaction={emoji}
            aria-pressed={mine}
            title={`给过的人：${users.length} 个`}
            className={cn(
              'h-6 px-1.5 rounded-full border text-xs leading-none flex items-center gap-1 cursor-pointer transition-colors',
              mine ? 'border-primary bg-primary-weak/40 text-text' : 'border-border text-text-2 hover:bg-panel-3',
            )}
            onClick={() => onReact(emoji)}
          >
            <span>{emoji}</span>
            <span>{users.length}</span>
          </button>
        );
      })}
      {!c.deleted && (
        <Popover
          trigger="click"
          arrow={false}
          placement="bottomLeft"
          content={
            <span className="flex gap-1" data-emoji-picker>
              {COMMENT_EMOJIS.map((e) => (
                <button
                  key={e}
                  type="button"
                  className="size-8 rounded hover:bg-panel-3 text-lg cursor-pointer"
                  onClick={() => onReact(e)}
                  data-emoji={e}
                >
                  {e}
                </button>
              ))}
            </span>
          }
        >
          <button type="button" aria-label="表情回应" className="size-6 rounded border border-dashed border-border text-text-4 hover:text-text hover:border-text-3 text-xs cursor-pointer flex items-center justify-center">
            <SmileOutlined />
          </button>
        </Popover>
      )}
    </span>
  );
}

/** 正文的输入框：Enter 发送、Shift+Enter 换行；「@」挑成员插到光标处 */
function Composer({ placeholder, members, onSubmit, autoFocus, onCancel, initial, leading }: {
  placeholder: string;
  members: Member[];
  /** 放在「@ 提及」前面的东西（发起讨论时是「整条记录 / 某个单元格」的选择） */
  leading?: ReactNode;
  onSubmit: (text: string, mentionUserIds: string[]) => Promise<void>;
  autoFocus?: boolean;
  onCancel?: () => void;
  initial?: string;
}) {
  const [text, setText] = useState(initial ?? '');
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (autoFocus) ref.current?.focus();
  }, [autoFocus]);
  const mentions = useMemo(() => mentionedIds(text, members, picked), [text, members, picked]);
  const empty = text.trim().length === 0;
  const submit = async () => {
    if (empty || busy) return;
    setBusy(true);
    try {
      await onSubmit(text, mentions);
      setText('');
      setPicked([]);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="rounded-lg border border-border bg-panel focus-within:border-primary">
      <textarea
        ref={ref}
        data-comment-input
        rows={2}
        maxLength={MAX_BODY}
        className="w-full resize-y rounded-t-lg bg-transparent px-3 py-2 text-sm text-text outline-none placeholder:text-text-4"
        placeholder={placeholder}
        value={text}
        disabled={busy}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey) {
            e.preventDefault();
            void submit();
          } else if (e.key === 'Escape' && onCancel) {
            e.preventDefault();
            onCancel();
          }
        }}
      />
      <div className="flex items-center gap-1 px-2 pb-1.5">
        {leading}
        <Popover
          trigger="click"
          arrow={false}
          placement="bottomLeft"
          content={
            <div className="max-h-64 overflow-auto" data-mention-picker>
              {members.map((m) => (
                <button
                  key={m.userId}
                  type="button"
                  className="flex w-44 items-center gap-2 rounded px-2 py-1 text-sm hover:bg-panel-3 cursor-pointer"
                  onClick={() => {
                    const el = ref.current;
                    const caret = el ? el.selectionStart ?? text.length : text.length;
                    const next = insertMention(text, caret, m.name);
                    setText(next.text);
                    setPicked((p) => (p.includes(m.userId) ? p : [...p, m.userId]));
                    requestAnimationFrame(() => {
                      el?.focus();
                      el?.setSelectionRange(next.caret, next.caret);
                    });
                  }}
                >
                  <Avatar name={m.name} email={m.email} size={18} />
                  <span className="truncate">{m.name}</span>
                </button>
              ))}
            </div>
          }
        >
          <Button size="small" type="text" className="text-text-3" data-mention-button>
            @ 提及
          </Button>
        </Popover>
        <span className="flex-1" />
        {onCancel && (
          <Button size="small" type="text" onClick={onCancel}>
            取消
          </Button>
        )}
        <Button size="small" type="primary" disabled={empty} loading={busy} onClick={() => void submit()} data-comment-send>
          发送
        </Button>
      </div>
    </div>
  );
}

/** 一条讨论：根评论 + 回复 + 回复框；根评论可以解决 / 重开、改、删 */
function ThreadView({ thread, userId, members, canComment, onChanged, now, fieldName, highlight }: {
  thread: Thread;
  /** 从通知 / 角标定位过来的那一串：描边一下 */
  highlight?: boolean;
  userId: string | undefined;
  members: Member[];
  fieldName: (id: string) => string | undefined;
  canComment: boolean;
  onChanged: () => void;
  now: number;
}) {
  const { message } = App.useApp();
  const [replying, setReplying] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [editText, setEditText] = useState('');
  const root = thread.root;
  const resolved = root.resolvedAt !== null;
  const memberNames = useMemo(() => members.map((m) => m.name), [members]);

  const run = async (fn: () => Promise<unknown>, ok?: string) => {
    try {
      await fn();
      if (ok) message.success(ok);
      onChanged();
    } catch (err) {
      message.error(describe(err));
    }
  };
  const react = (id: string, emoji: string) => void run(() => reactComment(id, emoji));
  const remove = (c: Comment) => void run(() => deleteComment(c.id), '已删除');
  const startEdit = (c: Comment) => {
    setEditing(c.id);
    setEditText(c.body);
  };
  const saveEdit = () => {
    const id = editing;
    if (!id) return;
    const text = editText;
    if (!text.trim()) return;
    void run(async () => {
      await patchComment(id, text);
      setEditing(null);
    });
  };

  const actions = (c: Comment) =>
    canComment && !c.deleted ? (
      <span className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 focus-within:opacity-100">
        {c.id === root.id && !replying && (
          <Button size="small" type="text" icon={<MessageOutlined />} onClick={() => setReplying(true)} data-comment-reply>
            回复
          </Button>
        )}
        {c.id === root.id && (
          resolved ? (
            <Tooltip title="重新打开">
              <Button size="small" type="text" icon={<UndoOutlined />} onClick={() => void run(() => reopenComment(root.id))} data-comment-reopen />
            </Tooltip>
          ) : (
            <Tooltip title="标记已解决">
              <Button size="small" type="text" icon={<CheckCircleOutlined />} onClick={() => void run(() => resolveComment(root.id), '已标记解决')} data-comment-resolve />
            </Tooltip>
          )
        )}
        {canManage(c, userId) && (
          <>
            <Tooltip title="改">
              <Button size="small" type="text" icon={<EditOutlined />} onClick={() => startEdit(c)} data-comment-edit />
            </Tooltip>
            <Popconfirm title="删掉这条评论？" description="删掉后正文清空，回复保留。" okText="删除" okButtonProps={{ danger: true }} cancelText="取消" onConfirm={() => void remove(c)}>
              <Button size="small" type="text" danger icon={<DeleteOutlined />} data-comment-delete />
            </Popconfirm>
          </>
        )}
      </span>
    ) : null;

  const body = (c: Comment) =>
    c.deleted ? (
      <span className="text-sm text-text-4 italic" data-comment-deleted>
        这条评论已删除
      </span>
    ) : editing === c.id ? (
      <div className="flex items-start gap-2">
        <textarea
          data-comment-edit-input
          autoFocus
          rows={2}
          maxLength={MAX_BODY}
          className="flex-1 rounded-lg border border-border bg-panel px-3 py-2 text-sm text-text outline-none focus:border-primary resize-y"
          value={editText}
          onChange={(e) => setEditText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault();
              setEditing(null);
            } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              saveEdit();
            }
          }}
        />
        <Button size="small" type="primary" disabled={!editText.trim()} onClick={saveEdit} data-comment-edit-save>
          保存
        </Button>
        <Button size="small" type="text" onClick={() => setEditing(null)}>
          取消
        </Button>
      </div>
    ) : (
      <span className="text-sm text-text whitespace-pre-wrap break-words [overflow-wrap:anywhere]" data-comment-body>
        {splitMentions(c.body, memberNames).map((seg, i) =>
          seg.mention ? (
            <span key={i} className="rounded bg-primary/10 px-0.5 text-primary">
              {seg.text}
            </span>
          ) : (
            <span key={i}>{seg.text}</span>
          ),
        )}
      </span>
    );

  return (
    <div className={cn('rounded-lg border border-border px-3 py-2.5 transition-shadow', resolved && 'bg-panel-2', highlight && 'border-primary ring-2 ring-primary/25')} data-thread={root.id} data-resolved={resolved ? 'true' : undefined}>
      <div className="flex items-center justify-between gap-2">
        <Byline c={root} now={now} />
        <span className="flex items-center gap-1">
          {resolved && (
            <span className="flex items-center gap-1 text-xs text-success">
              <CheckCircleFilled /> 已解决
            </span>
          )}
          <span className="group flex items-center">{actions(root)}</span>
        </span>
      </div>
      {root.fieldId && fieldName(root.fieldId) && (
        <span className="mt-0.5 text-xs text-text-4" data-comment-field>
          关于字段：{fieldName(root.fieldId)}
        </span>
      )}
      <div className="mt-1.5">{body(root)}</div>
      {!root.deleted && (
        <div className="mt-1.5">
          <Reactions c={root} userId={userId} onReact={(e) => react(root.id, e)} />
        </div>
      )}
      {thread.replies.length > 0 && (
        <div className="mt-2 ml-4 flex flex-col gap-2 border-l border-line pl-3" data-replies>
          {thread.replies.map((r) => (
            <div key={r.id} className="group" data-comment-id={r.id}>
              <div className="flex items-center justify-between gap-2">
                <Byline c={r} now={now} />
                <span className="group flex items-center">{actions(r)}</span>
              </div>
              <div className="mt-1">{body(r)}</div>
              {!r.deleted && (
                <div className="mt-1">
                  <Reactions c={r} userId={userId} onReact={(e) => react(r.id, e)} />
                </div>
              )}
            </div>
          ))}
        </div>
      )}
      {replying && canComment && (
        <div className="mt-2 ml-4">
          <Composer
            placeholder="回复…"
            members={members}
            autoFocus
            onCancel={() => setReplying(false)}
            onSubmit={async (text, mentions) => {
              await createComment(root.recordId, { parentId: root.id, body: text, mentionUserIds: mentions });
              setReplying(false);
              onChanged();
            }}
          />
        </div>
      )}
    </div>
  );
}

/** 记录抽屉的「评论」页签（合同 API-M4 §5）：这条记录的讨论，旧的在前；底部是发起讨论的框 */
export function RecordComments({ table, recordId, refreshKey, anchor }: { table: Table; recordId: string; refreshKey: number; anchor?: CommentsAnchor }) {
  const { message } = App.useApp();
  const userId = useAuthStore((s) => s.me?.user.id);
  const role = useAuthStore((s) => s.me?.workspace?.role);
  const canComment = !!role && role !== 'viewer';
  const [threads, setThreads] = useState<Thread[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [tick, setTick] = useState(0);
  const [members, setMembers] = useState<Member[]>([]);
  const nowRef = useRef(Date.now());
  const seq = useRef(0);
  const listRef = useRef<HTMLDivElement>(null);
  // 发起讨论时评的是整条记录（null）还是某个单元格；从单元格角标进来默认就是那一格
  const [scope, setScope] = useState<string | null>(null);
  const [highlight, setHighlight] = useState<string | null>(null);
  // 定位只做一次：带着锚点（通知里的评论、角标的单元格）进来，串加载出来后滚过去描一下
  const pending = useRef<CommentsAnchor | null>(anchor ?? null);
  useEffect(() => {
    pending.current = anchor ?? null;
    if (anchor?.fieldId) setScope(anchor.fieldId);
  }, [anchor]);
  useEffect(() => {
    if (!threads || !pending.current) return;
    const a = pending.current;
    pending.current = null;
    const hit =
      threads.find((t) => t.root.id === a.commentId || t.replies.some((r) => r.id === a.commentId)) ??
      (a.fieldId ? threads.find((t) => t.root.fieldId === a.fieldId && t.root.resolvedAt === null) : undefined);
    if (!hit) return;
    setHighlight(hit.root.id);
    const timer = window.setTimeout(() => setHighlight(null), 3200);
    return () => window.clearTimeout(timer);
  }, [threads, anchor]);
  useEffect(() => {
    if (!highlight) return;
    listRef.current?.querySelector<HTMLElement>(`[data-thread="${highlight}"]`)?.scrollIntoView({ block: 'center', behavior: 'smooth' });
  }, [highlight]);

  const load = useCallback(async () => {
    const v = ++seq.current;
    setLoading(true);
    setError(null);
    try {
      const [r, m] = await Promise.all([listRecordComments(recordId), listMembers().catch(() => ({ members: [] as Member[] }))]);
      if (v !== seq.current) return;
      setThreads(r.threads);
      setMembers(m.members.filter((x) => x.userId !== userId));
    } catch (err) {
      if (v === seq.current) setError(errorMessage(err));
    } finally {
      if (v === seq.current) setLoading(false);
    }
  }, [recordId, userId]);

  useEffect(() => {
    void load();
  }, [load, refreshKey, tick]);

  // 别人评论 / 解决 / 回应了：重取
  useLiveEvent((ev) => {
    if (ev.type === 'comments.changed' && ev.recordId === recordId) setTick((t) => t + 1);
  });

  const onChanged = () => {
    void load();
    bumpCommentMarks(table.id);
  };

  return (
    <div className="flex flex-col gap-3" data-record-comments ref={listRef}>
      {error ? (
        <LoadError message={error} onRetry={() => void load()} />
      ) : threads === null ? (
        <Loading />
      ) : threads.length === 0 && !loading ? (
        <div className="py-6 text-center text-xs text-text-3" data-comments-empty>
          还没有讨论
        </div>
      ) : (
        threads.map((t) => (
          <ThreadView key={t.root.id} thread={t} userId={userId} members={members} canComment={canComment} onChanged={onChanged} now={nowRef.current} fieldName={(id) => table.fields.find((f) => f.id === id)?.name} highlight={highlight === t.root.id} />
        ))
      )}
      {canComment ? (
        <Composer
          placeholder={scope ? `就「${table.fields.find((f) => f.id === scope)?.name ?? ''}」写评论…（@ 提及别人，Enter 发送）` : '写评论…（@ 提及别人，Enter 发送）'}
          leading={
            <span data-comment-scope data-scope={scope ?? 'record'}>
              <Select
                size="small"
                variant="borderless"
                aria-label="评论的是"
                value={scope ?? 'record'}
                popupMatchSelectWidth={false}
                className="text-xs"
                options={[
                  { value: 'record', label: '整条记录' },
                  ...table.fields.map((f) => ({ value: f.id, label: f.name })),
                ]}
                onChange={(v) => setScope(v === 'record' ? null : v)}
              />
            </span>
          }
          members={members}
          onSubmit={async (text, mentions) => {
            try {
              await createComment(recordId, { fieldId: scope, body: text, mentionUserIds: mentions });
              onChanged();
            } catch (err) {
              message.error(describe(err));
            }
          }}
        />
      ) : (
        <div className="text-xs text-text-4">只读成员不能评论</div>
      )}
    </div>
  );
}
