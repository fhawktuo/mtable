import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Alert, App, Button, Drawer, Input, Modal, Popconfirm, Segmented, Select, Table, Tag } from 'antd';
import type { ColumnsType } from 'antd/es/table';
import {
  approveFlow, editFlowRow, editFlowRows, flowPreview, retryFlowRow, skipFlowRow, skipFlowRows, unskipFlowRow,
  type FlowPreviewRow,
} from '@/api/automations';
import { errorMessage } from '@/api/client';

const LABELS: Record<FlowPreviewRow['status'], string> = {
  ready: '待写入', skip: '已跳过', review: '待核对', created: '已新增', updated: '已更新',
};
type Status = FlowPreviewRow['status'];
const EDITABLE = new Set<Status>(['review', 'ready']);
/** 「全部」下的顺序：先看要处理的，再看要写的，最后是跳过的 */
const ORDER: Record<string, number> = { review: 0, ready: 1, skip: 2, created: 3, updated: 4 };
const FILTERS: { value: 'all' | Status; label: string }[] = [
  { value: 'all', label: '全部' }, { value: 'review', label: '待核对' }, { value: 'ready', label: '待写入' }, { value: 'skip', label: '已跳过' },
];
const NUMBER_W = 56, SELECT_W = 40, STATUS_W = 150, ACTIONS_W = 240;
const ACTION_LABELS = { create: '新增', update: '更新匹配记录' } as const;
type WriteAction = keyof typeof ACTION_LABELS;

/** 同一个节点、同一句原因的行合成一条，核对页顶部一眼看出是哪个节点在报错 */
export function groupIssues(rows: FlowPreviewRow[]) {
  const groups = new Map<string, { step: string; stepName: string; message: string; numbers: number[] }>();
  for (const row of rows) {
    if (row.status !== 'review') continue;
    const step = row.issue?.step ?? '';
    const stepName = row.issue?.stepName ?? '';
    const message = row.issue?.message ?? row.reason ?? '';
    const key = step + '\u0000' + stepName + '\u0000' + message;
    const g = groups.get(key) ?? { step, stepName, message, numbers: [] };
    g.numbers.push(row.number);
    groups.set(key, g);
  }
  return [...groups.values()];
}

/** 某个状态少了一行、另一个状态多了一行 */
function moveCount(counts: Record<string, number>, from?: string, to?: string) {
  const next = { ...counts };
  if (from && to && from !== to) {
    next[from] = Math.max(0, (next[from] ?? 0) - 1);
    next[to] = (next[to] ?? 0) + 1;
  }
  return next;
}

/** 提交后焦点往哪走：和主网格同一套键——Enter 下、Shift+Enter 上、Tab 右、Shift+Tab 左 */
type Advance = 'down' | 'up' | 'left' | 'right' | 'stay';
type Neighbors = Partial<Record<Exclude<Advance, 'stay'>, string>>;
const cellKey = (number: number, source: string) => number + '\u0000' + source;
/** 页面上挂着的可编辑格子（按钮），按 cellKey 索引；提交后把焦点挪到相邻格子靠它 */
const cellButtons = new Map<string, HTMLButtonElement>();
const focusCell = (key?: string) => {
  const el = key ? cellButtons.get(key) : undefined;
  if (el) el.focus();
};

/** 多选的格子里几个选项名用「, 」连着存（后端转换时也按逗号 / 顿号 / 竖线拆） */
const splitMulti = (s: string) => s.split(/[,，、|]/).map((p) => p.trim()).filter(Boolean);

/**
 * 一格：显示处理完的值；待写入 / 待核对的行点一下就能改，回车保存、Esc 取消。
 * 回车落到下一行同一列、Tab 落到右边一格，一列待核对的值可以不停手地改完。
 * 单选 / 多选的字段编辑时是下拉（可搜索），不用手打——手打了列表外的值会被转换拦下。
 * 更新行在值下面小字标「原 xxx」，一眼看出这格会不会变。
 */
function EditableCell({ rowNumber, name, source, value, original, editable, busy, warn, error, options, multi, neighbors, onSave }: {
  rowNumber: number; name: string; source: string; value: string; editable: boolean; busy: boolean;
  original?: string; warn?: boolean; error?: string; options?: string[]; multi?: boolean;
  neighbors: Neighbors; onSave: (value: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(value);
  const [search, setSearch] = useState('');
  const done = useRef(false);
  /** 这次选项是不是用键盘选的（回车）：是就把焦点往下挪；鼠标点的留在原地 */
  const keyboard = useRef(false);
  /** 最新选中的值：Enter 时同步读，避开 setState 还没落地 */
  const latest = useRef(value);
  const key = cellKey(rowNumber, source);
  // 不在编辑时跟着外面的值走；保存期间外面的值还没回来，先显示刚提交的 draft，免得闪回旧值
  useEffect(() => { if (!editing && !busy) { setDraft(value); latest.current = value; } }, [value, editing, busy]);
  const cancel = () => { done.current = true; setEditing(false); requestAnimationFrame(() => focusCell(key)); };
  const start = (seed?: string) => { done.current = false; keyboard.current = false; latest.current = seed ?? value; setDraft(seed ?? value); setSearch(seed ?? ''); setEditing(true); };
  const commit = (advance: Advance, next: string = latest.current, refocus = false) => {
    if (done.current) return;
    done.current = true;
    setEditing(false);
    if (next !== value) onSave(next);
    if (advance !== 'stay') focusCell(neighbors[advance]);
    else if (refocus) requestAnimationFrame(() => focusCell(key));
  };
  const keys = (e: React.KeyboardEvent) => {
    keyboard.current = true;
    if (e.key === 'Enter') { e.preventDefault(); commit(e.shiftKey ? 'up' : 'down'); }
    else if (e.key === 'Tab') { e.preventDefault(); commit(e.shiftKey ? 'left' : 'right'); }
    else if (e.key === 'Escape') { e.preventDefault(); cancel(); }
  };
  const shown = busy ? draft : value;
  const changed = original !== undefined && original !== shown;
  const tone = (shown ? '' : 'text-text-4 ') + (error ? 'text-danger' : warn ? 'text-warning' : '');
  const lines = <>
    <span className="block truncate">{shown || (editable ? '空 · 点击填写' : '空')}</span>
    {changed && <span className="block text-xs font-normal text-text-3 truncate">原 {original || '空'}</span>}
  </>;
  if (!editable) {
    return <div className={'text-sm ' + tone} title={value}>{lines}</div>;
  }
  if (!editing) {
    return <button type="button" data-edit-cell={name} title={error ?? (busy ? draft : value)} disabled={busy}
      ref={(el) => { if (el) cellButtons.set(key, el); else cellButtons.delete(key); }}
      onClick={() => start()}
      onKeyDown={(e) => {
        // 回车或直接打字就开始编辑；打字的第一个字符作为起点
        if (e.key === 'Enter' || (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.metaKey && !e.altKey)) {
          e.preventDefault();
          start(e.key.length === 1 ? e.key : undefined);
        }
      }}
      className={'block w-full text-left text-sm rounded px-1 -mx-1 outline-none hover:bg-panel-2 cursor-pointer focus-visible:outline-2 focus-visible:outline-primary disabled:cursor-default disabled:opacity-60 ' + tone}>
      {lines}
    </button>;
  }
  if (options?.length) {
    const picked = multi ? splitMulti(draft) : draft ? [draft] : [];
    return <Select size="small" autoFocus defaultOpen showSearch variant="borderless" className="w-full" aria-label="编辑单元格"
      mode={multi ? 'multiple' : undefined} value={multi ? picked : (draft || undefined)}
      searchValue={search} onSearch={setSearch} autoClearSearchValue={false}
      optionFilterProp="label" options={options.map((o) => ({ value: o, label: o }))}
      popupMatchSelectWidth={false} listHeight={264}
      onChange={(v) => {
        const next = Array.isArray(v) ? v.join(', ') : String(v ?? '');
        latest.current = next;
        setDraft(next);
        if (!multi) commit(keyboard.current ? 'down' : 'stay', next, true);
      }}
      onBlur={() => commit('stay')}
      onKeyDown={keys} />;
  }
  return <Input size="small" autoFocus disabled={busy} value={draft} aria-label="编辑单元格"
    onChange={(e) => { latest.current = e.target.value; setDraft(e.target.value); }}
    onBlur={() => commit('stay')}
    onKeyDown={keys} />;
}

export function FlowReviewModal({ automationId, runId, onClose, onApproved, onLocateNode }: {
  automationId: string; runId: string; onClose: () => void; onApproved: () => void;
  /** 点「定位节点」：关掉核对页，回到画布选中那个节点 */
  onLocateNode?: (stepKey: string) => void;
}) {
  const { message, modal } = App.useApp();
  type Page = Awaited<ReturnType<typeof flowPreview>>;
  const [page, setPage] = useState<Page | null>(null);
  const [history, setHistory] = useState([0]);
  const [error, setError] = useState('');
  /** 用户点过的筛选；null = 自动：有待核对的行就先只看那些，清零后回到全部 */
  const [picked, setPicked] = useState<'all' | Status | null>(null);
  /** 自动筛选的当前值；打开时先按待核对拉，没有再回到全部 */
  const [auto, setAuto] = useState<'all' | Status>('review');
  const [search, setSearch] = useState('');
  /** 防抖后的搜索词：搜索在整份预览里做（后端），不用等翻页 */
  const [needle, setNeedle] = useState('');
  const [detailRow, setDetailRow] = useState<FlowPreviewRow | null>(null);
  /** 勾选的行（只在本页内勾，翻页 / 换筛选就清掉）：批量设值、批量跳过用 */
  const [selected, setSelected] = useState<Set<number>>(() => new Set());
  /** 批量设值：选了哪一列、要设成什么 */
  const [bulkField, setBulkField] = useState<string>();
  const [bulkValue, setBulkValue] = useState('');
  /** 保存被拒时是哪一格：后端的原因以字段名开头（「分类：没有这个选项：xx」），那一格标红、悬停看原因 */
  const [cellError, setCellError] = useState<{ number: number; source: string; message: string } | null>(null);
  /** 正在保存的行：只锁这些行，别的行照常改 */
  const [saving, setSaving] = useState<Set<number>>(() => new Set());
  const [approving, setApproving] = useState(false);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  /** 最新一次请求的序号：慢的旧响应回来时不能盖掉新的 */
  const request = useRef(0);
  const focusFirstIssue = useRef(false);
  const lastIssue = useRef(0);
  const after = history[history.length - 1] ?? 0;
  const filter = picked ?? auto;
  const load = useCallback(async () => {
    const seq = ++request.current;
    try {
      const next = await flowPreview(automationId, runId, { after, q: needle || undefined, status: filter === 'all' ? undefined : filter });
      if (seq === request.current) { setPage(next); setError(''); }
    } catch (e) { if (seq === request.current) setError(errorMessage(e)); }
  }, [automationId, runId, after, needle, filter]);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => { const t = setTimeout(() => setNeedle(search.trim()), 250); return () => clearTimeout(t); }, [search]);

  useEffect(() => {
    if (!focusFirstIssue.current || !page) return;
    focusFirstIssue.current = false;
    const row = document.querySelector<HTMLElement>('[data-flow-row] [data-edit-cell]');
    lastIssue.current = Number(row?.closest('[data-flow-row]')?.getAttribute('data-flow-row') ?? 0);
    row?.scrollIntoView?.({ block: 'nearest' });
    row?.focus();
  }, [page]);

  const columns = page?.columns ?? [];
  const counts = page?.counts ?? {};
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  const reviewCount = counts.review ?? 0;
  const groups = useMemo(() => groupIssues(page?.rows ?? []), [page]);
  const bulkColumn = columns.find((c) => c.source === bulkField);

  // 待核对的行清零时提醒一句（自动筛选也会在这时回到「全部」）
  const seenReview = useRef<number | null>(null);
  useEffect(() => {
    if (!page) return;
    if (seenReview.current !== null && seenReview.current > 0 && reviewCount === 0) message.success('待核对的行都处理完了，可以确认并继续');
    seenReview.current = reviewCount;
    if (picked === null && auto !== (reviewCount > 0 ? 'review' : 'all')) setAuto(reviewCount > 0 ? 'review' : 'all');
  }, [page, reviewCount, message, picked, auto]);
  // 换筛选 / 搜索回到第一页，勾选清掉
  useEffect(() => { setHistory([0]); setSelected(new Set()); }, [needle, filter]);
  // 翻页后把不在这一页的勾选去掉
  const pageRows = page?.rows ?? [];
  useEffect(() => {
    setSelected((prev) => { const next = new Set([...prev].filter((n) => pageRows.some((r) => r.number === n))); return next.size === prev.size ? prev : next; });
  }, [pageRows]);

  /** 后端改一行是对整个检查点做比较再写入，两批同时提交会报「预览已变化」；排成一队逐个来 */
  const enqueue = (numbers: number | number[], work: () => Promise<void>) => {
    const list = typeof numbers === 'number' ? [numbers] : numbers;
    setSaving((prev) => new Set([...prev, ...list]));
    setError('');
    setCellError(null);
    queue.current = queue.current.then(async () => {
      try { await work(); }
      catch (e) {
        const message = errorMessage(e);
        setError(message);
        // 批量的错误带行号（「第 3 行：分类：没有这个选项：x」）：拆出来标红那一格
        const batch = /^第 (\d+) 行：(.+)$/.exec(message);
        const number = batch?.[1] ? Number(batch[1]) : (list[0] ?? 0);
        const text = batch?.[2] ?? message;
        const column = columns.find((c) => text.startsWith(c.name + '：'));
        if (column) setCellError({ number, source: column.source, message: text });
      }
      finally { setSaving((prev) => { const next = new Set(prev); list.forEach((n) => next.delete(n)); return next; }); }
    });
  };
  /** 用接口返回的行换掉本地那行（返回的就是完整的一行），计数跟着挪——不整页重新拉 */
  const replaceRow = (next: FlowPreviewRow) => setPage((prev) => {
    const old = prev?.rows.find((r) => r.number === next.number);
    if (!prev || !old) return prev;
    const writeCounts = prev.writeCounts ? { ...prev.writeCounts } : undefined;
    if (writeCounts) {
      if (old.status === 'ready') writeCounts[old.action] = Math.max(0, (writeCounts[old.action] ?? 0) - 1);
      if (next.status === 'ready') writeCounts[next.action] = (writeCounts[next.action] ?? 0) + 1;
    }
    return { ...prev, writeCounts, rows: prev.rows.map((r) => r.number === next.number ? next : r), counts: moveCount(prev.counts, old.status, next.status) };
  });
  const markSkipped = (numbers: number[]) => setPage((prev) => {
    if (!prev) return prev;
    let counts = prev.counts;
    const writeCounts = prev.writeCounts ? { ...prev.writeCounts } : undefined;
    const rows = prev.rows.map((r) => {
      if (!numbers.includes(r.number) || !EDITABLE.has(r.status)) return r;
      counts = moveCount(counts, r.status, 'skip');
      if (writeCounts && r.status === 'ready') writeCounts[r.action] = Math.max(0, (writeCounts[r.action] ?? 0) - 1);
      return { ...r, status: 'skip' as Status, action: 'skip', reason: '手动跳过', canUnskip: true };
    });
    return { ...prev, rows, counts, writeCounts };
  });
  const saveRow = (row: FlowPreviewRow, cells: Record<string, string>, action: string = row.action === 'update' ? 'update' : 'create') =>
    enqueue(row.number, async () => replaceRow(await editFlowRow(automationId, runId, row.number, cells, action)));
  const skip = (row: FlowPreviewRow) => enqueue(row.number, async () => { await skipFlowRow(automationId, runId, row.number); markSkipped([row.number]); });
  const unskip = (row: FlowPreviewRow) => enqueue(row.number, async () => replaceRow(await unskipFlowRow(automationId, runId, row.number)));
  const retry = (row: FlowPreviewRow) => enqueue(row.number, async () => replaceRow(await retryFlowRow(automationId, runId, row.number)));
  const selectedRows = pageRows.filter((r) => selected.has(r.number) && EDITABLE.has(r.status));
  /** 批量跳过勾选的行：一条请求 */
  const skipSelected = () => {
    const numbers = selectedRows.map((r) => r.number);
    enqueue(numbers, async () => { await skipFlowRows(automationId, runId, numbers); markSkipped(numbers); setSelected(new Set()); });
  };
  /** 批量设值：勾选的行这一列都设成同一个值，各行按现在的写入方式重新核对；有一行不过就整批不保存 */
  const applyBulk = () => {
    if (!bulkField) return;
    const value = bulkValue.trim();
    const numbers = selectedRows.map((r) => r.number);
    enqueue(numbers, async () => {
      const res = await editFlowRows(automationId, runId, selectedRows.map((r) => ({
        number: r.number, cells: { ...r.cells, [bulkField]: value }, action: r.action === 'update' ? 'update' : 'create',
      })));
      res.rows.forEach(replaceRow);
      setSelected(new Set());
      message.success('已把 ' + res.rows.length + ' 行的「' + (bulkColumn?.name ?? bulkField) + '」设为「' + (value || '空') + '」');
    });
  };
  const approve = () => modal.confirm({
    title: '确认写入目标表？',
    content: '将写入 ' + (counts.ready ?? 0) + ' 行' +
      (page?.writeCounts ? '（新增 ' + (page.writeCounts.create ?? 0) + '，更新 ' + (page.writeCounts.update ?? 0) + '）' : '') +
      (counts.skip ? '，已跳过的 ' + counts.skip + ' 行不会写入' : '') + '。写入后运行继续执行后面的节点。',
    okText: '确认写入', cancelText: '再看看',
    onOk: async () => {
      setApproving(true);
      try { await approveFlow(automationId, runId); message.success('已继续运行'); onApproved(); }
      catch (e) { setError(errorMessage(e)); } finally { setApproving(false); }
    },
  });

  // 筛选和搜索都在后端做（整份预览，不止这一页）；这里再把本地刚改好、状态已经不属于当前筛选的行藏起来，只排「全部」下的顺序
  const shown = useMemo(() => {
    const rows = (page?.rows ?? []).filter((row) => filter === 'all' || row.status === filter);
    return filter === 'all' ? rows.sort((a, b) => (ORDER[a.status] ?? 9) - (ORDER[b.status] ?? 9) || a.number - b.number) : rows;
  }, [page, filter]);
  const hasIssue = (row: FlowPreviewRow) => row.status === 'review' && !!(row.issue || row.reason);

  // 回车 / Tab 之后焦点去的格子：上下找下一个还能改的行，左右就是相邻字段
  const openIndex = shown.map((row, i) => (EDITABLE.has(row.status) ? i : -1));
  const below: number[] = new Array(shown.length).fill(-1), above: number[] = new Array(shown.length).fill(-1);
  for (let i = shown.length - 2; i >= 0; i -= 1) below[i] = openIndex[i + 1] === i + 1 ? i + 1 : (below[i + 1] ?? -1);
  for (let i = 1; i < shown.length; i += 1) above[i] = openIndex[i - 1] === i - 1 ? i - 1 : (above[i - 1] ?? -1);
  const neighborsOf = (r: number, c: number): Neighbors => {
    const source = columns[c]?.source;
    const down = below[r] ?? -1, up = above[r] ?? -1;
    return {
      down: source && down >= 0 ? cellKey(shown[down]?.number ?? 0, source) : undefined,
      up: source && up >= 0 ? cellKey(shown[up]?.number ?? 0, source) : undefined,
      left: columns[c - 1] ? cellKey(shown[r]?.number ?? 0, columns[c - 1]!.source) : undefined,
      right: columns[c + 1] ? cellKey(shown[r]?.number ?? 0, columns[c + 1]!.source) : undefined,
    };
  };

  // 字段列把去掉固定列后剩下的宽度均分：窄屏 / 字段多时保底 140，再放不下就横向滚动，固定列不动
  const bodyWidth = (typeof window === 'undefined' ? 1280 : window.innerWidth) - 48;
  const fieldWidth = columns.length
    ? Math.max(140, Math.min(320, Math.floor((bodyWidth - SELECT_W - NUMBER_W - STATUS_W - ACTIONS_W - 8) / columns.length)))
    : 160;

  const tableColumns: ColumnsType<FlowPreviewRow> = [
    { title: '#', dataIndex: 'number', width: NUMBER_W, fixed: 'left',
      render: (n: number, row) => <span className={'text-xs ' + (row.status === 'review' ? 'text-warning' : row.status === 'skip' ? 'text-text-4' : 'text-text-3')}>#{n}</span> },
    { title: '状态', dataIndex: 'status', width: STATUS_W, fixed: 'left', render: (s: Status, row) => <>
      <Tag color={s === 'review' ? 'warning' : s === 'ready' ? 'processing' : undefined}>{LABELS[s]}</Tag>
      {/* 写入方式就地选：匹配上了但方案默认「核对」的，选「更新匹配记录」就按更新重新核对，不用再开编辑表单 */}
      {EDITABLE.has(s) && page?.canUpdate
        ? <div data-flow-action className="-ml-2 mt-0.5">
          <Select size="small" variant="borderless" aria-label="写入方式" className="w-[calc(100%+16px)]" popupMatchSelectWidth={false}
            disabled={saving.has(row.number) || approving}
            value={row.action === 'update' ? 'update' : row.action === 'create' ? 'create' : undefined}
            placeholder="写入方式"
            options={[{ value: 'create', label: ACTION_LABELS.create }, { value: 'update', label: ACTION_LABELS.update }]}
            onChange={(v) => void enqueue(row.number, async () => replaceRow(await editFlowRow(automationId, runId, row.number, row.cells, v as WriteAction)))} />
        </div>
        : null}
      {/* 跳过的行顺手写清楚为什么跳（匹配上了按策略跳 / 没匹配上按策略跳 / 手动跳过） */}
      {s === 'skip' && row.reason ? <div className="text-xs text-text-3 truncate" title={row.reason}>{row.reason}</div> : null}
    </> },
    ...columns.map((c, ci) => ({
      key: c.fieldId, width: fieldWidth,
      title: <span title={c.source !== c.name ? '来自列「' + c.source + '」' : undefined}>{c.name}</span>,
      render: (_: unknown, row: FlowPreviewRow, index: number) => <EditableCell rowNumber={row.number} name={c.name} source={c.source}
        value={row.displayCells?.[c.source] ?? row.cells[c.source] ?? ''} editable={EDITABLE.has(row.status)} busy={saving.has(row.number) || approving}
        original={row.action === 'update' ? row.before?.[c.source] : undefined}
        options={c.options} multi={c.type === 'multiSelect'}
        warn={row.issue?.column === c.source}
        error={cellError?.number === row.number && cellError.source === c.source ? cellError.message : undefined}
        neighbors={neighborsOf(index, ci)} onSave={(v) => saveRow(row, { ...row.cells, [c.source]: v })} />,
    })),
    { title: '操作', key: 'actions', width: ACTIONS_W, fixed: 'right', render: (_: unknown, row: FlowPreviewRow) => {
      const busy = saving.has(row.number) || approving;
      return <div className="flex items-center whitespace-nowrap">
        {EDITABLE.has(row.status) ? (row.status === 'ready'
          ? <Popconfirm title="跳过这一行？" description="这行本来会正常写入；跳过后本次运行不写它，之后可以撤销。" okText="跳过" cancelText="取消"
            onConfirm={() => skip(row)}>
            <Button size="small" type="text" data-flow-skip disabled={busy}>跳过</Button>
          </Popconfirm>
          : <Button size="small" type="text" data-flow-skip disabled={busy} onClick={() => skip(row)}>跳过</Button>) : null}
        {/* 手动跳过的行可以撤销：恢复成跳之前的写入方式 */}
        {row.canUnskip ? <Button size="small" type="text" data-flow-unskip disabled={busy} onClick={() => unskip(row)}>撤销跳过</Button> : null}
        <Button size="small" type="text" data-flow-raw onClick={() => setDetailRow(row)}>行详情</Button>
        {/* 模型那次没分出来的行：再调一次模型（会重新计费），成功就按导入方案重新核对 */}
        {row.retryable ? <Button size="small" type="text" data-flow-retry disabled={busy}
          title="重新调用模型给这一行分类；只重跑这一步及其所在节点里后面的操作（会重新计费）"
          onClick={() => retry(row)}>重试</Button> : null}
      </div>;
    } },
  ];

  const emptyText = needle ? '没有匹配的行'
    : filter === 'review' ? '没有待核对的行了，可以确认并继续' : '这个筛选下没有行';
  const filtered = !!needle || filter !== 'all';

  const nextIssue = () => {
    if (filter !== 'review' || needle) {
      focusFirstIssue.current = true;
      setSearch(''); setNeedle(''); setPicked('review'); setHistory([0]);
      return;
    }
    const issues = shown.filter((r) => r.status === 'review');
    const current = Number(document.activeElement?.closest('[data-flow-row]')?.getAttribute('data-flow-row') ?? lastIssue.current);
    const next = issues.find((r) => r.number > current);
    if (!next && page?.next) {
      focusFirstIssue.current = true;
      setHistory((h) => [...h, page.next!]);
      return;
    }
    if (!next && history.length > 1) {
      focusFirstIssue.current = true;
      setHistory([0]);
      return;
    }
    const target = next ?? issues[0];
    if (target) {
      lastIssue.current = target.number;
      const row = document.querySelector<HTMLElement>('[data-flow-row="' + target.number + '"]');
      row?.scrollIntoView?.({ block: 'nearest' });
      const cell = row?.querySelector<HTMLElement>('[data-edit-cell]') ?? row;
      if (cell === row && row) row.tabIndex = -1;
      cell?.focus();
    }
  };
  return <><Modal title="核对导入数据" open width="100vw" style={{ top: 0, paddingBottom: 0, margin: 0, maxWidth: '100vw' }}
    wrapClassName="mt-flow-review" onCancel={onClose} footer={[
    <span key="summary" className="mr-auto text-sm text-text-2">{page?.writeCounts ? `新增 ${page.writeCounts.create ?? 0} · 更新 ${page.writeCounts.update ?? 0} · ` : `待写入 ${counts.ready ?? 0} 行 · `}已跳过 {counts.skip ?? 0} 行 · 待核对 {reviewCount} 行</span>,
    <Button key="close" onClick={onClose}>关闭</Button>,
    <Button key="approve" type="primary" data-flow-approve loading={approving} disabled={!page || reviewCount > 0 || saving.size > 0} onClick={approve}>确认并继续</Button>,
  ]}>
    {error && <Alert type="error" showIcon title={error} className="mb-3" />}
    {page && <div className="flex flex-col gap-3" data-flow-review>
      {page.previousVersion && <Alert type="info" showIcon title="自动化已重新发布，本次核对和后续步骤按运行开始时的版本继续。" />}
      <div className="flex flex-wrap items-center gap-3">
        <span className="text-sm text-text-2">导入节点「{page.stepName || page.stepKey}」 · 共 {total} 行{filtered ? ' · 匹配 ' + page.matched + ' 行' : ''}</span>
        <Segmented size="small" value={filter}
          options={FILTERS.map((f) => ({ value: f.value, label: f.label + ' ' + (f.value === 'all' ? total : counts[f.value] ?? 0) }))}
          onChange={(v) => setPicked(v as 'all' | Status)} />
        {reviewCount > 0 && <Button size="small" onClick={nextIssue}>下一处问题</Button>}
        <div className="ml-auto w-60 max-w-full shrink-0"><Input.Search size="small" allowClear placeholder="搜索全部行的值、原始数据或原因" value={search} onChange={(e) => setSearch(e.target.value)} /></div>
      </div>
      {selected.size > 0 && <div data-flow-bulk className="flex flex-wrap items-center gap-2 rounded-md bg-panel-2 px-3 py-2 text-sm">
        <span className="text-text-2">已选 {selected.size} 行</span>
        <span data-flow-bulk-field><Select size="small" aria-label="批量字段" className="w-32" placeholder="选一列" value={bulkField} popupMatchSelectWidth={false}
          options={columns.map((c) => ({ value: c.source, label: c.name }))} onChange={(v) => { setBulkField(v); setBulkValue(''); }} /></span>
        {bulkColumn && <span data-flow-bulk-value>{bulkColumn.options?.length
          ? <Select size="small" aria-label="批量设为" className="w-44" placeholder="设为" showSearch allowClear value={bulkValue || undefined} popupMatchSelectWidth={false}
              optionFilterProp="label" options={bulkColumn.options.map((o) => ({ value: o, label: o }))}
              onChange={(v) => setBulkValue(String(v ?? ''))} onKeyDown={(e) => { if (e.key === 'Enter' && bulkValue) applyBulk(); }} />
          : <Input size="small" aria-label="批量设为" className="w-44" placeholder="设为" value={bulkValue} onChange={(e) => setBulkValue(e.target.value)}
              onPressEnter={applyBulk} />}</span>}
        <Button size="small" type="primary" data-flow-bulk-apply disabled={!bulkColumn || saving.size > 0 || approving} onClick={applyBulk}>设为该值</Button>
        <span className="text-xs text-text-3">选中的行这一列都改成这个值，按各行现在的写入方式重新核对</span>
        <span className="flex-1" />
        <Popconfirm title={'跳过选中的 ' + selected.size + ' 行？'} description="这些行本次运行不写入；之后可以逐行撤销。" okText="跳过" cancelText="取消"
          onConfirm={skipSelected}>
          <Button size="small" danger data-flow-bulk-skip disabled={saving.size > 0 || approving}>跳过选中</Button>
        </Popconfirm>
        <Button size="small" type="text" onClick={() => setSelected(new Set())}>取消选择</Button>
      </div>}
      {page?.rows.some((r) => Object.keys(r.displayCells ?? {}).length > 0) && <Alert type="warning" showIcon className="mb-3"
        title="旧预览仍保存关联 ID" description="如需将关联正文写入文本字段，请重新运行自动化。" />}
      {groups.length > 0 && <Alert type="warning" showIcon className="mb-3" data-flow-issues
        title={'有 ' + reviewCount + ' 行需要处理：按提示改好值、重试模型分类，或跳过这一行'}
        description={<ul className="flex flex-col gap-1">
          {groups.map((g) => <li key={g.step + g.stepName + g.message} className="flex items-start gap-2">
            <span className="flex-1 min-w-0 break-words">{g.step ? <>节点「{g.stepName || g.step}」</> : '导入匹配'}：{g.numbers.length} 行 —— {g.message}</span>
            {g.step && onLocateNode ? <Button size="small" type="link" className="shrink-0 px-0" onClick={() => onLocateNode(g.step)}>定位节点</Button> : null}
          </li>)}
        </ul>} />}
      <Table<FlowPreviewRow> size="small" rowKey="number" columns={tableColumns} dataSource={shown} pagination={false}
        rowSelection={{
          fixed: true, columnWidth: SELECT_W, selectedRowKeys: [...selected],
          preserveSelectedRowKeys: false,
          onChange: (keys) => setSelected(new Set(keys.map(Number))),
          // 只能勾待写入 / 待核对的行：批量改值和跳过都是对它们做的
          getCheckboxProps: (row) => ({ disabled: !EDITABLE.has(row.status) || saving.has(row.number) || approving }),
        }}
        scroll={{ x: 'max-content', y: 'max(320px, calc(100vh - 440px))' }} sticky
        locale={{ emptyText: <div className="py-10 text-center text-sm text-text-3">{emptyText}</div> }}
        onRow={(row) => ({ 'data-flow-row': row.number } as Record<string, unknown>)}
        expandable={{
          showExpandColumn: false,
          expandedRowKeys: shown.filter(hasIssue).map((row) => row.number),
          onExpandedRowsChange: () => {},
          expandedRowRender: (row) => <div className="flex flex-col gap-1 py-1 text-xs" data-flow-detail={row.number}>
            {hasIssue(row) ? <div className="text-warning flex items-start gap-2" data-flow-issue>
              <span className="shrink-0">⚠</span>
              <span className="flex-1 min-w-0 break-words">{row.issue ? <>节点「{row.issue.stepName || row.issue.step}」：{row.issue.message}</> : row.reason}</span>
              {row.issue && onLocateNode ? <Button size="small" type="link" className="shrink-0 px-0" onClick={() => onLocateNode(row.issue!.step)}>定位节点</Button> : null}
            </div> : null}
            {row.status !== 'review' && row.status !== 'created' && row.status !== 'updated' && row.reason ? <div className="text-text-3">{row.reason}</div> : null}

          </div>,
        }} />
      <div className="flex items-center justify-between gap-2 text-xs text-text-3">
        <span>{pageRows.length ? '本页 #' + pageRows[0]?.number + '–#' + pageRows.at(-1)?.number + (history.length > 1 ? ' · 第 ' + history.length + ' 页' : '') : ''}</span>
        <div className="flex gap-2">
          <Button size="small" disabled={history.length < 2 || saving.size > 0 || approving} onClick={() => setHistory((h) => h.slice(0, -1))}>上一页</Button>
          <Button size="small" disabled={!page.next || saving.size > 0 || approving} onClick={() => page.next && setHistory((h) => [...h, page.next!])}>下一页</Button>
        </div>
      </div>
    </div>}
  </Modal>
  <Drawer title={detailRow ? '第 ' + detailRow.number + ' 行详情' : '行详情'} open={!!detailRow} onClose={() => setDetailRow(null)} size={440}>
    {detailRow && <div className="flex flex-col gap-4" data-flow-row-detail>
      {detailRow.reason && <Alert type="warning" showIcon title={detailRow.reason} />}
      <section><h3 className="font-semibold mb-2">目标字段</h3>
        {columns.map((c) => <div key={c.source} className="py-2 border-b border-border">
          <div className="text-xs text-text-3">{c.name}</div>
          {detailRow.before?.[c.source] !== undefined && <div className="text-xs text-text-3">原值 {detailRow.before[c.source] || '空'}</div>}
          <div>{(detailRow.displayCells?.[c.source] ?? detailRow.cells[c.source]) || '空'}</div>
        </div>)}
      </section>
      <section><h3 className="font-semibold mb-2">来源列</h3>
        {Object.entries(detailRow.cells).map(([key, value]) => <div key={key} className="py-2 border-b border-border">
          <div className="text-xs text-text-3">{key}</div><div className="break-words">{(detailRow.displayCells?.[key] ?? value) || '空'}</div>
        </div>)}
      </section>
    </div>}
  </Drawer></>;
}
