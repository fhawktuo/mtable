import { useCallback, useEffect, useRef, useState } from 'react';
import { EyeInvisibleOutlined, FrownOutlined, KeyOutlined, LockOutlined } from '@ant-design/icons';
import { Button, Input, Select } from 'antd';
import type { Field, PublicColumn, PublicRecord, PublicRowsPage, PublicShareMeta, PublicStats } from '@/api';
import { apiRequest, ApiError, errorMessage } from '@/api/client';
import { getPublicShareMeta, getPublicShareRows, getPublicShareStats, openPublicShare } from '@/api/publicShares';
import { CellDisplay } from '@/features/grid/CellDisplay';
import { formatStatValue } from '@/features/view/statFormat';
import { EChart } from '@/features/dashboard/EChart';
import { formatAggregateNumber, type AggregateNumberFormat } from '@/shared/dashStats';
import { kanbanGroupDefs, kanbanGroupKeys } from '@/shared/groupStats';
import { keyId } from '@/features/view/viewQuery';
import { ymdInZone } from '@/shared/time';
import { useResource } from '@/app/useResource';

/** token 只在 URL 片段里来一次：取到后立刻从地址栏清掉，留在本标签页的 sessionStorage */
const TOKEN_KEY = 'mt:share:token';
const GRANT_KEY = 'mt:share:grant';

type Report = {
  cards: {
    title: string;
    rows: { label: string; value: string | number | null; formatIndex?: number }[];
    numberFormats?: AggregateNumberFormat[];
    table?: { columns: string[]; cells: string[][]; total: number };
    scatter?: { columns: [string, string]; points: [number, number][]; total: number };
  }[];
  controls?: { id: string; parentId?: string | null; label: string; options: (string | null)[]; selected: number | null }[];
};
interface Grant {
  kind?: 'view'|'record'|'dashboard';
  grant: string;
  shareId: string;
  version: number;
  expiresAt: string;
}

type Status = 'loading' | 'password' | 'ready' | 'closed' | 'notFound' | 'error';

/** 把片段里的 token 取走并清掉地址栏；没有片段就沿用本标签页上一次的 token（刷新不丢） */
function takeToken(): string | null {
  const m = /[#&]token=([^&]+)/.exec(window.location.hash);
  if (m) {
    const token = decodeURIComponent(m[1]!);
    try {
      sessionStorage.removeItem(GRANT_KEY);
      sessionStorage.setItem(TOKEN_KEY, token);
    } catch {
      // 隐私模式等不允许存储：token 只在内存里
    }
    window.history.replaceState(null, '', window.location.pathname + window.location.search);
    return token;
  }
  try {
    return sessionStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

function loadGrant(): Grant | null {
  try {
    const raw = sessionStorage.getItem(GRANT_KEY);
    if (!raw) return null;
    const g = JSON.parse(raw) as Grant;
    return g && typeof g.grant === 'string' ? g : null;
  } catch {
    return null;
  }
}

function saveGrant(g: Grant | null) {
  try {
    if (g) sessionStorage.setItem(GRANT_KEY, JSON.stringify(g));
    else sessionStorage.removeItem(GRANT_KEY);
  } catch {
    // 同上
  }
}

const CLOSED_TEXT: Record<string, string> = {
  revoked: '发布人已撤销这条链接。',
  expired: '这条链接已过期。',
  publisher_removed: '发布人已不在这个空间里，链接自动失效。',
  target_gone: '分享目标已删除或不可用。',
  policy_invalid: '发布人的权限已变化，无法按发布时的范围展示。',
  columns_hidden: '公开的字段都已隐藏。',
};

/**
 * 视图公开页（合同 API-M11 §3；交互稿：只读投影）：路由 /public/shares，不进主框架。
 * token 在 URL 片段里（不进请求日志、不随 Referer 外泄），取到后立刻清掉；用 token 换 1 小时授权，
 * 之后只带授权读 meta / rows / stats。只有只读网格 + 列底统计：没有工具栏、抽屉、导出、评论。
 */
export function PublicSharePage() {
  const [session, setSession] = useState(0);
  useEffect(() => {
    const onHashChange = () => {
      if (/[#&]token=/.test(window.location.hash)) setSession((n) => n + 1);
    };
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);
  // 同路径的片段导航不一定重新挂载路由。换链接时一起清空授权、密码、分页和报告筛选。
  return <PublicShareSession key={session} />;
}

function PublicShareSession() {
  const tokenRef = useRef<string | null>(null);
  const generation = useRef(0);
  useEffect(() => () => { generation.current += 1; }, []);
  const [status, setStatus] = useState<Status>('loading');
  const [notice, setNotice] = useState<{ title: string; text?: string } | null>(null);
  const [pwError, setPwError] = useState<string | null>(null);
  const [password, setPassword] = useState('');
  const [report,setReport]=useState<Report>();
  const [filtering, setFiltering] = useState(false);
  const [filterError, setFilterError] = useState('');
  const [grant, setGrant] = useState<Grant | null>(null);
  const [meta, setMeta] = useState<PublicShareMeta | null>(null);
  const [rows, setRows] = useState<PublicRecord[]>([]);
  const [page, setPage] = useState<PublicRowsPage['page'] | null>(null);
  const [stats, setStats] = useState<PublicStats | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [retry, setRetry] = useState(0);
  const timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;

  const filterReport = async (id: string, choice: number | undefined) => {
    if (!report?.controls || !grant || filtering) return;
    const changed = new Set([id]);
    for (const control of report.controls) {
      if (control.parentId && changed.has(control.parentId)) changed.add(control.id);
    }
    const body = Object.fromEntries(report.controls.flatMap((control) => {
      const selected = control.id === id ? choice : changed.has(control.id) ? null : control.selected;
      return selected == null ? [] : [[control.id, selected]];
    }));
    setFiltering(true);
    setFilterError('');
    try {
      setReport(await apiRequest<Report>('POST', '/public/shares/report', {
        body, headers: { Authorization: 'Bearer ' + grant.grant },
      }));
    } catch (error) {
      if (ApiError.is(error) && ['VIEW_SHARE_CLOSED', 'VIEW_SHARE_RESTRICTED'].includes(error.code)) {
        setReport(undefined);
        setStatus('closed');
        setNotice({ title: '分享已关闭或失效', text: errorMessage(error) });
      } else setFilterError(errorMessage(error));
    } finally {
      setFiltering(false);
    }
  };

  const open = useCallback(async (token: string, pw: string | undefined) => {
    const request = generation.current;
    try {
      const res = await openPublicShare({ token, password: pw });
      // 旧链接的响应即使迟到也不能覆盖新标签内容的 sessionStorage。
      if (request !== generation.current) return;
      const g: Grant = { kind:res.kind, grant: res.grant, shareId: res.shareId, version: res.version, expiresAt: res.expiresAt };
      saveGrant(g);
      setGrant(g);
      setPwError(null);
      setPassword('');
      await load(g);
    } catch (err) {
      handleOpenError(err);
    }
  }, []);

  const handleOpenError = (err: unknown) => {
    if (!ApiError.is(err)) {
      setStatus('error');
      setNotice({ title: '打不开分享', text: errorMessage(err) });
      return;
    }
    const reason = (err.details as { reason?: string } | undefined)?.reason ?? '';
    if (err.status === 404) {
      setStatus('notFound');
      setNotice({ title: '分享不存在', text: '链接可能抄错了，或已被轮换。' });
    } else if (err.code === 'VIEW_SHARE_CLOSED') {
      setStatus('closed');
      setNotice({ title: '分享已关闭或失效', text: CLOSED_TEXT[reason] });
    } else if (err.code === 'VIEW_SHARE_RESTRICTED' && (reason === 'password_required' || reason === 'password_invalid')) {
      setStatus('password');
      setPwError(reason === 'password_invalid' ? '密码不对' : null);
    } else if (err.status === 429) {
      setStatus('password');
      setPwError(err.message);
    } else {
      setStatus('error');
      setNotice({ title: '打不开分享', text: errorMessage(err) });
    }
  };

  const load = useCallback(async (g: Grant) => {
    const request = generation.current;
    setStatus('loading');
    try {
      if (g.kind && g.kind !== 'view') {
        setReport(await apiRequest<Report>('GET','/public/shares/report',{headers:{Authorization:'Bearer '+g.grant}}));
        setStatus('ready');
        return;
      }
      const m = await getPublicShareMeta(g.grant);
      if (request !== generation.current) return;
      setMeta(m);
      if (m.viewType === 'calendar') {
        setStatus('ready');
        return;
      }
      const [r, s] = await Promise.all([getPublicShareRows(g.grant, { limit: PAGE }), getPublicShareStats(g.grant)]);
      setRows(r.records);
      setPage(r.page);
      setStats(s);
      setStatus('ready');
    } catch (err) {
      if (request !== generation.current) return;
      if (ApiError.is(err) && err.code === 'VIEW_SHARE_RESTRICTED') {
        // 授权过期 / 失效：有 token 就重新开一次，没有就提示
        const token = tokenRef.current;
        if (token) {
          saveGrant(null);
          setRetry((n) => n + 1);
        } else {
          setStatus('error');
          setNotice({ title: '授权已失效', text: '请重新打开发布人给的链接。' });
        }
        return;
      }
      handleOpenError(err);
    }
  }, []);

  useEffect(() => {
    if (tokenRef.current === null) tokenRef.current = takeToken();
    const token = tokenRef.current;
    const saved = loadGrant();
    if (saved && Date.parse(saved.expiresAt) > Date.now() + 5_000) {
      // 这个标签页里刚开过（或者刷新）：授权还没过期就直接用，不再要密码
      setGrant(saved);
      void load(saved);
      return;
    }
    if (!token) {
      setStatus('notFound');
      setNotice({ title: '链接不完整', text: '请向发布人重新索取完整的链接。' });
      return;
    }
    setStatus('loading');
    void open(token, undefined);
    // retry 只在授权失效后 +1，用来重新开一次
  }, [retry, open, load]);

  const more = async () => {
    if (!grant || !page?.nextCursor || loadingMore) return;
    setLoadingMore(true);
    try {
      const r = await getPublicShareRows(grant.grant, { limit: PAGE, cursor: page.nextCursor });
      setRows((old) => [...old, ...r.records]);
      setPage(r.page);
    } catch (err) {
      if (ApiError.is(err) && err.code === 'VIEW_SHARE_RESTRICTED') {
        handleOpenError(err);
        return;
      }
      setPwError(null);
      setStatus('error');
      setNotice({ title: '加载失败', text: errorMessage(err) });
    } finally {
      setLoadingMore(false);
    }
  };

  const submitPassword = () => {
    const token = tokenRef.current;
    if (!token || !password) return;
    setStatus('loading');
    void open(token, password);
  };

  if (status === 'ready' && meta?.viewType === 'calendar' && grant && !report) {
    return <PublicCalendar title={meta.title} grant={grant.grant} timeZone={timeZone} />;
  }
  if (status === 'ready' && meta?.viewType === 'kanban' && meta.groupFieldId && !report) {
    const field = meta.columns.find((column) => column.id === meta.groupFieldId);
    if (!field) return <main role="alert">分组字段不可用</main>;
    const labels = new Map(kanbanGroupDefs(field).map((def) => [def.key, def.label]));
    const groups = new Map<string | null, PublicRecord[]>();
    for (const row of rows) {
      for (const key of kanbanGroupKeys(field.type, row.cells[field.id])) {
        const group = groups.get(key) ?? [];
        group.push(row);
        groups.set(key, group);
      }
    }
    const unknown = [...groups.keys()].filter((key): key is string => key !== null && !labels.has(key)).sort();
    const keys = [...labels.keys(), ...unknown, ...(groups.has(null) ? [null] : [])];
    return <main className="p-4 space-y-4" data-public-share data-share-status="ready">
      <h1 className="text-xl font-semibold">{meta.title}</h1>
      <div className="flex gap-4 overflow-x-auto pb-2">
        {keys.map((key) => <section key={keyId(key)} className="w-64 shrink-0 rounded border border-line p-3" data-stack={keyId(key)}>
          <h2 className="mb-2 font-semibold">{labels.get(key) ?? key ?? '未分组'}</h2>
          <ul className="space-y-2">{groups.get(key)?.map((row) => <li key={row.id} data-card={row.id} className="rounded bg-panel-2 p-2">
            {meta.columns.filter((column) => column.id !== field.id).map((column) => <div key={column.id} className="break-words">
              <span className="mr-2 text-xs text-text-3">{column.name}</span>
              <PublicCell column={column} value={row.cells[column.id]} timeZone={timeZone} grant={grant?.grant} />
            </div>)}
          </li>)}</ul>
        </section>)}
      </div>
      {page?.nextCursor && <Button loading={loadingMore} onClick={() => void more()}>加载更多</Button>}
    </main>;
  }
  if (status === 'ready' && report) return <main className="max-w-3xl mx-auto p-6 space-y-6" data-public-share data-share-status="ready">
    <h1 className="font-semibold text-xl">只读分享</h1>
    {!!report.controls?.length && <div className="flex flex-wrap gap-3">
      {report.controls.map((control) => <label className="flex min-w-36 flex-col gap-1" key={control.id}>
        {control.label}
        <Select aria-label={control.label} placeholder="默认选项" allowClear value={control.selected ?? undefined} disabled={filtering}
          options={control.options.flatMap((label, value) => label === null ? [] : [{ label, value }])}
          onChange={(value) => void filterReport(control.id, value)} />
      </label>)}
      {filterError && <p role="alert">{filterError}</p>}
    </div>}
    {report.cards.map((card,i)=><section key={i} className="border rounded-lg p-4">
      <h2 className="font-semibold mb-2">{card.title}</h2>
      {!card.rows.length && !card.table && !card.scatter && '暂无可用数据'}
      {card.table && <div className="overflow-x-auto">
        <table className="w-full text-sm">
          <thead><tr>{card.table.columns.map((column, index) => <th key={index} className="px-2 text-left">{column}</th>)}</tr></thead>
          <tbody>{card.table.cells.map((row, index) => <tr key={index} className="border-t">
            {row.map((cell, j) => <td className="px-2 py-1 whitespace-pre-wrap" key={j}>{cell || '—'}</td>)}
          </tr>)}</tbody>
        </table>
        {card.table.total > card.table.cells.length && <p className="text-xs text-text-3">显示前 {card.table.cells.length} 条，共 {card.table.total} 条</p>}
      </div>}
      {card.scatter && <EChart className="h-64" empty={!card.scatter.points.length && '暂无有效坐标'} option={{
        xAxis: { type: 'value', name: card.scatter.columns[0], scale: true },
        yAxis: { type: 'value', name: card.scatter.columns[1], scale: true },
        tooltip: { renderMode: 'richText' }, series: [{ type: 'scatter', data: card.scatter.points }],
      }} />}
      {card.rows.map((row,j) => <div key={j} className="flex gap-4 justify-between border-t py-2 break-all">
        <span>{row.label}</span>
        <span className="whitespace-pre-wrap">{typeof row.value === 'number'
          ? formatAggregateNumber(row.value, card.numberFormats?.[row.formatIndex ?? 0]) : row.value ?? '—'}</span>
      </div>)}
    </section>)}
  </main>;
  return (
    <div className="min-h-screen bg-bg flex flex-col text-text" data-public-share data-share-status={status}>
      {status === 'ready' && meta ? (
        <>
          <header className="px-4 py-3 border-b border-border bg-panel-2 flex items-center gap-2 min-w-0">
            <EyeInvisibleOutlined className="text-text-3 shrink-0" />
            <h1 className="text-base font-semibold truncate m-0" data-share-title>{meta.title}</h1>
            <span className="ml-auto text-xs text-text-3 shrink-0">只读分享</span>
          </header>
          <main className="flex-1 min-h-0 overflow-auto">
            <table className="w-full text-sm border-collapse" data-share-grid>
              <thead>
                <tr>
                  {meta.columns.map((c) => (
                    <th
                      key={c.id}
                      className="sticky top-0 z-10 bg-panel-2 text-left text-xs font-medium text-text-2 px-3 py-2 border-b border-border whitespace-nowrap min-w-[120px]"
                      data-share-col={c.id}
                    >
                      {c.name}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.length === 0 ? (
                  <tr>
                    <td colSpan={meta.columns.length} className="px-3 py-8 text-center text-text-3">没有符合条件的记录</td>
                  </tr>
                ) : rows.map((rec) => (
                  <tr key={rec.id} className="hover:bg-panel-2" data-share-row>
                    {meta.columns.map((c) => (
                      <td key={c.id} className="px-3 py-2 border-b border-border max-w-[280px]">
                        <PublicCell column={c} value={rec.cells[c.id]} timeZone={timeZone} grant={grant?.grant} />
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
              {stats && stats.items.length > 0 ? (
                <tfoot>
                  <tr className="bg-panel-2 font-medium" data-share-summary>
                    {meta.columns.map((c) => {
                      const item = stats.items.find((s) => s.fieldId === c.id);
                      return (
                        <td key={c.id} className="px-3 py-2 border-t border-border" data-share-summary-cell={item ? c.id : undefined}>
                          {item ? formatStatValue(item.value, item.fn, c, timeZone) : null}
                        </td>
                      );
                    })}
                  </tr>
                </tfoot>
              ) : null}
            </table>
            <div className="flex items-center justify-between px-4 py-3 text-xs text-text-3">
              <span data-share-count>{stats ? `共 ${stats.count} 条` : ''}</span>
              {page?.nextCursor ? (
                <Button size="small" loading={loadingMore} onClick={() => void more()} data-share-more>加载更多</Button>
              ) : <span>已全部显示</span>}
            </div>
          </main>
          <footer className="py-4 text-center text-xs text-text-3 select-none">由 mtable 提供支持</footer>
        </>
      ) : status === 'password' ? (
        <main className="flex-1 flex items-center justify-center p-4">
          <form
            className="bg-panel rounded-xl shadow-card p-8 w-full max-w-sm flex flex-col gap-3"
            onSubmit={(e) => { e.preventDefault(); submitPassword(); }}
            data-share-password-form
          >
            <span className="text-3xl text-warning self-center"><LockOutlined /></span>
            <h1 className="text-xl font-semibold text-center m-0">这个分享需要密码</h1>
            <Input.Password
              autoFocus
              placeholder="请输入密码"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              status={pwError ? 'error' : undefined}
              data-share-password
            />
            {pwError ? <div className="text-sm text-danger" data-share-password-error>{pwError}</div> : null}
            <Button type="primary" htmlType="submit" disabled={!password} loading={false} data-share-submit>打开</Button>
          </form>
        </main>
      ) : (
        <main className="flex-1 flex items-center justify-center p-4">
          <div className="bg-panel rounded-xl shadow-card p-8 flex flex-col items-center text-center max-w-sm" role="status" data-share-notice={status}>
            <span className={status === 'loading' ? 'text-3xl text-text-3' : status === 'closed' ? 'text-3xl text-warning' : 'text-3xl text-danger'}>
              {status === 'loading' ? <KeyOutlined /> : <FrownOutlined />}
            </span>
            <h1 className="mt-3 text-xl font-semibold text-text m-0">
              {notice?.title ?? '正在打开分享…'}
            </h1>
            {notice?.text ? <p className="mt-2 text-sm text-text-2">{notice.text}</p> : null}
            {status !== 'loading' ? (
              <div className="mt-6">
                <Button href="/">返回首页</Button>
              </div>
            ) : null}
          </div>
        </main>
      )}
    </div>
  );
}

const PAGE = 50;

function PublicCell({ column, value, timeZone, grant }: {
  column: PublicColumn; value: unknown; timeZone: string; grant?: string;
}) {
  const [error, setError] = useState('');
  const [pending, setPending] = useState<string>();
  if (column.type === 'link') return <span>{Array.isArray(value) ? value.join('、') : ''}</span>;
  if (column.type !== 'attachment') return <CellDisplay field={column as unknown as Field} value={value as never} timeZone={timeZone} />;
  const download = async ({ id, name }: { id: string; name: string }) => {
    if (!grant || pending) return;
    setPending(id);
    setError('');
    try {
      const response = await fetch('/api/v1/public/shares/files/' + encodeURIComponent(id), {
        headers: { Authorization: 'Bearer ' + grant }, credentials: 'omit',
      });
      if (!response.ok) throw new Error('附件已不可用');
      const url = URL.createObjectURL((await response.blob()).slice(0, undefined, 'application/octet-stream'));
      const element = document.createElement('a');
      element.href = url;
      element.download = name;
      element.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (error) { setError(errorMessage(error)); }
    finally { setPending(undefined); }
  };
  const files = Array.isArray(value) ? value as { id: string; name: string }[] : [];
  return <div>
    {files.map((file) => <Button type="link" size="small" key={file.id} loading={pending === file.id}
      onClick={() => void download(file)}>{file.name}</Button>)}
    {error && <span role="alert" className="text-xs text-danger">{error}</span>}
  </div>;
}

function PublicCalendar({ title, grant, timeZone }: { title: string; grant: string; timeZone: string }) {
  const [month, setMonth] = useState(() => ymdInZone(Date.now(), timeZone).slice(0, 7));
  const from = month + '-01';
  const [year, m] = month.split('-').map(Number);
  const last = new Date(Date.UTC(year!, m!, 0)).getUTCDate();
  const to = month + '-' + last;
  const { data, error } = useResource(() => apiRequest<{
    events: { start: string; end: string | null; title: string; allDay: boolean }[]; truncated: boolean;
  }>('POST', '/public/shares/events', {
    body: { from, to, timeZone }, headers: { Authorization: 'Bearer ' + grant },
  }), [grant, from, to, timeZone]);
  const show = (date: string, allDay: boolean) => allDay ? date : new Date(date).toLocaleString(undefined, { timeZone });
  return <main className="p-4 space-y-4 max-w-3xl mx-auto" data-public-share data-share-status="ready">
    <h1 className="text-xl font-semibold">{title}</h1>
    <label className="flex items-center gap-2">月份
      <Input type="month" className="w-44" min="1900-01" max="9999-12" value={month}
        onChange={(event) => { if (event.target.value) setMonth(event.target.value); }} />
    </label>
    {error ? <p role="alert">{error}</p> : !data ? <p>加载中…</p> : <>
      {data.truncated && <p>该月事件较多，仅显示部分结果。</p>}
      {!data.events.length && <p>该月没有公开事件。</p>}
      <ul>{data.events.map((event, index) => <li key={index} className="border-t border-line py-3">
        <div className="font-medium">{event.title || '未命名事件'}</div>
        <time dateTime={event.start}>{show(event.start, event.allDay)}</time>
        {event.end && <> 至 <time dateTime={event.end}>{show(event.end, event.allDay)}</time></>}
      </li>)}</ul>
    </>}
  </main>;
}
