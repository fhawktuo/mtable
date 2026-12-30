import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Alert, Button, Input, Modal, Select, Spin } from 'antd';
import { FileTextOutlined, SearchOutlined } from '@ant-design/icons';
import { useLocation, useNavigate } from 'react-router';
import { searchTableRecords, type FilterGroup, type RecordItem, type Table } from '@/api';
import { errorMessage } from '@/api/client';
import { browserTimeZone } from '@/shared/format';
import { resultDate, searchFilters, searchValue } from './searchModel';

function MatchText({ text, term }: { text: string; term: string }) {
  const index = text.toLocaleLowerCase().indexOf(term.toLocaleLowerCase());
  if (index < 0 || !term) return <>{text}</>;
  return <>{text.slice(0, index)}<mark className="bg-primary-weak text-primary rounded-sm">{text.slice(index, index + term.length)}</mark>{text.slice(index + term.length)}</>;
}

interface ResultPage { records: RecordItem[]; cursors: (string | null)[] }

async function fetchPages(tableId: string, filters: FilterGroup[], cursors: (string | null)[] | null, signal: AbortSignal, timeZone: string): Promise<ResultPage> {
  const pages = await Promise.all(filters.map((filter, i) => {
    if (cursors && !cursors[i]) return null;
    return searchTableRecords(tableId, { filter, limit: 20, cursor: cursors?.[i] ?? null, timeZone }, signal);
  }));
  return {
    records: pages.flatMap((p) => p?.records ?? []),
    cursors: pages.map((p) => p?.page.nextCursor ?? null),
  };
}

function TableResults({ table, term, onOpen, onResult }: {
  table: Table; term: string; onOpen: (table: Table, record: RecordItem) => void;
  onResult: (key: string, found: boolean) => void;
}) {
  const timeZone = browserTimeZone();
  const filters = useMemo(() => searchFilters(table.fields, term, timeZone), [table.fields, term, timeZone]);
  const [page, setPage] = useState<ResultPage | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const controller = useRef<AbortController | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    controller.current = ctl;
    setPage(null);
    setError(null);
    if (!filters.length) { setLoading(false); return () => ctl.abort(); }
    setLoading(true);
    const timer = window.setTimeout(() => {
      fetchPages(table.id, filters, null, ctl.signal, timeZone)
        .then((p) => { if (!ctl.signal.aborted) setPage(p); })
        .catch((e: unknown) => { if (!ctl.signal.aborted) setError(errorMessage(e)); })
        .finally(() => { if (!ctl.signal.aborted) setLoading(false); });
    }, 250);
    return () => { window.clearTimeout(timer); ctl.abort(); };
  }, [table.id, filters, timeZone]);
  const more = async () => {
    if (!page || !controller.current || loading) return;
    const ctl = controller.current;
    setLoading(true);
    try {
      const next = await fetchPages(table.id, filters, page.cursors, ctl.signal, timeZone);
      if (!ctl.signal.aborted) {
        const unique = new Map([...page.records, ...next.records].map((r) => [r.id, r]));
        setPage({ records: [...unique.values()], cursors: next.cursors });
      }
    } catch (e) { if (!ctl.signal.aborted) setError(errorMessage(e)); }
    finally { if (!ctl.signal.aborted) setLoading(false); }
  };
  const records = [...new Map((page?.records ?? []).map((r) => [r.id, r])).values()];
  useEffect(() => {
    if (!loading && (page || error || !filters.length)) onResult(`${term}:${table.id}`, !!page?.records.length || !!error);
  }, [loading, page, error, filters.length, term, table.id, onResult]);
  if (!loading && !error && !records.length) return null;
  const primary = table.fields.find((f) => f.id === table.primaryFieldId);
  return (
    <section className="flex flex-col gap-1">
      <div className="text-xs font-semibold text-text-3 px-3 pt-3 pb-1">{table.name}</div>
      {loading && !page && <div className="px-2 py-2"><Spin size="small" /></div>}
      {error && <Alert type="error" title={error} />}
      {records.map((r) => {
        const name = primary ? searchValue(r, primary, timeZone) : '';
        const matched = table.fields.find((f) => f.id !== primary?.id && searchValue(r, f, timeZone).toLocaleLowerCase().includes(term.toLocaleLowerCase()));
        const date = matched && ['date', 'dateTime', 'createdAt', 'updatedAt'].includes(matched.type)
          ? '' : resultDate(r, table.fields, timeZone);
        return <button key={r.id} type="button" onClick={() => onOpen(table, r)}
          className="w-full text-left px-3 py-2.5 rounded-lg flex items-start gap-2.5 hover:bg-panel-2 focus-visible:bg-primary-weak text-text">
          <span className="size-8 shrink-0 rounded-md bg-panel-3 text-text-3 flex items-center justify-center"><FileTextOutlined /></span>
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm font-medium"><MatchText text={name || '未命名记录'} term={term} /></span>
            <span className="block truncate text-xs text-text-3 mt-0.5">
              {matched && <>{matched.name} · <MatchText text={searchValue(r, matched, timeZone)} term={term} />{date && '　·　'}</>}{date}
            </span>
          </span>
        </button>;
      })}
      {page?.cursors.some(Boolean) && <Button size="small" type="text" loading={loading} onClick={() => void more()}>加载更多</Button>}
    </section>
  );
}

export function RecordSearch({ open, onClose, baseId, tables, currentTableId }: {
  open: boolean; onClose: () => void; baseId: string; tables: Table[]; currentTableId: string;
}) {
  const navigate = useNavigate();
  const location = useLocation();
  const [term, setTerm] = useState('');
  const [scope, setScope] = useState('all');
  const [results, setResults] = useState<Record<string, boolean>>({});
  const onResult = useCallback((key: string, found: boolean) => {
    setResults((old) => old[key] === found ? old : { ...old, [key]: found });
  }, []);
  useEffect(() => {
    if (open) { setTerm(''); setResults({}); setScope(currentTableId ? 'current' : 'all'); }
  }, [open, currentTableId]);
  const q = term.trim();
  const targets = scope === 'current' ? tables.filter((t) => t.id === currentTableId) : tables;
  const empty = targets.every((t) => results[`${q}:${t.id}`] === false);
  const openRecord = (table: Table, record: RecordItem) => {
    const path = table.id === currentTableId ? location.pathname : `/bases/${baseId}/${table.id}`;
    navigate(`${path}?record=${record.id}`);
    onClose();
  };
  return (
    <Modal title={<span className="flex items-center gap-2"><SearchOutlined className="text-primary" />搜索记录</span>} open={open} onCancel={onClose} footer={null} destroyOnHidden width={580}>
      <div className="flex flex-col gap-3">
        <Input autoFocus allowClear prefix={<SearchOutlined />} value={term} onChange={(e) => setTerm(e.target.value)}
          placeholder="搜索文本、数字、日期或选项" aria-label="搜索记录内容" />
        <div className="flex items-center gap-2 text-xs text-text-3"><span>搜索范围</span><Select size="small" value={scope} onChange={setScope} options={[
          ...(currentTableId ? [{ value: 'current', label: '当前表' }] : []), { value: 'all', label: '所有表' },
        ]} /></div>
        <div className="max-h-[55vh] overflow-auto border-t border-line">
          {q ? <>
            {targets.map((table) => <TableResults key={table.id} table={table} term={q} onOpen={openRecord} onResult={onResult} />)}
            {empty && <div className="text-sm text-text-3 py-3">没有找到匹配的记录。</div>}
          </>
            : <div className="text-xs text-text-3 py-3">输入关键词开始搜索。</div>}
        </div>
      </div>
    </Modal>
  );
}
